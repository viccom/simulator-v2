//! REST, SSE and dynamic configuration projection of the live manager.

use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::json;
use tokio_stream::wrappers::{BroadcastStream, IntervalStream};
use tokio_stream::StreamExt as _;

use sim_core::config::{Access, DriverCfg};
use sim_core::data::DataValue;
use sim_core::value::{DataType, Value};
use sim_core::write::{WriteError, WriteSource};

use crate::manager::{available_features, DriverManager};

pub struct RestServer {
    configured_bind: String,
    bind: String,
    listener: Option<TcpListener>,
    shutdown: Option<tokio::sync::oneshot::Sender<()>>,
    task: Option<tokio::task::JoinHandle<()>>,
}

impl RestServer {
    pub fn bind(model: &sim_core::model::Model) -> anyhow::Result<Self> {
        let listener = TcpListener::bind(&model.rest.bind)
            .map_err(|error| anyhow::anyhow!("bind REST {}: {error}", model.rest.bind))?;
        let bind = listener.local_addr()?.to_string();
        Ok(Self {
            configured_bind: model.rest.bind.clone(),
            bind,
            listener: Some(listener),
            shutdown: None,
            task: None,
        })
    }

    pub fn bind_addr(&self) -> &str {
        &self.bind
    }

    pub fn configured_bind(&self) -> &str {
        &self.configured_bind
    }

    pub fn start(&mut self, manager: Arc<Mutex<DriverManager>>) -> anyhow::Result<()> {
        let listener = self
            .listener
            .take()
            .ok_or_else(|| anyhow::anyhow!("REST listener already consumed"))?;
        listener.set_nonblocking(true)?;
        let listener = tokio::net::TcpListener::from_std(listener)?;
        let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel();
        self.shutdown = Some(shutdown_tx);
        let app = router(Arc::new(AppState { manager }));
        self.task = Some(tokio::spawn(async move {
            let served = axum::serve(listener, app).with_graceful_shutdown(async {
                let _ = shutdown_rx.await;
            });
            if let Err(error) = served.await {
                eprintln!("[rest] server stopped: {error}");
            }
        }));
        Ok(())
    }

    pub fn stop(&mut self) {
        if let Some(shutdown) = self.shutdown.take() {
            let _ = shutdown.send(());
        }
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

impl Drop for RestServer {
    fn drop(&mut self) {
        self.stop();
    }
}

#[derive(Clone)]
struct AppState {
    manager: Arc<Mutex<DriverManager>>,
}

struct ApiError(StatusCode, String);

impl ApiError {
    fn bad_request(message: impl Into<String>) -> Self {
        Self(StatusCode::BAD_REQUEST, message.into())
    }

    fn not_found(message: impl Into<String>) -> Self {
        Self(StatusCode::NOT_FOUND, message.into())
    }

    fn forbidden(message: impl Into<String>) -> Self {
        Self(StatusCode::FORBIDDEN, message.into())
    }

    fn conflict(message: impl Into<String>) -> Self {
        Self(StatusCode::CONFLICT, message.into())
    }

    fn unavailable(message: impl Into<String>) -> Self {
        Self(StatusCode::SERVICE_UNAVAILABLE, message.into())
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(json!({ "error": self.1 }))).into_response()
    }
}

fn router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/healthz", get(healthz))
        .route("/readyz", get(readyz))
        .route("/api/v1/features", get(features))
        .route("/api/v1/model", get(model_info))
        .route("/api/v1/devices", get(devices))
        .route("/api/v1/values", get(values))
        .route(
            "/api/v1/values/{device}/{variable}",
            get(read_value).put(write_value),
        )
        .route("/api/v1/values/stream", get(values_stream))
        .route("/api/v1/drivers/{id}", put(put_driver))
        .route("/api/v1/config/reload", post(reload_config))
        .route("/api/v1/config/status", get(config_status))
        .route("/api/v1/events/stream", get(events_stream))
        .with_state(state)
}

async fn healthz() -> Json<serde_json::Value> {
    Json(json!({ "status": "ok" }))
}

async fn readyz(State(state): State<Arc<AppState>>) -> Result<Json<serde_json::Value>, ApiError> {
    let manager = lock_manager(&state);
    if !manager.is_ready() {
        return Err(ApiError::unavailable("simulator is not ready"));
    }
    Ok(Json(
        json!({ "status": "ready", "model_version": manager.model_version() }),
    ))
}

async fn features(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    let manager = lock_manager(&state);
    Json(json!({
        "features": available_features(),
        "model_version": manager.model_version(),
    }))
}

async fn model_info(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    let manager = lock_manager(&state);
    let model = manager.model();
    let devices = model
        .devices
        .values()
        .map(|device| {
            json!({
                "id": device.id,
                "type": device.device_type,
                "enabled": device.enabled,
                "script": device.script,
                "tick_ms": device.tick_ms,
            })
        })
        .collect::<Vec<_>>();
    Json(json!({
        "plant": model.plant,
        "model_version": model.model_version,
        "devices": devices,
        "drivers": model.drivers.keys().collect::<Vec<_>>(),
    }))
}

async fn devices(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    let manager = lock_manager(&state);
    let model = manager.model();
    let devices = model
        .devices
        .values()
        .map(|device| {
            json!({
                "id": device.id,
                "type": device.device_type,
                "enabled": device.enabled,
                "script": device.script,
                "tick_ms": device.tick_ms,
                "variables": device.variables.iter().map(|variable| json!({
                    "id": variable.id,
                    "type": variable.data_type.as_str(),
                    "kind": format!("{:?}", variable.kind).to_lowercase(),
                    "access": match variable.access { Access::R => "R", Access::Rw => "RW" },
                    "owner": format!("{:?}", variable.owner).to_lowercase(),
                    "group": variable.group,
                    "unit": variable.unit,
                    "range": variable.range,
                    "precision": variable.precision,
                })).collect::<Vec<_>>(),
            })
        })
        .collect::<Vec<_>>();
    Json(json!({ "devices": devices }))
}

async fn values(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    let manager = lock_manager(&state);
    Json(values_frame(&manager))
}

async fn read_value(
    State(state): State<Arc<AppState>>,
    Path((device, variable)): Path<(String, String)>,
) -> Result<Json<DataValue>, ApiError> {
    let manager = lock_manager(&state);
    manager
        .state()
        .value(&device, &variable)
        .map(Json)
        .ok_or_else(|| ApiError::not_found(format!("unknown value {device}.{variable}")))
}

#[derive(Deserialize)]
struct WriteBody {
    value: serde_json::Value,
}

async fn write_value(
    State(state): State<Arc<AppState>>,
    Path((device, variable)): Path<(String, String)>,
    Json(body): Json<WriteBody>,
) -> Result<Json<DataValue>, ApiError> {
    let manager = lock_manager(&state);
    let model = manager.model();
    let definition = model
        .variable(&device, &variable)
        .ok_or_else(|| ApiError::not_found(format!("unknown variable {device}.{variable}")))?;
    let value = json_to_value(&body.value, definition.data_type)?;
    manager
        .write(&device, &variable, value, WriteSource::Rest)
        .map_err(map_write_error)?;
    manager
        .state()
        .value(&device, &variable)
        .map(Json)
        .ok_or_else(|| ApiError::unavailable("value disappeared after write"))
}

async fn put_driver(
    State(state): State<Arc<AppState>>,
    Path(driver_id): Path<String>,
    Json(cfg): Json<DriverCfg>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let mut manager = lock_manager(&state);
    let mode = manager
        .apply_driver_cfg(&driver_id, cfg)
        .map_err(|error| ApiError::bad_request(error.to_string()))?;
    Ok(Json(json!({
        "driver": driver_id,
        "apply": mode.as_str(),
        "model_version": manager.model_version(),
    })))
}

async fn reload_config(
    State(state): State<Arc<AppState>>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let mut manager = lock_manager(&state);
    let version = manager
        .reload_config()
        .map_err(|error| ApiError::bad_request(error.to_string()))?;
    Ok(Json(json!({ "model_version": version })))
}

async fn config_status(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    Json(lock_manager(&state).config_status())
}

async fn values_stream(
    State(state): State<Arc<AppState>>,
) -> Sse<impl tokio_stream::Stream<Item = Result<Event, std::convert::Infallible>>> {
    let interval = tokio::time::interval(Duration::from_millis(200));
    let manager = state.manager.clone();
    let stream = IntervalStream::new(interval).map(move |_| {
        let frame = {
            let manager = manager.lock().unwrap_or_else(|error| error.into_inner());
            values_frame(&manager)
        };
        Ok::<_, std::convert::Infallible>(
            Event::default()
                .event("values")
                .json_data(frame)
                .expect("values frame is serializable"),
        )
    });
    Sse::new(stream).keep_alive(KeepAlive::default())
}

async fn events_stream(
    State(state): State<Arc<AppState>>,
) -> Sse<impl tokio_stream::Stream<Item = Result<Event, std::convert::Infallible>>> {
    let receiver = lock_manager(&state).events().subscribe();
    let stream =
        BroadcastStream::new(receiver.expect("event hub is always initialized")).map(|message| {
            let event = match message {
                Ok(event) => Event::default()
                    .event("runtime")
                    .json_data(event)
                    .expect("runtime event is serializable"),
                Err(_) => Event::default()
                    .event("runtime")
                    .data("event stream lagged"),
            };
            Ok::<_, std::convert::Infallible>(event)
        });
    Sse::new(stream).keep_alive(KeepAlive::default())
}

fn values_frame(manager: &DriverManager) -> serde_json::Value {
    let snapshot = manager.snapshot();
    let mut devices = serde_json::Map::new();
    for (device_id, device) in &snapshot.devices {
        let mut values = serde_json::Map::new();
        for (variable_id, value) in device.variable_ids.iter().zip(device.values.iter()) {
            values.insert(
                variable_id.clone(),
                serde_json::to_value(value).expect("DataValue is serializable"),
            );
        }
        devices.insert(device_id.clone(), serde_json::Value::Object(values));
    }
    json!({
        "model_version": manager.model_version(),
        "sim_time_s": snapshot.sim_time_s,
        "epoch_ms": snapshot.epoch_ms,
        "devices": devices,
    })
}

fn json_to_value(value: &serde_json::Value, data_type: DataType) -> Result<Value, ApiError> {
    let value = match value {
        serde_json::Value::Null => Value::Null,
        serde_json::Value::Bool(value) => Value::Bool(*value),
        serde_json::Value::String(value) => Value::String(value.clone()),
        serde_json::Value::Array(values) => {
            let mut bytes = Vec::with_capacity(values.len());
            for value in values {
                let Some(value) = value.as_u64() else {
                    return Err(ApiError::bad_request("bytes must be an array of u8"));
                };
                if value > u64::from(u8::MAX) {
                    return Err(ApiError::bad_request("byte value out of range"));
                }
                bytes.push(value as u8);
            }
            Value::Bytes(bytes)
        }
        serde_json::Value::Number(number) => {
            if data_type == DataType::Timestamp {
                let Some(value) = number.as_i64() else {
                    return Err(ApiError::bad_request("timestamp must be an integer"));
                };
                Value::Timestamp(value)
            } else if let Some(value) = number.as_i64() {
                Value::Int(value)
            } else if let Some(value) = number.as_u64() {
                Value::UInt(value)
            } else if let Some(value) = number.as_f64() {
                Value::Float(value)
            } else {
                return Err(ApiError::bad_request("invalid number"));
            }
        }
        serde_json::Value::Object(_) => {
            return Err(ApiError::bad_request(
                "value must be a scalar, string, or byte array",
            ));
        }
    };
    value
        .coerce_to(data_type, "REST value")
        .map_err(|error| ApiError::bad_request(error.to_string()))
}

fn map_write_error(error: WriteError) -> ApiError {
    match error {
        WriteError::UnknownDevice(_) | WriteError::UnknownVariable(_) => {
            ApiError::not_found(error.to_string())
        }
        WriteError::NotWritable(_, _) => ApiError::forbidden(error.to_string()),
        WriteError::DeviceDisabled(_) => ApiError::conflict(error.to_string()),
        WriteError::Rejected(_) | WriteError::TypeMismatch(_) => {
            ApiError::bad_request(error.to_string())
        }
        WriteError::Disconnected => ApiError::unavailable(error.to_string()),
    }
}

fn lock_manager(state: &AppState) -> std::sync::MutexGuard<'_, DriverManager> {
    state
        .manager
        .lock()
        .unwrap_or_else(|error| error.into_inner())
}
