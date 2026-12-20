//! `hook_instr_limit` is a per-callback budget, not a VM-lifetime budget.
//!
//! The hook used to count instructions across the whole VM, so a long-running
//! pv_model-style `on_tick` eventually tripped the default 1,000,000 limit even
//! though no single callback was close to it. The runtime now re-arms the count
//! hook before every callback, which resets Lua's instruction counter.
//!
//! The loop body is empty on purpose: Lua 5.4 executes one `FORLOOP` per
//! iteration, so 600,000 iterations are ~600,000 instructions. Two consecutive
//! ticks therefore exceed 1,000,000 cumulative instructions while each tick
//! stays below the default limit.

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use sim_core::model::Model;
use sim_core::value::Value;
use sim_core::write::WriteError;
use sim_lua::runtime::LuaRuntime;

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "simulator-v2-lua-instruction-budget-{}-{name}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("scripts")).unwrap();
    dir
}

#[test]
fn on_tick_gets_a_fresh_instruction_budget_each_tick() {
    let dir = temp_dir("two-ticks");
    fs::write(
        dir.join("scripts").join("budget.lua"),
        r#"
local ITER = 600000

function on_tick(ctx, dt)
  for i = 1, ITER do end
  local n = (ctx:get("ticks") or 0) + 1
  ctx:set("ticks", n)
end
"#,
    )
    .unwrap();
    fs::write(
        dir.join("plant.yaml"),
        r#"
version: 1
plant: { id: lua-instruction-budget }
simulation: { tick_ms: 20, clock: virtual, epoch_ms: 0 }
scripts_root: "scripts"
rest: { enabled: false }
device_types:
  counter:
    default_script: budget.lua
    variables:
      - { id: ticks, type: u32, kind: diagnostic, access: R, owner: script, default: 0 }
devices:
  - { id: dev1, type: counter }
"#,
    )
    .unwrap();

    let model = Arc::new(Model::load(dir.join("plant.yaml")).unwrap());
    let mut runtime = LuaRuntime::new(model).unwrap();
    runtime.step_virtual_n(2).unwrap();

    assert!(
        !runtime.is_degraded("dev1"),
        "each tick must stay within its own budget"
    );
    let snapshot = runtime.snapshot();
    let ticks = &snapshot.devices["dev1"]
        .get("ticks")
        .expect("ticks variable")
        .value;
    assert_eq!(
        ticks,
        &Value::UInt(2),
        "both ticks must run to completion: {ticks:?}"
    );
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn one_callback_over_the_limit_degrades_after_three_failures() {
    let dir = temp_dir("single-callback-over");
    fs::write(
        dir.join("scripts").join("over.lua"),
        r#"
local ITER = 1500000

function on_tick(ctx, dt)
  for i = 1, ITER do end
  ctx:set("ticks", (ctx:get("ticks") or 0) + 1)
end
"#,
    )
    .unwrap();
    fs::write(
        dir.join("plant.yaml"),
        r#"
version: 1
plant: { id: lua-single-callback-over }
simulation: { tick_ms: 20, clock: virtual, epoch_ms: 0 }
scripts_root: "scripts"
rest: { enabled: false }
device_types:
  counter:
    default_script: over.lua
    variables:
      - { id: ticks, type: u32, kind: diagnostic, access: R, owner: script, default: 0 }
      - { id: cmd, type: u16, kind: control, access: RW, owner: client, default: 0 }
devices:
  - { id: dev1, type: counter }
"#,
    )
    .unwrap();

    let model = Arc::new(Model::load(dir.join("plant.yaml")).unwrap());
    let mut runtime = LuaRuntime::new(model).unwrap();
    runtime.step_virtual_n(3).unwrap();

    assert!(
        runtime.is_degraded("dev1"),
        "three consecutive over-budget callbacks must degrade the device"
    );
    let snapshot = runtime.snapshot();
    let device = &snapshot.devices["dev1"];
    assert_eq!(
        device.get("ticks").unwrap().value,
        Value::UInt(0),
        "the loop never finished, so ctx:set must not have run"
    );
    assert_eq!(
        device.get("ticks").unwrap().quality,
        sim_core::quality::Quality::Bad,
        "degraded devices publish Bad quality"
    );

    let (ack_tx, ack_rx) = std::sync::mpsc::channel();
    let accepted = runtime
        .write_with_ack(
            "dev1",
            "cmd",
            Value::UInt(1),
            sim_core::write::WriteSource::Rest,
            Some(ack_tx),
        )
        .unwrap();
    assert!(!accepted, "a degraded device must reject writes");
    match ack_rx.recv().unwrap() {
        Err(WriteError::Rejected(message)) => {
            assert!(message.contains("degraded"), "unexpected ack: {message}")
        }
        other => panic!("unexpected ack: {other:?}"),
    }
    let _ = fs::remove_dir_all(dir);
}
