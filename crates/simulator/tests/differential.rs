//! T5.9: v1/v2 differential parity over the real 100-point fixture.
//!
//! v1 has no library target, so the reference values below are pinned from
//! `../simulator/src/model.rs`'s source semantics at `t = 0` (the first refresh
//! tick): constant/step/sine/ramp/expr are deterministic. Random is excluded
//! because v1 uses `thread_rng` and v2 uses a seeded FNV stream (D18) — the
//! only intentional value difference, recorded in the whitelist.

use std::sync::Arc;

use serde_yaml::Value as Yaml;
use sim_core::config::{ClockMode, PlantFile};
use sim_core::model::Model;
use sim_core::runtime::Runtime;
use sim_core::snapshot::Snapshot;
use sim_core::value::Value;

const V1_CONFIG: &str = include_str!("../../../../simulator/configs/config-100.yaml");
const V1_POINTS: &str = include_str!("../../../../simulator/configs/points-100.yaml");

/// Every difference we knowingly accept between v1 and the migrated v2 file.
const WHITELIST: &[(&str, &str)] = &[
    (
        "update_ms -> simulation.tick_ms",
        "v2 names the global refresh period in the model, same 200 ms value",
    ),
    (
        "random source",
        "v1 thread_rng vs v2 seeded FNV stream (D18); values differ by design",
    ),
    (
        "iec104 timing",
        "v1 t1/t2/t3/k/w supervision options are not projected (M4 status §6)",
    ),
    (
        "opcua security/url",
        "v1 endpoint URL/auth knobs do not map to v2's bind-only OPC UA driver",
    ),
    (
        "iec101 dormant mappings",
        "v1 config-100 has no iec101 section, so its 101 IOAs stay dormant in v2 too",
    ),
];

fn migrated_model(tag: &str) -> (std::path::PathBuf, Arc<Model>) {
    let yaml = simulator::migrate::migrate_str(V1_CONFIG, V1_POINTS).expect("migration");
    let dir = std::env::temp_dir().join(format!(
        "simulator-v2-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("plant.yaml");
    std::fs::write(&path, &yaml).unwrap();
    let mut file: PlantFile = serde_yaml::from_str(&yaml).unwrap();
    // The differential samples the first source tick deterministically; the
    // migrated file keeps v1's real-clock setting for production use.
    file.simulation.clock = ClockMode::Virtual;
    let model = Arc::new(Model::from_file(file, &path).expect("model"));
    (dir, model)
}

fn first_tick(model: &Model) -> Snapshot {
    let mut runtime = Runtime::new(Arc::new(model.clone())).unwrap();
    for id in model.devices.keys() {
        runtime.update_sources_for_device(id, 0.0).unwrap();
    }
    runtime.snapshot()
}

fn assert_value(snapshot: &Snapshot, device: &str, variable: &str, expected: Value) {
    let actual = snapshot
        .device(device)
        .and_then(|d| d.get(variable))
        .unwrap_or_else(|| panic!("{device}.{variable} missing"));
    assert_eq!(actual.value, expected, "{device}.{variable}");
}

#[test]
fn source_values_match_v1_first_tick() {
    let (dir, model) = migrated_model("differential-values");
    let snapshot = first_tick(&model);
    // Constants (v1 `constant:` sources at t=0).
    assert_value(&snapshot, "freq_hz", "freq_hz", Value::Float(50.02));
    assert_value(&snapshot, "rocof_hz", "rocof_hz", Value::Float(0.12));
    assert_value(&snapshot, "mb_h06", "mb_h06", Value::UInt(123456));
    assert_value(&snapshot, "mb_h10", "mb_h10", Value::Float(25.0));
    assert_value(&snapshot, "mb_i04", "mb_i04", Value::Int(-123));
    assert_value(&snapshot, "mb_i06", "mb_i06", Value::UInt(400000));
    assert_value(&snapshot, "mb_i08", "mb_i08", Value::Int(-45678));
    assert_value(&snapshot, "mb_c03", "mb_c03", Value::Bool(true));
    assert_value(&snapshot, "mb_d03", "mb_d03", Value::Bool(false));
    // v1 advances a ramp once on the first tick and starts a step at index 0.
    assert_value(&snapshot, "mb_h08", "mb_h08", Value::Int(-495000));
    assert_value(&snapshot, "mb_i07", "mb_i07", Value::Int(-999));
    assert_value(&snapshot, "mb_c01", "mb_c01", Value::Bool(false));
    // sine(t=0)=offset; script(t=0, iteration=0).
    assert_value(&snapshot, "mb_h09", "mb_h09", Value::Float(220.0));
    assert_value(&snapshot, "ua_re", "ua_re", Value::Float(311.0));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn mapping_projection_matches_v1_point_table() {
    let (dir, model) = migrated_model("differential-maps");
    let points: Yaml = serde_yaml::from_str(V1_POINTS).unwrap();
    for point in points["points"].as_sequence().unwrap() {
        let name = point["name"].as_str().unwrap();
        if let (Some(kind), Some(address)) = (
            point.get("kind").and_then(Yaml::as_str),
            point.get("address").and_then(Yaml::as_u64),
        ) {
            let mapped = model.modbus["modbus_tcp"]
                .points
                .iter()
                .find(|p| p.variable == name)
                .unwrap_or_else(|| panic!("{name}: modbus"));
            assert_eq!(mapped.address, address as u16, "{name}: modbus address");
            assert_eq!(
                mapped.kind,
                match kind {
                    "coil" => sim_core::modbus_map::PointKind::Coil,
                    "discrete_input" => sim_core::modbus_map::PointKind::DiscreteInput,
                    "holding_register" => sim_core::modbus_map::PointKind::HoldingRegister,
                    "input_register" => sim_core::modbus_map::PointKind::InputRegister,
                    other => panic!("{other}"),
                },
                "{name}: modbus kind"
            );
        }
        if let Some(iec104) = point.get("iec104").and_then(Yaml::as_mapping) {
            let mapped = model.iec104["iec104_main"]
                .points
                .iter()
                .find(|p| p.variable == name)
                .unwrap_or_else(|| panic!("{name}: iec104"));
            assert_eq!(
                mapped.ioa,
                iec104["ioa"].as_u64().unwrap() as u32,
                "{name}: ioa"
            );
            if let Some(ty) = iec104.get("asdu_type").and_then(Yaml::as_str) {
                let expected = match ty {
                    "m_sp_na_1" => 1,
                    "m_dp_na_1" => 3,
                    "m_st_na_1" => 5,
                    "m_bo_na_1" => 7,
                    "m_me_na_1" => 9,
                    "m_me_nb_1" => 11,
                    "m_me_nc_1" => 13,
                    other => panic!("{other}"),
                };
                assert_eq!(mapped.ti, expected, "{name}: explicit TI");
            }
        }
    }
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn whitelist_documents_every_known_difference() {
    assert!(!WHITELIST.is_empty());
    for (topic, reason) in WHITELIST {
        assert!(!topic.is_empty() && !reason.is_empty());
    }
    // update_ms is the one model-level rename, and it keeps the value.
    let (dir, model) = migrated_model("differential-clock");
    assert_eq!(model.simulation.tick_ms, 200);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn per_point_opcua_off_becomes_a_device_filter() {
    let config = r#"
modbus:
  bind: "off"
opcua:
  endpoint: "opc.tcp://127.0.0.1:4841"
iec104:
  bind: "off"
points_file: ignored.yaml
update_ms: 100
"#;
    let points = r#"
points:
  - name: visible
    data_type: u16
    source: { constant: { value: 1 } }
  - name: hidden
    opcua: off
    data_type: u16
    source: { constant: { value: 2 } }
"#;
    let yaml = simulator::migrate::migrate_str(config, points).unwrap();
    let plant: Yaml = serde_yaml::from_str(&yaml).unwrap();
    let devices = plant["drivers"]["opcua_main"]["devices"]
        .as_sequence()
        .expect("device filter");
    assert_eq!(devices.len(), 1);
    assert_eq!(devices[0], "visible");
}
