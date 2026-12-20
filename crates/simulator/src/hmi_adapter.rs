//! Compatibility surface for hmi-studio-v2.
//!
//! The adapter deliberately lives under `/api/v1/hmi/*`; the simulator's own
//! REST contract under `/api/v1/*` is unchanged. hmi-studio-v2 expects the
//! rs-iot data-plane shapes for device discovery, live values and commands,
//! while simulator-v2 remains the owner of `Device -> Variable` values and the
//! per-device Lua VMs.
//!
//! The important boundary is that this is **projection only**: it does not
//! invent screens, alarm lifecycle or cross-device causal state. hmi-studio-v2
//! can keep its screen store on another backend and proxy only these endpoints
//! to the simulator.

use std::collections::{BTreeMap, HashMap};
use std::convert::Infallible;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Map, Value as JsonValue};
use tokio_stream::wrappers::IntervalStream;
use tokio_stream::{once, StreamExt as _};

use sim_core::data::DataValue;
use sim_core::model::{Device, Model};
use sim_core::snapshot::Snapshot;
use sim_core::value::{DataType, Value};
use sim_core::write::{WriteError, WriteSource};

use crate::rest::{lock_manager, AppState};

/// `owner_inst` and the only accepted command instance. hmi-studio-v2 resolves
/// this value from `/api/v1/hmi/devices` before sending a command.
pub(crate) const HMI_INSTANCE: &str = "simulator-v2";

static REQUEST_SEQ: AtomicU64 = AtomicU64::new(1);

pub(crate) fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/v1/hmi/devices", get(devices))
        .route("/api/v1/hmi/devreg", get(devreg))
        .route("/api/v1/hmi/rtdatas/subscribe", get(rtdata_subscribe))
        .route("/api/v1/hmi/command/send", post(command_send))
        .route("/api/v1/hmi/alarms", get(alarms).delete(clear_alarm))
        .route("/api/v1/hmi/events", get(events))
}

struct HmiError {
    status: StatusCode,
    error: String,
}

impl HmiError {
    fn new(status: StatusCode, error: impl Into<String>) -> Self {
        Self {
            status,
            error: error.into(),
        }
    }

    fn bad_request(error: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, error)
    }

    fn unprocessable(error: impl Into<String>) -> Self {
        Self::new(StatusCode::UNPROCESSABLE_ENTITY, error)
    }
}

impl IntoResponse for HmiError {
    fn into_response(self) -> Response {
        (
            self.status,
            Json(json!({ "status": "error", "error": self.error })),
        )
            .into_response()
    }
}

fn hmi_value_type(data_type: DataType) -> &'static str {
    match data_type {
        DataType::Bool => "bool",
        DataType::String | DataType::Bytes => "string",
        _ => "number",
    }
}

fn device_description(model: &Model, device: &Device) -> String {
    device
        .cfg
        .description
        .clone()
        .or_else(|| {
            model
                .device_types
                .get(&device.device_type)
                .and_then(|kind| kind.description.clone())
        })
        .unwrap_or_else(|| device.device_type.clone())
}

/// `GET /api/v1/hmi/devices` in the shape consumed by
/// `hmi-studio-v2/src/lib/device-tree.ts` and `device-registry.ts`.
async fn devices(State(state): State<Arc<AppState>>) -> Json<JsonValue> {
    let manager = lock_manager(&state);
    let model = manager.model();
    let mut out = Map::new();
    for (id, device) in &model.devices {
        if !device.enabled {
            continue;
        }
        let children = device
            .variables
            .iter()
            .map(|variable| {
                json!({
                    "label": variable.description.clone().unwrap_or_else(|| variable.id.clone()),
                    "value": variable.id,
                    "type": hmi_value_type(variable.data_type),
                })
            })
            .collect::<Vec<_>>();
        out.insert(
            id.clone(),
            json!({
                "owner_inst": HMI_INSTANCE,
                "desc": device_description(&model, device),
                "type": device.device_type,
                "children": children,
            }),
        );
    }
    Json(JsonValue::Object(out))
}

/// `GET /api/v1/hmi/devreg` in the rich-device shape used by the bind panel.
async fn devreg(State(state): State<Arc<AppState>>) -> Json<JsonValue> {
    let manager = lock_manager(&state);
    let model = manager.model();
    let mut out = Map::new();
    for (id, device) in &model.devices {
        if !device.enabled {
            continue;
        }
        let mut effective = Map::new();
        for variable in &device.variables {
            effective.insert(
                variable.id.clone(),
                json!({
                    "desc": variable.description.clone().unwrap_or_else(|| variable.id.clone()),
                    "unit": variable.unit,
                    "dec": variable.precision.unwrap_or(0),
                    "min": variable.range.map(|range| range[0]),
                    "max": variable.range.map(|range| range[1]),
                    "bool": variable.data_type == DataType::Bool,
                }),
            );
        }
        out.insert(
            id.clone(),
            json!({
                "devid": id,
                "desc": device_description(&model, device),
                "effective": effective,
            }),
        );
    }
    Json(JsonValue::Object(out))
}

#[derive(Debug, Deserialize)]
struct SubscribeQuery {
    dev_id: Option<String>,
    interval: Option<u64>,
}

fn requested_devices(raw: Option<String>, model: &Model) -> Vec<String> {
    let mut wanted = raw
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToOwned::to_owned)
        .collect::<Vec<_>>();
    if wanted.is_empty() || wanted.iter().any(|value| value == "*") {
        wanted = model
            .devices
            .values()
            .filter(|device| device.enabled)
            .map(|device| device.id.clone())
            .collect();
    }
    wanted.sort();
    wanted.dedup();
    wanted
}

/// A cell is deliberately the rs-iot SSE shape:
/// `[unix_seconds, local_time, JSON-encoded value]`.
fn value_cell(value: &DataValue) -> (JsonValue, String) {
    let raw = serde_json::to_string(&value.value).unwrap_or_else(|_| "null".to_string());
    let seconds = value.server_ts.div_euclid(1000);
    (json!([seconds, format_utc(seconds), raw]), raw)
}

fn snapshot_point_map(
    snapshot: &Snapshot,
    wanted: &[String],
    last: &mut HashMap<String, String>,
) -> Map<String, JsonValue> {
    let mut points = Map::new();
    for device_id in wanted {
        let Some(device) = snapshot.device(device_id) else {
            continue;
        };
        for (variable, value) in device.variable_ids.iter().zip(device.values.iter()) {
            let field = format!("{device_id}.{variable}");
            let (cell, raw) = value_cell(value);
            last.insert(field.clone(), raw);
            points.insert(field, cell);
        }
    }
    points
}

fn changed_point_map(
    snapshot: &Snapshot,
    wanted: &[String],
    last: &mut HashMap<String, String>,
) -> (Map<String, JsonValue>, Vec<String>) {
    let mut changes = Map::new();
    let mut seen = BTreeMap::new();
    for device_id in wanted {
        let Some(device) = snapshot.device(device_id) else {
            continue;
        };
        for (variable, value) in device.variable_ids.iter().zip(device.values.iter()) {
            let field = format!("{device_id}.{variable}");
            let (cell, raw) = value_cell(value);
            seen.insert(field.clone(), raw.clone());
            if last.get(&field) != Some(&raw) {
                last.insert(field.clone(), raw);
                changes.insert(field, cell);
            }
        }
    }

    let mut removed = Vec::new();
    last.retain(|field, _| {
        if seen.contains_key(field) {
            true
        } else {
            removed.push(field.clone());
            false
        }
    });
    (changes, removed)
}

/// `GET /api/v1/hmi/rtdatas/subscribe?dev_id=a,b&interval=1000`.
///
/// The first frame is always a full `snapshot`; subsequent named
/// `datachange` frames contain only values whose JSON form changed. This is
/// the contract consumed by `hmi-studio-v2/src/lib/sse.ts`.
async fn rtdata_subscribe(
    State(state): State<Arc<AppState>>,
    Query(query): Query<SubscribeQuery>,
) -> Sse<impl tokio_stream::Stream<Item = Result<Event, Infallible>>> {
    let interval = query.interval.unwrap_or(1000).clamp(200, 10_000);
    let manager = state.manager.clone();
    let wanted = {
        let manager = manager.lock().unwrap_or_else(|error| error.into_inner());
        let model = manager.model();
        requested_devices(query.dev_id, &model)
    };

    let (snapshot_event, mut last) = {
        let manager = manager.lock().unwrap_or_else(|error| error.into_inner());
        let snapshot = manager.snapshot();
        let mut last = HashMap::new();
        let points = snapshot_point_map(&snapshot, &wanted, &mut last);
        let event = Event::default()
            .event("snapshot")
            .json_data(json!({ "dev": wanted.join(","), "points": points }))
            .expect("HMI snapshot is serializable");
        (event, last)
    };

    let initial = once(Ok::<_, Infallible>(snapshot_event));
    let updates = IntervalStream::new(tokio::time::interval(Duration::from_millis(interval)))
        .filter_map(move |_| {
            let manager = manager.lock().unwrap_or_else(|error| error.into_inner());
            let snapshot = manager.snapshot();
            let (changes, removed) = changed_point_map(&snapshot, &wanted, &mut last);
            if changes.is_empty() && removed.is_empty() {
                return None;
            }
            let ts = snapshot.epoch_ms.div_euclid(1000) + snapshot.sim_time_s.floor() as i64;
            Some(Ok(Event::default()
                .event("datachange")
                .json_data(json!({ "changes": changes, "removed": removed, "ts": ts }))
                .expect("HMI datachange is serializable")))
        });

    Sse::new(initial.chain(updates)).keep_alive(KeepAlive::default())
}

#[derive(Debug, Deserialize)]
struct CommandRequest {
    #[serde(default)]
    instance: Option<String>,
    devid: String,
    cmd: String,
    data: String,
}

/// `POST /api/v1/hmi/command/send` in the rs-iot command envelope.
async fn command_send(
    State(state): State<Arc<AppState>>,
    Json(body): Json<CommandRequest>,
) -> Result<Json<JsonValue>, HmiError> {
    if body.cmd != "write" {
        return Err(HmiError::unprocessable("only cmd=write is supported"));
    }
    if let Some(instance) = body.instance.as_deref() {
        if !instance.is_empty() && instance != HMI_INSTANCE {
            return Err(HmiError::new(StatusCode::NOT_FOUND, "instance not running"));
        }
    }

    let payload: JsonValue = serde_json::from_str(&body.data)
        .map_err(|_| HmiError::unprocessable("data must be valid JSON"))?;
    let tag = payload
        .get("tag")
        .and_then(JsonValue::as_str)
        .ok_or_else(|| HmiError::unprocessable("data.tag is required"))?;
    let value = payload
        .get("value")
        .ok_or_else(|| HmiError::unprocessable("data.value is required"))?;

    let manager = lock_manager(&state);
    let model = manager.model();
    let definition = model
        .variable(&body.devid, tag)
        .ok_or_else(|| HmiError::new(StatusCode::NOT_FOUND, "unknown point"))?;
    let value = json_to_value(value, definition.data_type)?;
    manager
        .write(&body.devid, tag, value, WriteSource::Rest)
        .map_err(map_write_error)?;

    let request_id = format!("sim-hmi-{}", REQUEST_SEQ.fetch_add(1, Ordering::Relaxed));
    Ok(Json(json!({
        "status": "ok",
        "request_id": request_id,
        "acked": true,
    })))
}

fn json_to_value(value: &JsonValue, data_type: DataType) -> Result<Value, HmiError> {
    let value = match value {
        JsonValue::Null => Value::Null,
        JsonValue::Bool(value) => Value::Bool(*value),
        JsonValue::String(value) => Value::String(value.clone()),
        JsonValue::Array(values) => {
            let mut bytes = Vec::with_capacity(values.len());
            for value in values {
                let Some(value) = value.as_u64() else {
                    return Err(HmiError::unprocessable("bytes must be an array of u8"));
                };
                if value > u64::from(u8::MAX) {
                    return Err(HmiError::unprocessable("byte value out of range"));
                }
                bytes.push(value as u8);
            }
            Value::Bytes(bytes)
        }
        JsonValue::Number(number) => {
            if data_type == DataType::Timestamp {
                let Some(value) = number.as_i64() else {
                    return Err(HmiError::unprocessable("timestamp must be an integer"));
                };
                Value::Timestamp(value)
            } else if let Some(value) = number.as_i64() {
                Value::Int(value)
            } else if let Some(value) = number.as_u64() {
                Value::UInt(value)
            } else if let Some(value) = number.as_f64() {
                Value::Float(value)
            } else {
                return Err(HmiError::unprocessable("invalid number"));
            }
        }
        JsonValue::Object(_) => {
            return Err(HmiError::bad_request(
                "value must be a scalar, string, or byte array",
            ));
        }
    };
    value
        .coerce_to(data_type, "HMI value")
        .map_err(|error| HmiError::unprocessable(error.to_string()))
}

fn map_write_error(error: WriteError) -> HmiError {
    match error {
        WriteError::UnknownDevice(_) | WriteError::UnknownVariable(_) => {
            HmiError::new(StatusCode::NOT_FOUND, error.to_string())
        }
        WriteError::NotWritable(_, _) | WriteError::Rejected(_) | WriteError::TypeMismatch(_) => {
            HmiError::unprocessable(error.to_string())
        }
        WriteError::DeviceDisabled(_) => HmiError::new(StatusCode::CONFLICT, error.to_string()),
        WriteError::Disconnected => {
            HmiError::new(StatusCode::SERVICE_UNAVAILABLE, error.to_string())
        }
    }
}

/// simulator-v2 has no alarm lifecycle. Returning an empty snapshot is
/// honest; the adapter must not fabricate alarm events.
async fn alarms() -> Json<JsonValue> {
    Json(json!([]))
}

async fn clear_alarm() -> Json<JsonValue> {
    Json(json!({ "status": "ok" }))
}

/// hmi-studio-v2 opens this stream for `alarm,screen` events. The simulator
/// has neither resource family, so keep the connection alive with comments
/// rather than returning 404 and forcing the client into a reconnect loop.
async fn events() -> Sse<impl tokio_stream::Stream<Item = Result<Event, Infallible>>> {
    let stream = IntervalStream::new(tokio::time::interval(Duration::from_secs(15)))
        .map(|_| Ok(Event::default().comment("simulator-v2 hmi compatibility stream")));
    Sse::new(stream).keep_alive(KeepAlive::default())
}

/// Small dependency-free civil conversion for the rs-iot cell's display
/// field. The value consumer only reads the JSON value, but keeping a readable
/// timestamp makes the adapter useful for manual `curl` inspection too.
fn format_utc(unix_seconds: i64) -> String {
    let days = unix_seconds.div_euclid(86_400);
    let seconds_of_day = unix_seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let hour = seconds_of_day / 3_600;
    let minute = (seconds_of_day % 3_600) / 60;
    let second = seconds_of_day % 60;
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02} UTC")
}

fn civil_from_days(days: i64) -> (i64, i64, i64) {
    // Howard Hinnant's civil_from_days, with the Unix epoch offset.
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    let y = y + i64::from(m <= 2);
    (y, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utc_formatter_handles_epoch_and_leap_day() {
        assert_eq!(format_utc(0), "1970-01-01 00:00:00 UTC");
        assert_eq!(format_utc(951_782_400), "2000-02-29 00:00:00 UTC");
    }
}
