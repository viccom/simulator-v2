//! `ScriptWrite` carries both the variable id and its model index.
//!
//! The Lua runtime resolves the id once in `ctx:set`; the core must then apply
//! the write by index, without scanning every variable name again. These cases
//! pin that contract and the two rejection paths.

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use sim_core::model::Model;
use sim_core::quality::Quality;
use sim_core::runtime::Runtime;
use sim_core::value::Value;
use sim_core::write::{ScriptWrite, WriteError};

fn temp_project(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "simulator-v2-script-writes-{}-{name}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("plant.yaml"),
        r#"
version: 1
plant: { id: script-writes }
simulation: { tick_ms: 20, clock: virtual, epoch_ms: 0 }
rest: { enabled: false }
device_types:
  bench:
    variables:
      - { id: a, type: f32, kind: measurement, access: R, owner: script, default: 1.0 }
      - { id: b, type: f32, kind: measurement, access: R, owner: script, default: 2.0 }
      - { id: c, type: f32, kind: measurement, access: R, owner: script, default: 3.0 }
      - { id: cmd, type: f32, kind: control, access: RW, owner: client, default: 0.0 }
devices:
  - { id: dev1, type: bench }
"#,
    )
    .unwrap();
    dir.join("plant.yaml")
}

fn runtime(name: &str) -> Runtime {
    let model = Arc::new(Model::load(temp_project(name)).unwrap());
    Runtime::new(model).unwrap()
}

fn write(index: usize, variable: &str, value: f32) -> ScriptWrite {
    ScriptWrite {
        index,
        variable: variable.to_string(),
        value: Value::Float(f64::from(value)),
        quality: None,
        reason: None,
    }
}

#[test]
fn script_writes_apply_by_index_in_one_batch() {
    let mut runtime = runtime("apply");
    runtime
        .apply_script_writes(
            "dev1",
            vec![
                write(2, "c", 30.0),
                write(0, "a", 10.0),
                write(1, "b", 20.0),
            ],
        )
        .unwrap();

    assert_eq!(
        runtime.value("dev1", "a").unwrap().value,
        Value::Float(10.0)
    );
    assert_eq!(
        runtime.value("dev1", "b").unwrap().value,
        Value::Float(20.0)
    );
    assert_eq!(
        runtime.value("dev1", "c").unwrap().value,
        Value::Float(30.0)
    );
}

#[test]
fn script_write_quality_and_reason_are_preserved() {
    let mut runtime = runtime("quality");
    let mut item = write(0, "a", 11.0);
    item.quality = Some(Quality::Uncertain);
    item.reason = Some("test".to_string());
    runtime.apply_script_writes("dev1", vec![item]).unwrap();

    let value = runtime.value("dev1", "a").unwrap();
    assert_eq!(value.quality, Quality::Uncertain);
    assert_eq!(value.quality_reason.as_deref(), Some("test"));
}

#[test]
fn script_write_rejects_unknown_index_and_non_script_owner() {
    let mut runtime = runtime("reject");
    let unknown = runtime
        .apply_script_writes("dev1", vec![write(99, "ghost", 1.0)])
        .unwrap_err();
    assert!(matches!(unknown, WriteError::UnknownVariable(name) if name == "ghost"));

    let denied = runtime
        .apply_script_writes("dev1", vec![write(3, "cmd", 1.0)])
        .unwrap_err();
    assert!(matches!(
        denied,
        WriteError::NotWritable(name, sim_core::write::WriteSource::Script) if name == "cmd"
    ));
}
