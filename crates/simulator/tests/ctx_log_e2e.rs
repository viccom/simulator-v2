//! LTM-3: Lua `ctx:log` must enter the structured log ring with device_id.

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use sim_core::model::Model;
use sim_lua::runtime::LuaRuntime;
use simulator::observability::{LogQuery, Observability, RingBufferLayer};
use tracing_subscriber::layer::SubscriberExt;

fn project(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "simulator-v2-ctx-log-{}-{name}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("scripts")).unwrap();
    fs::write(
        dir.join("scripts/tick.lua"),
        r#"
function on_tick(ctx, _dt)
  ctx:log("warn", "warn line")
  ctx:log("error", "error line")
end
"#,
    )
    .unwrap();
    let plant = dir.join("plant.yaml");
    fs::write(
        &plant,
        r#"
version: 1
plant: { id: ctx-log }
simulation: { tick_ms: 10, clock: virtual, epoch_ms: 0 }
log: { level: info, ring_buffer_capacity: 64 }
lua: { watch: false, fail_threshold: 2 }
scripts_root: scripts
device_types:
  scripted:
    default_script: tick.lua
    variables:
      - { id: level, type: f32, kind: measurement, access: R, owner: script }
devices:
  - { id: dev1, type: scripted, tick_ms: 200 }
drivers: {}
"#,
    )
    .unwrap();
    plant
}

fn run_with_observability(path: &PathBuf, observability: &Observability) {
    let model = Arc::new(Model::load(path).unwrap());
    let dispatch = tracing::Dispatch::new(
        tracing_subscriber::registry().with(RingBufferLayer::new(observability.clone())),
    );
    tracing::dispatcher::with_default(&dispatch, || {
        let mut runtime = LuaRuntime::new(model).unwrap();
        runtime.step_virtual().unwrap();
    });
}

#[test]
fn ltm_ctx_log_carries_device_id() {
    let path = project("device");
    let observability = Observability::new(32);
    run_with_observability(&path, &observability);

    let entries = observability.logs().query(
        LogQuery {
            target: Some("sim_lua"),
            ..LogQuery::default()
        },
        32,
    );
    assert!(
        entries.iter().any(|entry| {
            entry.message.starts_with("warn line")
                && entry.fields.get("device_id").map(String::as_str) == Some("dev1")
        }),
        "{entries:#?}"
    );
}

#[test]
fn ltm_ctx_log_enters_ring_not_only_stderr() {
    let path = project("ring");
    let observability = Observability::new(32);
    run_with_observability(&path, &observability);

    let entries = observability.logs().query(LogQuery::default(), 32);
    assert!(entries
        .iter()
        .any(|entry| entry.target == "sim_lua" && entry.message.starts_with("warn line")));
    assert!(!entries.is_empty());
}

#[test]
fn ltm_ctx_log_respects_requested_level() {
    let path = project("level");
    let observability = Observability::new(32);
    run_with_observability(&path, &observability);

    let warn = observability.logs().query(
        LogQuery {
            level_exact: Some("warn"),
            target: Some("sim_lua"),
            ..LogQuery::default()
        },
        32,
    );
    assert_eq!(warn.len(), 1);
    assert!(warn[0].message.starts_with("warn line"));

    let error = observability.logs().query(
        LogQuery {
            level: Some("error"),
            target: Some("sim_lua"),
            ..LogQuery::default()
        },
        32,
    );
    assert_eq!(error.len(), 1);
    assert!(error[0].message.starts_with("error line"));
}
