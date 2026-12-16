//! C1 / D93: `enabled: false` is a runtime statement, not just a write gate.
//!
//! Before this, a disabled device was still built into the runtime, still
//! advanced its sources every tick, and still appeared in the snapshot that
//! every protocol face and `GET /values` read — so "disable" only refused
//! writes while the wire kept serving live simulated values. These tests pin
//! the opposite: a disabled device has no runtime presence at all.

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use sim_core::config::ClockMode;
use sim_core::model::Model;
use sim_core::runtime::Runtime;
use sim_core::scheduler::Scheduler;

fn temp_project(name: &str, body: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "simulator-v2-enabled-{}-{name}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("plant.yaml"), body).unwrap();
    dir.join("plant.yaml")
}

fn load(name: &str, body: &str) -> Model {
    let path = temp_project(name, body);
    Model::load(&path).unwrap_or_else(|error| panic!("{name}: the plant must load: {error}"))
}

/// One sine-fed device plus one `client` point, in two variants: the second
/// device enabled, then disabled. Only `enabled:` differs between the bodies.
fn plant(second_enabled: bool, clock: ClockMode) -> String {
    format!(
        r#"
version: 1
plant: {{ id: enabled-bench }}
simulation: {{ tick_ms: 20, clock: {}, epoch_ms: 0 }}
rest: {{ enabled: false }}
device_types:
  bench:
    variables:
      - {{ id: wave, type: f32, kind: measurement, access: R, owner: source, default: 0,
          source: {{ sine: {{ amplitude: 5, period_s: 60, offset: 220 }} }} }}
      - {{ id: cmd, type: f32, kind: control, access: RW, owner: client, default: 1 }}
devices:
  - {{ id: live1, type: bench }}
  - {{ id: off1, type: bench, enabled: {} }}
"#,
        match clock {
            ClockMode::Real => "real",
            ClockMode::Virtual => "virtual",
        },
        second_enabled
    )
}

#[test]
fn a_disabled_device_is_absent_from_the_runtime_and_the_snapshot() {
    let model = Arc::new(load("absent", &plant(false, ClockMode::Virtual)));
    let runtime = Runtime::new(model.clone()).unwrap();
    assert!(
        runtime.devices.contains_key("live1"),
        "the enabled device must still run"
    );
    assert!(
        !runtime.devices.contains_key("off1"),
        "a disabled device must not have a runtime entry at all"
    );
    let snapshot = runtime.snapshot();
    assert!(snapshot.devices.contains_key("live1"));
    assert!(
        !snapshot.devices.contains_key("off1"),
        "a disabled device must not appear in the snapshot every face projects from"
    );
    assert!(runtime.value("off1", "wave").is_none());
    assert!(runtime.snapshot_device("off1").is_none());
    assert!(
        runtime
            .devices
            .get("live1")
            .is_some_and(|device| !device.sources.iter().all(|s| s.is_none())),
        "sanity: the enabled device must actually have compiled sources"
    );
}

#[test]
fn the_scheduler_never_advances_a_disabled_device_but_keeps_the_others() {
    let model = Arc::new(load("scheduler", &plant(false, ClockMode::Virtual)));
    let mut scheduler = Scheduler::new(Runtime::new(model).unwrap());
    scheduler.step_virtual_n(3).unwrap();
    let snapshot = scheduler.snapshot();
    // virtual clock, tick 20 ms, 3 steps: t = 0.06 s on a 60 s period.
    let live = snapshot.devices["live1"].get("wave").unwrap();
    let expected = 220.0 + 5.0 * (std::f64::consts::TAU * 0.06 / 60.0).sin();
    assert!(
        (live.value.as_f64().unwrap() - expected).abs() < 1e-9,
        "the enabled device must advance normally: {} vs {expected}",
        live.value.as_f64().unwrap()
    );
    assert!(
        !snapshot.devices.contains_key("off1"),
        "a disabled device must not be advanced into the snapshot at all"
    );
}

#[test]
fn disabling_one_device_does_not_change_the_other_devices_values() {
    // Same plant with the second device enabled: it must produce the same
    // values for `live1`, so exclusion is not a side effect of ordering.
    let with_enabled = {
        let model = Arc::new(load("both-on", &plant(true, ClockMode::Virtual)));
        let mut scheduler = Scheduler::new(Runtime::new(model).unwrap());
        scheduler.step_virtual_n(3).unwrap();
        scheduler.snapshot()
    };
    let with_disabled = {
        let model = Arc::new(load("one-off", &plant(false, ClockMode::Virtual)));
        let mut scheduler = Scheduler::new(Runtime::new(model).unwrap());
        scheduler.step_virtual_n(3).unwrap();
        scheduler.snapshot()
    };
    assert_eq!(
        with_enabled.devices["live1"].get("wave").unwrap().value,
        with_disabled.devices["live1"].get("wave").unwrap().value,
        "the neighbour must not observe whether the other device is enabled"
    );
}

#[test]
fn a_disabled_device_still_needs_a_valid_source_configuration() {
    // `enabled: false` is a runtime switch, not a licence for a broken config:
    // the pure validation path (C2) must still reject an impossible sine period
    // on a disabled device, and `Model::load` must not be the place that
    // silently forgives it.
    let broken = r#"
version: 1
plant: { id: broken-off }
simulation: { tick_ms: 20, clock: virtual, epoch_ms: 0 }
rest: { enabled: false }
device_types:
  bench:
    variables:
      - { id: wave, type: f32, kind: measurement, access: R, owner: source,
          source: { sine: { amplitude: 5, period_s: 0, offset: 220 } } }
devices:
  - { id: off1, type: bench, enabled: false }
"#;
    let dir = temp_project("broken-source", broken);
    let model = Model::load(&dir).expect("a disabled device must still parse");
    let error = sim_core::source::CompiledSource::compile(
        model.devices["off1"].variables[0]
            .source
            .as_ref()
            .expect("source present"),
        model.devices["off1"].variables[0].data_type,
        0,
        "/devices/off1/variables/wave/source",
    )
    .expect_err("period_s: 0 is not compilable whatever the enabled flag says");
    assert!(
        error.to_string().contains("period_s"),
        "the error must name the field: {error}"
    );
}
