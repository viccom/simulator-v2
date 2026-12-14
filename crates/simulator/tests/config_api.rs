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
    let dir = std::env::temp_dir().join(format!(
        "simulator-v2-config-api-{}-{name}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_project(dir: &Path) -> PathBuf {
    let path = dir.join("plant.yaml");
    fs::write(
        &path,
        r#"
version: 1
plant: { id: config-api-bench }
simulation: { tick_ms: 10, clock: real, epoch_ms: 0 }
rest: { enabled: true, bind: "127.0.0.1:0" }
device_types:
  bench:
    variables:
      - { id: value, type: u16, kind: measurement, access: R, owner: source, default: 1,
          source: { constant: { value: 1 } } }
devices:
  - { id: dev1, type: bench }
drivers:
  mb1:
    protocol: modbus
    bind: "127.0.0.1:0"
    devices: [dev1]
"#,
    )
    .unwrap();
    path
}

struct Harness {
    manager: Arc<Mutex<DriverManager>>,
    rest: RestServer,
    addr: String,
    path: PathBuf,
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
            path,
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
        .set_read_timeout(Some(Duration::from_secs(4)))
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
async fn config_api_applies_driver_and_reloads_transactionally() {
    let h = Harness::new("apply").await;

    let (status, body) = http(&h.addr, "GET", "/api/v1/config/status", None);
    assert_eq!(status, 200, "{body}");
    let status_json = json(&body);
    assert_eq!(status_json["model_version"], 1);
    assert_eq!(status_json["drivers"][0]["state"], "running");

    let (status, body) = http(&h.addr, "GET", "/api/v1/features", None);
    assert_eq!(status, 200);
    assert!(json(&body)["features"]
        .as_array()
        .unwrap()
        .iter()
        .any(|feature| feature == "modbus"));

    let driver = h
        .manager
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .model()
        .drivers["mb1"]
        .clone();
    let body = serde_json::to_string(&driver).unwrap();
    let (status, body) = http(&h.addr, "PUT", "/api/v1/drivers/mb1", Some(&body));
    assert_eq!(status, 200, "{body}");
    assert_eq!(json(&body)["apply"], "live");
    assert_eq!(json(&body)["model_version"], 2);

    let mut events = TcpStream::connect(&h.addr).unwrap();
    events
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    events
        .write_all(
            format!(
                "GET /api/v1/events/stream HTTP/1.1\r\nHost: {}\r\nAccept: text/event-stream\r\nConnection: keep-alive\r\n\r\n",
                h.addr
            )
            .as_bytes(),
        )
        .unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    let (status, body) = http(&h.addr, "POST", "/api/v1/config/reload", Some(""));
    assert_eq!(status, 200, "{body}");
    assert_eq!(json(&body)["model_version"], 3);
    let mut seen = String::new();
    let mut chunk = [0u8; 4096];
    for _ in 0..20 {
        let read = events.read(&mut chunk).unwrap();
        if read == 0 {
            break;
        }
        seen.push_str(&String::from_utf8_lossy(&chunk[..read]));
        if seen.contains("config_applied") {
            break;
        }
    }
    assert!(seen.contains("config_applied"), "event stream: {seen}");

    // The stream is still open, so the rejected reload must surface there too:
    // a config that fails validation has to be observable, not just answered 400.
    fs::write(&h.path, "version: 1\nplant: [").unwrap();
    let (status, body) = http(&h.addr, "POST", "/api/v1/config/reload", Some(""));
    assert_eq!(status, 400, "{body}");
    assert!(!json(&body)["error"].as_str().unwrap().is_empty());
    for _ in 0..20 {
        let read = events.read(&mut chunk).unwrap();
        if read == 0 {
            break;
        }
        seen.push_str(&String::from_utf8_lossy(&chunk[..read]));
        if seen.contains("config_rejected") {
            break;
        }
    }
    assert!(seen.contains("config_rejected"), "event stream: {seen}");

    let (status, body) = http(&h.addr, "GET", "/api/v1/config/status", None);
    assert_eq!(status, 200);
    assert_eq!(json(&body)["model_version"], 3);
    // Rollback left the surviving driver running, and it never reports the
    // rejected candidate's version.
    let drivers = json(&body)["drivers"].as_array().unwrap().clone();
    assert_eq!(drivers.len(), 1, "{body}");
    assert_eq!(drivers[0]["state"], "running", "{body}");
    assert_eq!(drivers[0]["model_version"], 3, "{body}");
    assert!(drivers[0]["last_error"].is_null(), "{body}");
}
