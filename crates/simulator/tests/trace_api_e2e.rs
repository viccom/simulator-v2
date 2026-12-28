//! LTM-6: trace control API, driver trace_kind and loopback predicate.

use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use sim_core::model::Model;
use simulator::manager::{ApplyMode, DriverManager};
use simulator::observability::LogQuery;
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
        self.http_timeout(method, path, body, Duration::from_secs(4))
    }

    /// `http` with a caller-chosen read timeout. A config apply reboots every
    /// face (OPC UA alone takes seconds), so the endpoints that run `apply_model`
    /// need to be waited on longer than a plain read.
    fn http_timeout(
        &self,
        method: &str,
        path: &str,
        body: Option<&str>,
        timeout: Duration,
    ) -> (u16, String) {
        let mut stream = TcpStream::connect(&self.addr).unwrap();
        stream.set_read_timeout(Some(timeout)).unwrap();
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

/// FC=04 read of one input register at address 0 (the plant's only point).
const MB_FC4_READ: [u8; 12] = [
    0x00, 0x01, 0x00, 0x00, 0x00, 0x06, 0x01, 0x04, 0x00, 0x00, 0x00, 0x01,
];

/// Drive one Modbus request against `bind` and return the response bytes.
fn modbus_roundtrip(bind: &str) -> Vec<u8> {
    let mut stream = TcpStream::connect(bind).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    stream.write_all(&MB_FC4_READ).unwrap();
    let mut header = [0u8; 7];
    stream.read_exact(&mut header).unwrap();
    let len = u16::from_be_bytes([header[4], header[5]]) as usize;
    let mut body = vec![0u8; len - 1];
    stream.read_exact(&mut body).unwrap();
    let mut response = header.to_vec();
    response.extend(body);
    response
}

fn packet_count(observability: &simulator::observability::Observability, driver_id: &str) -> usize {
    observability
        .logs()
        .query(
            LogQuery {
                target: Some("io_trace"),
                driver_id: Some(driver_id),
                ..LogQuery::default()
            },
            64,
        )
        .len()
}

/// A face records the Tx dump *after* `write_all`, so the client can hold the
/// reply one step before the ring does. Poll with a bound instead of asserting
/// on the count the instant the socket read returns.
fn wait_for_packets(
    observability: &simulator::observability::Observability,
    driver_id: &str,
    want: usize,
) -> usize {
    for _ in 0..100 {
        let count = packet_count(observability, driver_id);
        if count >= want {
            return count;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    packet_count(observability, driver_id)
}

/// A config apply rebuilds the simulation, and the fresh `SimulationState` must
/// carry the process trace registry: drivers resolve the registry through the
/// state they were started with, so an un-injected state turns every raw trace
/// into a silent no-op for the rest of the process.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ltm_trace_survives_a_config_apply() {
    let dir = temp_dir("apply-manager");
    let path = project(&dir);
    let model = Arc::new(Model::load(&path).unwrap());
    let mut manager = DriverManager::start(model).unwrap();
    let observability = manager.observability();
    let trace = manager.trace();

    // Arm the trace, then prove an apply disarms it: activation is scoped to a
    // running face, and apply replaces the face.
    trace.activate_for("mb1", 60_000);
    assert_eq!(trace.active_ids(), vec!["mb1".to_string()]);
    let live = manager.model().drivers["mb1"].clone();
    assert_eq!(
        manager.apply_driver_cfg("mb1", live).unwrap(),
        ApplyMode::Live
    );
    assert!(
        trace.active_ids().is_empty(),
        "a config apply must clear activations, got {:?}",
        trace.active_ids()
    );

    // The regression itself: re-arming after the apply must still capture the
    // bytes the rebuilt face puts on the wire.
    trace.activate_for("mb1", 60_000);
    let bind = manager
        .driver("mb1")
        .and_then(|status| status.bind)
        .expect("mb1 must be running after the apply");
    let response = modbus_roundtrip(&bind);
    assert_eq!(response.len(), 11, "FC4 must answer one register");
    assert_eq!(
        wait_for_packets(&observability, "mb1", 2),
        2,
        "one apply must leave the trace registry wired to the new state"
    );
    trace.clear();
    manager.stop();
    let _ = fs::remove_dir_all(dir);
}

/// Same contract through the public config API, because the console arms a
/// trace and an operator edits a driver with no restart in between.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ltm_trace_survives_a_config_apply_over_rest() {
    let h = Harness::new("apply-rest").await;

    let (status, body) = h.http_timeout(
        "PUT",
        "/api/v1/drivers/mb1",
        Some(r#"{"protocol":"modbus","bind":"127.0.0.1:0","devices":["dev_mb"]}"#),
        // The apply rebinds the OPC UA face too, which costs seconds.
        Duration::from_secs(60),
    );
    assert_eq!(status, 200, "{body}");
    assert_eq!(json(&body)["apply"], "live", "{body}");

    let (status, body) = h.http(
        "POST",
        "/api/v1/drivers/mb1/trace",
        Some(r#"{"duration_secs":60}"#),
    );
    assert_eq!(status, 200, "{body}");

    let (status, body) = h.http("GET", "/api/v1/drivers", None);
    assert_eq!(status, 200, "{body}");
    let bind = json(&body)["drivers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == "mb1")
        .and_then(|row| row["bind"].as_str())
        .expect("mb1 must report its live bind")
        .to_string();

    let response = modbus_roundtrip(&bind);
    assert_eq!(response.len(), 11, "FC4 must answer one register");
    let observability = h
        .manager
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .observability();
    assert_eq!(
        wait_for_packets(&observability, "mb1", 2),
        2,
        "trace must still capture after a REST config apply"
    );
}
