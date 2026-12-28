mod proxy;
mod store;

use std::path::{Component, Path as FsPath, PathBuf};
use std::sync::{Arc, RwLock};

use anyhow::Context;
use axum::body::Body;
use axum::extract::{ConnectInfo, Path as AxumPath, Request, State};
use axum::http::header::{self, HeaderValue};
use axum::http::{Method, StatusCode};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{any, get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};

use std::net::SocketAddr;

use store::{DemoStore, StoreError};

#[derive(Debug)]
struct Args {
    bind: String,
    hmi_dir: PathBuf,
    seed_dir: PathBuf,
    simulator_addr: String,
}

struct AppState {
    hmi_dir: PathBuf,
    simulator_addr: String,
    store: RwLock<DemoStore>,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args = parse_args()?;
    let store = DemoStore::load(&args.seed_dir)
        .with_context(|| format!("load demo seed from {}", args.seed_dir.display()))?;
    if !args.hmi_dir.is_dir() {
        anyhow::bail!(
            "HMI directory not found: {} (pass --hmi-dir)",
            args.hmi_dir.display()
        );
    }
    let state = Arc::new(AppState {
        hmi_dir: args.hmi_dir.clone(),
        simulator_addr: args.simulator_addr.clone(),
        store: RwLock::new(store),
    });
    let app = Router::new()
        .route("/", get(landing))
        .route("/hmi", get(hmi_redirect))
        .route("/hmi/", get(static_index))
        .route("/hmi/{*path}", get(static_file))
        .route("/simulator", get(simulator_redirect))
        .route("/simulator/", get(simulator_console_index))
        .route("/simulator/{*path}", any(simulator_console_path))
        .route("/assets/{*path}", any(simulator_asset))
        .route("/api/gw/login", post(login))
        .route("/api/gw/logout", post(logout))
        .route("/api/v1/user/login", post(login))
        .route("/api/v1/user/logout", post(logout))
        .route("/api/v1/{*path}", any(simulator_api))
        .route("/api/rsiot/api/v1/user/session", post(session))
        .route("/api/agent/{*path}", any(agent_disabled))
        .route("/api/rsiot/api/v1/{*path}", any(api_v1))
        .with_state(state);

    let listener = tokio::net::TcpListener::bind(&args.bind)
        .await
        .with_context(|| format!("bind demo-host {}", args.bind))?;
    let local = listener.local_addr()?;
    println!(
        "[demo-host] listening on http://{local}/ (HMI: /hmi/ · simulator console: /simulator/)"
    );
    println!(
        "[demo-host] hmi={} seed={} simulator=http://{}",
        args.hmi_dir.display(),
        args.seed_dir.display(),
        args.simulator_addr
    );
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(async {
        let _ = tokio::signal::ctrl_c().await;
    })
    .await
    .context("serve demo-host")?;
    Ok(())
}

fn parse_args() -> anyhow::Result<Args> {
    let mut bind = "127.0.0.1:18080".to_string();
    let mut hmi_dir = PathBuf::from("web/hmi");
    let mut seed_dir = PathBuf::from("seed");
    let mut simulator = "http://127.0.0.1:28080".to_string();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--bind" => {
                bind = args.next().context("--bind requires a value")?;
            }
            "--hmi-dir" => {
                hmi_dir = PathBuf::from(args.next().context("--hmi-dir requires a value")?);
            }
            "--seed-dir" => {
                seed_dir = PathBuf::from(args.next().context("--seed-dir requires a value")?);
            }
            "--sim" => {
                simulator = args.next().context("--sim requires a value")?;
            }
            "--help" | "-h" => {
                println!(
                    "usage: demo-host [--bind 127.0.0.1:18080] [--hmi-dir web/hmi] [--seed-dir seed] [--sim http://127.0.0.1:28080]\n  HMI: /hmi/ · simulator console: /simulator/"
                );
                std::process::exit(0);
            }
            other => anyhow::bail!("unknown argument {other:?}; try --help"),
        }
    }
    Ok(Args {
        bind,
        hmi_dir,
        seed_dir,
        simulator_addr: normalize_simulator_addr(&simulator)?,
    })
}

fn normalize_simulator_addr(input: &str) -> anyhow::Result<String> {
    let without_scheme = input.strip_prefix("http://").unwrap_or(input);
    let authority = without_scheme
        .split('/')
        .next()
        .unwrap_or(without_scheme)
        .trim();
    if authority.is_empty() {
        anyhow::bail!("simulator address is empty");
    }
    if authority.contains(':') {
        Ok(authority.to_string())
    } else {
        Ok(format!("{authority}:80"))
    }
}

const LANDING_HTML: &str = r#"<!doctype html>
<html lang="zh-CN">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <title>simulator-v2 + HMI 演示</title>
  <style>
    :root { color-scheme: light; font-family: "Segoe UI", "Microsoft YaHei UI", sans-serif; }
    body { margin: 0; min-height: 100vh; display: grid; place-items: center; background: #f3f5f8; color: #17212b; }
    main { width: min(720px, calc(100% - 32px)); }
    h1 { margin: 0 0 8px; font-size: 24px; }
    p { margin: 0 0 24px; color: #5a6672; }
    .cards { display: grid; grid-template-columns: repeat(auto-fit, minmax(240px, 1fr)); gap: 16px; }
    a.card { display: block; padding: 20px; border: 1px solid #d7dee7; border-radius: 12px; background: #fff; color: inherit; text-decoration: none; }
    a.card:hover { border-color: #1677ff; box-shadow: 0 6px 20px rgba(22, 119, 255, .12); }
    strong { display: block; margin-bottom: 6px; font-size: 17px; }
    span { color: #5a6672; font-size: 13px; }
    code { color: #1677ff; }
  </style>
</head>
<body>
  <main>
    <h1>simulator-v2 + HMI 演示</h1>
    <p>两个入口共用同一个 <code>demo-host</code>，后台服务仍由 simulator-v2 与 demo-host 分别提供。</p>
    <div class="cards">
      <a class="card" href="/hmi/">
        <strong>HMI 演示</strong>
        <span>hmi-studio-v2 画面与因果模型（<code>/hmi/</code>）</span>
      </a>
      <a class="card" href="/simulator/">
        <strong>Simulator 控制台</strong>
        <span>simulator-v2 设备、驱动与实时数据控制台（<code>/simulator/</code>）</span>
      </a>
    </div>
  </main>
</body>
</html>
"#;

async fn landing() -> Html<&'static str> {
    Html(LANDING_HTML)
}

async fn hmi_redirect() -> Redirect {
    Redirect::temporary("/hmi/")
}

async fn simulator_redirect() -> Redirect {
    Redirect::temporary("/simulator/")
}

async fn static_index(State(state): State<Arc<AppState>>) -> Response {
    serve_static(&state, "index.html").await
}

async fn static_file(
    State(state): State<Arc<AppState>>,
    AxumPath(path): AxumPath<String>,
) -> Response {
    let relative = path.trim_start_matches('/');
    let requested = if relative.is_empty() {
        "index.html"
    } else {
        relative
    };
    serve_static(&state, requested).await
}

async fn serve_static(state: &AppState, requested: &str) -> Response {
    if !safe_relative_path(requested) {
        return not_found();
    }

    let mut file = state.hmi_dir.join(requested);
    if file.is_dir() {
        file = file.join("index.html");
    }
    if !file.is_file() {
        if FsPath::new(requested).extension().is_none() {
            file = state.hmi_dir.join("index.html");
        } else {
            return not_found();
        }
    }

    let is_index = file.file_name().and_then(|name| name.to_str()) == Some("index.html");
    match tokio::fs::read(&file).await {
        Ok(mut bytes) => {
            if is_index {
                bytes = inject_demo_nav_meta(bytes);
            }
            let mime = mime_for(&file);
            let cache = if requested.starts_with("assets/") || requested.starts_with("models/") {
                "public, max-age=31536000, immutable"
            } else {
                "no-cache"
            };
            Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, mime)
                .header(header::CACHE_CONTROL, cache)
                .body(Body::from(bytes))
                .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
        }
        Err(_) => not_found(),
    }
}

fn inject_demo_nav_meta(bytes: Vec<u8>) -> Vec<u8> {
    match String::from_utf8(bytes) {
        Ok(mut html) => {
            if !html.contains("name=\"simulator-console-url\"") {
                if let Some(index) = html.find("</head>") {
                    html.insert_str(
                        index,
                        "    <meta name=\"simulator-console-url\" content=\"/simulator/\">\n  ",
                    );
                }
            }
            html.into_bytes()
        }
        Err(error) => error.into_bytes(),
    }
}

fn safe_relative_path(path: &str) -> bool {
    if path.contains('\\') {
        return false;
    }
    !FsPath::new(path).components().any(|component| {
        matches!(
            component,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        )
    })
}

fn mime_for(path: &FsPath) -> &'static str {
    match path
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "html" | "htm" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "wasm" => "application/wasm",
        "glb" => "model/gltf-binary",
        "gltf" => "model/gltf+json",
        "bin" => "application/octet-stream",
        _ => "application/octet-stream",
    }
}

#[derive(Deserialize)]
struct LoginRequest {
    user_id: Option<String>,
    pass: Option<String>,
}

async fn login(Json(body): Json<LoginRequest>) -> Response {
    let user_id = body.user_id.unwrap_or_default();
    let pass = body.pass.unwrap_or_default();
    if user_id.trim().is_empty() || pass.is_empty() {
        return (
            StatusCode::UNAUTHORIZED,
            [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
            "invalid user or password",
        )
            .into_response();
    }
    let mut response = Json(json!({
        "status": "ok",
        "token": "demo-token",
        "user": { "user_id": user_id, "name": "演示用户", "role": "admin" },
    }))
    .into_response();
    response.headers_mut().insert(
        header::SET_COOKIE,
        HeaderValue::from_static("webhmi_session=demo-token; HttpOnly; Path=/; SameSite=Lax"),
    );
    response
}

async fn logout() -> Response {
    let mut response = Json(json!({ "status": "ok" })).into_response();
    response.headers_mut().insert(
        header::SET_COOKIE,
        HeaderValue::from_static("webhmi_session=; HttpOnly; Path=/; Max-Age=0"),
    );
    response
}

async fn session() -> Response {
    let mut response = Json(json!({ "status": "ok" })).into_response();
    response.headers_mut().insert(
        header::SET_COOKIE,
        HeaderValue::from_static("webhmi_session=demo-token; HttpOnly; Path=/; SameSite=Lax"),
    );
    response
}

async fn agent_disabled() -> Response {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        Json(json!({ "status": "error", "error": "AI assistant is disabled in demo package" })),
    )
        .into_response()
}

async fn simulator_console_index(State(state): State<Arc<AppState>>, request: Request) -> Response {
    proxy_to_simulator(&state, request, "/".to_string()).await
}

async fn simulator_console_path(
    State(state): State<Arc<AppState>>,
    AxumPath(path): AxumPath<String>,
    request: Request,
) -> Response {
    let target = format!("/{}", path.trim_start_matches('/'));
    proxy_to_simulator(&state, request, target).await
}

async fn simulator_asset(
    State(state): State<Arc<AppState>>,
    AxumPath(path): AxumPath<String>,
    request: Request,
) -> Response {
    let target = format!("/assets/{}", path.trim_start_matches('/'));
    proxy_to_simulator(&state, request, target).await
}

/// demo-host forwards its own API surface to the simulator over loopback, so a
/// remote client of demo-host would otherwise look loopback to the simulator's
/// own `require_loopback` guard. demo-host is documented as a loopback-only
/// unified host (D119); enforce that here for the observability/trace faces,
/// whose payloads (log lines, packet hex) must not cross the loopback boundary.
#[must_use]
fn peer_is_loopback(peer: SocketAddr) -> bool {
    peer.ip().is_loopback()
}

fn forwarded_path_is_sensitive(path: &str) -> bool {
    let path = path.trim_start_matches('/');
    path == "logs"
        || path.starts_with("logs/")
        || path.starts_with("observability/")
        || path == "trace"
        // `drivers/{id}/trace` arms/clears a raw packet trace.
        || path.ends_with("/trace")
}

fn observability_forbidden() -> Response {
    (
        StatusCode::FORBIDDEN,
        Json(json!({
            "status": "error",
            "code": "observability_loopback_only",
            "error": "observability and trace endpoints accept loopback peers only",
        })),
    )
        .into_response()
}

async fn simulator_api(
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    AxumPath(path): AxumPath<String>,
    request: Request,
) -> Response {
    let path = path.trim_start_matches('/');
    if path.starts_with("user/") {
        return not_found();
    }
    if !peer_is_loopback(peer) && forwarded_path_is_sensitive(path) {
        return observability_forbidden();
    }
    proxy_to_simulator(&state, request, format!("/api/v1/{path}")).await
}

async fn proxy_to_simulator(state: &AppState, request: Request, target: String) -> Response {
    let target = with_query(target, request.uri().query());
    let (parts, body) = request.into_parts();
    match proxy::forward(
        &state.simulator_addr,
        parts.method,
        target,
        parts.headers,
        body,
    )
    .await
    {
        Ok(response) => response,
        Err(error) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "status": "error", "error": error })),
        )
            .into_response(),
    }
}

fn with_query(target: String, query: Option<&str>) -> String {
    match query {
        Some(query) if !query.is_empty() => format!("{target}?{query}"),
        _ => target,
    }
}

async fn api_v1(
    State(state): State<Arc<AppState>>,
    AxumPath(path): AxumPath<String>,
    request: Request,
) -> Response {
    let method = request.method().clone();
    let query = request.uri().query().map(str::to_string);
    let segments = path
        .split('/')
        .filter(|segment| !segment.is_empty())
        .collect::<Vec<_>>();
    let Some(first) = segments.first().copied() else {
        return not_found();
    };

    if matches!(
        first,
        "devices" | "devreg" | "rtdatas" | "command" | "alarms" | "events"
    ) {
        return proxy_to_simulator(&state, request, format!("/api/v1/hmi/{path}")).await;
    }

    if path == "history/batch" {
        return history_batch(request).await;
    }

    if first == "screens" || first == "scenes" || first == "symbols" {
        return handle_resource(
            &state,
            first,
            &segments,
            &method,
            query.as_deref(),
            request.into_body(),
        )
        .await;
    }

    not_found()
}

async fn history_batch(request: Request) -> Response {
    let body = match axum::body::to_bytes(request.into_body(), 2 * 1024 * 1024).await {
        Ok(body) => body,
        Err(_) => return bad_json("invalid history body"),
    };
    let value: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let queries = value
        .get("queries")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let results = queries
        .into_iter()
        .map(|query| {
            json!({
                "dev_id": query.get("dev_id").cloned().unwrap_or(Value::Null),
                "tag": query.get("tag").cloned().unwrap_or(Value::Null),
                "points": [],
                "count": 0,
            })
        })
        .collect::<Vec<_>>();
    Json(json!({ "results": results })).into_response()
}

async fn handle_resource(
    state: &AppState,
    family_name: &str,
    segments: &[&str],
    method: &Method,
    query: Option<&str>,
    body: Body,
) -> Response {
    let if_version = query
        .and_then(|query| query_param(query, "if_version"))
        .map(|value| value.parse::<u64>());
    let if_version = match if_version {
        Some(Ok(value)) => Some(value),
        Some(Err(_)) => return bad_json("if_version must be a positive integer"),
        None => None,
    };

    match segments {
        [_] => match *method {
            Method::GET => {
                let store = state
                    .store
                    .read()
                    .unwrap_or_else(|error| error.into_inner());
                let Some(family) = store.family(family_name) else {
                    return not_found();
                };
                let mut body = serde_json::Map::new();
                body.insert(family_name.to_string(), json!(family.ids()));
                Json(Value::Object(body)).into_response()
            }
            _ => method_not_allowed(),
        },
        [_, id] => match *method {
            Method::GET => {
                let store = state
                    .store
                    .read()
                    .unwrap_or_else(|error| error.into_inner());
                let Some(resource) = store.family(family_name).and_then(|family| family.get(id))
                else {
                    return not_found();
                };
                Json(json!({
                    "id": id,
                    "doc": resource.doc,
                    "version": resource.version,
                }))
                .into_response()
            }
            Method::PUT => {
                let bytes = match axum::body::to_bytes(body, 4 * 1024 * 1024).await {
                    Ok(bytes) => bytes,
                    Err(_) => return bad_json("invalid resource body"),
                };
                let doc: Value = match serde_json::from_slice(&bytes) {
                    Ok(doc @ Value::Object(_)) => doc,
                    _ => return bad_json("resource doc must be a JSON object"),
                };
                let mut store = state
                    .store
                    .write()
                    .unwrap_or_else(|error| error.into_inner());
                let Some(family) = store.family_mut(family_name) else {
                    return not_found();
                };
                match family.put(id, doc, if_version) {
                    Ok(version) => {
                        Json(json!({ "status": "ok", "version": version })).into_response()
                    }
                    Err(error) => store_error(error),
                }
            }
            Method::DELETE => {
                let mut store = state
                    .store
                    .write()
                    .unwrap_or_else(|error| error.into_inner());
                let Some(family) = store.family_mut(family_name) else {
                    return not_found();
                };
                match family.delete(id) {
                    Ok(()) => Json(json!({ "status": "ok" })).into_response(),
                    Err(error) => store_error(error),
                }
            }
            _ => method_not_allowed(),
        },
        [_, id, "versions"] if *method == Method::GET => {
            let store = state
                .store
                .read()
                .unwrap_or_else(|error| error.into_inner());
            let Some(family) = store.family(family_name) else {
                return not_found();
            };
            match family.versions(id) {
                Ok(versions) => Json(json!({ "versions": versions })).into_response(),
                Err(error) => store_error(error),
            }
        }
        [_, id, "versions", seq] if *method == Method::GET => {
            let Ok(seq) = seq.parse::<u64>() else {
                return bad_json("version seq must be an integer");
            };
            let store = state
                .store
                .read()
                .unwrap_or_else(|error| error.into_inner());
            let Some(family) = store.family(family_name) else {
                return not_found();
            };
            match family.version_doc(id, seq) {
                Ok(doc) => Json(doc).into_response(),
                Err(error) => store_error(error),
            }
        }
        [_, id, "rollback"] if *method == Method::POST => {
            let bytes = match axum::body::to_bytes(body, 1024 * 1024).await {
                Ok(bytes) => bytes,
                Err(_) => return bad_json("invalid rollback body"),
            };
            let payload: Value = match serde_json::from_slice(&bytes) {
                Ok(value) => value,
                Err(_) => return bad_json("invalid rollback JSON"),
            };
            let Some(to_version) = payload.get("to_version").and_then(Value::as_u64) else {
                return bad_json("to_version is required");
            };
            let mut store = state
                .store
                .write()
                .unwrap_or_else(|error| error.into_inner());
            let Some(family) = store.family_mut(family_name) else {
                return not_found();
            };
            match family.rollback(id, to_version, if_version) {
                Ok(version) => Json(json!({ "status": "ok", "version": version })).into_response(),
                Err(error) => store_error(error),
            }
        }
        _ => not_found(),
    }
}

fn store_error(error: StoreError) -> Response {
    match error {
        StoreError::NotFound => not_found(),
        StoreError::Conflict { current, message } => (
            StatusCode::CONFLICT,
            Json(json!({ "current_version": current, "message": message })),
        )
            .into_response(),
    }
}

fn query_param(query: &str, key: &str) -> Option<String> {
    query.split('&').find_map(|pair| {
        let (name, value) = pair.split_once('=')?;
        (name == key).then(|| value.to_string())
    })
}

fn not_found() -> Response {
    (StatusCode::NOT_FOUND, "resource not found").into_response()
}

fn method_not_allowed() -> Response {
    (StatusCode::METHOD_NOT_ALLOWED, "method not allowed").into_response()
}

fn bad_json(message: &str) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({ "status": "error", "error": message })),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_predicate_matches_only_loopback_peers() {
        assert!(peer_is_loopback(SocketAddr::from(([127, 0, 0, 1], 5000))));
        assert!(!peer_is_loopback(SocketAddr::from(([0, 0, 0, 0], 5000))));
        assert!(!peer_is_loopback(SocketAddr::from(([10, 0, 0, 7], 5000))));
    }

    #[test]
    fn sensitive_proxy_paths_cover_logs_observability_and_trace() {
        for path in [
            "logs",
            "logs/recent",
            "/logs/recent",
            "observability/stream",
            "trace",
            "drivers/mb1/trace",
        ] {
            assert!(forwarded_path_is_sensitive(path), "{path} must be guarded");
        }
        for path in [
            "values",
            "model",
            "drivers",
            "drivers/mb1/status",
            "hmi/devices",
        ] {
            assert!(!forwarded_path_is_sensitive(path), "{path} must stay open");
        }
    }

    #[test]
    fn safe_paths_reject_traversal() {
        assert!(safe_relative_path("assets/app.js"));
        assert!(safe_relative_path("index.html"));
        assert!(!safe_relative_path("../secret"));
        assert!(!safe_relative_path("assets/../../secret"));
        assert!(!safe_relative_path("/etc/passwd"));
        assert!(!safe_relative_path("assets\\app.js"));
    }

    #[test]
    fn simulator_addr_normalizes_default_port() {
        assert_eq!(
            normalize_simulator_addr("http://127.0.0.1:28080/").unwrap(),
            "127.0.0.1:28080"
        );
        assert_eq!(
            normalize_simulator_addr("127.0.0.1").unwrap(),
            "127.0.0.1:80"
        );
    }

    #[test]
    fn proxy_target_preserves_query_string() {
        assert_eq!(with_query("/api/v1/model".into(), None), "/api/v1/model");
        assert_eq!(
            with_query("/api/v1/values/stream".into(), Some("interval=200")),
            "/api/v1/values/stream?interval=200"
        );
        assert_eq!(
            with_query("/api/v1/model".into(), Some("")),
            "/api/v1/model"
        );
    }
}
