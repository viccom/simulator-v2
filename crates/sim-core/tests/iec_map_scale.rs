use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use sim_core::config::{Access, Bindings, DeviceCfg, LuaCfg, Owner, VariableKind};
use sim_core::iec101_map::Iec101Map;
use sim_core::iec104_map::Iec104Map;
use sim_core::model::{Device, VariableDef};
use sim_core::value::DataType;

const DEVICES: usize = 1000;
const POINTS_PER_DEVICE: usize = 100;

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

fn devices_with(variable_bindings: &Bindings) -> BTreeMap<String, Device> {
    let template = (0..POINTS_PER_DEVICE)
        .map(|index| {
            let data_type = if index % 4 == 0 {
                DataType::U16
            } else {
                DataType::F32
            };
            variable(&format!("p{index:04}"), data_type, variable_bindings)
        })
        .collect::<Vec<_>>();
    let none = bindings("{}\n");
    let mut devices = BTreeMap::new();
    for index in 0..DEVICES {
        let id = format!("dev_{index:05}");
        devices.insert(id.clone(), device(&id, &none, template.clone()));
    }
    devices
}

#[test]
fn builds_100k_iec104_points_under_five_seconds() {
    let devices = devices_with(&bindings("iec104: {}\n"));
    let started = Instant::now();
    let map = Iec104Map::build(&devices, None).unwrap();
    let elapsed = started.elapsed();

    assert_eq!(map.points.len(), DEVICES * POINTS_PER_DEVICE);
    let ioas: BTreeSet<u32> = map.points.iter().map(|point| point.ioa).collect();
    assert_eq!(ioas.len(), DEVICES * POINTS_PER_DEVICE);
    assert_eq!(*ioas.first().unwrap(), 1);
    assert_eq!(*ioas.last().unwrap(), 100_000);
    assert!(
        elapsed < Duration::from_secs(5),
        "Iec104Map::build took {elapsed:?} for 100k points (limit 5s)"
    );
}

#[test]
fn builds_100k_iec101_points_under_five_seconds() {
    let devices = devices_with(&bindings("iec101: {}\n"));
    let started = Instant::now();
    let map = Iec101Map::build(&devices, None).unwrap();
    let elapsed = started.elapsed();

    assert_eq!(map.points.len(), DEVICES * POINTS_PER_DEVICE);
    let ioas: BTreeSet<u32> = map.points.iter().map(|point| point.ioa).collect();
    assert_eq!(ioas.len(), DEVICES * POINTS_PER_DEVICE);
    assert_eq!(*ioas.first().unwrap(), 1);
    assert_eq!(*ioas.last().unwrap(), 100_000);
    assert!(
        elapsed < Duration::from_secs(5),
        "Iec101Map::build took {elapsed:?} for 100k points (limit 5s)"
    );
}
