//! Contract checks for the hmi-studio-v2 data-plane adapter.
//!
//! These tests intentionally talk to the public HTTP surface, not internal
//! helpers: the adapter's value is that hmi-studio-v2 can proxy the rs-iot
//! shapes without changing its own parser or command client.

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
        "simulator-v2-hmi-adapter-{}-{name}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_project(dir: &Path) -> PathBuf {
    fs::write(
        dir.join("plant.yaml"),
        r#"
version: 1
plant: { id: hmi-adapter-bench, name: "HMI adapter bench" }
simulation: { tick_ms: 100, clock: real, epoch_ms: 1700000000000 }
rest: { enabled: true, bind: "127.0.0.1:0" }
device_types:
  bench:
    description: "Adapter bench type"
    variables:
      - id: level
        type: f32
        kind: measurement
        access: R
        owner: source
        unit: m
        range: [0, 10]
        precision: 2
        default: 1.5
        description: Tank level
        source: { constant: { value: 1.5 } }
      - id: setpoint
        type: f32
        kind: control
        access: RW
        owner: client
        unit: "%"
        range: [0, 100]
        precision: 1
        default: 0
        description: Level setpoint
      - id: running
        type: bool
        kind: status
        access: R
        owner: source
        default: true
        description: Running state
        source: { constant: { value: true } }
devices:
  - { id: dev1, type: bench, description: "Bench device" }
  - { id: dev2, type: bench, enabled: false }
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

fn open_sse(addr: &str, path: &str) -> TcpStream {
    let mut stream = TcpStream::connect(addr).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    stream
        .write_all(
            format!(
                "GET {path} HTTP/1.1\r\nHost: {addr}\r\nAccept: text/event-stream\r\nConnection: keep-alive\r\n\r\n"
            )
            .as_bytes(),
        )
        .unwrap();
    stream
}

fn read_until(stream: &mut TcpStream, needle: &str) -> String {
    let mut seen = String::new();
    let mut chunk = [0u8; 2048];
    for _ in 0..40 {
        let read = stream.read(&mut chunk).unwrap_or(0);
        if read == 0 {
            break;
        }
        seen.push_str(&String::from_utf8_lossy(&chunk[..read]));
        if seen.contains(needle) {
            break;
        }
    }
    seen
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hmi_adapter_exposes_catalog_devreg_and_empty_alarm_surface() {
    let harness = Harness::new("catalog").await;

    let (status, body) = http(&harness.addr, "GET", "/api/v1/hmi/devices", None);
    assert_eq!(status, 200, "{body}");
    let devices = json(&body);
    assert_eq!(devices["dev1"]["owner_inst"], "simulator-v2");
    assert_eq!(devices["dev1"]["type"], "bench");
    assert_eq!(devices["dev1"]["desc"], "Bench device");
    assert_eq!(devices["dev1"]["children"][0]["value"], "level");
    assert_eq!(devices["dev1"]["children"][1]["type"], "number");
    assert_eq!(devices["dev1"]["children"][2]["type"], "bool");
    assert!(
        devices.get("dev2").is_none(),
        "disabled devices stay out of the HMI catalog"
    );

    let (status, body) = http(&harness.addr, "GET", "/api/v1/hmi/devreg", None);
    assert_eq!(status, 200, "{body}");
    let devreg = json(&body);
    assert_eq!(devreg["dev1"]["effective"]["level"]["unit"], "m");
    assert_eq!(devreg["dev1"]["effective"]["level"]["dec"], 2);
    assert_eq!(devreg["dev1"]["effective"]["running"]["bool"], true);

    let (status, body) = http(&harness.addr, "GET", "/api/v1/hmi/alarms", None);
    assert_eq!(status, 200, "{body}");
    assert_eq!(json(&body), serde_json::json!([]));

    let (status, body) = http(&harness.addr, "DELETE", "/api/v1/hmi/alarms?key=x", None);
    assert_eq!(status, 200, "{body}");
    assert_eq!(json(&body)["status"], "ok");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hmi_adapter_snapshot_datachange_and_command_use_one_truth() {
    let harness = Harness::new("stream").await;
    let mut stream = open_sse(
        &harness.addr,
        "/api/v1/hmi/rtdatas/subscribe?dev_id=dev1&interval=200",
    );
    let snapshot = read_until(&mut stream, "event: snapshot");
    assert!(snapshot.contains("event: snapshot"), "{snapshot}");
    assert!(snapshot.contains("dev1.level"), "{snapshot}");
    assert!(snapshot.contains("dev1.setpoint"), "{snapshot}");
    assert!(snapshot.contains("dev1.running"), "{snapshot}");

    let command = serde_json::json!({
        "instance": "simulator-v2",
        "devid": "dev1",
        "cmd": "write",
        "data": serde_json::to_string(&serde_json::json!({
            "tag": "setpoint",
            "value": 42.0
        })).unwrap()
    });
    let (status, body) = http(
        &harness.addr,
        "POST",
        "/api/v1/hmi/command/send",
        Some(&command.to_string()),
    );
    assert_eq!(status, 200, "{body}");
    assert_eq!(json(&body)["acked"], true);

    let change = read_until(&mut stream, "event: datachange");
    assert!(change.contains("event: datachange"), "{change}");
    assert!(change.contains("dev1.setpoint"), "{change}");
    assert!(
        change.contains("42.0") || change.contains("\"42.0\""),
        "{change}"
    );

    let (status, body) = http(&harness.addr, "GET", "/api/v1/values/dev1/setpoint", None);
    assert_eq!(status, 200, "{body}");
    assert_eq!(json(&body)["value"], 42.0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hmi_adapter_rejects_bad_command_targets_without_writing() {
    let harness = Harness::new("reject").await;

    let wrong_instance = serde_json::json!({
        "instance": "rs-iot-test",
        "devid": "dev1",
        "cmd": "write",
        "data": serde_json::to_string(&serde_json::json!({"tag": "setpoint", "value": 10})).unwrap()
    });
    let (status, body) = http(
        &harness.addr,
        "POST",
        "/api/v1/hmi/command/send",
        Some(&wrong_instance.to_string()),
    );
    assert_eq!(status, 404, "{body}");
    assert_eq!(json(&body)["status"], "error");

    let unknown_tag = serde_json::json!({
        "instance": "simulator-v2",
        "devid": "dev1",
        "cmd": "write",
        "data": serde_json::to_string(&serde_json::json!({"tag": "missing", "value": 10})).unwrap()
    });
    let (status, body) = http(
        &harness.addr,
        "POST",
        "/api/v1/hmi/command/send",
        Some(&unknown_tag.to_string()),
    );
    assert_eq!(status, 404, "{body}");

    let (status, body) = http(&harness.addr, "GET", "/api/v1/values/dev1/setpoint", None);
    assert_eq!(status, 200, "{body}");
    assert_eq!(json(&body)["value"], 0.0);
}
