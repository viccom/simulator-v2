//! The `ctx` API closures are per-VM, not per-callback.
//!
//! D104 showed `ctx::install` rebuilding the context table and eight Rust
//! closures on every device tick. Reusing those closures is only safe if a
//! script still sees a fresh `ctx` table on each callback (so writes to the
//! table itself do not leak into the next tick). This test pins the observable
//! half: the function objects survive, while the table wrapper does not.

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use sim_core::model::Model;
use sim_core::value::Value;
use sim_lua::runtime::LuaRuntime;

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "simulator-v2-lua-ctx-reuse-{}-{name}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("scripts")).unwrap();
    dir
}

#[test]
fn ctx_api_closures_are_reused_across_ticks() {
    let dir = temp_dir("closures");
    fs::write(
        dir.join("scripts").join("reuse.lua"),
        r#"
function on_init(ctx)
  ctx.state.set_fn = ctx.set
end

function on_tick(ctx, dt)
  ctx:set("same", rawequal(ctx.set, ctx.state.set_fn))
end
"#,
    )
    .unwrap();
    fs::write(
        dir.join("plant.yaml"),
        r#"
version: 1
plant: { id: lua-ctx-reuse }
simulation: { tick_ms: 20, clock: virtual, epoch_ms: 0 }
scripts_root: "scripts"
rest: { enabled: false }
device_types:
  counter:
    default_script: reuse.lua
    variables:
      - { id: same, type: bool, kind: diagnostic, access: R, owner: script, default: false }
devices:
  - { id: dev1, type: counter }
"#,
    )
    .unwrap();

    let model = Arc::new(Model::load(dir.join("plant.yaml")).unwrap());
    let mut runtime = LuaRuntime::new(model).unwrap();
    runtime.step_virtual_n(1).unwrap();

    let snapshot = runtime.snapshot();
    assert_eq!(
        snapshot.devices["dev1"]
            .get("same")
            .map(|value| &value.value),
        Some(&Value::Bool(true)),
        "ctx.set must be the same Lua function object on every callback"
    );
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn ctx_table_writes_do_not_leak_into_the_next_callback() {
    let dir = temp_dir("table-isolation");
    fs::write(
        dir.join("scripts").join("reuse.lua"),
        r#"
function on_init(ctx)
  ctx.state.saved = ctx
end

function on_tick(ctx, dt)
  ctx.marker = 42
  ctx:set("leak", rawget(ctx.state.saved, "marker") == nil and ctx.marker == 42)
end
"#,
    )
    .unwrap();
    fs::write(
        dir.join("plant.yaml"),
        r#"
version: 1
plant: { id: lua-ctx-table-isolation }
simulation: { tick_ms: 20, clock: virtual, epoch_ms: 0 }
scripts_root: "scripts"
rest: { enabled: false }
device_types:
  counter:
    default_script: reuse.lua
    variables:
      - { id: leak, type: bool, kind: diagnostic, access: R, owner: script, default: false }
devices:
  - { id: dev1, type: counter }
"#,
    )
    .unwrap();

    let model = Arc::new(Model::load(dir.join("plant.yaml")).unwrap());
    let mut runtime = LuaRuntime::new(model).unwrap();
    runtime.step_virtual_n(1).unwrap();

    let snapshot = runtime.snapshot();
    assert_eq!(
        snapshot.devices["dev1"]
            .get("leak")
            .map(|value| &value.value),
        Some(&Value::Bool(true)),
        "writes to the ctx table itself must stay inside one callback"
    );
    let _ = fs::remove_dir_all(dir);
}
