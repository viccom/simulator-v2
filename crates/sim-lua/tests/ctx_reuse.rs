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

/// D105 moved `CtxData` from "built fresh per callback" to "one per device,
/// refreshed in place before each callback". Inside a single callback nothing
/// changes: reads still see this tick's frozen snapshot and writes are still
/// collected and applied when the callback returns.
///
/// The one observable difference is a script that *stores* a `ctx` handle and
/// uses it during a **later** callback. With a per-callback `CtxData` the stored
/// handle was pinned to the tick that captured it — reads returned *that* tick's
/// snapshot (here: `tick == 0`, the value on_init had just committed) and its
/// writes went into a table nobody ever drained. With a reused `CtxData` the
/// stale handle addresses the *current* tick: reads see this tick's frozen
/// snapshot (`tick == 1`, i.e. what tick 1 committed — still not the value
/// written earlier in the same callback, because writes apply on return), and
/// `via_stash` lands in the current batch.
///
/// This is not a recommended script pattern (scripts should take the `ctx`
/// argument they are given), but it is the boundary the reuse introduced, so the
/// chosen semantics is pinned here rather than left to chance.
#[test]
fn a_stashed_ctx_handle_addresses_the_current_tick() {
    let dir = temp_dir("stashed-handle");
    fs::write(
        dir.join("scripts").join("stash.lua"),
        r#"
local stashed

function on_init(ctx)
  ctx:set("tick", 0)
end

function on_tick(ctx, dt)
  local n = (ctx:get("tick") or 0) + 1
  ctx:set("tick", n)
  if n == 1 then
    -- capture the handle during the first tick and use it during the second
    stashed = ctx
    return
  end
  if n == 2 then
    ctx:set("stale_read", stashed:get("tick"))
    stashed:set("via_stash", 7)
  end
end
"#,
    )
    .unwrap();
    fs::write(
        dir.join("plant.yaml"),
        r#"
version: 1
plant: { id: lua-stashed-handle }
simulation: { tick_ms: 20, clock: virtual, epoch_ms: 0 }
scripts_root: "scripts"
rest: { enabled: false }
device_types:
  counter:
    default_script: stash.lua
    variables:
      - { id: tick, type: u32, kind: diagnostic, access: R, owner: script, default: 0 }
      - { id: stale_read, type: u32, kind: diagnostic, access: R, owner: script, default: 0 }
      - { id: via_stash, type: u32, kind: diagnostic, access: R, owner: script, default: 0 }
devices:
  - { id: dev1, type: counter }
"#,
    )
    .unwrap();

    let model = Arc::new(Model::load(dir.join("plant.yaml")).unwrap());
    let mut runtime = LuaRuntime::new(model).unwrap();
    runtime.step_virtual_n(2).unwrap();

    let snapshot = runtime.snapshot();
    let device = &snapshot.devices["dev1"];
    assert_eq!(
        device.get("tick").map(|value| &value.value),
        Some(&Value::UInt(2)),
        "both ticks must have run"
    );
    assert_eq!(
        device.get("stale_read").map(|value| &value.value),
        Some(&Value::UInt(1)),
        "a handle stashed in tick 1 must read the current tick's snapshot (1), \
         not the snapshot it was captured with (0)"
    );
    assert_eq!(
        device.get("tick").map(|value| &value.value),
        Some(&Value::UInt(2)),
        "the current callback's own ctx:set must still apply on return"
    );
    assert_eq!(
        device.get("via_stash").map(|value| &value.value),
        Some(&Value::UInt(7)),
        "a write through a stashed handle must land in the current batch"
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
