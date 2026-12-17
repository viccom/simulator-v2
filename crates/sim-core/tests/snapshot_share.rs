//! `DeviceSnapshot` must share its variable table and name index across ticks,
//! and `get` must resolve a variable by name without scanning.
//!
//! Both are load-bearing for the protocol faces: OPC UA reads one point per
//! node and IEC 104 walks every point each push cycle, so a per-read snapshot
//! rebuild turned those paths into O(N^2).

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use sim_core::model::Model;
use sim_core::runtime::Runtime;
use sim_core::value::Value;

fn temp_project(name: &str, body: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "simulator-v2-snapshot-{}-{name}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("plant.yaml"), body).unwrap();
    dir.join("plant.yaml")
}

fn model(name: &str) -> Arc<Model> {
    let body = r#"
version: 1
plant: { id: snapshot-share }
simulation: { tick_ms: 20, clock: virtual, epoch_ms: 0 }
rest: { enabled: false }
device_types:
  bench:
    variables:
      - { id: first, type: f32, kind: measurement, access: R, owner: source, default: 1.0,
          source: { constant: { value: 1.0 } } }
      - { id: middle, type: u16, kind: measurement, access: R, owner: source, default: 2,
          source: { constant: { value: 2 } } }
      - { id: last, type: bool, kind: status, access: R, owner: source, default: false,
          source: { constant: { value: false } } }
devices:
  - { id: dev1, type: bench }
"#;
    let path = temp_project(name, body);
    Arc::new(Model::load(&path).unwrap())
}

#[test]
fn consecutive_snapshots_share_the_variable_table() {
    let runtime = Runtime::new(model("share")).unwrap();
    let first = runtime.snapshot();
    let second = runtime.snapshot();
    assert!(
        Arc::ptr_eq(
            &first.devices["dev1"].variable_ids,
            &second.devices["dev1"].variable_ids
        ),
        "the variable id table must be shared across ticks, not rebuilt per snapshot"
    );
}

#[test]
fn device_snapshot_get_reads_first_middle_and_last_variable() {
    let runtime = Runtime::new(model("get")).unwrap();
    let snap = runtime.snapshot();
    let dev = &snap.devices["dev1"];
    assert_eq!(
        dev.get("first").map(|v| v.value.clone()),
        Some(Value::Float(1.0))
    );
    assert_eq!(
        dev.get("middle").map(|v| v.value.clone()),
        Some(Value::UInt(2))
    );
    assert_eq!(
        dev.get("last").map(|v| v.value.clone()),
        Some(Value::Bool(false))
    );
    assert!(dev.get("missing").is_none());
}
