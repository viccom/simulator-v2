//! hmi-studio-v2 demo screens are driven by two single-device Lua causal
//! models. These tests pin the causal chains the screens rely on:
//! pump command -> flow/power, backwash -> filter flow/dp, dosing ->
//! chlorine, and the PV model's noon output / storage behaviour.
//!
//! The plant uses `clock: real`, so the assertions are about direction and
//! magnitude rather than exact integration results.

use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use sim_core::model::Model;
use sim_core::value::Value as Scalar;
use sim_lua::runtime::LuaRuntime;
use simulator::manager::DriverManager;
use simulator::rest::RestServer;

fn repo_root() -> PathBuf {
    let mut path = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    path.pop();
    path.pop();
    path
}

struct Harness {
    manager: Arc<Mutex<DriverManager>>,
    rest: RestServer,
    addr: String,
}

impl Harness {
    /// The example binds REST to 28080 for the demo package; tests rewrite it
    /// to an ephemeral port so cases can run in parallel and never collide
    /// with a running demo instance.
    fn new() -> Self {
        let source = repo_root().join("examples/plant-demo.yaml");
        let text = fs::read_to_string(&source).unwrap();
        let text = text
            .lines()
            .map(|line| {
                if line.trim_start().starts_with("bind: \"127.0.0.1:28080\"") {
                    "  bind: \"127.0.0.1:0\"".to_string()
                } else {
                    line.to_string()
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        let dir = std::env::temp_dir().join(format!(
            "simulator-v2-hmi-causal-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(dir.join("scripts")).unwrap();
        let path = dir.join("plant-demo.yaml");
        fs::write(&path, text).unwrap();
        fs::copy(
            repo_root().join("examples/scripts/plant_demo.lua"),
            dir.join("scripts/plant_demo.lua"),
        )
        .unwrap();
        fs::copy(
            repo_root().join("examples/scripts/pv_model.lua"),
            dir.join("scripts/pv_model.lua"),
        )
        .unwrap();
        let model = Arc::new(Model::load(&path).unwrap());
        let manager = Arc::new(Mutex::new(DriverManager::start(model.clone()).unwrap()));
        let mut rest = RestServer::bind(&model).unwrap();
        let addr = rest.bind_addr().to_string();
        rest.start(manager.clone()).unwrap();
        Self {
            manager,
            rest,
            addr,
        }
    }

    fn value(&self, device: &str, tag: &str) -> serde_json::Value {
        let (status, body) = http(
            &self.addr,
            "GET",
            &format!("/api/v1/values/{device}/{tag}"),
            None,
        );
        assert_eq!(status, 200, "{body}");
        let parsed: serde_json::Value = serde_json::from_str(&body).unwrap();
        parsed["value"].clone()
    }

    fn command(&self, tag: &str, value: serde_json::Value) {
        let body = serde_json::json!({
            "instance": "simulator-v2",
            "devid": "plant_demo",
            "cmd": "write",
            "data": serde_json::to_string(&serde_json::json!({"tag": tag, "value": value})).unwrap(),
        });
        let (status, response) = http(
            &self.addr,
            "POST",
            "/api/v1/hmi/command/send",
            Some(&body.to_string()),
        );
        assert_eq!(status, 200, "{response}");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&response).unwrap()["status"],
            "ok"
        );
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.rest.stop();
        self.manager
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .stop();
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

fn number(value: serde_json::Value) -> f64 {
    value.as_f64().unwrap()
}

/// Poll a numeric point until the predicate holds; the model is real-time, so
/// integration results need a bounded wait instead of a fixed sleep.
async fn wait_for(harness: &Harness, device: &str, tag: &str, done: impl Fn(f64) -> bool) {
    let deadline = std::time::Instant::now() + Duration::from_secs(8);
    loop {
        let value = number(harness.value(device, tag));
        if done(value) {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "{device}.{tag} did not reach the expected value in time (last {value})"
        );
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn water_plant_pump_command_drives_flow_and_power() {
    let harness = Harness::new();
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(number(harness.value("plant_demo", "pump_run")), 0.0);

    harness.command("pump_run", serde_json::json!(1));
    wait_for(&harness, "plant_demo", "pump_run", |value| value == 1.0).await;
    wait_for(&harness, "plant_demo", "pump_flow", |value| value > 80.0).await;

    assert_eq!(number(harness.value("plant_demo", "pump_mode")), 1.0);
    assert_eq!(number(harness.value("plant_demo", "pump_power_kw")), 2.2);
    // Energy is rounded to 0.01 kWh; a few seconds of a 2.2 kW pump is below
    // that resolution, so assert it stays non-negative instead of positive.
    assert!(number(harness.value("plant_demo", "pump_energy_kwh")) >= 0.0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn water_plant_auto_setpoint_scripts_pump_run_from_pi() {
    let harness = Harness::new();
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(number(harness.value("plant_demo", "pump_mode")), 0.0);
    assert_eq!(number(harness.value("plant_demo", "pump_run")), 0.0);

    harness.command("tank_setpoint", serde_json::json!(80));
    wait_for(&harness, "plant_demo", "pump_run", |value| value == 1.0).await;
    assert_eq!(number(harness.value("plant_demo", "pump_mode")), 0.0);
    wait_for(&harness, "plant_demo", "pump_flow", |value| value > 10.0).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn water_plant_backwash_cuts_filter_flow_and_lowers_dp() {
    let harness = Harness::new();
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let dp_before = number(harness.value("plant_demo", "filter_dp"));
    let flow_before = number(harness.value("plant_demo", "filter_flow"));
    assert!(
        flow_before > 0.0,
        "filter should pass water before backwash"
    );

    harness.command("filter_backwash", serde_json::json!(1));
    tokio::time::sleep(Duration::from_millis(900)).await;

    assert_eq!(
        number(harness.value("plant_demo", "filter_backwashing")),
        1.0
    );
    assert_eq!(number(harness.value("plant_demo", "filter_flow")), 0.0);
    assert!(
        number(harness.value("plant_demo", "filter_dp")) <= dp_before,
        "backwash must not increase filter dp"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn water_plant_chlorine_decays_but_never_collapses_during_backwash() {
    let harness = Harness::new();
    tokio::time::sleep(Duration::from_millis(600)).await;
    harness.command("filter_backwash", serde_json::json!(1));
    wait_for(&harness, "plant_demo", "filter_backwashing", |value| {
        value == 1.0
    })
    .await;
    tokio::time::sleep(Duration::from_millis(800)).await;

    let chlorine = number(harness.value("plant_demo", "clear_chlorine"));
    assert!(
        chlorine > 0.05,
        "chlorine decays slowly during backwash, it must not collapse to zero: {chlorine}"
    );

    harness.command("filter_backwash", serde_json::json!(0));
    harness.command("dose_speed", serde_json::json!(100));
    wait_for(&harness, "plant_demo", "dose_flow", |value| value == 0.5).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn water_plant_supply_speed_and_setpoint_drive_mode() {
    let harness = Harness::new();
    tokio::time::sleep(Duration::from_millis(300)).await;

    harness.command("supply_speed", serde_json::json!(55));
    wait_for(&harness, "plant_demo", "supply_speed", |value| {
        (value - 55.0).abs() < 0.6
    })
    .await;
    wait_for(&harness, "plant_demo", "supply_mode", |value| value == 1.0).await;
    wait_for(&harness, "plant_demo", "supply_pressure", |value| {
        value > 1.5
    })
    .await;

    harness.command("supply_setpoint", serde_json::json!(4.0));
    wait_for(&harness, "plant_demo", "supply_mode", |value| value == 0.0).await;
    assert!((number(harness.value("plant_demo", "supply_setpoint")) - 4.0).abs() < 0.01);
    wait_for(&harness, "plant_demo", "supply_pressure", |value| {
        value > 2.5
    })
    .await;
}

/// The wall-clock phase is injected at noon here so the assertion stays
/// repeatable; the REST harness above would otherwise depend on when the test
/// runs (see `demo_time_injection.rs` for the 21:00/09:00/midnight cases).
#[test]
fn solar_pv_model_produces_noon_output_and_storage() {
    let model = Arc::new(Model::load(repo_root().join("examples/plant-demo.yaml")).unwrap());
    let runtime = LuaRuntime::new_with_local_day_sec(model, Some(12 * 3600)).unwrap();
    let snapshot = runtime.snapshot();
    let pv = &snapshot.devices["pv_model"];
    let number = |tag: &str| match &pv.get(tag).unwrap().value {
        Scalar::Float(value) => *value,
        Scalar::UInt(value) => *value as f64,
        other => panic!("{tag} is not numeric: {other:?}"),
    };

    assert_eq!(number("irradiance"), 1000.0);
    assert!(
        number("ac_total_kw") > 800.0,
        "eight inverters at noon should be near their AC ceiling"
    );
    assert!(
        number("ac_total_kw") <= 920.0,
        "inverter AC output is capped at 8 x 115 kW"
    );
    assert_eq!(number("inv1_kw"), number("inv8_kw"));
    assert_eq!(number("inv1_load_status"), 1.0);
    assert_eq!(number("inv1_fault"), 0.0);
    assert!(number("energy_today") > 0.0);
    assert!(number("pr") > 0.0);

    let battery = number("battery_power_w");
    assert!(battery > 0.0, "excess PV should charge the battery at noon");
    assert_eq!(number("bat_state"), 1.0);
    let soc = number("soc");
    assert!(
        (60.0..=95.0).contains(&soc),
        "charging at noon must keep SOC inside the 10-95% window: {soc}"
    );
    assert_eq!(number("ess_online"), 1.0);
    assert!(
        number("grid_kw") > 0.0,
        "remaining PV after aux load and charging is exported"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_demo_point_is_good_quality() {
    let harness = Harness::new();
    tokio::time::sleep(Duration::from_millis(1200)).await;
    for (device, minimum) in [("plant_demo", 24), ("pv_model", 100)] {
        let (status, body) = http(
            &harness.addr,
            "GET",
            &format!("/api/v1/devices/{device}/values"),
            None,
        );
        assert_eq!(status, 200, "{body}");
        let values: serde_json::Value = serde_json::from_str(&body).unwrap();
        let values = values["values"].as_object().unwrap();
        assert!(
            values.len() >= minimum,
            "{device} has {} points",
            values.len()
        );
        let bad: Vec<&String> = values
            .iter()
            .filter(|(_, value)| value["quality"] != "good")
            .map(|(tag, _)| tag)
            .collect();
        assert!(bad.is_empty(), "{device} has degraded points: {bad:?}");
    }
    // The example must stay valid for `simulator check` and for the demo package.
    let source = repo_root().join("examples/plant-demo.yaml");
    let text = fs::read_to_string(&source).unwrap();
    assert!(
        text.contains("plant_demo"),
        "example must expose the water causal device"
    );
    assert!(
        text.contains("pv_model"),
        "example must expose the PV causal device"
    );
}
