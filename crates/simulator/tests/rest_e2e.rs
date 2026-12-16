use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use sim_core::model::Model;
use simulator::manager::DriverManager;
use simulator::rest::RestServer;

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("simulator-v2-rest-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_project(dir: &Path) -> PathBuf {
    fs::write(
        dir.join("plant.yaml"),
        r#"
version: 1
plant: { id: rest-bench, name: "REST bench" }
simulation: { tick_ms: 10, clock: real, epoch_ms: 0 }
rest: { enabled: true, bind: "127.0.0.1:0" }
device_types:
  bench:
    variables:
      - { id: level, type: f32, kind: measurement, access: R, owner: source, unit: "m",
          range: [0, 10], default: 1.5, source: { constant: { value: 1.5 } } }
      - { id: setpoint, type: f32, kind: control, access: RW, owner: client, unit: "%",
          range: [0, 100], default: 0 }
      - { id: enabled, type: bool, kind: status, access: R, owner: source, default: true,
          source: { constant: { value: true } } }
devices:
  - { id: dev1, type: bench }
"#,
    )
    .unwrap();
    dir.join("plant.yaml")
}

struct Harness {
    manager: Arc<Mutex<DriverManager>>,
    rest: RestServer,
    addr: String,
    dir: PathBuf,
}

impl Harness {
    async fn new(name: &str) -> Self {
        let dir = temp_dir(name);
        let path = write_project(&dir);
        let model = Arc::new(Model::load(&path).unwrap());
        let manager = Arc::new(Mutex::new(DriverManager::start(model.clone()).unwrap()));
        let mut rest = RestServer::bind(&model).unwrap();
        let addr = rest.bind_addr().to_string();
        rest.start(manager.clone()).unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        Self {
            manager,
            rest,
            addr,
            dir,
        }
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.rest.stop();
        self.manager
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .stop();
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn http(addr: &str, method: &str, path: &str, body: Option<&str>) -> (u16, String) {
    let mut stream = TcpStream::connect(addr).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    let body = body.unwrap_or("");
    let request = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes()).unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    let status = response
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|status| status.parse().ok())
        .unwrap_or(0);
    let body = response
        .split_once("\r\n\r\n")
        .map(|(_, body)| body.to_string())
        .unwrap_or_default();
    (status, body)
}

fn json(body: &str) -> serde_json::Value {
    serde_json::from_str(body).unwrap_or_else(|error| panic!("bad JSON {body:?}: {error}"))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rest_exposes_features_model_devices_values_and_health() {
    let harness = Harness::new("main").await;

    let (status, body) = http(&harness.addr, "GET", "/healthz", None);
    assert_eq!(status, 200);
    assert_eq!(json(&body)["status"], "ok");

    let (status, body) = http(&harness.addr, "GET", "/readyz", None);
    assert_eq!(status, 200, "{body}");
    assert_eq!(json(&body)["status"], "ready");

    let (status, body) = http(&harness.addr, "GET", "/api/v1/features", None);
    assert_eq!(status, 200);
    let features = json(&body);
    let compiled = features["features"].as_array().unwrap();
    // The endpoint must report what is actually compiled into this binary, so it
    // always advertises `rest` (this test only builds with it) and never claims a
    // protocol that is not compiled in. Feature-gated assertions below keep the
    // test valid for the minimal, default and full builds alike.
    assert!(
        compiled.iter().any(|feature| feature == "rest"),
        "{compiled:?}"
    );
    #[cfg(feature = "modbus")]
    assert!(
        compiled.iter().any(|feature| feature == "modbus"),
        "{compiled:?}"
    );
    #[cfg(not(feature = "modbus"))]
    assert!(
        !compiled.iter().any(|feature| feature == "modbus"),
        "{compiled:?}"
    );
    #[cfg(feature = "opcua")]
    assert!(
        compiled.iter().any(|feature| feature == "opcua"),
        "{compiled:?}"
    );
    #[cfg(not(feature = "opcua"))]
    assert!(
        !compiled.iter().any(|feature| feature == "opcua"),
        "{compiled:?}"
    );
    #[cfg(feature = "iec104")]
    assert!(
        compiled.iter().any(|feature| feature == "iec104"),
        "{compiled:?}"
    );
    #[cfg(not(feature = "iec104"))]
    assert!(
        !compiled.iter().any(|feature| feature == "iec104"),
        "{compiled:?}"
    );
    #[cfg(feature = "iec101")]
    assert!(
        compiled.iter().any(|feature| feature == "iec101"),
        "{compiled:?}"
    );
    #[cfg(not(feature = "iec101"))]
    assert!(
        !compiled.iter().any(|feature| feature == "iec101"),
        "{compiled:?}"
    );
    #[cfg(feature = "pmu")]
    assert!(
        compiled.iter().any(|feature| feature == "pmu"),
        "{compiled:?}"
    );
    #[cfg(not(feature = "pmu"))]
    assert!(
        !compiled.iter().any(|feature| feature == "pmu"),
        "{compiled:?}"
    );
    #[cfg(feature = "s7")]
    assert!(
        compiled.iter().any(|feature| feature == "s7"),
        "{compiled:?}"
    );
    #[cfg(not(feature = "s7"))]
    assert!(
        !compiled.iter().any(|feature| feature == "s7"),
        "{compiled:?}"
    );
    #[cfg(feature = "eip")]
    assert!(
        compiled.iter().any(|feature| feature == "eip"),
        "{compiled:?}"
    );
    #[cfg(not(feature = "eip"))]
    assert!(
        !compiled.iter().any(|feature| feature == "eip"),
        "{compiled:?}"
    );
    #[cfg(feature = "melsec")]
    assert!(
        compiled.iter().any(|feature| feature == "melsec"),
        "{compiled:?}"
    );
    #[cfg(not(feature = "melsec"))]
    assert!(
        !compiled.iter().any(|feature| feature == "melsec"),
        "{compiled:?}"
    );
    #[cfg(feature = "fins")]
    assert!(
        compiled.iter().any(|feature| feature == "fins"),
        "{compiled:?}"
    );
    #[cfg(not(feature = "fins"))]
    assert!(
        !compiled.iter().any(|feature| feature == "fins"),
        "{compiled:?}"
    );
    #[cfg(feature = "dlms")]
    assert!(
        compiled.iter().any(|feature| feature == "dlms"),
        "{compiled:?}"
    );
    #[cfg(not(feature = "dlms"))]
    assert!(
        !compiled.iter().any(|feature| feature == "dlms"),
        "{compiled:?}"
    );
    #[cfg(feature = "dlt645")]
    assert!(
        compiled.iter().any(|feature| feature == "dlt645"),
        "{compiled:?}"
    );
    #[cfg(not(feature = "dlt645"))]
    assert!(
        !compiled.iter().any(|feature| feature == "dlt645"),
        "{compiled:?}"
    );

    let (status, body) = http(&harness.addr, "GET", "/api/v1/model", None);
    assert_eq!(status, 200);
    assert_eq!(json(&body)["plant"]["id"], "rest-bench");

    let (status, body) = http(&harness.addr, "GET", "/api/v1/devices", None);
    assert_eq!(status, 200);
    assert_eq!(json(&body)["devices"][0]["id"], "dev1");

    let (status, body) = http(&harness.addr, "GET", "/api/v1/values", None);
    assert_eq!(status, 200);
    assert_eq!(json(&body)["devices"]["dev1"]["level"]["value"], 1.5);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rest_write_uses_model_validation_and_sse_is_live() {
    let harness = Harness::new("write").await;

    let (status, body) = http(
        &harness.addr,
        "PUT",
        "/api/v1/values/dev1/setpoint",
        Some(r#"{"value":42.5}"#),
    );
    assert_eq!(status, 200, "{body}");
    assert_eq!(json(&body)["value"], 42.5);

    let (status, body) = http(&harness.addr, "GET", "/api/v1/values/dev1/setpoint", None);
    assert_eq!(status, 200);
    assert_eq!(json(&body)["value"], 42.5);

    let (status, body) = http(
        &harness.addr,
        "PUT",
        "/api/v1/values/dev1/level",
        Some(r#"{"value":2.0}"#),
    );
    assert_eq!(status, 403, "{body}");
    assert!(json(&body)["error"]
        .as_str()
        .unwrap()
        .contains("not writable"));

    let (status, body) = http(
        &harness.addr,
        "PUT",
        "/api/v1/values/dev1/missing",
        Some(r#"{"value":2.0}"#),
    );
    assert_eq!(status, 404, "{body}");
    assert!(json(&body)["error"].is_string());

    let mut stream = TcpStream::connect(&harness.addr).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    stream
        .write_all(
            format!(
                "GET /api/v1/values/stream HTTP/1.1\r\nHost: {}\r\nAccept: text/event-stream\r\nConnection: keep-alive\r\n\r\n",
                harness.addr
            )
            .as_bytes(),
        )
        .unwrap();
    let mut seen = String::new();
    let mut chunk = [0u8; 512];
    for _ in 0..20 {
        let read = stream.read(&mut chunk).unwrap();
        if read == 0 {
            break;
        }
        seen.push_str(&String::from_utf8_lossy(&chunk[..read]));
        if seen.contains("event: values") {
            break;
        }
    }
    assert!(seen.contains("event: values"), "SSE frame not seen: {seen}");
}
