//! A Modbus read must only touch the points inside the requested address
//! window, not scan the whole map. `ModbusMap::overlapping` is that window
//! query; the old request path filtered all 100k points per request.

use std::fs;
use std::path::PathBuf;

use sim_core::modbus_map::PointKind;
use sim_core::model::Model;

fn temp_project(name: &str, body: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "simulator-v2-modbus-range-{}-{name}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("plant.yaml"), body).unwrap();
    dir.join("plant.yaml")
}

fn model() -> Model {
    let body = r#"
version: 1
plant: { id: modbus-range }
simulation: { tick_ms: 20, clock: virtual, epoch_ms: 0 }
rest: { enabled: false }
device_types:
  bench:
    variables:
      - { id: a, type: f32, kind: measurement, access: R, owner: source,
          source: { constant: { value: 1.0 } },
          bindings: { modbus: { kind: holding_register, address: 0, type: f32 } } }
      - { id: b, type: f32, kind: measurement, access: R, owner: source,
          source: { constant: { value: 2.0 } },
          bindings: { modbus: { kind: holding_register, address: 2, type: f32 } } }
      - { id: c, type: f32, kind: measurement, access: R, owner: source,
          source: { constant: { value: 3.0 } },
          bindings: { modbus: { kind: holding_register, address: 100, type: f32 } } }
      - { id: d, type: f32, kind: measurement, access: R, owner: source,
          source: { constant: { value: 4.0 } },
          bindings: { modbus: { kind: holding_register, address: 102, type: f32 } } }
      - { id: e, type: f32, kind: measurement, access: R, owner: source,
          source: { constant: { value: 5.0 } },
          bindings: { modbus: { kind: holding_register, address: 104, type: f32 } } }
devices:
  - { id: dev1, type: bench, bindings: { modbus: { unit_id: 1 } } }
drivers:
  mb: { protocol: modbus, bind: "127.0.0.1:0", devices: [dev1] }
"#;
    let path = temp_project("model", body);
    Model::load(&path).unwrap()
}

#[test]
fn overlapping_windows_select_only_points_in_range() {
    let model = model();
    let map = model.modbus_map_any().expect("modbus map");
    let addrs = |unit: u8, start: u32, end: u32| -> Vec<u16> {
        map.overlapping(unit, PointKind::HoldingRegister, start, end)
            .map(|point| point.address)
            .collect()
    };
    assert_eq!(
        addrs(1, 0, 2),
        vec![0],
        "window covers exactly the first f32"
    );
    assert_eq!(
        addrs(1, 1, 3),
        vec![0, 2],
        "a window may straddle two points"
    );
    assert_eq!(addrs(1, 2, 4), vec![2]);
    assert_eq!(
        addrs(1, 3, 4),
        vec![2],
        "a two-register point starting before the window still overlaps it"
    );
    assert_eq!(addrs(1, 4, 100), Vec::<u16>::new(), "gap between blocks");
    assert_eq!(addrs(1, 100, 106), vec![100, 102, 104]);
    assert!(
        addrs(2, 0, 65536).is_empty(),
        "a different unit has no points here"
    );
    assert!(
        map.overlapping(1, PointKind::Coil, 0, 65536)
            .next()
            .is_none(),
        "a different kind has no points here"
    );
}
