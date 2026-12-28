//! REST, SSE and dynamic configuration projection of the live manager.

use std::collections::BTreeMap;
use std::net::{SocketAddr, TcpListener};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{ConnectInfo, MatchedPath, Path, Query, Request, State};
use axum::http::header;
use axum::http::StatusCode;
use axum::middleware::{self, Next};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::json;
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::StreamExt as _;

use sim_core::config::{Access, DriverCfg};
use sim_core::data::DataValue;
use sim_core::value::{DataType, Value};
use sim_core::write::{WriteError, WriteSource};

use crate::manager::{available_features, DriverManager};
use crate::observability::{
    LogEntry, LogQuery, Observability, ObservabilityEvent, TraceKind, TraceRegistry,
};

pub struct RestServer {
    configured_bind: String,
    bind: String,
    listener: Option<TcpListener>,
    shutdown: Option<tokio::sync::oneshot::Sender<()>>,
    task: Option<tokio::task::JoinHandle<()>>,
    /// 200 ms 值快照广播的停止句柄（H2：单点序列化，见 [`spawn_values_broadcaster`]）。
    values_task: Option<tokio::task::JoinHandle<()>>,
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
            values_task: None,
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
        let (observability, trace) = {
            let manager = manager.lock().unwrap_or_else(|error| error.into_inner());
            (manager.observability(), manager.trace())
        };
        // 容量 4：值快照是「最新覆盖」语义，慢消费者丢掉旧帧无妨（只需拿到最近一帧）。
        let (values_tx, _) = tokio::sync::broadcast::channel(4);
        let app = router(Arc::new(AppState {
            manager: manager.clone(),
            observability,
            trace,
            http: Arc::new(Mutex::new(HttpCounters::default())),
            values_tx: values_tx.clone(),
        }));
        // H2：单个后台任务每 200 ms 序列化一次快照并广播；各 SSE 连接只订阅，不再各自序列化。
        self.values_task = Some(spawn_values_broadcaster(manager, values_tx));
        self.task = Some(tokio::spawn(async move {
            let served = axum::serve(
                listener,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .with_graceful_shutdown(async {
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
        if let Some(task) = self.values_task.take() {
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
pub(crate) struct AppState {
    pub(crate) manager: Arc<Mutex<DriverManager>>,
    pub(crate) observability: Observability,
    pub(crate) trace: TraceRegistry,
    pub(crate) http: Arc<Mutex<HttpCounters>>,
    /// 200 ms 值快照广播（H2 单点序列化）；`values_stream` 订阅它而非各自 `values_frame`。
    pub(crate) values_tx: tokio::sync::broadcast::Sender<serde_json::Value>,
}

struct ApiError {
    status: StatusCode,
    body: serde_json::Value,
}

impl ApiError {
    fn new(status: StatusCode, code: &str, message: impl Into<String>) -> Self {
        let message = message.into();
        Self {
            status,
            body: json!({ "error": message, "code": code }),
        }
    }

    fn bad_request(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, "bad_request", message)
    }

    fn not_found(message: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, "not_found", message)
    }

    fn forbidden(message: impl Into<String>) -> Self {
        Self::new(StatusCode::FORBIDDEN, "forbidden", message)
    }

    fn conflict_code(code: &str, message: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, code, message)
    }

    fn unavailable(message: impl Into<String>) -> Self {
        Self::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "service_unavailable",
            message,
        )
    }

    fn apply_failed(message: String, rollback: crate::manager::RollbackState) -> Self {
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            body: json!({
                "error": message,
                "code": "apply_failed",
                "rollback": rollback,
            }),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.status, Json(self.body)).into_response()
    }
}

fn router(state: Arc<AppState>) -> Router {
    Router::new()
        .merge(crate::config_api::router())
        .merge(crate::hmi_adapter::router())
        .route("/healthz", get(healthz))
        .route("/readyz", get(readyz))
        .route("/api/v1/features", get(features))
        .route("/api/v1/model", get(model_info))
        .route("/metrics", get(metrics))
        .route("/api/v1/devices/{id}", get(device_detail))
        .route("/api/v1/devices/{id}/values", get(device_values))
        .route("/api/v1/devices/{id}/reload", post(device_reload))
        .route("/api/v1/drivers", get(drivers))
        .route("/api/v1/drivers/{id}/start", post(driver_start))
        .route("/api/v1/drivers/{id}/stop", post(driver_stop))
        .route("/api/v1/drivers/{id}/reload", post(driver_reload))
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
        .route("/api/v1/logs/recent", get(logs_recent))
        .route("/api/v1/observability/stream", get(observability_stream))
        .route("/api/v1/trace", get(trace_get))
        .route(
            "/api/v1/drivers/{id}/trace",
            post(trace_post).delete(trace_delete),
        )
        .layer(middleware::from_fn_with_state(
            state.clone(),
            count_requests,
        ))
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
        .map_err(map_config_error)?;
    Ok(Json(json!({
        "driver": driver_id,
        "status": manager.driver(&driver_id),
        "apply": mode.as_str(),
        "model_version": manager.model_version(),
        "etag": manager.current_etag(),
    })))
}

async fn reload_config(
    State(state): State<Arc<AppState>>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let mut manager = lock_manager(&state);
    let report = manager.reload_config().map_err(map_config_error)?;
    Ok(Json(json!(report)))
}

async fn config_status(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let manager = lock_manager(&state);
    let etag = manager.current_etag();
    (
        [(header::ETAG, format!("\"{etag}\""))],
        Json(manager.config_status()),
    )
}

fn map_config_error(error: anyhow::Error) -> ApiError {
    if let Some(failure) = error.downcast_ref::<crate::manager::ApplyFailure>() {
        return ApiError::apply_failed(failure.message.clone(), failure.rollback);
    }
    ApiError::bad_request(error.to_string())
}

/// 200 ms 值快照单点序列化 + 广播（H2）。
///
/// 此前每个 `values_stream` 连接各自起 200 ms interval，并在共享 `DriverManager` 全局锁下
/// 各自调 `values_frame` — N 个标签页 = N 次/200ms 全量序列化（154 点约 15 KB/帧）。
/// 现在只有这一个任务序列化，订阅者只收已算好的帧；慢订阅者按 `broadcast` 语义丢旧帧。
fn spawn_values_broadcaster(
    manager: Arc<Mutex<DriverManager>>,
    tx: tokio::sync::broadcast::Sender<serde_json::Value>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_millis(200));
        loop {
            interval.tick().await;
            let frame = {
                let manager = manager.lock().unwrap_or_else(|error| error.into_inner());
                values_frame(&manager)
            };
            // 无订阅者时 send 返回 Err（视作空操作），有订阅者但落后则丢旧帧。
            let _ = tx.send(frame);
        }
    })
}

async fn values_stream(
    State(state): State<Arc<AppState>>,
) -> Sse<impl tokio_stream::Stream<Item = Result<Event, std::convert::Infallible>>> {
    let receiver = state.values_tx.subscribe();
    let stream = BroadcastStream::new(receiver).filter_map(|message| match message {
        Ok(frame) => Some(Ok::<_, std::convert::Infallible>(
            Event::default()
                .event("values")
                .json_data(frame)
                .expect("values frame is serializable"),
        )),
        // 落后丢帧：值快照是最新覆盖语义，跳过即可，不等下一次。
        Err(_) => None,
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

#[derive(Deserialize, Default)]
struct RecentLogsQuery {
    level: Option<String>,
    level_exact: Option<String>,
    target: Option<String>,
    exclude_target: Option<String>,
    driver_id: Option<String>,
    device_id: Option<String>,
    limit: Option<usize>,
}

fn non_empty(value: Option<&str>) -> Option<&str> {
    value.filter(|value| !value.is_empty())
}

async fn logs_recent(
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Query(query): Query<RecentLogsQuery>,
) -> Result<Json<Vec<LogEntry>>, ApiError> {
    require_loopback(peer)?;
    let limit = query.limit.unwrap_or(200).min(2000);
    Ok(Json(state.observability.logs().query(
        LogQuery {
            level: non_empty(query.level.as_deref()),
            level_exact: non_empty(query.level_exact.as_deref()),
            target: non_empty(query.target.as_deref()),
            exclude_target: non_empty(query.exclude_target.as_deref()),
            driver_id: non_empty(query.driver_id.as_deref()),
            device_id: non_empty(query.device_id.as_deref()),
        },
        limit,
    )))
}

#[derive(Deserialize, Default)]
struct ObservabilityQuery {
    types: Option<String>,
}

#[derive(Clone, Copy)]
struct ObservabilityTypes {
    log: bool,
    packet: bool,
}

impl ObservabilityTypes {
    fn parse(raw: Option<&str>) -> Self {
        let Some(raw) = raw else {
            return Self {
                log: true,
                packet: true,
            };
        };
        let mut types = Self {
            log: false,
            packet: false,
        };
        for item in raw.split(',').map(str::trim) {
            match item {
                "log" => types.log = true,
                "packet" => types.packet = true,
                _ => {}
            }
        }
        types
    }

    fn allows(self, event: &ObservabilityEvent) -> bool {
        match event {
            ObservabilityEvent::Log(_) => self.log,
            ObservabilityEvent::Packet(_) => self.packet,
        }
    }
}

async fn observability_stream(
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Query(query): Query<ObservabilityQuery>,
) -> Result<Sse<impl tokio_stream::Stream<Item = Result<Event, std::convert::Infallible>>>, ApiError>
{
    require_loopback(peer)?;
    let types = ObservabilityTypes::parse(query.types.as_deref());
    let observability = state.observability.clone();
    let stream =
        BroadcastStream::new(observability.subscribe()).filter_map(move |message| match message {
            Ok(event) if types.allows(&event) => {
                let frame = Event::default()
                    .event(event.event_name())
                    .json_data(event.entry())
                    .expect("observability entry is serializable");
                Some(Ok::<_, std::convert::Infallible>(frame))
            }
            Ok(_) => None,
            Err(tokio_stream::wrappers::errors::BroadcastStreamRecvError::Lagged(count)) => {
                observability.record_dropped(count);
                Some(Ok::<_, std::convert::Infallible>(
                    Event::default().event("lagged").data(count.to_string()),
                ))
            }
        });
    Ok(Sse::new(stream).keep_alive(KeepAlive::default()))
}

/// Loopback predicate for the observability/trace faces.
///
/// `0.0.0.0` is not loopback: a direct LAN client must not receive packet hex
/// just because the listener was bound on all interfaces. Proxies that come
/// back over loopback are the supported deployment shape.
#[must_use]
pub fn is_loopback(peer: SocketAddr) -> bool {
    peer.ip().is_loopback()
}

fn require_loopback(peer: SocketAddr) -> Result<(), ApiError> {
    if is_loopback(peer) {
        return Ok(());
    }
    Err(ApiError::new(
        StatusCode::FORBIDDEN,
        "observability_loopback_only",
        "observability and trace endpoints accept loopback peers only",
    ))
}

#[derive(Deserialize, Default)]
struct TraceBody {
    duration_secs: Option<u64>,
}

async fn trace_post(
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Path(driver_id): Path<String>,
    body: Bytes,
) -> Result<Json<serde_json::Value>, ApiError> {
    require_loopback(peer)?;
    let status = lock_manager(&state)
        .driver(&driver_id)
        .ok_or_else(|| ApiError::not_found(format!("unknown driver {driver_id:?}")))?;
    if status.state != crate::driver::DriverState::Running {
        return Err(ApiError::conflict_code(
            "driver_not_running",
            format!("driver {driver_id:?} is {}", status.state),
        ));
    }
    if status.trace_kind != TraceKind::Raw {
        return Err(ApiError::conflict_code(
            "trace_unsupported",
            format!("driver {driver_id:?} does not support raw trace"),
        ));
    }
    let duration_secs = if body.is_empty() {
        60
    } else {
        serde_json::from_slice::<TraceBody>(&body)
            .map_err(|error| ApiError::bad_request(format!("invalid trace body: {error}")))?
            .duration_secs
            .unwrap_or(60)
    }
    .clamp(1, 300);
    state
        .trace
        .activate_for(&driver_id, (duration_secs as i64) * 1000);
    let deadline_ms = state
        .trace
        .get(&driver_id)
        .map(|trace| trace.deadline_ms())
        .unwrap_or(0);
    Ok(Json(json!({
        "status": "ok",
        "driver_id": driver_id,
        "deadline_ms": deadline_ms,
        "trace_kind": TraceKind::Raw.as_str(),
    })))
}

async fn trace_get(
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
) -> Result<Json<serde_json::Value>, ApiError> {
    require_loopback(peer)?;
    let active = {
        let manager = lock_manager(&state);
        active_trace_rows(&state.trace, &|driver_id| {
            manager.driver(driver_id).map(|status| status.trace_kind)
        })
    };
    Ok(Json(json!({ "active": active })))
}

/// Project the registry's live traces into `GET /api/v1/trace` rows, taking
/// each row's `trace_kind` from the driver rather than hardcoding `raw`. Only
/// `raw` drivers are activatable today, so the value is always `raw` in
/// practice; sourcing it from the driver keeps the report honest if a
/// non-activatable-but-listed kind is ever introduced. Split out from the
/// handler so the mapping is unit-testable without a live registry.
fn active_trace_rows(
    registry: &TraceRegistry,
    kind_of: &dyn Fn(&str) -> Option<TraceKind>,
) -> Vec<serde_json::Value> {
    registry
        .active_ids()
        .into_iter()
        .filter_map(|driver_id| {
            let trace = registry.get(&driver_id)?;
            let kind = kind_of(&driver_id).unwrap_or(TraceKind::Raw);
            Some(json!({
                "driver_id": driver_id,
                "deadline_ms": trace.deadline_ms(),
                "trace_kind": kind.as_str(),
            }))
        })
        .collect()
}

async fn trace_delete(
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Path(driver_id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    require_loopback(peer)?;
    if lock_manager(&state).driver(&driver_id).is_none() {
        return Err(ApiError::not_found(format!("unknown driver {driver_id:?}")));
    }
    state.trace.deactivate(&driver_id);
    Ok(Json(json!({ "status": "ok", "driver_id": driver_id })))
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

/// RED counters for the HTTP face (D81), keyed by the **matched route**
/// template rather than the request path: `/api/v1/values/dev1/x` must not be
/// able to mint an unbounded number of label values.
#[derive(Default)]
pub(crate) struct HttpCounters {
    routes: BTreeMap<RouteKey, RouteCounters>,
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
struct RouteKey {
    route: String,
    method: String,
    status: u16,
}

#[derive(Default)]
struct RouteCounters {
    count: u64,
    duration_ms_sum: u64,
}

async fn count_requests(
    State(state): State<Arc<AppState>>,
    request: Request,
    next: Next,
) -> Response {
    let method = request.method().as_str().to_string();
    // `Router::layer` wraps the endpoints, so routing already ran and
    // MatchedPath is present in the request extensions. Requests that matched
    // nothing still come through here, without a MatchedPath, so every
    // four-oh-four collapses into one "unmatched" bucket rather than one
    // series per probed path.
    let route = request
        .extensions()
        .get::<MatchedPath>()
        .map(|matched| matched.as_str().to_string())
        .unwrap_or_else(|| "unmatched".to_string());
    let started = std::time::Instant::now();
    let response = next.run(request).await;
    let key = RouteKey {
        route,
        method,
        status: response.status().as_u16(),
    };
    let elapsed = started.elapsed().as_millis() as u64;
    let mut counters = state.http.lock().unwrap_or_else(|error| error.into_inner());
    let entry = counters.routes.entry(key).or_default();
    entry.count += 1;
    entry.duration_ms_sum += elapsed;
    response
}

fn escape_label(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('\n', "\\n")
        .replace('"', "\\\"")
}

const PROM_CONTENT_TYPE: &str = "text/plain; version=0.0.4; charset=utf-8";

#[allow(clippy::too_many_arguments)]
fn push_metric(
    out: &mut String,
    header: &mut String,
    name: &str,
    help: &str,
    kind: &str,
    labels: &[(&str, String)],
    value: &str,
) {
    if !header.contains(&format!("# TYPE {name} ")) {
        header.push_str(&format!("# HELP {name} {help}\n# TYPE {name} {kind}\n"));
    }
    let label_text = labels
        .iter()
        .map(|(key, value)| format!("{key}=\"{}\"", escape_label(value)))
        .collect::<Vec<_>>()
        .join(",");
    out.push_str(&format!("{name}{{{label_text}}} {value}\n"));
}

async fn metrics(State(state): State<Arc<AppState>>) -> Response {
    let (counters, uptime, model_version, tick_ms, statuses) = {
        let manager = lock_manager(&state);
        (
            manager.state().counters(),
            manager.state().uptime_s(),
            manager.model_version(),
            manager.state().loop_tick_ms(),
            manager.driver_status(),
        )
    };
    let mut header = String::new();
    let mut body = String::new();
    let none: [(&str, String); 0] = [];
    push_metric(
        &mut body,
        &mut header,
        "simulator_uptime_seconds",
        "Seconds since the simulation loop started",
        "gauge",
        &none,
        &format!("{uptime:.3}"),
    );
    push_metric(
        &mut body,
        &mut header,
        "simulator_model_version",
        "Active model version",
        "gauge",
        &none,
        &model_version.to_string(),
    );
    push_metric(
        &mut body,
        &mut header,
        "simulator_ticks_total",
        "Simulation loop iterations",
        "counter",
        &none,
        &counters.ticks.to_string(),
    );
    for (result, value) in [
        ("ok", counters.writes_ok),
        ("rejected", counters.writes_rejected),
    ] {
        push_metric(
            &mut body,
            &mut header,
            "simulator_writes_total",
            "Unified-path write requests by outcome",
            "counter",
            &[("result", result.to_string())],
            &value.to_string(),
        );
    }
    // The tick period lets a consumer turn `simulator_ticks_total` into loop
    // utilisation (expected rate = 1000 / tick_ms). Deliberately absent: the
    // D63 `degraded_points()` watcher counts only points a *quality-less face*
    // happened to read, so exposing it as a plant health gauge would overstate
    // or understate reality depending on scrape timing. The engine's own
    // degraded flag lives on the simulation thread and needs its own query
    // path; that is a separate task, not a metric we can fake here.
    push_metric(
        &mut body,
        &mut header,
        "simulator_loop_tick_milliseconds",
        "Period the loop advances at (GCD of device ticks)",
        "gauge",
        &none,
        &tick_ms.to_string(),
    );
    for status in &statuses {
        let labels = [
            ("driver", status.id.clone()),
            ("protocol", status.protocol.to_string()),
            ("state", status.state.to_string()),
        ];
        for (name, help, value) in [
            (
                "simulator_driver_enabled",
                "Whether the driver is enabled in the model",
                u8::from(status.enabled).to_string(),
            ),
            (
                "simulator_driver_devices",
                "Devices this instance projects",
                status.devices.to_string(),
            ),
            (
                "simulator_driver_points",
                "Points this instance projects",
                status.points.to_string(),
            ),
        ] {
            push_metric(&mut body, &mut header, name, help, "gauge", &labels, &value);
        }
    }
    let http = state.http.lock().unwrap_or_else(|error| error.into_inner());
    for (key, entry) in &http.routes {
        push_metric(
            &mut body,
            &mut header,
            "simulator_http_requests_total",
            "HTTP requests by route, method and status",
            "counter",
            &[
                ("route", key.route.clone()),
                ("method", key.method.clone()),
                ("status", key.status.to_string()),
            ],
            &entry.count.to_string(),
        );
        push_metric(
            &mut body,
            &mut header,
            "simulator_http_request_duration_milliseconds_total",
            "Sum of HTTP request latencies by route",
            "counter",
            &[("route", key.route.clone())],
            &entry.duration_ms_sum.to_string(),
        );
    }
    (
        [(axum::http::header::CONTENT_TYPE, PROM_CONTENT_TYPE)],
        format!("{header}{body}"),
    )
        .into_response()
}

async fn drivers(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    let manager = lock_manager(&state);
    let drivers = manager
        .driver_status()
        .into_iter()
        .map(|driver| {
            json!({
                "id": driver.id,
                "protocol": driver.protocol,
                "enabled": driver.enabled,
                "state": driver.state.to_string(),
                "bind": driver.bind,
                "devices": driver.devices,
                "points": driver.points,
                "model_version": driver.model_version,
                "trace_kind": driver.trace_kind.as_str(),
                "last_error": driver.last_error,
                "apply_mode": manager
                    .apply_modes()
                    .get(&driver.id)
                    .map(|mode| mode.as_str()),
            })
        })
        .collect::<Vec<_>>();
    Json(json!({
        "model_version": manager.model_version(),
        "ready": manager.is_ready(),
        "drivers": drivers,
    }))
}

fn lifecycle_error(error: crate::manager::DriverLifecycleError) -> ApiError {
    match error {
        crate::manager::DriverLifecycleError::Unknown(_) => ApiError::not_found(error.to_string()),
        crate::manager::DriverLifecycleError::Disabled(_) => {
            ApiError::conflict_code("driver_disabled", error.to_string())
        }
        crate::manager::DriverLifecycleError::WrongState { .. }
        | crate::manager::DriverLifecycleError::Driver(_) => {
            ApiError::conflict_code("driver_state_conflict", error.to_string())
        }
    }
}

fn lifecycle_response(
    driver_id: String,
    action: &'static str,
    result: Result<crate::driver::DriverStatus, crate::manager::DriverLifecycleError>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let status = result.map_err(lifecycle_error)?;
    Ok(Json(json!({
        "driver": driver_id,
        "action": action,
        "state": status.state.to_string(),
        // The address actually in use: a `:0` bind can come back on a **new**
        // port after stop/start, so callers must read this instead of reusing
        // whatever they saw before.
        "bind": status.bind,
        "model_version": status.model_version,
    })))
}

async fn driver_start(
    State(state): State<Arc<AppState>>,
    Path(driver_id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let mut manager = lock_manager(&state);
    let result = manager.start_driver(&driver_id);
    lifecycle_response(driver_id, "start", result)
}

async fn driver_stop(
    State(state): State<Arc<AppState>>,
    Path(driver_id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let mut manager = lock_manager(&state);
    let result = manager.stop_driver(&driver_id);
    lifecycle_response(driver_id, "stop", result)
}

async fn driver_reload(
    State(state): State<Arc<AppState>>,
    Path(driver_id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let mut manager = lock_manager(&state);
    let result = manager.reload_driver(&driver_id);
    lifecycle_response(driver_id, "reload", result)
}

async fn device_detail(
    State(state): State<Arc<AppState>>,
    Path(device_id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let manager = lock_manager(&state);
    let model = manager.model();
    let device = model
        .devices
        .get(&device_id)
        .ok_or_else(|| ApiError::not_found(format!("unknown device {device_id:?}")))?;
    let variables = device
        .variables
        .iter()
        .map(|variable| {
            json!({
                "id": variable.id,
                "type": variable.data_type.as_str(),
                "kind": format!("{:?}", variable.kind).to_lowercase(),
                "access": match variable.access {
                    Access::R => "R",
                    Access::Rw => "RW",
                },
                "owner": format!("{:?}", variable.owner).to_lowercase(),
                "group": variable.group,
                "unit": variable.unit,
                "range": variable.range,
                "precision": variable.precision,
                "bindings": variable.bindings.keys().collect::<Vec<_>>(),
            })
        })
        .collect::<Vec<_>>();
    Ok(Json(json!({
        "id": device.id,
        "type": device.device_type,
        "enabled": device.enabled,
        "script": device.script,
        "tick_ms": device.tick_ms,
        "variables": variables,
    })))
}

async fn device_values(
    State(state): State<Arc<AppState>>,
    Path(device_id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let manager = lock_manager(&state);
    let snapshot = manager.snapshot();
    let device = snapshot
        .device(&device_id)
        .ok_or_else(|| ApiError::not_found(format!("unknown device {device_id:?}")))?;
    let mut values = serde_json::Map::new();
    for (variable_id, value) in device.variable_ids.iter().zip(device.values.iter()) {
        values.insert(
            variable_id.clone(),
            serde_json::to_value(value).expect("DataValue is serializable"),
        );
    }
    Ok(Json(json!({
        "device": device_id,
        "model_version": manager.model_version(),
        "sim_time_s": snapshot.sim_time_s,
        "epoch_ms": snapshot.epoch_ms,
        "values": values,
    })))
}

#[derive(Deserialize)]
struct ReloadBody {
    #[serde(default)]
    reset_state: bool,
}

/// Re-read one device's Lua script from disk on the simulation thread.
///
/// `reset_state: true` starts the script with a fresh `ctx.state`; the default
/// keeps the current one (D81). The file is the one the **running** model
/// names, so this picks up script edits without a full config reload.
async fn device_reload(
    State(state): State<Arc<AppState>>,
    Path(device_id): Path<String>,
    body: axum::body::Bytes,
) -> Result<Json<serde_json::Value>, ApiError> {
    // A body-less POST must mean "defaults". `Option<Json<T>>` cannot express
    // that: axum parses the empty body and rejects it with 400 before the
    // handler runs, so an unknown device answered 400 instead of 404.
    let reset_state = if body.is_empty() {
        false
    } else {
        serde_json::from_slice::<ReloadBody>(&body)
            .map_err(|error| ApiError::bad_request(format!("invalid reload body: {error}")))?
            .reset_state
    };
    let manager = lock_manager(&state);
    let model_version = manager.model_version();
    let loaded = manager
        .state()
        .reload_device(&device_id, reset_state)
        .map_err(map_write_error)?;
    Ok(Json(json!({
        "device": device_id,
        "script": loaded.script,
        "reset_state": reset_state,
        // True when the device was degraded and the reload cleared it.
        "recovered": loaded.recovered,
        "model_version": model_version,
    })))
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
        WriteError::DeviceDisabled(_) => {
            ApiError::conflict_code("device_disabled", error.to_string())
        }
        WriteError::Rejected(_) | WriteError::TypeMismatch(_) => {
            ApiError::bad_request(error.to_string())
        }
        WriteError::Disconnected => ApiError::unavailable(error.to_string()),
    }
}

pub(crate) fn lock_manager(state: &AppState) -> std::sync::MutexGuard<'_, DriverManager> {
    state
        .manager
        .lock()
        .unwrap_or_else(|error| error.into_inner())
}

#[cfg(test)]
mod tests {
    use super::{active_trace_rows, TraceKind, TraceRegistry};
    use crate::observability::Observability;

    #[test]
    fn trace_rows_use_the_live_driver_trace_kind() {
        let observability = Observability::new(16);
        let registry = TraceRegistry::new(observability);
        registry.activate_for("ua1", 60_000);

        let rows = active_trace_rows(&registry, &|_| Some(TraceKind::None));
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["driver_id"], "ua1");
        assert_eq!(
            rows[0]["trace_kind"], "none",
            "the report must reflect the driver's real trace_kind, not a constant"
        );
        assert!(rows[0]["deadline_ms"].as_i64().unwrap() > 0);
    }

    #[test]
    fn trace_rows_skip_expired_and_unknown_keeps_raw_fallback() {
        let observability = Observability::new(16);
        let registry = TraceRegistry::new(observability);
        registry.activate("drv", 0);
        assert!(active_trace_rows(&registry, &|_| None).is_empty());

        registry.activate_for("mb1", 60_000);
        let rows = active_trace_rows(&registry, &|_| None);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["trace_kind"], "raw");
    }
}
