use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use sim_core::config::ClockMode;
use sim_core::model::Model;
use sim_core::quality::Quality;
use sim_core::value::Value;
use sim_core::write::WriteSource;
use sim_lua::runtime::LuaRuntime;

fn example_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/plant.example.yaml")
}

fn virtual_example() -> Model {
    let mut model = Model::load(example_path()).unwrap();
    model.simulation.clock = ClockMode::Virtual;
    model.simulation.epoch_ms = Some(0);
    model
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("simulator-v2-lua-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_model(dir: &Path, config: &str, script: &str) -> PathBuf {
    fs::write(dir.join("plant.yaml"), config).unwrap();
    fs::write(dir.join("tank.lua"), script).unwrap();
    dir.join("plant.yaml")
}

#[test]
fn tank_runtime_is_deterministic_and_accepts_commands() {
    let model = Arc::new(virtual_example());
    let mut a = LuaRuntime::new(model.clone()).unwrap();
    let mut b = LuaRuntime::new(model).unwrap();
    assert!(a.lua_device("tank1").is_some());
    assert_eq!(
        a.snapshot().devices["tank1"].get("level").unwrap().value,
        Value::Float(5.0)
    );
    a.step_virtual_n(10).unwrap();
    b.step_virtual_n(10).unwrap();
    assert_eq!(
        a.snapshot().devices["tank1"].values,
        b.snapshot().devices["tank1"].values
    );
    let level = a.snapshot().devices["tank1"]
        .get("level")
        .unwrap()
        .value
        .clone();
    assert!(
        level.as_f64().unwrap() > 5.0,
        "level did not rise: {level:?}"
    );

    assert!(a
        .write("tank1", "valve_cmd", Value::Float(50.0), WriteSource::Rest)
        .unwrap());
    a.step_virtual_n(1).unwrap();
    let outflow = a.snapshot().devices["tank1"]
        .get("outflow")
        .unwrap()
        .value
        .clone();
    assert_eq!(outflow, Value::Float(10.0));
    assert!(!a
        .write("tank1", "level", Value::Float(9.0), WriteSource::Rest)
        .unwrap());
}

#[test]
fn real_clock_step_advances_lua_runtime() {
    let mut model = Model::load(example_path()).unwrap();
    model.simulation.clock = ClockMode::Real;
    model.simulation.epoch_ms = Some(0);
    let mut runtime = LuaRuntime::new(Arc::new(model)).unwrap();
    runtime.step_real(0.1).unwrap();
    let snapshot = runtime.snapshot();
    assert!(
        snapshot.devices["tank1"]
            .get("level")
            .unwrap()
            .value
            .as_f64()
            .unwrap()
            > 5.0
    );
}

#[test]
fn write_with_ack_reports_accept_and_reject() {
    let mut runtime = LuaRuntime::new(Arc::new(virtual_example())).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    assert!(runtime
        .write_with_ack(
            "tank1",
            "valve_cmd",
            Value::Float(50.0),
            WriteSource::Protocol,
            Some(tx),
        )
        .unwrap());
    assert!(rx.recv().unwrap().is_ok());

    let (tx, rx) = std::sync::mpsc::channel();
    assert!(!runtime
        .write_with_ack(
            "tank1",
            "level",
            Value::Float(9.0),
            WriteSource::Protocol,
            Some(tx),
        )
        .unwrap());
    assert!(rx.recv().unwrap().is_err());
}

#[test]
fn tank_quality_goes_uncertain_at_high_level() {
    let dir = temp_dir("quality");
    let config = r#"
version: 1
plant: { id: quality }
simulation: { clock: virtual, epoch_ms: 0 }
scripts_root: "."
device_types:
  tank:
    default_script: tank.lua
    variables:
      - { id: level, type: f32, kind: measurement, access: R, owner: script, unit: "m" }
devices:
  - { id: t1, type: tank }
"#;
    let script = r#"
function on_init(ctx) ctx.state.level = 9.6 end
function on_tick(ctx, dt)
  ctx:set("level", ctx.state.level)
  if ctx.state.level >= 9.5 then
    ctx:set_quality("level", "uncertain", "high level")
  end
end
"#;
    let path = write_model(&dir, config, script);
    let mut runtime = LuaRuntime::new(Arc::new(Model::load(&path).unwrap())).unwrap();
    runtime.step_virtual_n(1).unwrap();
    let snapshot = runtime.snapshot();
    let level = snapshot.devices["t1"].get("level").unwrap();
    assert_eq!(level.quality, Quality::Uncertain);
    assert_eq!(level.quality_reason.as_deref(), Some("high level"));
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn hot_reload_preserves_state_and_rolls_back_bad_script() {
    let dir = temp_dir("reload");
    let config = r#"
version: 1
plant: { id: reload }
simulation: { clock: virtual, epoch_ms: 0 }
scripts_root: "."
device_types:
  counter:
    default_script: tank.lua
    variables:
      - { id: value, type: f32, kind: measurement, access: R, owner: script }
devices:
  - { id: c1, type: counter }
"#;
    let script = r#"
function on_init(ctx) ctx.state.n = 0 end
function on_tick(ctx, dt)
  ctx.state.n = ctx.state.n + 1
  ctx:set("value", ctx.state.n)
end
"#;
    let path = write_model(&dir, config, script);
    let mut runtime = LuaRuntime::new(Arc::new(Model::load(&path).unwrap())).unwrap();
    runtime.step_virtual_n(2).unwrap();
    assert_eq!(
        runtime.snapshot().devices["c1"].get("value").unwrap().value,
        Value::Float(2.0)
    );

    let script = script.replace("+ 1", "+ 10");
    fs::write(dir.join("tank.lua"), script).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(20));
    assert!(runtime.reload_if_changed().is_empty());
    runtime.step_virtual_n(1).unwrap();
    assert_eq!(
        runtime.snapshot().devices["c1"].get("value").unwrap().value,
        Value::Float(12.0)
    );

    fs::write(dir.join("tank.lua"), "function on_tick(").unwrap();
    assert!(runtime.reload_device("c1", false).is_err());
    runtime.step_virtual_n(1).unwrap();
    assert_eq!(
        runtime.snapshot().devices["c1"].get("value").unwrap().value,
        Value::Float(22.0)
    );
    let _ = fs::remove_dir_all(dir);
}
