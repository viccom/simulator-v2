//! The demo's day/night phase must come from the simulation clock, not a
//! hard-coded noon. These tests pin the injected local time so they do not
//! depend on the machine's wall clock or timezone.

use std::path::PathBuf;
use std::sync::Arc;

use sim_core::model::Model;
use sim_core::value::Value;
use sim_lua::runtime::LuaRuntime;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn runtime_at(day_sec: Option<u32>) -> LuaRuntime {
    let model = Arc::new(Model::load(root().join("examples/plant-demo.yaml")).unwrap());
    LuaRuntime::new_with_local_day_sec(model, day_sec).unwrap()
}

fn number(runtime: &LuaRuntime, device: &str, tag: &str) -> f64 {
    match &runtime.snapshot().devices[device].get(tag).unwrap().value {
        Value::Float(value) => *value,
        Value::Int(value) | Value::Timestamp(value) => *value as f64,
        Value::UInt(value) => *value as f64,
        other => panic!("{device}.{tag} is not numeric: {other:?}"),
    }
}

#[test]
fn pv_starts_dark_at_2100() {
    let runtime = runtime_at(Some(21 * 3600));
    assert_eq!(number(&runtime, "pv_model", "irradiance"), 0.0);
    assert_eq!(number(&runtime, "pv_model", "ac_total_kw"), 0.0);
    assert_eq!(number(&runtime, "pv_model", "pv_total_kw"), 0.0);
}

#[test]
fn pv_starts_generating_at_0900() {
    let runtime = runtime_at(Some(9 * 3600));
    assert!(number(&runtime, "pv_model", "irradiance") > 500.0);
    assert!(number(&runtime, "pv_model", "ac_total_kw") > 100.0);
    assert!(number(&runtime, "pv_model", "energy_today") > 0.0);
}

#[test]
fn pv_falls_back_to_noon_when_local_time_is_unavailable() {
    let runtime = runtime_at(None);
    assert_eq!(number(&runtime, "pv_model", "irradiance"), 1000.0);
    assert!(number(&runtime, "pv_model", "ac_total_kw") > 800.0);
}

#[test]
fn both_demo_scripts_share_the_injected_clock_phase() {
    let morning = {
        let mut runtime = runtime_at(Some(9 * 3600));
        runtime.step_virtual_n(1).unwrap();
        (
            number(&runtime, "plant_demo", "supply_demand"),
            number(&runtime, "pv_model", "irradiance"),
        )
    };
    let evening = {
        let mut runtime = runtime_at(Some(21 * 3600));
        runtime.step_virtual_n(1).unwrap();
        (
            number(&runtime, "plant_demo", "supply_demand"),
            number(&runtime, "pv_model", "irradiance"),
        )
    };
    assert!(
        morning.0 > evening.0 + 5.0,
        "water demand peak is 06:00, so 09:00 must exceed 21:00: morning={}, evening={}",
        morning.0,
        evening.0
    );
    assert!(morning.1 > 500.0 && evening.1 == 0.0);
}

#[test]
fn energy_today_resets_when_the_shared_clock_crosses_midnight() {
    let mut runtime = runtime_at(Some(23 * 3600 + 59 * 60));
    let before = number(&runtime, "pv_model", "energy_today");
    assert!(
        before > 0.0,
        "23:59 should still carry today's energy: {before}"
    );

    // 120 s of virtual time crosses midnight at 00:01.
    runtime.step_virtual_n(600).unwrap();
    assert_eq!(number(&runtime, "pv_model", "energy_today"), 0.0);
    assert_eq!(number(&runtime, "pv_model", "ac_total_kw"), 0.0);
}
