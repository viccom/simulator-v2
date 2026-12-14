use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use sim_core::model::Model;
use sim_core::quality::Quality;
use sim_core::value::Value;
use sim_lua::runtime::LuaRuntime;

fn temp_dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("simulator-v2-degraded-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn one_device_degrades_without_stopping_others_and_recovers_on_reload() {
    let dir = temp_dir();
    let config = r#"
version: 1
plant: { id: degraded }
simulation: { clock: virtual, epoch_ms: 0 }
scripts_root: "."
device_types:
  bad:
    default_script: bad.lua
    variables:
      - { id: value, type: f32, kind: measurement, access: R, owner: script }
  good:
    default_script: good.lua
    variables:
      - { id: value, type: f32, kind: measurement, access: R, owner: script }
devices:
  - { id: bad1, type: bad }
  - { id: good1, type: good }
"#;
    fs::write(dir.join("plant.yaml"), config).unwrap();
    fs::write(
        dir.join("bad.lua"),
        "function on_tick(ctx, dt) error('boom') end",
    )
    .unwrap();
    fs::write(
        dir.join("good.lua"),
        "function on_tick(ctx, dt) ctx:set('value', 1.0) end",
    )
    .unwrap();
    let path = dir.join("plant.yaml");
    let mut runtime = LuaRuntime::new(Arc::new(Model::load(&path).unwrap())).unwrap();
    runtime.step_virtual_n(3).unwrap();
    assert!(runtime.is_degraded("bad1"));
    assert!(!runtime.is_degraded("good1"));
    assert_eq!(
        runtime.snapshot().devices["good1"]
            .get("value")
            .unwrap()
            .value,
        Value::Float(1.0)
    );
    assert_eq!(
        runtime.snapshot().devices["bad1"]
            .get("value")
            .unwrap()
            .quality,
        Quality::Bad
    );

    fs::write(
        dir.join("bad.lua"),
        "function on_tick(ctx, dt) ctx:set('value', 2.0) end",
    )
    .unwrap();
    runtime.reload_device("bad1", true).unwrap();
    assert!(!runtime.is_degraded("bad1"));
    runtime.step_virtual_n(1).unwrap();
    assert_eq!(
        runtime.snapshot().devices["bad1"]
            .get("value")
            .unwrap()
            .value,
        Value::Float(2.0)
    );
    assert_eq!(
        runtime.snapshot().devices["bad1"]
            .get("value")
            .unwrap()
            .quality,
        Quality::Good
    );
    let _ = fs::remove_dir_all(dir);
}
