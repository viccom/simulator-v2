use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use sim_core::config::{Access, Bindings, DeviceCfg, LuaCfg, Owner, VariableKind};
use sim_core::modbus_map::{ModbusMap, PointKind};
use sim_core::model::{Device, VariableDef};
use sim_core::value::DataType;

const DEVICES: usize = 1000;
const POINTS_PER_DEVICE: usize = 100;
const DEVICES_PER_UNIT: usize = 200;

fn bindings(yaml: &str) -> Bindings {
    serde_yaml::from_str(yaml).unwrap()
}

fn device(id: &str, device_bindings: &Bindings, variables: Vec<VariableDef>) -> Device {
    let cfg = DeviceCfg {
        id: id.to_string(),
        device_type: "bench".to_string(),
        name: None,
        description: None,
        location: None,
        vendor: None,
        model: None,
        serial: None,
        firmware: None,
        script: None,
        enabled: true,
        tick_ms: Some(1000),
        lua: None,
        params: BTreeMap::new(),
        overrides: BTreeMap::new(),
        bindings: device_bindings.clone(),
    };
    Device {
        id: id.to_string(),
        cfg,
        device_type: "bench".to_string(),
        variables,
        script: None,
        enabled: true,
        tick_ms: 1000,
        lua: LuaCfg::default(),
        bindings: device_bindings.clone(),
    }
}

fn variable(id: &str, data_type: DataType, variable_bindings: &Bindings) -> VariableDef {
    VariableDef {
        id: id.to_string(),
        data_type,
        kind: VariableKind::Measurement,
        access: Access::R,
        owner: Owner::Source,
        group: None,
        unit: None,
        range: None,
        precision: None,
        interval_ms: None,
        enum_values: Vec::new(),
        default: None,
        source: None,
        script_override: false,
        script_writable: false,
        depends_on: Vec::new(),
        bindings: variable_bindings.clone(),
        description: None,
    }
}

#[test]
fn builds_100k_modbus_points_under_five_seconds() {
    let automatic = bindings("modbus: { kind: holding_register }\n");
    let template = (0..POINTS_PER_DEVICE)
        .map(|index| {
            let data_type = if index % 4 == 0 {
                DataType::U16
            } else {
                DataType::F32
            };
            variable(&format!("p{index:03}"), data_type, &automatic)
        })
        .collect::<Vec<_>>();

    let mut devices = BTreeMap::new();
    for index in 0..DEVICES {
        let id = format!("dev_{index:05}");
        let unit_id = (index / DEVICES_PER_UNIT + 1) as u8;
        let device_bindings = bindings(&format!("modbus: {{ unit_id: {unit_id} }}\n"));
        devices.insert(id.clone(), device(&id, &device_bindings, template.clone()));
    }

    let started = Instant::now();
    let map = ModbusMap::build(&devices, None).unwrap();
    let elapsed = started.elapsed();

    assert_eq!(map.points.len(), DEVICES * POINTS_PER_DEVICE);
    for unit_id in 1..=(DEVICES / DEVICES_PER_UNIT) as u8 {
        assert_eq!(
            map.overlapping(unit_id, PointKind::HoldingRegister, 0, 65536)
                .count(),
            DEVICES_PER_UNIT * POINTS_PER_DEVICE
        );
    }
    assert!(
        elapsed < Duration::from_secs(5),
        "ModbusMap::build took {elapsed:?} for 100k points (limit 5s)"
    );
}

#[test]
fn explicit_ranges_and_auto_fill_match_declaration_semantics() {
    let device_bindings =
        bindings("modbus: { unit_id: 1, blocks: { holding_register: { base: 100, size: 16 } } }\n");
    let explicit_102 = bindings("modbus: { kind: holding_register, type: u16, address: 2 }\n");
    let explicit_100 = bindings("modbus: { kind: holding_register, type: u16, address: 0 }\n");
    let auto = bindings("modbus: { kind: holding_register }\n");

    let variables = vec![
        variable("a", DataType::U16, &explicit_102),
        variable("b", DataType::U16, &explicit_100),
        variable("c", DataType::F32, &auto),
        variable("d", DataType::U16, &auto),
    ];
    let mut devices = BTreeMap::new();
    devices.insert(
        "dev1".to_string(),
        device("dev1", &device_bindings, variables),
    );

    let map = ModbusMap::build(&devices, None).unwrap();
    let address = |name: &str| {
        map.points
            .iter()
            .find(|point| point.variable == name)
            .unwrap()
            .address
    };
    assert_eq!(address("a"), 102);
    assert_eq!(address("b"), 100);
    assert_eq!(
        address("c"),
        103,
        "the f32 skips both the explicit point and one-register hole"
    );
    assert_eq!(
        address("d"),
        101,
        "the u16 fills the remaining one-register hole"
    );
}
