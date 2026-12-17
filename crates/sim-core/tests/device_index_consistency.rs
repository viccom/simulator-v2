//! `DeviceRuntime` keeps three per-variable structures in parallel, and D105 made
//! the script write path trust `ScriptWrite::index` instead of re-resolving the
//! variable name.
//!
//! That is only safe while all three agree about order:
//!
//! * `Device::variables` (the model, and the source of `owner`/`data_type`),
//! * `DeviceRuntime::values` / `sources` (the live values),
//! * `DeviceRuntime::variable_ids` / `variable_index` (what the protocol faces and
//!   the published snapshot read through).
//!
//! If they ever drift, a write addressed by index lands in the wrong slot and the
//! name in the same record still looks valid — nothing downstream would notice. So
//! the invariant is pinned here, at the place that builds all of them.

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use sim_core::model::Model;
use sim_core::runtime::Runtime;
use sim_core::value::Value;
use sim_core::write::ScriptWrite;

/// Declaration order is deliberately **not** alphabetical (`zeta, alpha, beta,
/// gamma, omega`): a fixture in sorted order would pass even if something sorted
/// the id table. `beta` carries a device-level override and `omega` a different
/// tick, so order also survives the merge path.
const PLANT: &str = r#"
version: 1
plant: { id: index-consistency }
simulation: { tick_ms: 20, clock: virtual, epoch_ms: 0 }
rest: { enabled: false }
device_types:
  bench:
    variables:
      - { id: zeta, type: f32, kind: measurement, access: R, owner: source, default: 1.0,
          source: { constant: { value: 1.0 } } }
      - { id: alpha, type: u16, kind: measurement, access: R, owner: source, default: 2,
          source: { constant: { value: 2 } } }
      - { id: beta, type: bool, kind: status, access: R, owner: script, default: false }
      - { id: gamma, type: f32, kind: measurement, access: R, owner: script, default: 4.0 }
      - { id: omega, type: f32, kind: control, access: RW, owner: client, default: 5.0 }
devices:
  - id: dev1
    type: bench
    overrides:
      alpha: { default: 22 }
  - id: dev2
    type: bench
    tick_ms: 40
"#;

fn temp_project(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "simulator-v2-index-consistency-{}-{name}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("plant.yaml"), PLANT).unwrap();
    dir.join("plant.yaml")
}

fn runtime(name: &str) -> (Runtime, PathBuf) {
    let path = temp_project(name);
    let model = Arc::new(Model::load(&path).unwrap());
    (Runtime::new(model).unwrap(), path)
}

#[test]
fn every_device_keeps_ids_values_and_defs_in_the_same_order() {
    let (runtime, path) = runtime("order");
    assert_eq!(runtime.devices.len(), 2);
    for device in runtime.devices.values() {
        let defs = &device.device.variables;
        assert_eq!(device.variable_ids.len(), defs.len());
        assert_eq!(device.values.len(), defs.len());
        assert_eq!(device.sources.len(), defs.len());
        for (index, def) in defs.iter().enumerate() {
            assert_eq!(
                device.variable_ids[index], def.id,
                "{}: variable_ids[{}] must be the id declared at position {index}",
                device.device.id, index
            );
            assert_eq!(
                device.variable_index.get(&def.id),
                Some(&index),
                "{}: variable_index must resolve {} to {index}",
                device.device.id,
                def.id
            );
            // The default travels with the definition, so values[index] is the
            // slot for def.id. A wrong order here would silently mis-place it.
            let expected = def.default.clone().unwrap_or(Value::Null);
            assert_eq!(
                device.values[index].value, expected,
                "{}: values[{}] must belong to {}",
                device.device.id, index, def.id
            );
        }
        assert_eq!(device.variable_index.len(), defs.len());
    }
    let _ = fs::remove_dir_all(path.parent().unwrap());
}

#[test]
fn a_device_override_does_not_reorder_the_index() {
    let (runtime, path) = runtime("override");
    let overridden = &runtime.devices["dev1"];
    let plain = &runtime.devices["dev2"];
    assert_eq!(
        overridden.variable_ids.as_slice(),
        vec![
            "zeta".to_string(),
            "alpha".to_string(),
            "beta".to_string(),
            "gamma".to_string(),
            "omega".to_string()
        ]
        .as_slice(),
        "the id table must keep declaration order, not sorted order"
    );
    assert_eq!(
        overridden.variable_ids, plain.variable_ids,
        "a variable override changes a value, never the declaration order"
    );
    assert_eq!(
        overridden.variable_index, plain.variable_index,
        "the name index must track the same order"
    );
    let index = overridden.variable_index["alpha"];
    assert_eq!(overridden.variable_ids[index], "alpha");
    assert_eq!(overridden.values[index].value, Value::UInt(22));
    let _ = fs::remove_dir_all(path.parent().unwrap());
}

#[test]
fn the_published_snapshot_shares_ids_and_resolves_names_to_the_same_slot() {
    let (runtime, path) = runtime("snapshot");
    let device = &runtime.devices["dev1"];
    let snapshot = runtime.snapshot_device("dev1").unwrap();
    assert!(
        Arc::ptr_eq(&device.variable_ids, &snapshot.variable_ids),
        "the snapshot must reuse the model-time id table, not rebuild it"
    );
    assert_eq!(snapshot.values.len(), device.values.len());
    for (index, id) in device.variable_ids.iter().enumerate() {
        let by_name = snapshot.get(id).unwrap();
        let by_index = &snapshot.values[index];
        assert!(
            std::ptr::eq(by_name, by_index),
            "{id}: name lookup and index lookup must land on the same slot"
        );
    }

    let full = runtime.snapshot();
    let from_full = &full.devices["dev1"];
    assert!(
        Arc::ptr_eq(&device.variable_ids, &from_full.variable_ids),
        "the whole-plant snapshot must share the same id table"
    );
    assert_eq!(from_full.device_id, "dev1");
    let _ = fs::remove_dir_all(path.parent().unwrap());
}

#[test]
fn runtime_lookups_and_the_script_write_path_agree_on_every_slot() {
    let (mut runtime, path) = runtime("lookups");
    let ids: Vec<String> = runtime.devices["dev1"]
        .variable_ids
        .iter()
        .cloned()
        .collect();
    let types: Vec<_> = ids
        .iter()
        .map(|id| runtime.type_of("dev1", id).unwrap())
        .collect();

    // Write every script-owned variable by index, with the name that belongs to
    // that index, and check the value/quality arrive where `value()` reads them.
    let writes: Vec<ScriptWrite> = ids
        .iter()
        .enumerate()
        .filter(|(_, id)| id.as_str() == "beta" || id.as_str() == "gamma")
        .map(|(index, id)| ScriptWrite {
            index,
            variable: id.clone(),
            // `c` is bool and `d` is f32: each write carries the value its own
            // declared type accepts, so a mis-paired index fails coercion
            // instead of landing in the wrong slot.
            value: if id == "beta" {
                Value::Bool(true)
            } else {
                Value::Float(44.0)
            },
            quality: None,
            reason: None,
        })
        .collect();
    assert_eq!(writes.len(), 2);
    runtime.apply_script_writes("dev1", writes).unwrap();

    // The snapshot is a per-tick copy of `values`, so compare by value here; the
    // "same slot" pointer identity is pinned inside one snapshot by the previous
    // test. What this asserts is that name-keyed lookups and index-keyed writes
    // address the *same* variable.
    let snapshot = runtime.snapshot_device("dev1").unwrap();
    for (index, id) in ids.iter().enumerate() {
        let by_name = runtime.value("dev1", id).unwrap();
        assert_eq!(
            by_name, &snapshot.values[index],
            "{id}: value() and values[{index}] must describe the same variable"
        );
        assert_eq!(runtime.type_of("dev1", id).unwrap(), types[index]);
    }
    assert_eq!(snapshot.get("gamma").unwrap().value, Value::Float(44.0));
    assert_eq!(snapshot.get("beta").unwrap().value, Value::Bool(true));
    // The client-owned variable was not touched by the script batch.
    assert_eq!(snapshot.get("omega").unwrap().value, Value::Float(5.0));
    let _ = fs::remove_dir_all(path.parent().unwrap());
}
