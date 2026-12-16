use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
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

fn http_full(addr: &str, method: &str, path: &str, body: Option<&str>) -> (u16, String, String) {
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
    let (head, body) = response
        .split_once("\r\n\r\n")
        .map(|(head, body)| (head.to_string(), body.to_string()))
        .unwrap_or_default();
    (status, head, body)
}

fn http(addr: &str, method: &str, path: &str, body: Option<&str>) -> (u16, String) {
    let (status, _, body) = http_full(addr, method, path, body);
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
    let etag = status_json["etag"].as_str().expect("etag");
    assert!(etag.ends_with(":1"), "{etag}");
    assert_eq!(
        status_json["boot_id"].as_str().unwrap(),
        etag.split_once(':').unwrap().0
    );

    let (status, head, body) = http_full(&h.addr, "GET", "/api/v1/config/status", None);
    assert_eq!(status, 200, "{body}");
    assert!(
        head.lines()
            .any(|line| line.eq_ignore_ascii_case(&format!("ETag: \"{etag}\""))),
        "config status must carry the same quoted ETag: {head}"
    );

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
    assert_eq!(
        json(&body)["etag"],
        format!("{}:2", etag.split_once(':').unwrap().0)
    );
    assert_eq!(json(&body)["status"]["state"], "running");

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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn apply_failure_reports_rollback_and_keeps_the_model_version() {
    let h = Harness::new("apply-failure").await;
    let occupied = TcpListener::bind("127.0.0.1:0").unwrap();
    let occupied_addr = occupied.local_addr().unwrap();
    let before_etag = {
        let manager = h.manager.lock().unwrap_or_else(|error| error.into_inner());
        assert_eq!(manager.model_version(), 1);
        manager.current_etag()
    };
    let mut driver = {
        let manager = h.manager.lock().unwrap_or_else(|error| error.into_inner());
        manager.model().drivers["mb1"].clone()
    };
    driver.bind = Some(occupied_addr.to_string());
    let body = serde_json::to_string(&driver).unwrap();
    let (status, body) = http(&h.addr, "PUT", "/api/v1/drivers/mb1", Some(&body));
    assert_eq!(status, 500, "{body}");
    let failed = json(&body);
    assert_eq!(failed["code"], "apply_failed");
    assert_eq!(failed["rollback"], "restored");

    let manager = h.manager.lock().unwrap_or_else(|error| error.into_inner());
    assert_eq!(
        manager.model_version(),
        1,
        "a failed apply must not bump the version"
    );
    assert_eq!(manager.current_etag(), before_etag);
    assert!(manager.is_ready(), "the rollback must restore a ready face");
    let status = manager.config_status();
    assert_eq!(status["drivers"][0]["state"], "running");
    assert!(status["drivers"][0]["bind"].as_str().is_some());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reload_discards_runtime_overlays_and_refreshes_persisted_baseline() {
    let h = Harness::new("reload-overlay").await;
    let mut driver = {
        let manager = h.manager.lock().unwrap_or_else(|error| error.into_inner());
        manager.model().drivers["mb1"].clone()
    };
    driver.description = Some("runtime overlay".to_string());
    let body = serde_json::to_string(&driver).unwrap();
    let (status, body) = http(&h.addr, "PUT", "/api/v1/drivers/mb1", Some(&body));
    assert_eq!(status, 200, "{body}");
    assert_eq!(json(&body)["model_version"], 2);
    {
        let manager = h.manager.lock().unwrap_or_else(|error| error.into_inner());
        assert_eq!(manager.persisted_plant().drivers["mb1"].description, None);
        assert_eq!(manager.runtime_overlays(), vec!["mb1".to_string()]);
        assert!(!manager.disk_changed());
    }

    let text = fs::read_to_string(&h.path).unwrap();
    fs::write(&h.path, text.replace("tick_ms: 10", "tick_ms: 20")).unwrap();
    {
        let manager = h.manager.lock().unwrap_or_else(|error| error.into_inner());
        assert!(manager.disk_changed(), "an external edit must be visible");
    }

    let (status, body) = http(&h.addr, "POST", "/api/v1/config/reload", None);
    assert_eq!(status, 200, "{body}");
    let reload = json(&body);
    assert_eq!(reload["model_version"], 3);
    assert!(reload["etag"].as_str().unwrap().ends_with(":3"));
    assert!(reload["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .any(|warning| warning["code"] == "runtime_overlay_discarded"));

    let manager = h.manager.lock().unwrap_or_else(|error| error.into_inner());
    assert_eq!(manager.persisted_plant().simulation.tick_ms, 20);
    assert_eq!(manager.persisted_plant().drivers["mb1"].description, None);
    assert!(manager.runtime_overlays().is_empty());
    assert!(!manager.disk_changed());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_new_process_generation_gets_a_different_boot_id() {
    let first = Harness::new("boot-a").await;
    let second = Harness::new("boot-b").await;
    let first_id = {
        let manager = first
            .manager
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        manager.boot_id().to_string()
    };
    let second_id = {
        let manager = second
            .manager
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        manager.boot_id().to_string()
    };
    assert_ne!(first_id, second_id);
    assert!(!first_id.is_empty());
    assert!(!second_id.is_empty());
}
