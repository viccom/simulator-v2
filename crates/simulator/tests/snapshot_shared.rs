//! `SimulationState::snapshot()` must hand out a shared `Arc` instead of
//! deep-cloning the whole snapshot on every call.
//!
//! `SimulationState::value()` used to call `snapshot()`, so reading one point
//! copied every point in the plant. That made OPC UA address-space build and
//! IEC 104 change scans O(N^2) and single-node reads O(N).

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::thread::sleep;
use std::time::{Duration, Instant};

use sim_core::model::Model;
use sim_core::value::Value;
use simulator::SimulationHandle;

fn temp_project(name: &str, body: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "simulator-v2-snapshot-shared-{}-{name}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("plant.yaml"), body).unwrap();
    dir.join("plant.yaml")
}

fn model(tick_ms: u64) -> Arc<Model> {
    let body = format!(
        r#"
version: 1
plant: {{ id: snapshot-shared }}
simulation: {{ tick_ms: {tick_ms}, clock: real, epoch_ms: 0 }}
rest: {{ enabled: false }}
device_types:
  bench:
    variables:
      - {{ id: value, type: u16, kind: measurement, access: R, owner: source, default: 7,
          source: {{ constant: {{ value: 7 }} }} }}
devices:
  - {{ id: dev1, type: bench }}
"#
    );
    let path = temp_project(&format!("tick-{tick_ms}"), &body);
    Arc::new(Model::load(&path).unwrap())
}

#[test]
fn reads_between_ticks_share_one_snapshot_allocation() {
    let handle = SimulationHandle::new(model(1000)).unwrap();
    let state = handle.state();
    let a = state.snapshot();
    let b = state.snapshot();
    assert!(
        Arc::ptr_eq(&a, &b),
        "two reads without a publish must share the same snapshot allocation"
    );
    assert_eq!(
        state.value("dev1", "value").map(|v| v.value),
        Some(Value::UInt(7)),
        "value() must read the point from the shared snapshot"
    );
}

#[test]
fn a_tick_publishes_a_new_snapshot_allocation() {
    let handle = SimulationHandle::new(model(20)).unwrap();
    let state = handle.state();
    let before = state.snapshot();
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        let current = state.snapshot();
        if !Arc::ptr_eq(&before, &current) {
            return;
        }
        sleep(Duration::from_millis(5));
    }
    panic!("the simulation loop must publish a fresh snapshot each tick");
}
