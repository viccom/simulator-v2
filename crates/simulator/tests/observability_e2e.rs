//! LTM-2: tracing ring capture, recent-log REST and the observability SSE.

use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use sim_core::model::Model;
use simulator::manager::DriverManager;
use simulator::observability::{LogEntry, LogQuery, Observability, RingBufferLayer};
use simulator::rest::RestServer;
use tracing_subscriber::layer::SubscriberExt;

fn entry(level: &str, target: &str, message: &str) -> LogEntry {
    LogEntry {
        ts: "2026-12-28T12:00:00Z".to_string(),
        level: level.to_string(),
        target: target.to_string(),
        message: message.to_string(),
        fields: BTreeMap::new(),
    }
}

fn with_layer(observability: Observability, body: impl FnOnce()) {
    let dispatch = tracing::Dispatch::new(
        tracing_subscriber::registry().with(RingBufferLayer::new(observability)),
    );
    tracing::dispatcher::with_default(&dispatch, body);
}

#[test]
fn ltm_ring_layer_captures_info_and_io_trace() {
    let observability = Observability::new(16);
    with_layer(observability.clone(), || {
        tracing::info!(driver_id = "mb1", "hello");
        tracing::trace!(target: "io_trace", driver_id = "mb1", hex = "01 03", "RX 2 B");
    });

    let entries = observability.logs().query(LogQuery::default(), 16);
    assert_eq!(
        entries
            .iter()
            .map(|entry| entry.message.as_str())
            .collect::<Vec<_>>(),
        vec!["RX 2 B", "hello"]
    );
    assert_eq!(entries[0].target, "io_trace");
    assert_eq!(
        entries[0].fields.get("hex").map(String::as_str),
        Some("01 03")
    );
}

#[test]
fn ltm_ring_layer_ignores_below_info() {
    let observability = Observability::new(16);
    with_layer(observability.clone(), || {
        tracing::debug!("debug is below the ring threshold");
        tracing::trace!(target: "simulator", "trace is below the ring threshold");
    });

    assert!(observability
        .logs()
        .query(LogQuery::default(), 16)
        .is_empty());
}

struct Harness {
    manager: Arc<Mutex<DriverManager>>,
    rest: RestServer,
    addr: String,
    dir: PathBuf,
}

impl Harness {
    async fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "simulator-v2-observability-{}-{name}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("plant.yaml");
        fs::write(
            &path,
            r#"
version: 1
plant: { id: observability-bench }
simulation: { tick_ms: 10, clock: virtual, epoch_ms: 0 }
rest: { enabled: true, bind: "127.0.0.1:0" }
log: { level: info, ring_buffer_capacity: 64 }
device_types:
  bench:
    variables:
      - { id: value, type: u16, kind: measurement, access: R, owner: source, default: 1,
          source: { constant: { value: 1 } } }
devices:
  - { id: dev1, type: bench }
drivers: {}
"#,
        )
        .unwrap();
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

    fn observability(&self) -> Observability {
        self.manager
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .observability()
    }

    fn get(&self, path: &str) -> (u16, String) {
        let mut stream = TcpStream::connect(&self.addr).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(4)))
            .unwrap();
        stream
            .write_all(
                format!(
                    "GET {path} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n",
                    self.addr
                )
                .as_bytes(),
            )
            .unwrap();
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

    fn sse(&self, path: &str) -> BufReader<TcpStream> {
        let mut stream = TcpStream::connect(&self.addr).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(4)))
            .unwrap();
        stream
            .write_all(
                format!(
                    "GET {path} HTTP/1.1\r\nHost: {}\r\nConnection: keep-alive\r\nAccept: text/event-stream\r\n\r\n",
                    self.addr
                )
                .as_bytes(),
            )
            .unwrap();
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        loop {
            line.clear();
            reader.read_line(&mut line).unwrap();
            if line == "\r\n" || line.is_empty() {
                break;
            }
        }
        reader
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

fn read_sse_frame(reader: &mut BufReader<TcpStream>) -> String {
    let mut frame = String::new();
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        if line.is_empty() {
            panic!("SSE stream closed before an event frame");
        }
        if line == "\n" || line == "\r\n" {
            if frame.lines().any(|line| line.starts_with("event:")) {
                return frame;
            }
            frame.clear();
            continue;
        }
        if !line.starts_with(':') {
            frame.push_str(&line);
        }
    }
}

fn sse_data(frame: &str) -> serde_json::Value {
    let data = frame
        .lines()
        .find_map(|line| line.strip_prefix("data: "))
        .unwrap_or_else(|| panic!("SSE frame has no data line: {frame:?}"));
    serde_json::from_str(data).unwrap_or_else(|error| panic!("bad SSE JSON {data:?}: {error}"))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ltm_logs_recent_returns_newest_first() {
    let h = Harness::new("recent").await;
    let observability = h.observability();
    observability.publish_log(entry("INFO", "simulator", "older"));
    observability.publish_log(entry("ERROR", "simulator", "newer"));

    let (status, body) = h.get("/api/v1/logs/recent?limit=10");
    assert_eq!(status, 200, "{body}");
    let logs: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(logs[0]["message"], "newer");
    assert_eq!(logs[1]["message"], "older");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ltm_observability_stream_emits_log_frame() {
    let h = Harness::new("sse-log").await;
    let mut reader = h.sse("/api/v1/observability/stream");

    let mut log = entry("WARN", "simulator", "streamed");
    log.fields
        .insert("driver_id".to_string(), "mb1".to_string());
    h.observability().publish_log(log);

    let frame = read_sse_frame(&mut reader);
    assert!(frame.contains("event: log"), "{frame}");
    let data = sse_data(&frame);
    assert_eq!(data["message"], "streamed");
    assert_eq!(data["fields"]["driver_id"], "mb1");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ltm_logs_recent_target_io_trace_returns_packet_entries() {
    let h = Harness::new("recent-packet").await;
    h.observability()
        .publish_packet(entry("TRACE", "io_trace", "RX 2 B"));

    let (status, body) = h.get("/api/v1/logs/recent?target=io_trace&limit=10");
    assert_eq!(status, 200, "{body}");
    let logs: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(logs[0]["target"], "io_trace");
    assert_eq!(logs[0]["message"], "RX 2 B");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ltm_observability_filtered_types_only_emit_requested() {
    let h = Harness::new("sse-filter").await;
    let mut reader = h.sse("/api/v1/observability/stream?types=packet");

    h.observability()
        .publish_log(entry("INFO", "simulator", "not requested"));
    h.observability()
        .publish_packet(entry("TRACE", "io_trace", "requested packet"));

    let frame = read_sse_frame(&mut reader);
    assert!(frame.contains("event: packet"), "{frame}");
    assert_eq!(sse_data(&frame)["message"], "requested packet");
}
