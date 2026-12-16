use std::fs;
use std::net::TcpListener;
use std::path::PathBuf;

use sim_core::model::Model;
use simulator::driver_modbus::ModbusServer;
use simulator::manager::validate_driver_configs_report;

fn project(name: &str, drivers: &str) -> Model {
    let dir: PathBuf = std::env::temp_dir().join(format!(
        "simulator-v2-driver-validation-{}-{name}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("plant.yaml");
    fs::write(
        &path,
        format!(
            r#"
version: 1
plant: {{ id: driver-validation }}
simulation: {{ tick_ms: 10 }}
device_types:
  bench:
    variables:
      - {{ id: value, type: u16, kind: measurement, access: R, owner: source,
          default: 1, source: {{ constant: {{ value: 1 }} }},
          bindings: {{ modbus: {{ kind: holding_register, address: 0 }} }} }}
devices:
  - {{ id: d1, type: bench, bindings: {{ modbus: {{ unit_id: 1 }} }} }}
drivers:
{drivers}
"#
        ),
    )
    .unwrap();
    Model::load(&path).expect("fixture model")
}

#[test]
fn validating_a_driver_does_not_bind_its_port() {
    let occupied = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = occupied.local_addr().unwrap();
    let model = project(
        "occupied",
        &format!("  mb1:\n    protocol: modbus\n    bind: \"{address}\"\n    devices: [d1]\n"),
    );
    validate_driver_configs_report(&model).expect("pure validation must not need the port");
    let error = ModbusServer::bind(&model, "mb1")
        .err()
        .expect("the actual runtime bind must still fail on an occupied port");
    assert!(error.to_string().contains("bind modbus"), "{error}");
}

#[test]
fn disabled_drivers_are_validated_but_may_omit_bind() {
    let model = project(
        "disabled-valid",
        "  off:\n    protocol: modbus\n    enabled: false\n    devices: [d1]\n",
    );
    validate_driver_configs_report(&model).expect("a disabled driver may omit bind");

    let model = project(
        "disabled-unknown",
        "  off:\n    protocol: modbus\n    enabled: false\n    devices: [d1]\n    options: { bogus: 1 }\n",
    );
    let error = validate_driver_configs_report(&model).expect_err("unknown keys are not defaulted");
    assert!(
        error.to_string().contains("/drivers/off/options/bogus"),
        "{error}"
    );
}

#[cfg(not(feature = "pmu"))]
#[test]
fn an_uncompiled_disabled_face_is_a_warning_but_enabling_it_is_an_error() {
    let model = project(
        "uncompiled-off",
        "  pmu1:\n    protocol: pmu\n    enabled: false\n",
    );
    let warnings =
        validate_driver_configs_report(&model).expect("disabled face may stay uncompiled");
    assert_eq!(warnings.len(), 1);
    assert_eq!(warnings[0].code, "protocol_not_compiled");

    let model = project(
        "uncompiled-on",
        "  pmu1:\n    protocol: pmu\n    bind: \"127.0.0.1:0\"\n    options: { data_rate_fps: 25, channels: { idcode: SIM, stn: STN, phasors: [] } }\n",
    );
    let error = validate_driver_configs_report(&model).expect_err("enabling it must fail");
    assert!(error.to_string().contains("not compiled in"), "{error}");
}
