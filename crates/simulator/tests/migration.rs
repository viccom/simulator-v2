//! T5.9: migrate the real v1 fixtures into a loadable v2 plant and verify
//! every address-bearing mapping survives the rewrite.

use std::path::PathBuf;

use serde_yaml::Value;
use sim_core::modbus_map::PointKind;
use sim_core::model::Model;
use sim_core::value::DataType;

const V1_CONFIG: &str = include_str!("../../../../simulator/configs/config-100.yaml");
const V1_POINTS: &str = include_str!("../../../../simulator/configs/points-100.yaml");

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "simulator-v2-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn migrate_to_model(config: &str, points: &str, tag: &str) -> (PathBuf, Model) {
    let yaml = simulator::migrate::migrate_str(config, points).expect("migration");
    let dir = temp_dir(tag);
    let path = dir.join("plant.yaml");
    std::fs::write(&path, yaml).unwrap();
    let model = Model::load(&path).expect("migrated plant must load");
    (dir, model)
}

fn as_str(value: &Value) -> Option<&str> {
    value.as_str()
}

fn data_type(name: &str) -> DataType {
    match name {
        "bool" => DataType::Bool,
        "i16" => DataType::I16,
        "u16" => DataType::U16,
        "i32" => DataType::I32,
        "u32" => DataType::U32,
        "i64" => DataType::I64,
        "u64" => DataType::U64,
        "f32" => DataType::F32,
        "f64" => DataType::F64,
        "string" => DataType::String,
        "bytes" => DataType::Bytes,
        "timestamp" => DataType::Timestamp,
        other => panic!("unknown v1 data type {other}"),
    }
}

fn point_kind(name: &str) -> PointKind {
    match name {
        "coil" => PointKind::Coil,
        "discrete_input" => PointKind::DiscreteInput,
        "holding_register" => PointKind::HoldingRegister,
        "input_register" => PointKind::InputRegister,
        other => panic!("unknown v1 kind {other}"),
    }
}

#[test]
fn real_v1_fixture_migrates_and_keeps_every_mapping() {
    let (dir, model) = migrate_to_model(V1_CONFIG, V1_POINTS, "migration-real");
    let points: Value = serde_yaml::from_str(V1_POINTS).unwrap();
    let points = points.get("points").unwrap().as_sequence().unwrap();
    assert_eq!(points.len(), 100, "fixture point count changed");
    assert_eq!(model.devices.len(), 100, "one device per v1 point");

    for point in points {
        let name = as_str(point.get("name").unwrap()).unwrap();
        let variable = model
            .variable(name, name)
            .unwrap_or_else(|| panic!("missing migrated variable {name}.{name}"));
        let expected_type = point.get("data_type").and_then(as_str).unwrap_or("f64");
        assert_eq!(
            variable.data_type,
            data_type(expected_type),
            "{name}: data_type"
        );
        let has_source = point.get("source").is_some();
        assert_eq!(variable.source.is_some(), has_source, "{name}: source");
        if !has_source {
            // v1 keeps the last client-written value for source-less points.
            assert_eq!(
                variable.access,
                sim_core::config::Access::Rw,
                "{name}: access"
            );
            assert_eq!(
                variable.owner,
                sim_core::config::Owner::Client,
                "{name}: owner"
            );
        }
        if let Some(interval) = point.get("interval_ms").and_then(Value::as_u64) {
            assert_eq!(variable.interval_ms, Some(interval), "{name}: interval_ms");
        }
        if let Some(script) = point
            .get("source")
            .and_then(|s| s.get("script"))
            .and_then(|s| s.get("expr"))
            .and_then(as_str)
        {
            let source = variable.source.as_ref().expect("script source");
            assert_eq!(source.expr.as_ref().unwrap().expr, script, "{name}: expr");
        }
        if let Some(kind) = point.get("kind").and_then(as_str) {
            let address = point.get("address").and_then(Value::as_u64).unwrap() as u16;
            let map = model.modbus_map("modbus_tcp").expect("modbus map");
            let mapped = map
                .points
                .iter()
                .find(|p| p.variable == name)
                .unwrap_or_else(|| panic!("{name}: modbus mapping"));
            assert_eq!(mapped.address, address, "{name}: modbus address");
            assert_eq!(mapped.kind, point_kind(kind), "{name}: modbus kind");
        }
    }

    // IEC 104 and 101 IOAs/TIs carry over.
    for point in points {
        let name = as_str(point.get("name").unwrap()).unwrap();
        if let Some(mapping) = point.get("iec104").and_then(Value::as_mapping) {
            let ioa = mapping.get("ioa").and_then(Value::as_u64).unwrap() as u32;
            let mapped = model.iec104["iec104_main"]
                .points
                .iter()
                .find(|p| p.variable == name)
                .unwrap_or_else(|| panic!("{name}: iec104 mapping"));
            assert_eq!(mapped.ioa, ioa, "{name}: iec104 ioa");
        }
        if let Some(mapping) = point.get("iec101").and_then(Value::as_mapping) {
            let ioa = mapping.get("ioa").and_then(Value::as_u64).unwrap() as u32;
            let Some(map) = model.iec101.get("iec101_main") else {
                // v1 leaves 101 mappings dormant when the section is absent.
                continue;
            };
            let mapped = map
                .points
                .iter()
                .find(|p| p.variable == name)
                .unwrap_or_else(|| panic!("{name}: iec101 mapping"));
            assert_eq!(mapped.ioa, ioa, "{name}: iec101 ioa");
        }
    }

    // PMU channels resolve to real migrated device/variable pairs.
    let pmu = model.drivers.get("pmu_main").expect("pmu driver");
    let channels = pmu.options.get("channels").expect("pmu channels");
    let mut refs = Vec::new();
    for phasor in channels["phasors"].as_sequence().unwrap() {
        refs.push(phasor["re"].as_str().unwrap().to_string());
        refs.push(phasor["im"].as_str().unwrap().to_string());
    }
    for (key, fields) in [
        ("analogs", ["point"].as_slice()),
        ("digitals", ["point"].as_slice()),
    ] {
        if let Some(entries) = channels.get(key).and_then(Value::as_sequence) {
            for entry in entries {
                for field in fields {
                    refs.push(entry[*field].as_str().unwrap().to_string());
                }
            }
        }
    }
    for key in ["freq", "dfreq"] {
        if let Some(value) = channels.get(key).and_then(Value::as_str) {
            refs.push(value.to_string());
        }
    }
    assert_eq!(refs.len(), 16, "PMU channel count");
    for reference in refs {
        let (device, variable) = reference.split_once('.').expect("device.variable");
        assert!(model.variable(device, variable).is_some(), "{reference}");
    }

    assert!(model.drivers.contains_key("modbus_tcp"));
    assert!(model.drivers.contains_key("opcua_main"));
    assert!(model.drivers.contains_key("iec104_main"));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn opt_in_sections_become_driver_options_with_rewritten_refs() {
    let config = r#"
modbus:
  bind: "off"
  serial: "/dev/ttyUSB7"
  baud: 19200
  data_bits: 8
  stop_bits: 1
  parity: even
iec104:
  bind: "off"
opcua:
  endpoint: "off"
s7:
  bind: "127.0.0.1:1102"
  points:
    - { point: temp, area: db, db: 1, byte: 0, type: f32 }
melsec:
  bind: "127.0.0.1:5007"
  points:
    - { point: temp, device: D, address: 10, type: f32 }
fins:
  udp_bind: "127.0.0.1:9601"
  points:
    - { point: temp, area: DM, address: 20, type: f32 }
eip:
  explicit_bind: "127.0.0.1:44819"
  tags:
    - { point: temp, tag: Temp, type: real }
dlms:
  bind: "127.0.0.1:4060"
  objects:
    - { point: temp, obis: "1-0:1.8.0*255" }
update_ms: 100
"#;
    let points = r#"
points:
  - name: temp
    data_type: f32
    source: { constant: { value: 21.5 } }
"#;
    let yaml = simulator::migrate::migrate_str(config, points).unwrap();
    let plant: Value = serde_yaml::from_str(&yaml).unwrap();
    let drivers = plant.get("drivers").unwrap().as_mapping().unwrap();
    for id in [
        "modbus_rtu",
        "s7_main",
        "melsec_main",
        "fins_main",
        "eip_main",
        "dlms_main",
    ] {
        assert!(drivers.contains_key(id), "missing {id} in {yaml}");
    }
    assert!(!drivers.contains_key("modbus_tcp"));
    assert!(!drivers.contains_key("iec104_main"));
    assert_eq!(drivers["modbus_rtu"]["bind"], "/dev/ttyUSB7");
    assert_eq!(drivers["modbus_rtu"]["options"]["transport"], "rtu");
    assert_eq!(
        drivers["s7_main"]["options"]["mappings"][0]["point"],
        "temp.temp"
    );
    assert_eq!(
        drivers["melsec_main"]["options"]["mappings"][0]["point"],
        "temp.temp"
    );
    assert_eq!(
        drivers["fins_main"]["options"]["mappings"][0]["point"],
        "temp.temp"
    );
    assert_eq!(
        drivers["eip_main"]["options"]["tags"][0]["point"],
        "temp.temp"
    );
    assert_eq!(
        drivers["dlms_main"]["options"]["objects"][0]["point"],
        "temp.temp"
    );
}

/// v1 keeps the 104 flow-control numbers in a nested `timing:` block with the
/// timers in seconds; v2 flattens them into `options` and uses milliseconds
/// (D69). The conversion has to preserve the ordering, because v2 validates
/// `t2 < t1 < t3` at load — a wrong unit would make every migrated master
/// un-loadable, and dropping the block would silently retune it.
#[test]
fn iec104_timing_seconds_become_millisecond_options() {
    let config = r#"
modbus:
  bind: "off"
opcua:
  endpoint: "off"
iec104:
  bind: "127.0.0.1:2404"
  push_ms: 120
  max_connections: 4
  timing: { t1: 8, t2: 4, t3: 12, k: 6, w: 4 }
update_ms: 100
"#;
    let points = r#"
points:
  - name: temp
    data_type: f32
    source: { constant: { value: 21.5 } }
    iec104: { ioa: 7 }
"#;
    let yaml = simulator::migrate::migrate_str(config, points).unwrap();
    let plant: Value = serde_yaml::from_str(&yaml).unwrap();
    let options = plant
        .get("drivers")
        .and_then(|d| d.get("iec104_main"))
        .and_then(|d| d.get("options"))
        .and_then(Value::as_mapping)
        .expect("migrated iec104 options");
    assert_eq!(options.get("t1_ms").and_then(Value::as_u64), Some(8000));
    assert_eq!(options.get("t2_ms").and_then(Value::as_u64), Some(4000));
    assert_eq!(options.get("t3_ms").and_then(Value::as_u64), Some(12000));
    assert_eq!(options.get("k").and_then(Value::as_u64), Some(6));
    assert_eq!(options.get("w").and_then(Value::as_u64), Some(4));
    assert_eq!(options.get("push_ms").and_then(Value::as_u64), Some(120));
    assert_eq!(
        options.get("max_connections").and_then(Value::as_u64),
        Some(4)
    );
    // The nested block itself must not leak into v2 options.
    assert!(
        options.get("timing").is_none(),
        "v1's nested timing block must be flattened"
    );

    // And the migrated file must actually load: the ordering survived scaling.
    let dir = temp_dir("timing");
    let path = dir.join("plant.yaml");
    std::fs::write(&path, &yaml).unwrap();
    let model = sim_core::model::Model::load(&path)
        .unwrap_or_else(|error| panic!("migrated timing must load: {error}"));
    let flow = sim_core::iec104_flow::Iec104Flow::from_options(
        &model.drivers["iec104_main"].options,
        "/drivers/iec104_main/options",
    )
    .expect("flow options resolve");
    assert_eq!((flow.k, flow.w), (6, 4));
    assert_eq!(flow.t1, std::time::Duration::from_secs(8));
    let _ = std::fs::remove_dir_all(dir);
}

/// A secured v1 OPC UA server must not migrate into an anonymous, unencrypted
/// one: the policy list, the anonymous flag and the accounts carry over (with
/// v1's `_path` suffixes renamed), while v1-only session caps are dropped rather
/// than turned into options v2 never reads.
#[test]
fn opcua_security_carries_over_without_downgrading() {
    let config = r#"
modbus:
  bind: "off"
iec104:
  bind: "off"
update_ms: 100
opcua:
  endpoint: "opc.tcp://127.0.0.1:4840"
  anonymous: false
  users:
    - { username: admin, password: secret }
  security_policies: [none, basic256sha256]
  max_sessions: 12
"#;
    let points = r#"
points:
  - name: temp
    data_type: f32
    source: { constant: { value: 21.5 } }
"#;
    let yaml = simulator::migrate::migrate_str(config, points).unwrap();
    let plant: Value = serde_yaml::from_str(&yaml).unwrap();
    let options = plant
        .get("drivers")
        .and_then(|d| d.get("opcua_main"))
        .and_then(|d| d.get("options"))
        .and_then(Value::as_mapping)
        .expect("migrated opcua options");
    assert_eq!(
        options.get("security_policies").and_then(Value::as_str),
        None,
        "security_policies must survive as a list, not be flattened to a string"
    );
    let policies = options
        .get("security_policies")
        .and_then(Value::as_sequence)
        .expect("security_policies list");
    let names: Vec<&str> = policies.iter().filter_map(Value::as_str).collect();
    assert_eq!(names, vec!["none", "basic256sha256"]);
    assert_eq!(
        options.get("anonymous").and_then(Value::as_bool),
        Some(false)
    );
    let users = options
        .get("users")
        .and_then(Value::as_sequence)
        .expect("users list");
    assert_eq!(users.len(), 1);
    assert_eq!(
        users[0].get("username").and_then(Value::as_str),
        Some("admin")
    );
    assert_eq!(
        users[0].get("password").and_then(Value::as_str),
        Some("secret")
    );
    assert!(
        options.get("max_sessions").is_none(),
        "v1-only caps must not become unread v2 options"
    );

    // The migrated file must load: v2 validates this matrix at check time, so a
    // wrong spelling here would surface as a rejection rather than silence.
    let dir = temp_dir("opcua-sec");
    let path = dir.join("plant.yaml");
    std::fs::write(&path, &yaml).unwrap();
    sim_core::model::Model::load(&path).expect("migrated opcua security must load");
    let _ = std::fs::remove_dir_all(dir);
}

/// T6.14 / D82: v1 lets two points share an IOA when their ASDU types differ;
/// v2 claims one variable per `(ca, ioa)` and rejects the pair at load. Before
/// this check, `migrate` happily emitted a plant that `simulator check` then
/// refused — a migration that produces an unloadable config. It must fail with a
/// message naming both points instead.
#[test]
fn migrate_refuses_two_points_sharing_one_iec101_ioa() {
    // The exact shape v1's `iec101_same_ioa_different_ti_cache_e2e` uses: a bool
    // (M_SP) and an f32 (M_ME) at the same IOA.
    let config = r#"
update_ms: 200
rest: { bind: "off" }
modbus: { bind: "off" }
opcua: { endpoint: "off" }
iec104: { bind: "off" }
iec101: { serial: "/dev/pts/9", ca: 1 }
"#;
    let points = r#"
points:
  - { name: bit_at_10, data_type: bool, iec101: { ioa: 10 }, source: { constant: { value: 1 } } }
  - { name: word_at_10, data_type: f32, iec101: { ioa: 10 }, source: { constant: { value: 1.5 } } }
"#;
    let error = simulator::migrate::migrate_str(config, points).expect_err("must refuse");
    assert!(
        error.contains("iec101") && error.contains("ioa 10"),
        "error must name the companion and IOA: {error}"
    );
    assert!(
        error.contains("bit_at_10") && error.contains("word_at_10"),
        "error must name both points: {error}"
    );
}

/// The 104 companion is checked the same way, and only when a 104 driver is
/// actually going to be built: a plant whose 104 section is `off` never creates
/// the projection, so its IOAs are not the simulator's business.
#[test]
fn migrate_refuses_shared_iec104_ioa_only_when_the_face_is_built() {
    let points = r#"
points:
  - { name: bit_at_7, data_type: bool, iec104: { ioa: 7 }, source: { constant: { value: 1 } } }
  - { name: word_at_7, data_type: f32, iec104: { ioa: 7 }, source: { constant: { value: 2 } } }
"#;
    let on = r#"
update_ms: 200
rest: { bind: "off" }
modbus: { bind: "off" }
opcua: { endpoint: "off" }
iec104: { bind: "127.0.0.1:2404" }
"#;
    let error = simulator::migrate::migrate_str(on, points).expect_err("must refuse");
    assert!(error.contains("iec104"), "{error}");

    // The same point table with 104 disabled migrates: nothing claims the IOA.
    let off = on.replace("127.0.0.1:2404", "off");
    let yaml = simulator::migrate::migrate_str(&off, points).expect("disabled face must migrate");
    assert!(
        !yaml.contains("iec104_main"),
        "a disabled 104 section must not create a driver:\n{yaml}"
    );
}

/// Explicit `asdu_type` participates in v1's identity, so two points that differ
/// only in the declared type are still one IOA in v2 and must be refused.
#[test]
fn migrate_refuses_shared_ioa_even_with_distinct_explicit_asdu_types() {
    let config = r#"
update_ms: 200
rest: { bind: "off" }
modbus: { bind: "off" }
opcua: { endpoint: "off" }
iec104: { bind: "127.0.0.1:2404" }
"#;
    let points = r#"
points:
  - { name: a, data_type: bool, iec104: { ioa: 7, asdu_type: m_sp_na_1 } }
  - { name: b, data_type: bool, iec104: { ioa: 7, asdu_type: m_ps_na_1 } }
"#;
    let error = simulator::migrate::migrate_str(config, points).expect_err("must refuse");
    assert!(
        error.contains("ioa 7"),
        "the collision must be named by IOA: {error}"
    );
}

/// Auto-allocated IOAs (no explicit `ioa:`) cannot collide by construction, and
/// distinct IOAs must migrate untouched — the check is narrow on purpose.
#[test]
fn migrate_still_accepts_disjoint_ioas_and_auto_allocation() {
    let config = r#"
update_ms: 200
rest: { bind: "off" }
modbus: { bind: "off" }
opcua: { endpoint: "off" }
iec104: { bind: "127.0.0.1:2404" }
"#;
    let points = r#"
points:
  - { name: a, data_type: bool, iec104: { ioa: 7 } }
  - { name: b, data_type: f32, iec104: { ioa: 8 } }
  - { name: auto1, data_type: bool, iec104: {} }
  - { name: auto2, data_type: f32, iec104: {} }
"#;
    let yaml = simulator::migrate::migrate_str(config, points).expect("disjoint IOAs must migrate");
    let dir = temp_dir("disjoint-ioa");
    let path = dir.join("plant.yaml");
    std::fs::write(&path, &yaml).unwrap();
    let model = Model::load(&path).expect("the migrated plant must load");

    // Guard for the rejection message: `migrate` mirrors the projections'
    // inferred ASDU type so it can name what each point claims. That mirror is
    // only honest if it tracks `iec104_map::default_ti`, so pin it here against
    // the real projection rather than against the mirror itself.
    let projection = model.iec104_map("iec104_main").expect("iec104 projection");

    let ti_of = |name: &str| {
        projection
            .points
            .iter()
            .find(|point| point.variable == name)
            .unwrap_or_else(|| panic!("{name} missing from the projection"))
            .ti
    };
    assert_eq!(ti_of("a"), 1, "bool must default to M_SP_NA_1");
    assert_eq!(ti_of("b"), 13, "f32 must default to M_ME_NC_1");

    let _ = std::fs::remove_dir_all(dir);
}

/// The IOA pre-check is deliberately narrower than the loader. Out-of-range
/// addresses belong to the loader, which bounds the 24-bit space
/// (`iec104_map.rs:112`), and the pre-check must **not** duplicate that job by
/// narrowing addresses into a smaller key: IOA `2^32 + 7` and IOA `7` are
/// different numbers that would look identical once truncated to 32 bits. The
/// check skips anything outside the address space and leaves both to `check`.
#[test]
fn migrate_leaves_out_of_range_ioas_to_the_loader() {
    let config = r#"
update_ms: 200
rest: { bind: "off" }
modbus: { bind: "off" }
opcua: { endpoint: "off" }
iec104: { bind: "127.0.0.1:2404" }
"#;
    // 4_294_967_303 == 2^32 + 7, i.e. the value that truncates onto ioa 7.
    let points = r#"
points:
  - { name: a, data_type: bool, iec104: { ioa: 4294967303 } }
  - { name: b, data_type: f32, iec104: { ioa: 7 } }
"#;
    let yaml = simulator::migrate::migrate_str(config, points)
        .expect("migration does not range-check ioas; that is the loader's job");
    // Both addresses must be copied out verbatim: the guard must neither reject
    // the pair nor quietly drop one of them.
    let parsed: serde_yaml::Value = serde_yaml::from_str(&yaml).unwrap();
    let mut claimed: Vec<u64> = parsed["device_types"]
        .as_mapping()
        .expect("device_types")
        .values()
        .filter_map(|device_type| device_type["variables"][0]["bindings"]["iec104"]["ioa"].as_u64())
        .collect();
    claimed.sort_unstable();
    assert_eq!(
        claimed,
        vec![7, 4_294_967_303],
        "both IOAs must survive the rewrite"
    );

    let dir = temp_dir("big-ioa");
    let path = dir.join("plant.yaml");
    std::fs::write(&path, &yaml).unwrap();
    let error = Model::load(&path).expect_err("the out-of-range ioa must be refused at load");
    let message = error.to_string();
    // The rejection must name the offending number (a range/type problem on
    // point `a`), and must not be the pre-check talking about two points.
    assert!(
        message.contains("4294967303"),
        "the loader must name the out-of-range ioa: {message}"
    );
    assert!(
        !message.contains("at most one variable per") && !message.contains("duplicate"),
        "this must be a range rejection, not an invented collision: {message}"
    );
    let _ = std::fs::remove_dir_all(dir);
}
