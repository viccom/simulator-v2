//! LTM-6: trace control API, driver trace_kind and loopback predicate.

use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use sim_core::model::Model;
use simulator::manager::DriverManager;
use simulator::rest::{is_loopback, RestServer};

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "simulator-v2-trace-api-{}-{name}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn project(dir: &Path) -> PathBuf {
    let path = dir.join("plant.yaml");
    fs::write(
        &path,
        r#"
version: 1
plant: { id: trace-api }
simulation: { tick_ms: 10, clock: virtual, epoch_ms: 0 }
rest: { enabled: true, bind: "127.0.0.1:0" }
log: { level: error }
device_types:
  mb:
    variables:
      - { id: value, type: u16, kind: measurement, access: R, owner: source, default: 7,
          source: { constant: { value: 7 } },
          bindings: { modbus: { kind: input_register, address: 0 } } }
  ua:
    variables:
      - { id: value, type: u16, kind: measurement, access: R, owner: source, default: 7,
          source: { constant: { value: 7 } }, bindings: { opcua: {} } }
devices:
  - { id: dev_mb, type: mb }
  - { id: dev_ua, type: ua, bindings: { opcua: {} } }
drivers:
  mb1:
    protocol: modbus
    bind: "127.0.0.1:0"
    devices: [dev_mb]
  ua1:
    protocol: opcua
    bind: "127.0.0.1:0"
    devices: [dev_ua]
"#,
    )
    .unwrap();
    path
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
        let path = project(&dir);
        let model = Arc::new(Model::load(&path).unwrap());
        let manager = Arc::new(Mutex::new(DriverManager::start(model.clone()).unwrap()));
        let mut rest = RestServer::bind(&model).unwrap();
        let addr = rest.bind_addr().to_string();
        rest.start(manager.clone()).unwrap();
        tokio::time::sleep(Duration::from_millis(350)).await;
        Self {
            manager,
            rest,
            addr,
            dir,
        }
    }

    fn http(&self, method: &str, path: &str, body: Option<&str>) -> (u16, String) {
        let mut stream = TcpStream::connect(&self.addr).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(4)))
            .unwrap();
        let body = body.unwrap_or("");
        let request = format!(
            "{method} {path} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            self.addr,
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

fn json(body: &str) -> serde_json::Value {
    serde_json::from_str(body).unwrap_or_else(|error| panic!("bad JSON {body:?}: {error}"))
}

#[test]
fn ltm_observability_loopback_predicate_rejects_non_loopback() {
    assert!(is_loopback(SocketAddr::from(([127, 0, 0, 1], 4567))));
    assert!(!is_loopback(SocketAddr::from(([0, 0, 0, 0], 4567))));
    assert!(!is_loopback(SocketAddr::from(([10, 0, 0, 1], 4567))));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ltm_trace_api_lifecycle_and_driver_status() {
    let h = Harness::new("lifecycle").await;

    let (status, body) = h.http("GET", "/api/v1/drivers", None);
    assert_eq!(status, 200, "{body}");
    let drivers = json(&body);
    let rows = drivers["drivers"].as_array().unwrap();
    let mb = rows.iter().find(|row| row["id"] == "mb1").unwrap();
    let ua = rows.iter().find(|row| row["id"] == "ua1").unwrap();
    assert_eq!(mb["trace_kind"], "raw");
    assert_eq!(ua["trace_kind"], "none");

    let (status, body) = h.http(
        "POST",
        "/api/v1/drivers/mb1/trace",
        Some(r#"{"duration_secs":1}"#),
    );
    assert_eq!(status, 200, "{body}");
    let started = json(&body);
    assert_eq!(started["status"], "ok");
    assert_eq!(started["driver_id"], "mb1");
    assert_eq!(started["trace_kind"], "raw");
    assert!(started["deadline_ms"].as_i64().unwrap() > 0);

    let (status, body) = h.http("GET", "/api/v1/trace", None);
    assert_eq!(status, 200, "{body}");
    assert!(json(&body)["active"]
        .as_array()
        .unwrap()
        .iter()
        .any(|row| row["driver_id"] == "mb1"));

    let (status, body) = h.http("DELETE", "/api/v1/drivers/mb1/trace", None);
    assert_eq!(status, 200, "{body}");
    let (status, body) = h.http("GET", "/api/v1/trace", None);
    assert_eq!(status, 200, "{body}");
    assert!(json(&body)["active"].as_array().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ltm_trace_api_rejects_unknown_stopped_and_unsupported() {
    let h = Harness::new("rejects").await;

    let (status, body) = h.http("POST", "/api/v1/drivers/missing/trace", None);
    assert_eq!(status, 404, "{body}");

    let (status, body) = h.http("POST", "/api/v1/drivers/ua1/trace", None);
    assert_eq!(status, 409, "{body}");
    assert_eq!(json(&body)["code"], "trace_unsupported");

    let (status, body) = h.http("POST", "/api/v1/drivers/mb1/stop", None);
    assert_eq!(status, 200, "{body}");
    let (status, body) = h.http("POST", "/api/v1/drivers/mb1/trace", None);
    assert_eq!(status, 409, "{body}");
    assert_eq!(json(&body)["code"], "driver_not_running");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ltm_trace_is_cleared_by_stop_and_lazy_expiry() {
    let h = Harness::new("clear").await;
    let (status, _) = h.http(
        "POST",
        "/api/v1/drivers/mb1/trace",
        Some(r#"{"duration_secs":1}"#),
    );
    assert_eq!(status, 200);
    tokio::time::sleep(Duration::from_millis(1100)).await;
    let (_, body) = h.http("GET", "/api/v1/trace", None);
    assert!(json(&body)["active"].as_array().unwrap().is_empty());

    let (status, _) = h.http(
        "POST",
        "/api/v1/drivers/mb1/trace",
        Some(r#"{"duration_secs":1}"#),
    );
    assert_eq!(status, 200);
    let (status, _) = h.http("POST", "/api/v1/drivers/mb1/stop", None);
    assert_eq!(status, 200);
    let (_, body) = h.http("GET", "/api/v1/trace", None);
    assert!(json(&body)["active"].as_array().unwrap().is_empty());
}
