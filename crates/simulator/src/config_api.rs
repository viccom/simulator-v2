//! `/api/v1/config/*` CRUD and the embedded console's static assets.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::Json;
use axum::Router;
use serde::de::DeserializeOwned;
use serde_json::{json, Value};
use sim_core::config::*;
use sim_core::model::Model;

use crate::config_service::{
    allocate_bindings, dangling_filter_groups, device_references, device_type_summary,
    device_type_view, merge_allocated_bindings, plant_for_response, redact_driver_options,
    require_if_match, resolved, restore_secrets, save, script_transaction, scripts,
    type_references, validate_candidate, variable_references, ConfigError,
};
use crate::manager::SaveOutcome;
use crate::rest::{lock_manager, AppState};

pub(crate) fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/", get(index))
        .route("/index.html", get(index))
        .route("/assets/app.js", get(app_js))
        .route("/assets/generation.js", get(generation_js))
        .route("/assets/app.css", get(app_css))
        .route("/api/v1/config/protocols", get(protocols))
        .route("/api/v1/config/scripts", get(script_list))
        .route("/api/v1/config/plant", get(plant_get).put(plant_put))
        .route("/api/v1/config/validate", post(validate_plant))
        .route(
            "/api/v1/config/device-types",
            get(device_types).post(device_type_create),
        )
        .route(
            "/api/v1/config/device-types/{id}",
            get(device_type_get)
                .put(device_type_put)
                .delete(device_type_delete),
        )
        .route(
            "/api/v1/config/device-types/{id}/variables",
            get(variables).post(variable_create),
        )
        .route(
            "/api/v1/config/device-types/{id}/variables/{variable}",
            put(variable_put).delete(variable_delete),
        )
        .route("/api/v1/config/devices", get(devices).post(device_create))
        .route(
            "/api/v1/config/devices/{id}",
            get(device_get)
                .put(device_put)
                .patch(device_enabled)
                .delete(device_delete),
        )
        .route("/api/v1/config/drivers", get(drivers).post(driver_create))
        .route(
            "/api/v1/config/drivers/{id}",
            get(driver_get)
                .put(driver_put)
                .patch(driver_enabled)
                .delete(driver_delete),
        )
}

impl IntoResponse for ConfigError {
    fn into_response(self) -> Response {
        let mut body = json!({ "error": self.message, "code": self.code });
        if !self.details.is_empty() {
            body["details"] = Value::Array(self.details);
        }
        for (key, value) in self.extra {
            body[key] = value;
        }
        (self.status, Json(body)).into_response()
    }
}

fn parse<T: DeserializeOwned>(value: Value) -> Result<T, ConfigError> {
    serde_json::from_value(value).map_err(|error| ConfigError::validation("", error.to_string()))
}

fn reject_dangling_groups(plant: &PlantFile) -> Result<(), ConfigError> {
    let references = dangling_filter_groups(plant);
    if references.is_empty() {
        return Ok(());
    }
    let mut error = ConfigError::conflict(
        "reference_conflict",
        "a driver filter.groups entry would no longer resolve",
    );
    error
        .extra
        .insert("references".into(), Value::Array(references));
    Err(error)
}

fn with_etag(etag: &str, value: Value) -> Response {
    ([(header::ETAG, format!("\"{etag}\""))], Json(value)).into_response()
}

fn applied(outcome: SaveOutcome, mut body: Value) -> Value {
    body["model_version"] = json!(outcome.model_version);
    body["etag"] = json!(outcome.etag);
    body["apply"] = serde_json::to_value(outcome.apply).unwrap_or(Value::Null);
    body["warnings"] = Value::Array(outcome.warnings);
    body
}

fn web_enabled(state: &AppState) -> bool {
    lock_manager(state).model().rest.enable_web
}

/// 控制台文件来源：`rest.console_dir` 配置了就从磁盘现读（改文件即生效），
/// 否则用 `include_str!` 内嵌常量（默认行为不变）。相对目录按 plant 文件目录解析。
fn console_dir(state: &AppState) -> Option<std::path::PathBuf> {
    let manager = lock_manager(state);
    let model = manager.model();
    let raw = model.rest.console_dir.as_deref()?;
    let path = std::path::PathBuf::from(raw);
    Some(if path.is_absolute() {
        path
    } else {
        model
            .source_path
            .parent()
            .unwrap_or_else(|| std::path::Path::new("."))
            .join(path)
    })
}

fn serve_console(
    state: &AppState,
    relative: &str,
    content_type: &'static str,
    embedded: &'static str,
    headers: &HeaderMap,
) -> Response {
    if !web_enabled(state) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let disk = console_dir(state);
    let owned;
    let body: &[u8] = match disk {
        Some(dir) => match std::fs::read(dir.join(relative)) {
            Ok(bytes) => {
                owned = bytes;
                &owned
            }
            Err(_) => {
                return (
                    StatusCode::NOT_FOUND,
                    format!("console file not found: {relative}"),
                )
                    .into_response();
            }
        },
        None => embedded.as_bytes(),
    };
    serve_static(content_type, body, headers)
}

async fn index(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    serve_console(
        &state,
        "index.html",
        "text/html; charset=utf-8",
        INDEX_HTML,
        &headers,
    )
}

async fn app_js(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    serve_console(
        &state,
        "assets/app.js",
        "application/javascript; charset=utf-8",
        APP_JS,
        &headers,
    )
}

async fn app_css(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    serve_console(
        &state,
        "assets/app.css",
        "text/css; charset=utf-8",
        APP_CSS,
        &headers,
    )
}

/// The generation tracker, kept in its own module so the ordering rule it
/// implements is unit-testable under `node --test` without a DOM. The console
/// imports it as a real ES module (`script-src 'self'` still applies).
async fn generation_js(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    serve_console(
        &state,
        "assets/generation.js",
        "application/javascript; charset=utf-8",
        GENERATION_JS,
        &headers,
    )
}

/// FNV-1a（与项目其他处的轻量哈希一致，无新依赖）：内容哈希 ETag 用。
fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// 静态资源统一响应：CSP + `Cache-Control: no-cache` + 内容哈希 ETag + gzip 协商。
///
/// 三个问题在这里一并收敛（审查 H1，2026-12-28）：
/// - 此前**无任何缓存头** → 每次加载全量重传 ~195 KB；现补 `no-cache` + 内容 ETag，
///   重复导航命中 `If-None-Match` 即 304（不重传体）。
/// - **不用 `immutable`**：`/assets/app.js` 是固定 URL（非内容哈希名），标 immutable 会让
///   重新部署后浏览器长期持旧 JS；`no-cache`（可缓存但每次校验）才是固定 URL 的正确语义。
/// - 文本资源支持 **gzip**（Accept-Encoding 含 gzip 且体积值得时），`app.js` ~147 KB → ~35 KB。
///
/// gzip 结果按内容哈希缓存于进程内 `OnceLock<Mutex<HashMap>>`（编译期常量，条目极少）。
fn serve_static(content_type: &'static str, bytes: &[u8], req_headers: &HeaderMap) -> Response {
    let etag = format!("\"{}-{:016x}\"", bytes.len(), fnv1a64(bytes));

    // 条件请求：命中 ETag 直接 304（不带体）。304 也带 Vary 以免缓存串味。
    if req_headers
        .get(header::IF_NONE_MATCH)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.split(',').any(|token| token.trim() == etag))
    {
        let mut response = StatusCode::NOT_MODIFIED.into_response();
        let headers = response.headers_mut();
        headers.insert(
            header::ETAG,
            HeaderValue::from_str(&etag).expect("etag is ASCII"),
        );
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
        headers.insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));
        add_csp(headers);
        return response;
    }

    let gzip_ok = accepts_gzip(req_headers) && bytes.len() >= 1024;
    let (payload, encoding) = if gzip_ok {
        (gzip_bytes(bytes), Some("gzip"))
    } else {
        (bytes.to_vec(), None)
    };

    let mut response = payload.into_response();
    {
        let headers = response.headers_mut();
        headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
        headers.insert(
            header::ETAG,
            HeaderValue::from_str(&etag).expect("etag is ASCII"),
        );
        headers.insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));
        if let Some(enc) = encoding {
            headers.insert(header::CONTENT_ENCODING, HeaderValue::from_static(enc));
        }
        add_csp(headers);
    }
    response
}

/// `Accept-Encoding` 是否接受 gzip（含 `*` 兜底）。
fn accepts_gzip(headers: &HeaderMap) -> bool {
    headers
        .get(header::ACCEPT_ENCODING)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| {
            value.split(',').any(|part| {
                let token = part.trim().split(';').next().unwrap_or("").trim();
                token.eq_ignore_ascii_case("gzip") || token == "*"
            })
        })
}

/// gzip 压缩（进程内按内容一次性缓存，键为内容哈希）。
fn gzip_bytes(body: &[u8]) -> Vec<u8> {
    use std::io::Write;
    let key = fnv1a64(body);
    if let Some(hit) = gzip_cache().lock().expect("gzip cache").get(&key) {
        return hit.clone();
    }
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    encoder
        .write_all(body)
        .expect("gzip write into Vec cannot fail");
    let out = encoder
        .finish()
        .expect("gzip finalize into Vec cannot fail");
    gzip_cache()
        .lock()
        .expect("gzip cache")
        .insert(key, out.clone());
    out
}

/// 进程内 gzip 结果缓存（编译期常量资源，条目 ≤ 3）。
fn gzip_cache() -> &'static std::sync::Mutex<std::collections::HashMap<u64, Vec<u8>>> {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<u64, Vec<u8>>>> =
        std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

/// 控制台 CSP（`script-src 'self'` 允许同源 ES module，禁止行内脚本）。
fn add_csp(headers: &mut HeaderMap) {
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(
            "default-src 'self'; connect-src 'self'; img-src 'self' data:; style-src 'self'; script-src 'self'",
        ),
    );
}

async fn protocols(State(state): State<Arc<AppState>>) -> Response {
    let manager = lock_manager(&state);
    let list: Vec<Value> = [
        Protocol::Modbus,
        Protocol::Opcua,
        Protocol::Iec104,
        Protocol::Iec101,
        Protocol::Pmu,
        Protocol::S7,
        Protocol::S7Ppi,
        Protocol::Eip,
        Protocol::Melsec,
        Protocol::Fins,
        Protocol::Dlms,
        Protocol::Dlt645,
    ]
    .into_iter()
    .map(protocol_capability)
    .collect();
    let etag = manager.current_etag();
    with_etag(
        &etag,
        json!({
            "model_version": manager.model_version(),
            "etag": etag,
            "protocols": list,
        }),
    )
}

fn protocol_capability(protocol: Protocol) -> Value {
    let default = sim_core::transport::Transport::default_for(protocol);
    let transports: Vec<_> = match protocol {
        Protocol::Modbus | Protocol::Dlt645 => {
            vec![
                sim_core::transport::Transport::Tcp,
                sim_core::transport::Transport::Serial,
            ]
        }
        _ => vec![default],
    };
    let faces: Vec<Value> = transports
        .into_iter()
        .map(|transport| {
            let options: Vec<Value> = crate::capability::options_for(protocol, transport)
                .into_iter()
                .map(|spec| {
                    json!({
                        "key": spec.name,
                        "pointer": format!("/options/{}", spec.name),
                        "type": match spec.kind {
                            crate::capability::ValueKind::String => "string",
                            crate::capability::ValueKind::Integer => "u64",
                            crate::capability::ValueKind::Number => "f64",
                            crate::capability::ValueKind::Bool => "bool",
                            crate::capability::ValueKind::Sequence => "array",
                            crate::capability::ValueKind::Mapping => "object",
                            crate::capability::ValueKind::Any => "json",
                        },
                        "required": spec.required,
                        "default": option_default(protocol, transport, spec.name),
                        "min": spec.min,
                        "max": spec.max,
                        "enum": spec.values,
                        "secret": spec.secret,
                        "advanced": false,
                        "description": option_description(spec.name),
                        "example": option_example(protocol, spec.name),
                        "item_fields": option_item_fields(protocol, spec.name),
                    })
                })
                .collect();
            let bind_kind = if transport == sim_core::transport::Transport::Serial {
                "serial"
            } else {
                "tcp"
            };
            let mut fields = vec![json!({
                "key": "bind",
                "pointer": "/bind",
                "kind": bind_kind,
                "required_when_enabled": true,
                "placeholder": if bind_kind == "serial" { "/dev/ttyUSB0 or COM4" } else { "127.0.0.1:1502" },
                "description": if bind_kind == "serial" { "serial device path" } else { "host:port" },
            })];
            for key in match protocol {
                Protocol::Eip => vec!["io_tcp_bind", "io_udp_bind"],
                Protocol::Fins => vec!["tcp_bind", "udp_bind"],
                _ => Vec::new(),
            } {
                fields.push(json!({
                    "key": key,
                    "pointer": format!("/options/{key}"),
                    "kind": "tcp",
                    "required_when_enabled": false,
                    "placeholder": "host:port",
                    "description": "",
                }));
            }
            let mapping_mode = if matches!(
                protocol,
                Protocol::Modbus | Protocol::Opcua | Protocol::Iec104 | Protocol::Iec101
            ) {
                "bindings"
            } else {
                "options"
            };
            json!({
                "transport": transport.as_str(),
                "feature": crate::capability::feature_name(protocol, transport),
                "compiled": crate::registry::face_compiled(protocol, transport),
                "bind": { "kind": if fields.len() > 1 { "multi" } else { bind_kind }, "fields": fields },
                "options": options,
                "mapping": {
                    "mode": mapping_mode,
                    "description": if mapping_mode == "bindings" { "addresses live in device/type/variable bindings" } else { "mapping table lives in driver options" },
                    "point_paths": crate::capability::mapping_point_paths(protocol).into_iter().map(|path| format!("/{path}")).collect::<Vec<_>>(),
                },
            })
        })
        .collect();
    let compiled = faces
        .iter()
        .any(|face| face["compiled"].as_bool().unwrap_or(false));
    json!({
        "id": crate::capability::protocol_name(protocol),
        "label": crate::capability::protocol_name(protocol),
        "compiled": compiled,
        "default_transport": default.as_str(),
        "faces": faces,
    })
}

fn option_default(
    protocol: Protocol,
    transport: sim_core::transport::Transport,
    key: &str,
) -> Value {
    match key {
        "transport" => json!(transport.as_str()),
        "max_connections" => json!(match protocol {
            Protocol::Modbus => 50,
            Protocol::Iec104 => 8,
            _ => 16,
        }),
        "idle_timeout_s" => json!(300),
        "push_ms" => json!(200),
        "cpu_state" => json!("run"),
        "frame" => json!("auto"),
        "word_order" => json!("low_high"),
        "node" => json!(1),
        "data_rate_fps" => json!(25),
        "t1_ms" => json!(15000),
        "t2_ms" => json!(10000),
        "t3_ms" => json!(20000),
        "k" => json!(12),
        "w" => json!(8),
        "link_addr" => json!(1),
        "station" if protocol == Protocol::Dlt645 => json!("000000000001"),
        "station" => json!(2),
        "baud" if protocol == Protocol::Dlt645 => json!(2400),
        "baud" => json!(9600),
        "data_bits" => json!(8),
        "stop_bits" => json!(1),
        "parity"
            if matches!(
                protocol,
                Protocol::Dlt645 | Protocol::Iec101 | Protocol::S7Ppi
            ) =>
        {
            json!("even")
        }
        "parity" => json!("none"),
        "max_pdu_size" => json!(1024),
        "device_sap" => json!(1),
        "authentication" | "security" => json!("none"),
        "run_idle_header" | "anonymous" => json!(true),
        "trust_client_certs" => json!(false),
        _ => Value::Null,
    }
}

fn option_description(key: &str) -> &'static str {
    match key {
        "transport" => "tcp or rtu (serial line)",
        "max_connections" => "maximum concurrent client connections",
        "idle_timeout_s" => "idle connection timeout in seconds",
        "push_ms" => "change notification / scan interval in milliseconds",
        "mappings" => "point-to-address mapping table",
        "tags" => "EtherNet/IP explicit tag table",
        "assemblies" => "EtherNet/IP Class 1 assembly table",
        "assembly_points" => "EtherNet/IP assembly member table",
        "objects" => "DLMS/COSEM object table",
        "channels" => "PMU channel table",
        "station" => "station / meter address",
        "password" => "write/authentication password",
        "security_policies" => "OPC UA security policies",
        "users" => "OPC UA user identities",
        "certificate" | "private_key" => {
            "certificate/private-key file path (not returned by the API)"
        }
        _ => "",
    }
}

fn option_example(protocol: Protocol, key: &str) -> Value {
    match (protocol, key) {
        (Protocol::S7, "mappings") => json!([
            { "point": "dev1.temperature", "area": "db", "db": 1, "byte": 0, "type": "f32" }
        ]),
        (Protocol::S7Ppi, "mappings") => json!([
            { "point": "dev1.value", "area": "v", "byte": 0, "type": "u16" }
        ]),
        (Protocol::Melsec, "mappings") => json!([
            { "point": "dev1.flow", "device": "D", "address": 100, "type": "u16" }
        ]),
        (Protocol::Fins, "mappings") => json!([
            { "point": "dev1.flow", "area": "DM", "address": 100, "type": "u16" }
        ]),
        (Protocol::Dlt645, "mappings") => json!([
            { "point": "meter1.energy", "di": "00010000" }
        ]),
        (Protocol::Eip, "tags") => json!([
            { "point": "dev1.temperature", "tag": "Temp", "type": "real" }
        ]),
        (Protocol::Eip, "assemblies") => json!([
            { "name": "Input", "instance": 100, "size": 32 }
        ]),
        (Protocol::Eip, "assembly_points") => json!([
            { "assembly": "Input", "point": "dev1.temperature", "offset": 0, "type": "real" }
        ]),
        (Protocol::Dlms, "objects") => json!([
            { "obis": "1-0:1.8.0*255", "class_id": 3, "point": "meter1.energy" }
        ]),
        (Protocol::Pmu, "channels") => json!({
            "idcode": "SIMPMU1",
            "stn": "SIM-STN",
            "phasors": [{ "name": "Ua", "re": "pmu.ua_re", "im": "pmu.ua_im" }],
            "freq": "pmu.freq",
            "dfreq": "pmu.rocof"
        }),
        _ => Value::Null,
    }
}

fn option_item_fields(protocol: Protocol, key: &str) -> Value {
    match (protocol, key) {
        (_, "mappings") => json!([
            { "key": "point", "type": "string", "required": true },
            { "key": "area", "type": "string", "required": false },
            { "key": "device", "type": "string", "required": false },
            { "key": "db", "type": "u64", "required": false },
            { "key": "address", "type": "u64", "required": false },
            { "key": "byte", "type": "u64", "required": false },
            { "key": "bit", "type": "u64", "required": false },
            { "key": "di", "type": "string", "required": false },
            { "key": "type", "type": "string", "required": false }
        ]),
        (_, "tags") => json!([
            { "key": "point", "type": "string", "required": true },
            { "key": "tag", "type": "string", "required": true },
            { "key": "type", "type": "string", "required": true }
        ]),
        (_, "objects") => json!([
            { "key": "obis", "type": "string", "required": true },
            { "key": "class_id", "type": "u64", "required": true },
            { "key": "point", "type": "string", "required": false },
            { "key": "text", "type": "string", "required": false }
        ]),
        (_, "channels") => json!([
            { "key": "idcode", "type": "string", "required": true },
            { "key": "stn", "type": "string", "required": true },
            { "key": "phasors", "type": "array", "required": true }
        ]),
        _ => json!([]),
    }
}

async fn script_list(State(state): State<Arc<AppState>>) -> Result<Response, ConfigError> {
    let manager = lock_manager(&state);
    let list = scripts(&manager)?;
    let etag = manager.current_etag();
    Ok(with_etag(
        &etag,
        json!({ "model_version": manager.model_version(), "etag": etag, "scripts": list }),
    ))
}

async fn plant_get(State(state): State<Arc<AppState>>) -> Response {
    let manager = lock_manager(&state);
    let (plant, redacted_fields) = plant_for_response(&manager);
    let etag = manager.current_etag();
    with_etag(
        &etag,
        json!({
            "model_version": manager.model_version(),
            "etag": etag,
            "plant": plant,
            "redacted_fields": redacted_fields,
        }),
    )
}

async fn plant_put(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Response, ConfigError> {
    let mut manager = lock_manager(&state);
    require_if_match(&headers, &manager)?;
    let mut candidate: PlantFile = parse(body)?;
    restore_secrets(&mut candidate, manager.persisted_plant())?;
    let outcome = save(&mut manager, candidate, Vec::new(), Vec::new())?;
    Ok(Json(applied(outcome, json!({}))).into_response())
}

async fn validate_plant(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> Result<Response, ConfigError> {
    let manager = lock_manager(&state);
    let candidate: PlantFile = parse(body)?;
    let warnings = validate_candidate(candidate, &manager)?;
    Ok(Json(json!({ "valid": true, "warnings": warnings })).into_response())
}

async fn device_types(State(state): State<Arc<AppState>>) -> Response {
    let manager = lock_manager(&state);
    let plant = manager.persisted_plant();
    let list: Vec<Value> = plant
        .device_types
        .iter()
        .map(|(id, cfg)| device_type_summary(plant, id, cfg))
        .collect();
    let etag = manager.current_etag();
    with_etag(
        &etag,
        json!({ "model_version": manager.model_version(), "etag": etag, "device_types": list }),
    )
}

async fn device_type_get(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Response, ConfigError> {
    let manager = lock_manager(&state);
    let plant = manager.persisted_plant();
    let cfg = plant
        .device_types
        .get(&id)
        .ok_or_else(|| ConfigError::not_found(format!("unknown device type {id:?}")))?;
    let used_by_devices: Vec<_> = plant
        .devices
        .iter()
        .filter(|device| device.device_type == id)
        .map(|device| device.id.clone())
        .collect();
    let used_by_drivers: Vec<_> = plant
        .drivers
        .iter()
        .filter_map(|(driver_id, driver)| {
            driver
                .filter
                .as_ref()
                .and_then(|filter| filter.types.as_ref())
                .filter(|types| types.contains(&id))
                .map(|_| json!({ "id": driver_id, "enabled": driver.enabled, "pointer": format!("/drivers/{driver_id}/filter/types") }))
        })
        .collect();
    let etag = manager.current_etag();
    Ok(with_etag(
        &etag,
        json!({
            "model_version": manager.model_version(),
            "etag": etag,
            "device_type": device_type_view(&id, cfg),
            "used_by_devices": used_by_devices,
            "used_by_drivers": used_by_drivers,
        }),
    ))
}

async fn device_type_create(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Response, ConfigError> {
    let mut manager = lock_manager(&state);
    require_if_match(&headers, &manager)?;
    let (id, cfg) = split_id::<DeviceTypeCfg>(body, true)?;
    let id = id.ok_or_else(|| ConfigError::validation("/id", "id is required"))?;
    let mut plant = manager.persisted_plant().clone();
    if plant.device_types.contains_key(&id) {
        return Err(ConfigError::conflict(
            "duplicate_id",
            format!("device type {id:?} already exists"),
        ));
    }
    plant.device_types.insert(id.clone(), cfg.clone());
    reject_dangling_groups(&plant)?;
    let outcome = save(&mut manager, plant, Vec::new(), Vec::new())?;
    Ok((
        StatusCode::CREATED,
        Json(applied(
            outcome,
            json!({ "device_type": device_type_view(&id, &cfg) }),
        )),
    )
        .into_response())
}

async fn device_type_put(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Response, ConfigError> {
    let mut manager = lock_manager(&state);
    require_if_match(&headers, &manager)?;
    let (body_id, cfg) = split_id::<DeviceTypeCfg>(body, false)?;
    if body_id.as_ref().is_some_and(|body_id| body_id != &id) {
        return Err(ConfigError::validation("/id", "id must match the path"));
    }
    let mut plant = manager.persisted_plant().clone();
    if !plant.device_types.contains_key(&id) {
        return Err(ConfigError::not_found(format!(
            "unknown device type {id:?}"
        )));
    }
    plant.device_types.insert(id.clone(), cfg.clone());
    reject_dangling_groups(&plant)?;
    let outcome = save(&mut manager, plant, Vec::new(), Vec::new())?;
    Ok(Json(applied(
        outcome,
        json!({ "device_type": device_type_view(&id, &cfg) }),
    ))
    .into_response())
}

async fn device_type_delete(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ConfigError> {
    let mut manager = lock_manager(&state);
    require_if_match(&headers, &manager)?;
    let mut plant = manager.persisted_plant().clone();
    if !plant.device_types.contains_key(&id) {
        return Err(ConfigError::not_found(format!(
            "unknown device type {id:?}"
        )));
    }
    let references = type_references(&plant, &id);
    if !references.is_empty() {
        let mut error =
            ConfigError::conflict("reference_conflict", "device type is still referenced");
        error
            .extra
            .insert("references".into(), Value::Array(references));
        return Err(error);
    }
    plant.device_types.remove(&id);
    reject_dangling_groups(&plant)?;
    let outcome = save(&mut manager, plant, Vec::new(), Vec::new())?;
    Ok(Json(applied(outcome, json!({ "deleted": true }))).into_response())
}

async fn variables(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Response, ConfigError> {
    let manager = lock_manager(&state);
    let cfg = manager
        .persisted_plant()
        .device_types
        .get(&id)
        .ok_or_else(|| ConfigError::not_found(format!("unknown device type {id:?}")))?;
    let etag = manager.current_etag();
    Ok(with_etag(
        &etag,
        json!({ "model_version": manager.model_version(), "etag": etag, "variables": cfg.variables }),
    ))
}

async fn variable_create(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Response, ConfigError> {
    let mut manager = lock_manager(&state);
    require_if_match(&headers, &manager)?;
    let variable: VariableCfg = parse(body)?;
    let mut plant = manager.persisted_plant().clone();
    let cfg = plant
        .device_types
        .get_mut(&id)
        .ok_or_else(|| ConfigError::not_found(format!("unknown device type {id:?}")))?;
    if cfg
        .variables
        .iter()
        .any(|existing| existing.id == variable.id)
    {
        return Err(ConfigError::conflict(
            "duplicate_id",
            format!("variable {:?} already exists", variable.id),
        ));
    }
    cfg.variables.push(variable.clone());
    let outcome = save(&mut manager, plant, Vec::new(), Vec::new())?;
    Ok((
        StatusCode::CREATED,
        Json(applied(outcome, json!({ "variable": variable }))),
    )
        .into_response())
}

async fn variable_put(
    State(state): State<Arc<AppState>>,
    Path((id, variable_id)): Path<(String, String)>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Response, ConfigError> {
    let mut manager = lock_manager(&state);
    require_if_match(&headers, &manager)?;
    let variable: VariableCfg = parse(body)?;
    if variable.id != variable_id {
        return Err(ConfigError::validation("/id", "id must match the path"));
    }
    let mut plant = manager.persisted_plant().clone();
    let cfg = plant
        .device_types
        .get_mut(&id)
        .ok_or_else(|| ConfigError::not_found(format!("unknown device type {id:?}")))?;
    let slot = cfg
        .variables
        .iter_mut()
        .find(|existing| existing.id == variable_id)
        .ok_or_else(|| ConfigError::not_found(format!("unknown variable {variable_id:?}")))?;
    *slot = variable.clone();
    reject_dangling_groups(&plant)?;
    let outcome = save(&mut manager, plant, Vec::new(), Vec::new())?;
    Ok(Json(applied(outcome, json!({ "variable": variable }))).into_response())
}

async fn variable_delete(
    State(state): State<Arc<AppState>>,
    Path((id, variable_id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, ConfigError> {
    let mut manager = lock_manager(&state);
    require_if_match(&headers, &manager)?;
    let mut plant = manager.persisted_plant().clone();
    let references = variable_references(&plant, &id, &variable_id);
    let cfg = plant
        .device_types
        .get_mut(&id)
        .ok_or_else(|| ConfigError::not_found(format!("unknown device type {id:?}")))?;
    let index = cfg
        .variables
        .iter()
        .position(|variable| variable.id == variable_id)
        .ok_or_else(|| ConfigError::not_found(format!("unknown variable {variable_id:?}")))?;
    if !references.is_empty() {
        let mut error = ConfigError::conflict("reference_conflict", "variable is still referenced");
        error
            .extra
            .insert("references".into(), Value::Array(references));
        return Err(error);
    }
    cfg.variables.remove(index);
    reject_dangling_groups(&plant)?;
    let outcome = save(&mut manager, plant, Vec::new(), Vec::new())?;
    Ok(Json(applied(outcome, json!({ "deleted": true }))).into_response())
}

async fn devices(State(state): State<Arc<AppState>>) -> Response {
    let manager = lock_manager(&state);
    let plant = manager.persisted_plant();
    let list: Vec<Value> = plant
        .devices
        .iter()
        .map(|device| device_summary(plant, device))
        .collect();
    let etag = manager.current_etag();
    with_etag(
        &etag,
        json!({ "model_version": manager.model_version(), "etag": etag, "devices": list }),
    )
}

async fn device_get(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Response, ConfigError> {
    let manager = lock_manager(&state);
    let plant = manager.persisted_plant();
    let device = plant
        .devices
        .iter()
        .find(|device| device.id == id)
        .ok_or_else(|| ConfigError::not_found(format!("unknown device {id:?}")))?;
    let model = Model::from_file(plant.clone(), &manager.model().source_path)
        .map_err(|error| ConfigError::from_anyhow(error.into(), &manager))?;
    let effective = model
        .devices
        .get(&id)
        .map(|device| {
            device
                .variables
                .iter()
                .map(|variable| {
                    let origin = if device.cfg.overrides.contains_key(&variable.id) {
                        "override"
                    } else {
                        "type"
                    };
                    variable_json(variable, origin)
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let etag = manager.current_etag();
    Ok(with_etag(
        &etag,
        json!({
            "model_version": manager.model_version(),
            "etag": etag,
            "device": device_config_view(plant, device),
            "effective_variables": effective,
            "selected_by_drivers": selected_by_drivers(plant, &id),
            "mapped_by_drivers": mapped_by_drivers(plant, &id),
        }),
    ))
}

async fn device_create(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Response, ConfigError> {
    let mut manager = lock_manager(&state);
    require_if_match(&headers, &manager)?;
    let mut object = body
        .as_object()
        .cloned()
        .ok_or_else(|| ConfigError::validation("", "device body must be an object"))?;
    let copy_script = object
        .remove("copy_script")
        .and_then(|value| value.as_bool())
        .unwrap_or(false);
    let overwrite_script = object
        .remove("overwrite_script")
        .and_then(|value| value.as_bool())
        .unwrap_or(false);
    if overwrite_script && !copy_script {
        return Err(ConfigError::validation(
            "/overwrite_script",
            "only valid with copy_script",
        ));
    }
    let mut device: DeviceCfg = parse(Value::Object(object))?;
    let mut plant = manager.persisted_plant().clone();
    if plant
        .devices
        .iter()
        .any(|existing| existing.id == device.id)
    {
        return Err(ConfigError::conflict(
            "duplicate_id",
            format!("device {:?} already exists", device.id),
        ));
    }
    if !plant.device_types.contains_key(&device.device_type) {
        return Err(ConfigError::validation(
            "/type",
            format!("unknown device type {:?}", device.device_type),
        ));
    }
    let allocated = allocate_bindings(&plant, &device.device_type)?;
    merge_allocated_bindings(&mut device, &allocated);
    let mut pending = Vec::new();
    let mut warnings = Vec::new();
    if copy_script {
        let target = format!("{}.lua", device.id);
        if let Some(script) = &device.script {
            if script != &target {
                return Err(ConfigError::validation(
                    "/script",
                    format!("must be {target:?} when copy_script is set"),
                ));
            }
        }
        let (script, script_warnings) =
            script_transaction(&manager, &device.device_type, &device.id, overwrite_script)?;
        pending.extend(script);
        warnings.extend(script_warnings);
        device.script = Some(target);
    }
    plant.devices.push(device.clone());
    let outcome = save(&mut manager, plant, pending, warnings)?;
    Ok((
        StatusCode::CREATED,
        Json(applied(
            outcome,
            json!({ "device": device_config_view(manager.persisted_plant(), &device), "allocated_bindings": allocated }),
        )),
    )
        .into_response())
}

async fn device_put(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Response, ConfigError> {
    let mut manager = lock_manager(&state);
    require_if_match(&headers, &manager)?;
    let device: DeviceCfg = parse(body)?;
    if device.id != id {
        return Err(ConfigError::validation("/id", "id must match the path"));
    }
    let mut plant = manager.persisted_plant().clone();
    let slot = plant
        .devices
        .iter_mut()
        .find(|existing| existing.id == id)
        .ok_or_else(|| ConfigError::not_found(format!("unknown device {id:?}")))?;
    if slot.device_type != device.device_type {
        return Err(ConfigError::validation("/type", "type is immutable"));
    }
    *slot = device.clone();
    let outcome = save(&mut manager, plant, Vec::new(), Vec::new())?;
    Ok(Json(applied(
        outcome,
        json!({ "device": device_config_view(manager.persisted_plant(), &device) }),
    ))
    .into_response())
}

async fn device_delete(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ConfigError> {
    let mut manager = lock_manager(&state);
    require_if_match(&headers, &manager)?;
    let mut plant = manager.persisted_plant().clone();
    let index = plant
        .devices
        .iter()
        .position(|device| device.id == id)
        .ok_or_else(|| ConfigError::not_found(format!("unknown device {id:?}")))?;
    let references = device_references(&plant, &id);
    if !references.is_empty() {
        let mut error = ConfigError::conflict("reference_conflict", "device is still referenced");
        error
            .extra
            .insert("references".into(), Value::Array(references));
        return Err(error);
    }
    let device = plant.devices[index].clone();
    let wildcard_drivers: Vec<String> = plant
        .drivers
        .iter()
        .filter(|(_, driver)| {
            let explicit = driver
                .devices
                .as_ref()
                .is_some_and(|devices| devices.iter().any(|id| id == &device.id));
            if explicit {
                return false;
            }
            let selected = driver
                .devices
                .as_ref()
                .is_none_or(|devices| devices.is_empty() || devices.iter().any(|id| id == "*"));
            let filter = driver.filter.as_ref().is_some_and(|filter| {
                filter
                    .types
                    .as_ref()
                    .is_none_or(|types| types.contains(&device.device_type))
                    && filter.groups.as_ref().is_none_or(|groups| {
                        groups.is_empty()
                            || plant.device_types.get(&device.device_type).is_some_and(
                                |device_type| {
                                    device_type.variables.iter().any(|variable| {
                                        variable
                                            .group
                                            .as_ref()
                                            .is_some_and(|group| groups.contains(group))
                                    })
                                },
                            )
                    })
            });
            selected || filter
        })
        .map(|(id, _)| id.clone())
        .collect();
    let warnings = if wildcard_drivers.is_empty() {
        Vec::new()
    } else {
        vec![json!({
            "code": "device_unselected",
            "message": "device was selected only by wildcard/filter drivers",
            "driver_ids": wildcard_drivers,
        })]
    };
    plant.devices.remove(index);
    reject_dangling_groups(&plant)?;
    let outcome = save(&mut manager, plant, Vec::new(), warnings)?;
    Ok(Json(applied(outcome, json!({ "deleted": true }))).into_response())
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct EnabledBody {
    enabled: bool,
}

async fn device_enabled(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Response, ConfigError> {
    let mut manager = lock_manager(&state);
    require_if_match(&headers, &manager)?;
    let body: EnabledBody = parse(body)?;
    let mut plant = manager.persisted_plant().clone();
    let device = plant
        .devices
        .iter_mut()
        .find(|device| device.id == id)
        .ok_or_else(|| ConfigError::not_found(format!("unknown device {id:?}")))?;
    device.enabled = body.enabled;
    let outcome = save(&mut manager, plant, Vec::new(), Vec::new())?;
    let device = manager
        .persisted_plant()
        .devices
        .iter()
        .find(|device| device.id == id)
        .expect("saved device exists");
    Ok(Json(applied(
        outcome,
        json!({ "device": device_config_view(manager.persisted_plant(), device) }),
    ))
    .into_response())
}

async fn drivers(State(state): State<Arc<AppState>>) -> Response {
    let manager = lock_manager(&state);
    let plant = manager.persisted_plant();
    let mut redacted = Vec::new();
    let list: Vec<Value> = plant
        .drivers
        .iter()
        .map(|(id, driver)| {
            let mut driver = driver.clone();
            redacted.extend(redact_driver_options(
                driver.protocol,
                &mut driver.options,
                &format!("/drivers/{id}/options"),
            ));
            driver_view(id, &driver)
        })
        .collect();
    let etag = manager.current_etag();
    with_etag(
        &etag,
        json!({
            "model_version": manager.model_version(),
            "etag": etag,
            "drivers": list,
            "redacted_fields": redacted,
        }),
    )
}

async fn driver_get(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Response, ConfigError> {
    let manager = lock_manager(&state);
    let plant = manager.persisted_plant();
    let driver = plant
        .drivers
        .get(&id)
        .ok_or_else(|| ConfigError::not_found(format!("unknown driver {id:?}")))?;
    let mut driver = driver.clone();
    let redacted = redact_driver_options(driver.protocol, &mut driver.options, "/driver/options");
    let resolved = resolved(&manager, &id)?;
    let etag = manager.current_etag();
    Ok(with_etag(
        &etag,
        json!({
            "model_version": manager.model_version(),
            "etag": etag,
            "driver": driver_view(&id, &driver),
            "resolved": resolved,
            "redacted_fields": redacted,
        }),
    ))
}

async fn driver_create(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Response, ConfigError> {
    let mut manager = lock_manager(&state);
    require_if_match(&headers, &manager)?;
    let (id, driver) = split_id::<DriverCfg>(body, true)?;
    let id = id.ok_or_else(|| ConfigError::validation("/id", "id is required"))?;
    let mut plant = manager.persisted_plant().clone();
    if plant.drivers.contains_key(&id) {
        return Err(ConfigError::conflict(
            "duplicate_id",
            format!("driver {id:?} already exists"),
        ));
    }
    plant.drivers.insert(id.clone(), driver.clone());
    let outcome = save(&mut manager, plant, Vec::new(), Vec::new())?;
    let mut view = driver.clone();
    let redacted = redact_driver_options(driver.protocol, &mut view.options, "/driver/options");
    let resolved = resolved(&manager, &id)?;
    Ok((
        StatusCode::CREATED,
        Json(applied(
            outcome,
            json!({
                "driver": driver_view(&id, &view),
                "resolved": resolved,
                "redacted_fields": redacted,
            }),
        )),
    )
        .into_response())
}

async fn driver_put(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Response, ConfigError> {
    let mut manager = lock_manager(&state);
    require_if_match(&headers, &manager)?;
    let (body_id, driver) = split_id::<DriverCfg>(body, false)?;
    if body_id.as_ref().is_some_and(|body_id| body_id != &id) {
        return Err(ConfigError::validation("/id", "id must match the path"));
    }
    let mut plant = manager.persisted_plant().clone();
    if !plant.drivers.contains_key(&id) {
        return Err(ConfigError::not_found(format!("unknown driver {id:?}")));
    }
    plant.drivers.insert(id.clone(), driver.clone());
    let outcome = save(&mut manager, plant, Vec::new(), Vec::new())?;
    let mut view = driver.clone();
    let redacted = redact_driver_options(driver.protocol, &mut view.options, "/driver/options");
    let resolved = resolved(&manager, &id)?;
    Ok(Json(applied(
        outcome,
        json!({
            "driver": driver_view(&id, &view),
            "resolved": resolved,
            "redacted_fields": redacted,
        }),
    ))
    .into_response())
}

async fn driver_delete(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ConfigError> {
    let mut manager = lock_manager(&state);
    require_if_match(&headers, &manager)?;
    let mut plant = manager.persisted_plant().clone();
    if plant.drivers.remove(&id).is_none() {
        return Err(ConfigError::not_found(format!("unknown driver {id:?}")));
    }
    let outcome = save(&mut manager, plant, Vec::new(), Vec::new())?;
    Ok(Json(applied(outcome, json!({ "deleted": true }))).into_response())
}

async fn driver_enabled(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Response, ConfigError> {
    let mut manager = lock_manager(&state);
    require_if_match(&headers, &manager)?;
    let body: EnabledBody = parse(body)?;
    if !manager.persisted_plant().drivers.contains_key(&id) {
        return Err(ConfigError::not_found(format!("unknown driver {id:?}")));
    }
    if body.enabled
        && manager
            .persisted_plant()
            .drivers
            .get(&id)
            .is_some_and(|driver| driver.bind.is_none())
    {
        return Err(ConfigError::validation(
            "/bind",
            "enabling a driver requires bind",
        ));
    }
    // A toggle is one face's lifecycle, not a plant edit: `save()` would stop
    // and rebind every enabled face (D91/D95), which is how switching OPC UA
    // off used to fail on the IEC104 port and leave the whole plant `failed`.
    let outcome = manager
        .set_driver_enabled(&id, body.enabled)
        .map_err(|error| ConfigError::from_anyhow(error, &manager))?;
    let mut view = manager
        .persisted_plant()
        .drivers
        .get(&id)
        .cloned()
        .expect("saved driver exists");
    let redacted = redact_driver_options(view.protocol, &mut view.options, "/driver/options");
    Ok(Json(applied(
        outcome,
        json!({ "driver": driver_view(&id, &view), "redacted_fields": redacted }),
    ))
    .into_response())
}

fn split_id<T: DeserializeOwned>(
    body: Value,
    required: bool,
) -> Result<(Option<String>, T), ConfigError> {
    let mut object = body
        .as_object()
        .cloned()
        .ok_or_else(|| ConfigError::validation("", "body must be an object"))?;
    let id = object
        .remove("id")
        .and_then(|value| value.as_str().map(str::to_string));
    if required && id.is_none() {
        return Err(ConfigError::validation("/id", "id is required"));
    }
    let value = parse(Value::Object(object))?;
    if !required && id.is_none() {
        return Ok((None, value));
    }
    Ok((id, value))
}

fn device_summary(plant: &PlantFile, device: &DeviceCfg) -> Value {
    let tick_ms = device.tick_ms.unwrap_or(plant.simulation.tick_ms);
    let variable_count = plant
        .device_types
        .get(&device.device_type)
        .map(|device_type| device_type.variables.len())
        .unwrap_or(0);
    json!({
        "id": device.id,
        "type": device.device_type,
        "name": device.name,
        "description": device.description,
        "enabled": device.enabled,
        "script": device.script,
        "tick_ms": tick_ms,
        "variable_count": variable_count,
        "selected_by_drivers": driver_ids(selected_by_drivers(plant, &device.id)),
        "mapped_by_drivers": driver_ids(mapped_by_drivers(plant, &device.id)),
    })
}

fn device_config_view(plant: &PlantFile, device: &DeviceCfg) -> Value {
    let mut value = serde_json::to_value(device).unwrap_or_else(|_| json!({}));
    value["variable_count"] = json!(plant
        .device_types
        .get(&device.device_type)
        .map(|device_type| device_type.variables.len())
        .unwrap_or(0));
    value
}

fn driver_ids(drivers: Vec<Value>) -> Vec<String> {
    drivers
        .iter()
        .filter_map(|driver| driver["id"].as_str().map(str::to_string))
        .collect()
}

fn selected_by_drivers(plant: &PlantFile, device_id: &str) -> Vec<Value> {
    let Some(device) = plant.devices.iter().find(|device| device.id == device_id) else {
        return Vec::new();
    };
    plant
        .drivers
        .iter()
        .filter(|(_, driver)| {
            let selected = driver
                .devices
                .as_ref()
                .is_none_or(|devices| devices.iter().any(|id| id == device_id || id == "*"));
            let filtered = driver.filter.as_ref().is_none_or(|filter| {
                filter
                    .types
                    .as_ref()
                    .is_none_or(|types| types.contains(&device.device_type))
                    && filter.groups.as_ref().is_none_or(|groups| {
                        groups.is_empty()
                            || plant.device_types.get(&device.device_type).is_some_and(
                                |device_type| {
                                    device_type.variables.iter().any(|variable| {
                                        variable
                                            .group
                                            .as_ref()
                                            .is_some_and(|group| groups.contains(group))
                                    })
                                },
                            )
                    })
            });
            selected && filtered
        })
        .map(|(id, driver)| {
            json!({
                "id": id,
                "enabled": driver.enabled,
                "protocol": driver.protocol,
                "transport": driver_transport(driver),
            })
        })
        .collect()
}

fn mapped_by_drivers(plant: &PlantFile, device_id: &str) -> Vec<Value> {
    plant
        .drivers
        .iter()
        .filter_map(|(driver_id, driver)| {
            let pointers: Vec<String> = crate::config_service::mapping_points(
                &driver.options,
                &format!("/drivers/{driver_id}/options"),
            )
            .into_iter()
            .filter(|(_, point)| {
                point
                    .split_once('.')
                    .is_some_and(|(device, _)| device == device_id)
            })
            .map(|(pointer, _)| pointer)
            .collect();
            (!pointers.is_empty()).then(|| {
                json!({
                    "id": driver_id,
                    "enabled": driver.enabled,
                    "protocol": driver.protocol,
                    "pointers": pointers,
                })
            })
        })
        .collect()
}

fn driver_transport(driver: &DriverCfg) -> Option<&'static str> {
    sim_core::transport::parse_transport(&driver.options, "/driver/options", driver.protocol)
        .ok()
        .map(|(transport, _)| transport.as_str())
}

fn driver_view(id: &str, driver: &DriverCfg) -> Value {
    json!({
        "id": id,
        "protocol": driver.protocol,
        "enabled": driver.enabled,
        "bind": driver.bind,
        "devices": driver.devices,
        "filter": driver.filter,
        "options": driver.options,
        "description": driver.description,
    })
}

fn variable_json(variable: &sim_core::model::VariableDef, origin: &str) -> Value {
    json!({
        "id": variable.id,
        "type": variable.data_type.as_str(),
        "kind": format!("{:?}", variable.kind).to_lowercase(),
        "access": match variable.access { Access::R => "R", Access::Rw => "RW" },
        "owner": format!("{:?}", variable.owner).to_lowercase(),
        "group": variable.group,
        "unit": variable.unit,
        "range": variable.range,
        "precision": variable.precision,
        "interval_ms": variable.interval_ms,
        "enum": variable.enum_values,
        "default": variable.default,
        "source": variable.source,
        "script_override": variable.script_override,
        "script_writable": variable.script_writable,
        "depends_on": variable.depends_on,
        "bindings": variable.bindings,
        "description": variable.description,
        "origin": origin,
    })
}

const INDEX_HTML: &str = include_str!("../web/index.html");
const APP_JS: &str = include_str!("../web/app.js");
const GENERATION_JS: &str = include_str!("../web/generation.js");
const APP_CSS: &str = include_str!("../web/app.css");
