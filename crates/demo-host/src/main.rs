mod proxy;
mod store;

use std::path::{Component, Path as FsPath, PathBuf};
use std::sync::{Arc, RwLock};

use anyhow::Context;
use axum::body::Body;
use axum::extract::{Path as AxumPath, Request, State};
use axum::http::header::{self, HeaderValue};
use axum::http::{Method, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{any, get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};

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
        .route("/", get(root_redirect))
        .route("/hmi", get(hmi_redirect))
        .route("/hmi/", get(static_index))
        .route("/hmi/{*path}", get(static_file))
        .route("/api/gw/login", post(login))
        .route("/api/gw/logout", post(logout))
        .route("/api/v1/user/login", post(login))
        .route("/api/v1/user/logout", post(logout))
        .route("/api/rsiot/api/v1/user/session", post(session))
        .route("/api/agent/{*path}", any(agent_disabled))
        .route("/api/rsiot/api/v1/{*path}", any(api_v1))
        .with_state(state);

    let listener = tokio::net::TcpListener::bind(&args.bind)
        .await
        .with_context(|| format!("bind demo-host {}", args.bind))?;
    let local = listener.local_addr()?;
    println!("[demo-host] listening on http://{local}/hmi/");
    println!(
        "[demo-host] hmi={} seed={} simulator=http://{}",
        args.hmi_dir.display(),
        args.seed_dir.display(),
        args.simulator_addr
    );
    axum::serve(listener, app)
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
                    "usage: demo-host [--bind 127.0.0.1:18080] [--hmi-dir web/hmi] [--seed-dir seed] [--sim http://127.0.0.1:28080]"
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

async fn root_redirect() -> Redirect {
    Redirect::temporary("/hmi/")
}

async fn hmi_redirect() -> Redirect {
    Redirect::temporary("/hmi/")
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

    match tokio::fs::read(&file).await {
        Ok(bytes) => {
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
        let query = query
            .as_deref()
            .map(|value| format!("?{value}"))
            .unwrap_or_default();
        let target = format!("/api/v1/hmi/{path}{query}");
        let (parts, body) = request.into_parts();
        return match proxy::forward(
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
        };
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
}
