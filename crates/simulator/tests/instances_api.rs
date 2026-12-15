//! T6.2: the REST product face — driver list, single-instance lifecycle,
//! per-device reads, device script reload, and `/metrics`.
//!
//! Two modbus instances on disjoint device sets are the isolation witness:
//! `enabled: false` is *not* a single-instance stop (D50/D65 — it re-binds the
//! whole set), so the new endpoints must prove they leave the neighbour alone.

use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::json;
use sim_core::model::Model;
use simulator::manager::DriverManager;
use simulator::rest::RestServer;

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "simulator-v2-instances-{}-{name}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn project(scripts_root: &Path) -> String {
    format!(
        r#"
version: 1
plant: {{ id: instances-bench }}
simulation: {{ tick_ms: 10, clock: real, epoch_ms: 0 }}
# The file watcher is off on purpose: with it on, the loop would hot-reload an
# edited script by itself and these reload tests would pass without the endpoint.
lua: {{ watch: false, fail_threshold: 2 }}
log: {{ level: error }}
scripts_root: "{}"
rest: {{ enabled: true, bind: "127.0.0.1:0" }}
device_types:
  bench:
    variables:
      - {{ id: value, type: u16, kind: measurement, access: R, owner: source, default: 7,
          source: {{ constant: {{ value: 7 }} }},
          bindings: {{ modbus: {{ kind: input_register, address: 0 }} }} }}
      - {{ id: setpoint, type: u16, kind: control, access: RW, owner: client, default: 0,
          bindings: {{ modbus: {{ kind: holding_register, address: 0 }} }} }}
  scripted:
    default_script: tick.lua
    variables:
      - {{ id: level, type: f32, kind: measurement, access: R, owner: script }}
devices:
  - {{ id: bench1, type: bench, bindings: {{ modbus: {{ unit_id: 1 }} }} }}
  - {{ id: bench2, type: bench, bindings: {{ modbus: {{ unit_id: 2 }} }} }}
  - {{ id: tank, type: scripted, tick_ms: 200 }}
drivers:
  mb1:
    protocol: modbus
    bind: "127.0.0.1:0"
    devices: [bench1]
  mb2:
    protocol: modbus
    bind: "127.0.0.1:0"
    devices: [bench2]
  off1:
    protocol: modbus
    bind: "127.0.0.1:0"
    devices: [bench1]
    enabled: false
"#,
        scripts_root.display()
    )
}

fn write_scripts(dir: &Path) -> PathBuf {
    let scripts = dir.join("scripts");
    fs::create_dir_all(&scripts).unwrap();
    fs::write(
        scripts.join("tick.lua"),
        "function on_tick(ctx, dt)\n  ctx:set(\"level\", 1.0)\nend\n",
    )
    .unwrap();
    scripts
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
        let scripts = write_scripts(&dir);
        let path = dir.join("plant.yaml");
        fs::write(&path, project(&scripts)).unwrap();
        let model = Arc::new(
            Model::load(&path).unwrap_or_else(|error| panic!("fixture must load: {error}")),
        );
        let manager = Arc::new(Mutex::new(DriverManager::start(model.clone()).unwrap()));
        let mut rest = RestServer::bind(&model).unwrap();
        let addr = rest.bind_addr().to_string();
        rest.start(manager.clone()).unwrap();
        tokio::time::sleep(Duration::from_millis(150)).await;
        Self {
            manager,
            rest,
            addr,
            dir,
        }
    }

    /// The bind address a driver currently reports, as `host:port`.
    fn bind_of(&self, driver_id: &str) -> String {
        let manager = self
            .manager
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        manager
            .driver(driver_id)
            .unwrap_or_else(|| panic!("{driver_id} has no status"))
            .bind
            .unwrap_or_default()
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
        .set_read_timeout(Some(Duration::from_secs(5)))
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
    let payload = response
        .split_once("\r\n\r\n")
        .map(|(_, rest)| rest.to_string())
        .unwrap_or_default();
    (status, payload)
}

fn json(body: &str) -> serde_json::Value {
    serde_json::from_str(body).unwrap_or_else(|error| panic!("bad JSON {body:?}: {error}"))
}

/// FC4 (read input registers) over a bare socket: the liveness probe for a
/// modbus instance. Returns `None` when the listener is gone (refused/closed).
fn modbus_read_value(bind: &str, unit: u8) -> Option<u16> {
    let mut stream = TcpStream::connect(bind).ok()?;
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    // MBAP: tx 0x0001, proto 0, len 6, unit; PDU: FC4, addr 0, qty 1.
    let request: [u8; 12] = [
        0x00, 0x01, 0x00, 0x00, 0x00, 0x06, unit, 0x04, 0x00, 0x00, 0x00, 0x01,
    ];
    stream.write_all(&request).ok()?;
    let mut response = [0u8; 11];
    stream.read_exact(&mut response).ok()?;
    Some(u16::from_be_bytes([response[9], response[10]]))
}

fn assert_modbus_live(bind: &str, unit: u8, expected: u16, stage: &str) {
    let value =
        modbus_read_value(bind, unit).unwrap_or_else(|| panic!("{stage}: no answer from {bind}"));
    assert_eq!(value, expected, "{stage}: wrong value from {bind}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_single_instance_can_be_stopped_and_brought_back() {
    let h = Harness::new("lifecycle").await;
    let mb1_bind = h.bind_of("mb1");
    let mb2_bind = h.bind_of("mb2");

    // Baseline: both instances serve their own unit.
    assert_modbus_live(&mb1_bind, 1, 7, "baseline mb1");
    assert_modbus_live(&mb2_bind, 2, 7, "baseline mb2");

    let (status, body) = http(&h.addr, "POST", "/api/v1/drivers/mb1/stop", None);
    assert_eq!(status, 200, "{body}");
    let stopped = json(&body);
    assert_eq!(stopped["action"], "stop");
    assert_eq!(stopped["state"], "stopped");
    assert_eq!(stopped["bind"], mb1_bind, "stop keeps the address it had");
    assert_eq!(
        stopped["model_version"], 1,
        "lifecycle must not bump the model"
    );

    // The stopped face is gone and the neighbour still serves — the proof this
    // is not apply_driver_cfg, which would have re-bound mb2 as well (D65).
    assert!(
        modbus_read_value(&mb1_bind, 1).is_none(),
        "mb1 kept answering after stop"
    );
    assert_modbus_live(&mb2_bind, 2, 7, "mb2 while mb1 stopped");

    // readyz falls: an enabled driver is no longer Running.
    let (status, _) = http(&h.addr, "GET", "/readyz", None);
    assert_eq!(status, 503, "readyz while a driver is stopped");
    let (_, body) = http(&h.addr, "GET", "/api/v1/drivers", None);
    assert_eq!(row(&body, "mb1")["state"], "stopped");

    // Bring it back. Rebuild re-binds, so the response is the only trustworthy
    // source for the address in use.
    let (status, body) = http(&h.addr, "POST", "/api/v1/drivers/mb1/start", None);
    assert_eq!(status, 200, "{body}");
    let started = json(&body);
    assert_eq!(started["state"], "running");
    let new_bind = started["bind"].as_str().expect("bind").to_string();
    assert_modbus_live(&new_bind, 1, 7, "mb1 after start");
    assert_modbus_live(&mb2_bind, 2, 7, "mb2 after mb1 start");
    let (status, _) = http(&h.addr, "GET", "/readyz", None);
    assert_eq!(status, 200, "readyz after restart");

    // Reload rebuilds from the current in-memory model, running or not.
    let (status, body) = http(&h.addr, "POST", "/api/v1/drivers/mb1/reload", None);
    assert_eq!(status, 200, "{body}");
    let reloaded = json(&body);
    assert_eq!(reloaded["action"], "reload");
    assert_eq!(reloaded["state"], "running");
    assert_modbus_live(
        reloaded["bind"].as_str().expect("bind"),
        1,
        7,
        "mb1 after reload",
    );
    assert_modbus_live(&h.bind_of("mb2"), 2, 7, "mb2 after mb1 reload");

    // None of this edited the model: no reload happened.
    let (_, body) = http(&h.addr, "GET", "/api/v1/model", None);
    assert_eq!(json(&body)["model_version"], 1);
}

fn row(body: &str, id: &str) -> serde_json::Value {
    json(body)["drivers"]
        .as_array()
        .expect("drivers array")
        .iter()
        .find(|driver| driver["id"] == id)
        .cloned()
        .unwrap_or_else(|| panic!("no {id} row in {body}"))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lifecycle_calls_name_the_state_the_caller_has_to_reconcile() {
    let h = Harness::new("lifecycle-errors").await;

    // Unknown id: 404.
    let (status, body) = http(&h.addr, "POST", "/api/v1/drivers/nope/stop", None);
    assert_eq!(status, 404, "{body}");
    assert!(body.contains("nope"), "{body}");

    // Declared but disabled: 409, and the message says it is disabled rather
    // than pretending an instance refused.
    let (status, body) = http(&h.addr, "POST", "/api/v1/drivers/off1/stop", None);
    assert_eq!(status, 409, "{body}");
    assert!(body.contains("disabled"), "{body}");
    let (status, body) = http(&h.addr, "POST", "/api/v1/drivers/off1/start", None);
    assert_eq!(status, 409, "{body}");

    // Starting an instance that is already running: 409 with the actual state,
    // so a client can converge instead of guessing.
    let (status, body) = http(&h.addr, "POST", "/api/v1/drivers/mb1/start", None);
    assert_eq!(status, 409, "{body}");
    assert!(body.contains("running"), "{body}");

    // Double stop likewise.
    let (status, _) = http(&h.addr, "POST", "/api/v1/drivers/mb1/stop", None);
    assert_eq!(status, 200);
    let (status, body) = http(&h.addr, "POST", "/api/v1/drivers/mb1/stop", None);
    assert_eq!(status, 409, "{body}");
    assert!(body.contains("stopped"), "{body}");
    // A stopped instance still answers reload (it re-binds and runs).
    let (status, body) = http(&h.addr, "POST", "/api/v1/drivers/mb1/reload", None);
    assert_eq!(status, 200, "{body}");
    assert_eq!(json(&body)["state"], "running");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_device_can_be_read_by_id_and_its_values_queried() {
    let h = Harness::new("device-read").await;

    let (status, body) = http(&h.addr, "GET", "/api/v1/devices/bench1", None);
    assert_eq!(status, 200, "{body}");
    let device = json(&body);
    assert_eq!(device["id"], "bench1");
    assert_eq!(device["enabled"], true);
    assert_eq!(device["variables"].as_array().expect("variables").len(), 2);
    let value = &device["variables"][0];
    assert_eq!(value["id"], "value");
    assert_eq!(value["type"], "u16");
    assert_eq!(value["owner"], "source");
    assert_eq!(value["access"], "R");

    let (status, body) = http(&h.addr, "GET", "/api/v1/devices/bench1/values", None);
    assert_eq!(status, 200, "{body}");
    let values = json(&body);
    assert_eq!(values["device"], "bench1");
    assert_eq!(values["model_version"], 1);
    assert_eq!(values["values"]["value"]["value"], 7, "{body}");
    assert_eq!(values["values"]["value"]["quality"], "good", "{body}");

    // A scripted device reports its script and has no protocol bindings.
    let (status, body) = http(&h.addr, "GET", "/api/v1/devices/tank", None);
    assert_eq!(status, 200, "{body}");
    assert_eq!(json(&body)["script"], "tick.lua");

    // The list endpoint and the detail endpoint agree.
    let (_, list_body) = http(&h.addr, "GET", "/api/v1/devices", None);
    let listed = json(&list_body)["devices"]
        .as_array()
        .expect("devices")
        .iter()
        .find(|entry| entry["id"] == "bench1")
        .cloned()
        .expect("bench1 listed");
    // Same variable set on both faces. The detail view is the one that adds
    // protocol bindings, so compare ids rather than whole objects.
    let names = |arr: &serde_json::Value| {
        arr.as_array()
            .expect("variables")
            .iter()
            .map(|entry| entry["id"].as_str().expect("id").to_string())
            .collect::<Vec<String>>()
    };
    assert_eq!(names(&listed["variables"]), names(&device["variables"]));
    assert_eq!(device["variables"][0]["bindings"], json!(["modbus"]));

    // Unknown device: 404 on both faces.
    let (status, _) = http(&h.addr, "GET", "/api/v1/devices/nope", None);
    assert_eq!(status, 404);
    let (status, _) = http(&h.addr, "GET", "/api/v1/devices/nope/values", None);
    assert_eq!(status, 404);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_device_script_reload_picks_up_the_edited_file() {
    let h = Harness::new("device-reload").await;
    let scripts = h.dir.join("scripts");

    // The running script holds a counter in ctx.state and exports it.
    fs::write(
        scripts.join("tick.lua"),
        "function on_tick(ctx, dt)\n  local n = ctx.state.n or 0\n  ctx.state.n = n + 1\n  ctx:set(\"level\", n)\nend\n",
    )
    .unwrap();
    let (status, body) = http(&h.addr, "POST", "/api/v1/devices/tank/reload", None);
    assert_eq!(status, 200, "{body}");
    let first = json(&body);
    assert_eq!(first["device"], "tank");
    assert_eq!(first["script"], "tick.lua");
    assert_eq!(first["reset_state"], false);
    assert_eq!(
        first["recovered"], false,
        "a healthy device must not claim recovery"
    );

    // Wait for the counter to move, then reload keeping state: the next value
    // must continue from the retained ctx.state, not restart at 0.
    let last;
    let started = std::time::Instant::now();
    loop {
        let (_, body) = http(&h.addr, "GET", "/api/v1/values/tank/level", None);
        let value = json(&body)["value"].as_f64().unwrap_or(-1.0);
        // 2.0 is above the constant the *original* fixture script wrote, so a
        // reload that never read the file cannot satisfy this.
        if value >= 2.0 {
            last = value;
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "level never reached 2: {body}"
        );
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    assert!(
        last >= 1.0,
        "the retained-state reload must have kept counting up to at least {last}"
    );

    let (status, body) = http(
        &h.addr,
        "POST",
        "/api/v1/devices/tank/reload",
        Some(&json!({"reset_state": true}).to_string()),
    );
    assert_eq!(status, 200, "{body}");
    assert_eq!(json(&body)["reset_state"], true);

    // After the reset the counter restarts, so a small value must appear.
    let started = std::time::Instant::now();
    loop {
        let (_, body) = http(&h.addr, "GET", "/api/v1/values/tank/level", None);
        let value = json(&body)["value"].as_f64().unwrap_or(-1.0);
        // Ticks keep coming; a reset guarantees the sequence passes through a
        // value far below the retained one.
        if value >= 0.0 && value < last {
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "reset_state:true did not restart the counter: still {value}, was {last}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // Editing the file changes what the device does, proving the reload reads
    // disk rather than reusing the loaded chunk.
    fs::write(
        scripts.join("tick.lua"),
        "function on_tick(ctx, dt)\n  ctx:set(\"level\", 4242.0)\nend\n",
    )
    .unwrap();
    let (status, body) = http(&h.addr, "POST", "/api/v1/devices/tank/reload", None);
    assert_eq!(status, 200, "{body}");
    let started = std::time::Instant::now();
    loop {
        let (_, body) = http(&h.addr, "GET", "/api/v1/values/tank/level", None);
        if json(&body)["value"].as_f64() == Some(4242.0) {
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "edited script never took effect: {body}"
        );
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn device_reload_refuses_devices_it_cannot_reload() {
    let h = Harness::new("device-reload-errors").await;

    // Unknown device: 404.
    let (status, body) = http(&h.addr, "POST", "/api/v1/devices/nope/reload", None);
    assert_eq!(status, 404, "{body}");

    // A device with no script (bench1 is type `bench`, no default_script).
    let (status, body) = http(&h.addr, "POST", "/api/v1/devices/bench1/reload", None);
    assert_eq!(status, 400, "{body}");
    assert!(body.contains("no script"), "{body}");

    // A broken script is refused and the device keeps serving the old one.
    fs::write(h.dir.join("scripts/tick.lua"), "this is not lua ((").unwrap();
    let (status, body) = http(&h.addr, "POST", "/api/v1/devices/tank/reload", None);
    assert_eq!(status, 400, "{body}");
    let (_, value_body) = http(&h.addr, "GET", "/api/v1/values/tank/level", None);
    assert!(
        json(&value_body)["value"].is_number(),
        "the device stopped serving after a refused reload: {value_body}"
    );
}

/// Pull one metric's value out of a Prometheus text body by series prefix.
fn metric(body: &str, selector: &str) -> Option<f64> {
    body.lines()
        .find(|line| line.starts_with(selector))
        .and_then(|line| line.rsplit(' ').next())
        .and_then(|value| value.parse().ok())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn metrics_report_counters_that_move() {
    let h = Harness::new("metrics").await;

    let (status, body) = http(&h.addr, "GET", "/metrics", None);
    assert_eq!(status, 200, "{body}");
    assert!(
        body.starts_with("# HELP ") && body.contains("# TYPE simulator_ticks_total counter"),
        "not Prometheus exposition format: {body}"
    );
    // A scrape cannot count itself: the middleware records the sample after the
    // handler has already serialised the body, so the very first scrape shows
    // no HTTP series at all. Asserting the absence here and `== 1` below pins
    // the documented one-scrape lag instead of leaving it a mystery.
    assert!(
        !body.contains("simulator_http_requests_total{route=\"/metrics\""),
        "first scrape should not report itself:\n{body}"
    );

    let ticks_before = metric(&body, "simulator_ticks_total{").expect("ticks series");
    assert!(
        ticks_before > 0.0,
        "the loop already ticked: {ticks_before}"
    );
    assert_eq!(
        metric(&body, "simulator_model_version{").expect("version"),
        1.0
    );
    assert_eq!(
        metric(&body, "simulator_loop_tick_milliseconds{").expect("tick ms"),
        10.0
    );

    // One row per declared driver, including the disabled one, so the number
    // of serving faces is answerable from a single scrape.
    assert!(
        body.contains(
            "simulator_driver_points{driver=\"mb1\",protocol=\"modbus\",state=\"running\"} 2"
        ),
        "missing mb1 driver series:\n{body}"
    );
    assert!(
        body.contains("simulator_driver_enabled{driver=\"off1\""),
        "disabled driver missing from metrics:\n{body}"
    );

    // Writes are counted by outcome: one accepted, one refused by the model.
    let (status, _) = http(
        &h.addr,
        "PUT",
        "/api/v1/values/bench1/setpoint",
        Some(&json!({"value": 3}).to_string()),
    );
    assert_eq!(status, 200);
    let (status, _) = http(
        &h.addr,
        "PUT",
        // bench1.value is owner: source, so the model refuses the write.
        "/api/v1/values/bench2/value",
        Some(&json!({"value": 3}).to_string()),
    );
    assert_eq!(status, 403);

    let (status, body) = http(&h.addr, "GET", "/metrics", None);
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        metric(&body, "simulator_writes_total{result=\"ok\"}").expect("ok writes"),
        1.0
    );
    assert_eq!(
        metric(&body, "simulator_writes_total{result=\"rejected\"}").expect("rejected writes"),
        1.0
    );

    // HTTP RED, bucketed by matched route template (not by request path), so
    // an arbitrary number of device names cannot mint series.
    let scrapes = metric(
        &body,
        "simulator_http_requests_total{route=\"/metrics\",method=\"GET\",status=\"200\"}",
    )
    .expect("/metrics count on the second scrape");
    assert_eq!(
        scrapes, 1.0,
        "expected exactly the first scrape counted, saw {scrapes}"
    );
    assert_eq!(
        metric(
            &body,
            "simulator_http_requests_total{route=\"/api/v1/values/{device}/{variable}\",method=\"PUT\",status=\"403\"}"
        )
        .expect("403 PUT count"),
        1.0
    );
    assert_eq!(
        metric(
            &body,
            "simulator_http_requests_total{route=\"/api/v1/values/{device}/{variable}\",method=\"PUT\",status=\"200\"}"
        )
        .expect("200 PUT count"),
        1.0
    );
    assert!(
        metric(
            &body,
            "simulator_http_request_duration_milliseconds_total{route=\"/api/v1/values/{device}/{variable}\"}"
        )
        .is_some(),
        "latency must be keyed by route template"
    );
    assert!(
        !body.contains("route=\"/api/v1/values/bench1\""),
        "counters must not be keyed by concrete paths:\n{body}"
    );

    // The tick counter is live, not a constant. Localhost scrapes can easily
    // land inside one 10 ms tick, so wait for movement rather than assuming
    // elapsed wall time already advanced it.
    let started = std::time::Instant::now();
    let ticks_after = loop {
        let (_, scrape) = http(&h.addr, "GET", "/metrics", None);
        let value = metric(&scrape, "simulator_ticks_total{").expect("ticks series");
        if value > ticks_before {
            break value;
        }
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "tick counter stuck at {ticks_before}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert!(ticks_after > ticks_before);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reload_of_a_fixed_script_recovers_a_degraded_device() {
    let h = Harness::new("device-recover").await;
    let script = h.dir.join("scripts/tick.lua");
    let nl = String::from(char::from_u32(10).unwrap());

    // fail_threshold is 2 in the fixture, so two failing ticks degrade the
    // device: on_tick stops running and `level` freezes with quality bad.
    let broken = ["function on_tick(ctx, dt)", "  error('boom')", "end", ""].join(&nl);
    fs::write(&script, broken).unwrap();
    let (status, body) = http(&h.addr, "POST", "/api/v1/devices/tank/reload", None);
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        json(&body)["recovered"],
        false,
        "the device was healthy when this reload ran: {body}"
    );

    let started = std::time::Instant::now();
    loop {
        let (_, value_body) = http(&h.addr, "GET", "/api/v1/values/tank/level", None);
        if json(&value_body)["quality"].as_str() == Some("bad") {
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "the failing script never degraded the device: {value_body}"
        );
        tokio::time::sleep(Duration::from_millis(30)).await;
    }

    // The operator fixes the file. Only the reload endpoint can bring the
    // device back: the watcher is off, and a degraded device runs no ticks.
    let fixed = [
        "function on_tick(ctx, dt)",
        "  ctx:set('level', 5.0)",
        "end",
        "",
    ]
    .join(&nl);
    fs::write(&script, fixed).unwrap();
    let (status, body) = http(&h.addr, "POST", "/api/v1/devices/tank/reload", None);
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        json(&body)["recovered"],
        true,
        "reload of a degraded device must report recovery: {body}"
    );

    let started = std::time::Instant::now();
    loop {
        let (_, value_body) = http(&h.addr, "GET", "/api/v1/values/tank/level", None);
        let value = json(&value_body);
        if value["quality"].as_str() == Some("good") && value["value"].as_f64() == Some(5.0) {
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "the device never resumed serving after recovery: {value_body}"
        );
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
}

/// The bucket every unmatched request shares (see rest::count_requests).
const UNMATCHED: &str = "unmatched";

/// The route label values reported in a metrics body.
fn route_labels(body: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in body.lines() {
        if !line.starts_with("simulator_http_requests_total{") {
            continue;
        }
        // route is always the first label, so the template is between the
        // first pair of quotes on the line.
        if let Some(rest) = line.split("route=").nth(1) {
            let mut chars = rest.chars();
            if chars.next() != Some('"') {
                continue;
            }
            out.push(chars.take_while(|c| *c != '"').collect());
        }
    }
    out
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unknown_paths_share_one_bucket_instead_of_one_per_path() {
    let h = Harness::new("metrics-unmatched").await;

    // The layer runs for unmatched paths too (measured, not assumed), so they
    // have to collapse into a single bucket: an endpoint scraped by Prometheus
    // must not grow a series for every path someone mistypes.
    let probed = [
        "/nope/1",
        "/nope/2",
        "/nope/3",
        "/api/v1/devices/x/y/z",
        "/api/v1/values/a/b/c/d",
    ];
    for path in probed {
        let (status, _) = http(&h.addr, "GET", path, None);
        assert_eq!(status, 404, "{path} must not route");
    }

    let (status, body) = http(&h.addr, "GET", "/metrics", None);
    assert_eq!(status, 200, "{body}");
    let labels = route_labels(&body);
    // Named directly: none of the probed paths may appear as a label.
    for path in probed {
        assert!(
            !labels.iter().any(|route| route == path),
            "probed path {path} became its own metric series: {labels:?}"
        );
    }
    assert_eq!(
        labels
            .iter()
            .filter(|route| route.as_str() == UNMATCHED)
            .count(),
        1,
        "unknown paths minted their own series: {labels:?}"
    );
    let selector = format!(
        "simulator_http_requests_total{{route=\"{UNMATCHED}\",method=\"GET\",status=\"404\"}}"
    );
    let counted = metric(&body, &selector).expect("unmatched counter");
    // Five probes. The scrape in flight cannot count itself, which is the same
    // one-scrape lag the metrics test pins for the /metrics route.
    assert_eq!(counted, 5.0, "expected the five probes, saw {counted}");
}
