use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use sim_core::config::{Access, ClockMode};
use sim_core::data::DataValue;
use sim_core::model::Model;
use sim_core::quality::Quality;
use sim_core::runtime::Runtime;
use sim_core::scheduler::Scheduler;
use sim_core::value::{DataType, Scalar, Value};
use sim_core::write::{WriteQueue, WriteRequest, WriteSource};

fn temp_config(name: &str, content: &str) -> PathBuf {
    let path =
        std::env::temp_dir().join(format!("simulator-v2-{}-{}.yaml", std::process::id(), name));
    fs::write(&path, content).unwrap();
    path
}

fn example_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/plant.example.yaml")
}

fn minimal_config() -> String {
    r#"
version: 1
plant: { id: demo }
device_types:
  sensor:
    variables:
      - id: value
        type: f32
        kind: measurement
        access: R
        owner: source
        source: { constant: { value: 1.0 } }
devices:
  - { id: dev1, type: sensor }
"#
    .to_string()
}

#[test]
fn value_roundtrip_and_scalar_types() {
    assert_eq!(
        Scalar::Int(5).into_value(DataType::U16, "/v").unwrap(),
        Value::UInt(5)
    );
    assert_eq!(
        Scalar::Float(1.5).into_value(DataType::F32, "/v").unwrap(),
        Value::Float(1.5)
    );
    assert!(Scalar::Int(-1).into_value(DataType::U16, "/v").is_err());
    assert!(Scalar::Float(f64::NAN)
        .into_value(DataType::F64, "/v")
        .is_err());
}

#[test]
fn quality_and_data_value() {
    assert_eq!(Quality::parse("good", "/q").unwrap(), Quality::Good);
    assert_eq!(
        Quality::parse("uncertain", "/q").unwrap(),
        Quality::Uncertain
    );
    assert_eq!(Quality::parse("bad", "/q").unwrap(), Quality::Bad);
    assert!(Quality::parse("Bad", "/q").is_err());
    let value = DataValue::good(Value::Float(1.0), 123);
    assert_eq!(value.source_ts, 123);
    assert_eq!(value.quality, Quality::Good);
}

#[test]
fn model_example_loads_and_modbus_points() {
    let model = Model::load(example_path()).unwrap();
    assert_eq!(model.plant.id, "demo");
    assert_eq!(model.devices.len(), 2);
    assert_eq!(model.modbus_points(), 8);
    assert_eq!(model.devices["tank1"].tick_ms, 100);
    assert_eq!(
        model.variable("tank1", "valve_cmd").unwrap().access,
        Access::Rw
    );
}

#[test]
fn model_rejects_owner_access_mismatch() {
    let path = temp_config(
        "owner-access",
        r#"
version: 1
plant: { id: demo }
device_types:
  bad:
    variables:
      - id: x
        type: f32
        kind: control
        access: R
        owner: client
devices:
  - { id: d1, type: bad }
"#,
    );
    let error = Model::load(&path).unwrap_err().to_string();
    assert!(
        error.contains("owner: client requires access: RW"),
        "{error}"
    );
    let _ = fs::remove_file(path);
}

#[test]
fn model_rejects_type_level_unit_id() {
    let path = temp_config(
        "type-unit",
        r#"
version: 1
plant: { id: demo }
device_types:
  bad:
    bindings:
      modbus: { unit_id: 1 }
    variables:
      - id: x
        type: u16
        kind: measurement
        access: R
        owner: source
        source: { constant: { value: 1 } }
devices:
  - { id: d1, type: bad }
"#,
    );
    let error = Model::load(&path).unwrap_err().to_string();
    assert!(
        error.contains("unit_id is only allowed at device-level"),
        "{error}"
    );
    let _ = fs::remove_file(path);
}

#[test]
fn model_rejects_variable_level_unit_id() {
    let path = temp_config(
        "variable-unit",
        r#"
version: 1
plant: { id: demo }
device_types:
  bad:
    variables:
      - id: x
        type: u16
        kind: measurement
        access: R
        owner: source
        source: { constant: { value: 1 } }
        bindings:
          modbus: { unit_id: 1, kind: holding_register }
devices:
  - { id: d1, type: bad }
"#,
    );
    let error = Model::load(&path).unwrap_err().to_string();
    assert!(
        error.contains("unit_id is only allowed at device-level"),
        "{error}"
    );
    let _ = fs::remove_file(path);
}

#[test]
fn model_rejects_duplicate_variable_and_device() {
    let duplicate_variable = temp_config(
        "dup-var",
        r#"
version: 1
plant: { id: demo }
device_types:
  bad:
    variables:
      - { id: x, type: u16, kind: measurement, access: R, owner: source, source: { constant: { value: 1 } } }
      - { id: x, type: u16, kind: measurement, access: R, owner: source, source: { constant: { value: 1 } } }
devices:
  - { id: d1, type: bad }
"#,
    );
    assert!(Model::load(&duplicate_variable).is_err());
    let _ = fs::remove_file(duplicate_variable);

    let duplicate_device = temp_config(
        "dup-device",
        &minimal_config().replace(
            "  - { id: dev1, type: sensor }",
            "  - { id: dev1, type: sensor }\n  - { id: dev1, type: sensor }",
        ),
    );
    assert!(Model::load(&duplicate_device).is_err());
    let _ = fs::remove_file(duplicate_device);
}

#[test]
fn model_rejects_driver_overlap_and_off() {
    let overlap = temp_config(
        "driver-overlap",
        &minimal_config().replace(
            "devices:\n",
            "drivers:\n  a: { protocol: modbus, bind: '127.0.0.1:0', devices: [dev1] }\n  b: { protocol: modbus, bind: '127.0.0.1:1', devices: [dev1] }\ndevices:\n",
        ),
    );
    assert!(Model::load(&overlap).is_err());
    let _ = fs::remove_file(overlap);

    let off = temp_config(
        "bind-off",
        &minimal_config().replace(
            "devices:\n",
            "rest: { bind: 'off' }\ndrivers: { a: { protocol: modbus, bind: 'off' } }\ndevices:\n",
        ),
    );
    assert!(Model::load(&off).is_err());
    let _ = fs::remove_file(off);
}

/// A sensor carrying a Modbus projection, so both faces have points to map.
const PROJECTED: &str = r#"
version: 1
plant: { id: demo }
device_types:
  sensor:
    variables:
      - id: value
        type: f32
        kind: measurement
        access: R
        owner: source
        source: { constant: { value: 1.0 } }
        bindings: { modbus: { kind: holding_register, address: 0, type: f32 } }
devices:
  - { id: dev1, type: sensor, bindings: { modbus: { unit_id: 1 } } }
"#;

fn with_drivers(drivers: &str) -> String {
    PROJECTED.replacen("devices:\n", &format!("drivers:\n{drivers}devices:\n"), 1)
}

#[test]
fn driver_overlap_is_scoped_to_a_protocol_face() {
    // Two Modbus faces (TCP + RTU) may select the same device: v1 serves one
    // point table over both, and D56 keeps that in v2.
    let coexist = temp_config(
        "driver-faces-coexist",
        &with_drivers(
            "  tcp: { protocol: modbus, bind: '127.0.0.1:0', devices: [dev1] }\n  rtu: { protocol: modbus, bind: '/dev/ttyUSB-sim-v2', devices: [dev1], options: { transport: rtu } }\n",
        ),
    );
    let model = Model::load(&coexist).expect("tcp + rtu faces on one device must load");
    assert_eq!(model.drivers.len(), 2);
    // Each face gets its own projection over the same device, so the point is
    // mapped twice rather than served from one shared global table.
    assert_eq!(model.modbus_map("tcp").expect("tcp map").points.len(), 1);
    assert_eq!(model.modbus_map("rtu").expect("rtu map").points.len(), 1);
    assert_eq!(model.modbus_points(), 2);
    let _ = fs::remove_file(coexist);

    // Two instances of the *same* face still collide.
    let same_face = temp_config(
        "driver-same-face",
        &with_drivers(
            "  a: { protocol: modbus, bind: '/dev/ttyA', devices: [dev1], options: { transport: rtu } }\n  b: { protocol: modbus, bind: '/dev/ttyB', devices: [dev1], options: { transport: rtu } }\n",
        ),
    );
    let error = Model::load(&same_face).expect_err("two rtu instances on one device");
    assert!(
        error.to_string().contains("already selected by driver"),
        "{error}"
    );
    let _ = fs::remove_file(same_face);

    // A serial face must not be handed a host:port bind, and its serial options
    // are domain-checked at load time so `check` catches them before any open().
    for (name, options, bind) in [
        ("rtu-tcp-bind", "{ transport: rtu }", "'127.0.0.1:1502'"),
        ("rtu-empty-bind", "{ transport: rtu }", "''"),
        (
            "rtu-bad-baud",
            "{ transport: rtu, baud: 100000 }",
            "'/dev/ttyA'",
        ),
        (
            "rtu-bad-databits",
            "{ transport: rtu, data_bits: 4 }",
            "'/dev/ttyA'",
        ),
        (
            "rtu-bad-stopbits",
            "{ transport: rtu, stop_bits: 3 }",
            "'/dev/ttyA'",
        ),
        (
            "rtu-bad-parity",
            "{ transport: rtu, parity: mark }",
            "'/dev/ttyA'",
        ),
        ("rtu-bad-transport", "{ transport: ascii }", "'/dev/ttyA'"),
        ("tcp-with-serial-key", "{ baud: 9600 }", "'127.0.0.1:0'"),
    ] {
        let path = temp_config(
            name,
            &with_drivers(&format!(
                "  d: {{ protocol: modbus, bind: {bind}, devices: [dev1], options: {options} }}\n"
            )),
        );
        let error = Model::load(&path).expect_err("{name} must be rejected");
        let message = error.to_string();
        assert!(
            message.contains(&format!(
                "/drivers/d/{}",
                if bind.contains(':') && name == "rtu-tcp-bind" {
                    "bind"
                } else {
                    "options"
                }
            )) || message.contains("/drivers/d/bind"),
            "{name}: {message}"
        );
        let _ = fs::remove_file(path);
    }
}

#[test]
fn modbus_auto_allocation_and_explicit_priority() {
    let cfg = r#"
version: 1
plant: { id: demo }
device_types:
  sensor:
    bindings:
      modbus:
        blocks:
          holding_register: { base: 100, size: 10 }
    variables:
      - id: a
        type: f32
        kind: measurement
        access: R
        owner: source
        source: { constant: { value: 1.0 } }
        bindings: { modbus: { kind: holding_register, type: f32 } }
      - id: b
        type: u16
        kind: measurement
        access: R
        owner: source
        source: { constant: { value: 1 } }
        bindings: { modbus: { kind: holding_register, type: u16 } }
      - id: c
        type: f32
        kind: measurement
        access: R
        owner: source
        source: { constant: { value: 1.0 } }
        bindings: { modbus: { kind: holding_register, type: f32 } }
devices:
  - id: d1
    type: sensor
    bindings: { modbus: { unit_id: 1 } }
"#;
    let path = temp_config("modbus-auto", cfg);
    let model = Model::load(&path).unwrap();
    let mut addresses = model
        .modbus_map_any()
        .unwrap()
        .points
        .iter()
        .map(|point| (point.variable.as_str(), point.address))
        .collect::<Vec<_>>();
    addresses.sort();
    assert_eq!(addresses, vec![("a", 100), ("b", 102), ("c", 103)]);
    let _ = fs::remove_file(path);

    let explicit_cfg = r#"
version: 1
plant: { id: demo }
device_types:
  sensor:
    bindings:
      modbus:
        blocks:
          holding_register: { base: 100, size: 10 }
    variables:
      - id: a
        type: f32
        kind: measurement
        access: R
        owner: source
        source: { constant: { value: 1.0 } }
        bindings: { modbus: { kind: holding_register, type: f32 } }
      - id: b
        type: u16
        kind: measurement
        access: R
        owner: source
        source: { constant: { value: 1 } }
        bindings: { modbus: { kind: holding_register, type: u16, address: 0 } }
      - id: c
        type: f32
        kind: measurement
        access: R
        owner: source
        source: { constant: { value: 1.0 } }
        bindings: { modbus: { kind: holding_register, type: f32 } }
devices:
  - id: d1
    type: sensor
    bindings: { modbus: { unit_id: 1 } }
"#;
    let path = temp_config("modbus-explicit", explicit_cfg);
    let model = Model::load(&path).unwrap();
    let b = model
        .modbus_map_any()
        .unwrap()
        .points
        .iter()
        .find(|point| point.variable == "b")
        .unwrap();
    assert_eq!(b.address, 100);
    let a = model
        .modbus_map_any()
        .unwrap()
        .points
        .iter()
        .find(|point| point.variable == "a")
        .unwrap();
    assert_eq!(a.address, 101);
    let _ = fs::remove_file(path);
}

#[test]
fn modbus_rejects_f64_and_collision() {
    let f64_cfg = r#"
version: 1
plant: { id: demo }
device_types:
  bad:
    variables:
      - id: x
        type: f64
        kind: measurement
        access: R
        owner: source
        source: { constant: { value: 1.0 } }
        bindings: { modbus: { kind: holding_register } }
devices:
  - id: d1
    type: bad
    bindings: { modbus: { unit_id: 1 } }
"#;
    let path = temp_config("modbus-f64", f64_cfg);
    assert!(Model::load(&path).is_err());
    let _ = fs::remove_file(path);

    let collision = r#"
version: 1
plant: { id: demo }
device_types:
  sensor:
    variables:
      - id: x
        type: f32
        kind: measurement
        access: R
        owner: source
        source: { constant: { value: 1.0 } }
        bindings: { modbus: { kind: holding_register, type: f32, address: 0 } }
devices:
  - { id: d1, type: sensor, bindings: { modbus: { unit_id: 1 } } }
  - { id: d2, type: sensor, bindings: { modbus: { unit_id: 1 } } }
"#;
    let path = temp_config("modbus-collision", collision);
    assert!(Model::load(&path).is_err());
    let _ = fs::remove_file(path);
}

#[test]
fn modbus_projection_is_per_driver_instance() {
    let cfg = r#"
version: 1
plant: { id: demo }
device_types:
  sensor:
    variables:
      - id: x
        type: u16
        kind: measurement
        access: R
        owner: source
        source: { constant: { value: 1 } }
        bindings: { modbus: { kind: holding_register, type: u16, address: 0 } }
devices:
  - { id: d1, type: sensor, bindings: { modbus: { unit_id: 1 } } }
  - { id: d2, type: sensor, bindings: { modbus: { unit_id: 1 } } }
drivers:
  a: { protocol: modbus, bind: '127.0.0.1:0', devices: [d1] }
  b: { protocol: modbus, bind: '127.0.0.1:0', devices: [d2] }
"#;
    let path = temp_config("modbus-per-driver", cfg);
    let model = Model::load(&path).unwrap();
    assert_eq!(model.modbus.len(), 2);
    assert_eq!(model.modbus_map("a").unwrap().points.len(), 1);
    assert_eq!(model.modbus_map("a").unwrap().points[0].device, "d1");
    assert_eq!(model.modbus_map("b").unwrap().points[0].device, "d2");
    assert_eq!(model.modbus_points(), 2);
    let _ = fs::remove_file(path);
}

#[test]
fn runtime_write_and_scheduler_determinism() {
    let cfg = minimal_config().replace(
        "        source: { constant: { value: 1.0 } }",
        "        source: { constant: { value: 1.0 } }\n      - id: cmd\n        type: f32\n        kind: control\n        access: RW\n        owner: client\n        default: 0",
    );
    let path = temp_config("runtime", &cfg);
    let mut model = Model::load(&path).unwrap();
    model.simulation.clock = ClockMode::Virtual;
    model.simulation.epoch_ms = Some(0);
    let model = Arc::new(model);
    let mut a = Scheduler::new(Runtime::new(model.clone()).unwrap());
    let mut b = Scheduler::new(Runtime::new(model).unwrap());
    a.runtime
        .apply_external_write("dev1", "cmd", Value::Float(2.0), WriteSource::Rest)
        .unwrap();
    b.runtime
        .apply_external_write("dev1", "cmd", Value::Float(2.0), WriteSource::Rest)
        .unwrap();
    assert_eq!(
        a.runtime.value("dev1", "cmd").unwrap().value,
        Value::Float(2.0)
    );
    assert!(a
        .runtime
        .apply_external_write("dev1", "value", Value::Float(2.0), WriteSource::Rest)
        .is_err());
    a.step_virtual_n(5).unwrap();
    b.step_virtual_n(5).unwrap();
    assert_eq!(
        a.snapshot().devices["dev1"].values,
        b.snapshot().devices["dev1"].values
    );
    let _ = fs::remove_file(path);
}

#[test]
fn write_queue_applies_and_acks() {
    let cfg = minimal_config().replace(
        "        source: { constant: { value: 1.0 } }",
        "        source: { constant: { value: 1.0 } }\n      - id: cmd\n        type: f32\n        kind: control\n        access: RW\n        owner: client\n        default: 0",
    );
    let path = temp_config("write-queue", &cfg);
    let model = Arc::new(Model::load(&path).unwrap());
    let mut runtime = Runtime::new(model).unwrap();
    let queue = WriteQueue::new();
    let (tx, rx) = std::sync::mpsc::channel();
    queue
        .submit(WriteRequest {
            device: "dev1".to_string(),
            variable: "cmd".to_string(),
            value: Value::Float(3.0),
            source: WriteSource::Rest,
            ack: Some(tx),
        })
        .unwrap();
    runtime.drain_writes(&queue);
    assert!(rx.recv().unwrap().is_ok());
    assert_eq!(
        runtime.value("dev1", "cmd").unwrap().value,
        Value::Float(3.0)
    );
    let _ = fs::remove_file(path);
}
