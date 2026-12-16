//! C1 / D93 on the Lua side: a disabled device runs no callbacks at all.
//!
//! `Runtime::new` skipping the device is not enough — `LuaRuntime::new` used to
//! create a VM for every scripted device and call `on_init` (runtime.rs:71), so
//! a disabled device still executed user code, and `run_due` iterated
//! `core.devices` (all of them) so `on_tick` kept firing. A script that counts
//! its own invocations is the only way to see both.

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use sim_core::model::Model;
use sim_lua::runtime::LuaRuntime;

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "simulator-v2-lua-off-{}-{name}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    fs::create_dir_all(dir.join("scripts")).unwrap();
    dir
}

#[test]
fn a_disabled_device_never_runs_on_init_or_on_tick() {
    let dir = temp_dir("callbacks");
    fs::write(
        dir.join("scripts").join("counter.lua"),
        r#"
function on_init(ctx)
  local n = ctx:get('inits') or 0
  ctx:set('inits', n + 1)
end

function on_tick(ctx, dt)
  local n = ctx:get('ticks') or 0
  ctx:set('ticks', n + 1)
end
"#,
    )
    .unwrap();
    fs::write(
        dir.join("plant.yaml"),
        r#"
version: 1
plant: { id: lua-off }
simulation: { tick_ms: 20, clock: virtual, epoch_ms: 0 }
scripts_root: "scripts"
rest: { enabled: false }
device_types:
  counter:
    default_script: counter.lua
    variables:
      - { id: inits, type: u32, kind: diagnostic, access: R, owner: script, default: 0 }
      - { id: ticks, type: u32, kind: diagnostic, access: R, owner: script, default: 0 }
devices:
  - { id: on1, type: counter }
  - { id: off1, type: counter, enabled: false }
"#,
    )
    .unwrap();

    let model = Arc::new(Model::load(dir.join("plant.yaml")).unwrap());
    let mut runtime = LuaRuntime::new(model).unwrap();
    runtime.step_virtual_n(3).unwrap();

    let snapshot = runtime.snapshot();
    let on_ticks = &snapshot.devices["on1"].get("ticks").unwrap().value;
    assert!(
        matches!(on_ticks, sim_core::value::Value::UInt(n) if *n > 0),
        "the enabled device must have ticked: {on_ticks:?}"
    );
    assert!(
        !snapshot.devices.contains_key("off1"),
        "a disabled device must not be in the snapshot"
    );
    assert!(
        runtime.lua_device("off1").is_none(),
        "a disabled device must not get a VM (no on_init, no ctx.state)"
    );
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn a_disabled_device_with_a_broken_script_still_fails_validation() {
    // Excluding the device from the runtime must not turn into "we stopped
    // looking at it": `validate_model` dry-runs every scripted device, enabled
    // or not, so a typo in a disabled device's script is still a config error.
    let dir = temp_dir("broken");
    fs::write(
        dir.join("scripts").join("bad.lua"),
        "function on_tick(ctx, dt) this is not lua end",
    )
    .unwrap();
    fs::write(
        dir.join("plant.yaml"),
        r#"
version: 1
plant: { id: lua-off-broken }
simulation: { tick_ms: 20, clock: virtual, epoch_ms: 0 }
scripts_root: "scripts"
rest: { enabled: false }
device_types:
  bad:
    default_script: bad.lua
    variables:
      - { id: value, type: f32, kind: measurement, access: R, owner: script }
devices:
  - { id: off1, type: bad, enabled: false }
"#,
    )
    .unwrap();
    let model = Model::load(dir.join("plant.yaml")).unwrap();
    let error = sim_lua::runtime::validate_model(&model)
        .expect_err("a disabled device's script is checked");
    assert!(
        error.to_string().contains("bad.lua") || error.to_string().contains("on_tick"),
        "the error must point at the script: {error}"
    );
    let _ = fs::remove_dir_all(dir);
}
