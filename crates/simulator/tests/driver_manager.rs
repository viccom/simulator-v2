use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

use sim_core::config::DriverCfg;
use simulator::driver::{DriverCtx, DriverState, ProtocolDriver};
use simulator::manager::{ApplyMode, DriverManager};

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "simulator-v2-manager-{}-{name}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_project(dir: &Path) -> PathBuf {
    let path = dir.join("plant.yaml");
    fs::write(
        &path,
        r#"
version: 1
plant: { id: manager-bench }
simulation: { tick_ms: 10, clock: real, epoch_ms: 0 }
rest: { enabled: false }
device_types:
  bench:
    variables:
      - { id: value, type: u16, kind: measurement, access: R, owner: source, default: 1,
          source: { constant: { value: 1 } } }
devices:
  - { id: dev1, type: bench }
  - { id: dev2, type: bench }
drivers:
  mb1:
    protocol: modbus
    bind: "127.0.0.1:0"
    devices: [dev1]
"#,
    )
    .unwrap();
    path
}

fn driver_cfg(bind: &str, device: &str) -> DriverCfg {
    DriverCfg {
        protocol: sim_core::config::Protocol::Modbus,
        enabled: true,
        bind: Some(bind.to_string()),
        devices: Some(vec![device.to_string()]),
        filter: None,
        options: BTreeMap::new(),
        description: None,
    }
}

#[test]
fn manager_stats_and_apply_modes_cover_live_and_restart() {
    let dir = temp_dir("lifecycle");
    let path = write_project(&dir);
    let model = std::sync::Arc::new(sim_core::model::Model::load(&path).unwrap());
    let mut manager = DriverManager::start(model).unwrap();
    assert!(manager.is_ready());
    assert_eq!(manager.model_version(), 1);
    assert_eq!(manager.driver_status()[0].state, DriverState::Running);

    let live = manager.model().drivers["mb1"].clone();
    assert_eq!(
        manager.apply_driver_cfg("mb1", live.clone()).unwrap(),
        ApplyMode::Live
    );
    assert_eq!(manager.model_version(), 2);
    assert!(manager.is_ready());

    let mut restart = live;
    restart.options.insert(
        "max_connections".to_string(),
        serde_yaml::from_str("10").unwrap(),
    );
    assert_eq!(
        manager.apply_driver_cfg("mb1", restart).unwrap(),
        ApplyMode::Restart
    );
    assert_eq!(manager.model_version(), 3);

    manager.stop();
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn manager_rejects_overlap_and_failed_start_rolls_back() {
    let dir = temp_dir("rollback");
    let path = write_project(&dir);
    let model = std::sync::Arc::new(sim_core::model::Model::load(&path).unwrap());
    let mut manager = DriverManager::start(model).unwrap();

    let overlap = driver_cfg("127.0.0.1:0", "dev1");
    assert!(manager.apply_driver_cfg("mb2", overlap).is_err());
    assert_eq!(manager.model_version(), 1);
    assert!(manager.is_ready());

    let occupied = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let occupied_addr = occupied.local_addr().unwrap().to_string();
    let bad = driver_cfg(&occupied_addr, "dev2");
    assert!(manager.apply_driver_cfg("mb_bad", bad).is_err());
    assert_eq!(manager.model_version(), 1);
    assert!(manager.is_ready());
    assert_eq!(manager.driver_status()[0].state, DriverState::Running);

    manager.stop();
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn failed_model_reload_keeps_old_model_and_snapshot() {
    let dir = temp_dir("reload");
    let path = write_project(&dir);
    let model = std::sync::Arc::new(sim_core::model::Model::load(&path).unwrap());
    let mut manager = DriverManager::start(model).unwrap();
    let before = manager.snapshot();
    fs::write(&path, "version: 1\nplant: [").unwrap();
    assert!(manager.reload_config().is_err());
    assert_eq!(manager.model_version(), 1);
    assert_eq!(manager.snapshot().devices.len(), before.devices.len());
    assert!(manager.is_ready());
    manager.stop();
    let _ = fs::remove_dir_all(dir);
}

/// Two bound faces over one model are independent units of lifecycle
/// (T4.1 "stop isolation", asserted for the first time here — T6.8): stopping
/// one closes its socket and leaves the other running and reachable on the
/// wire, and the stopped one can be brought back without disturbing its
/// neighbour.
///
/// This is the level at which isolation genuinely exists. The manager's own
/// config path (`apply_driver_cfg`) tears the whole set down and rebinds it
/// (D50), so per-instance start/stop endpoints are still open M6 work (T6.2).
#[test]
fn one_face_can_be_stopped_without_disturbing_the_other() {
    let dir = temp_dir("stop-isolation");
    let path = dir.join("plant.yaml");
    fs::write(
        &path,
        r#"
version: 1
plant: { id: isolation-bench }
simulation: { tick_ms: 10, clock: real, epoch_ms: 0 }
rest: { enabled: false }
device_types:
  bench:
    variables:
      - { id: value, type: u16, kind: measurement, access: R, owner: source, default: 7,
          source: { constant: { value: 7 } },
          bindings: { modbus: { kind: holding_register, address: 0 } } }
devices:
  - { id: dev1, type: bench, bindings: { modbus: { unit_id: 1 } } }
  - { id: dev2, type: bench, bindings: { modbus: { unit_id: 2 } } }
drivers:
  mb1:
    protocol: modbus
    bind: "127.0.0.1:0"
    devices: [dev1]
  mb2:
    protocol: modbus
    bind: "127.0.0.1:0"
    devices: [dev2]
"#,
    )
    .unwrap();

    let model = std::sync::Arc::new(sim_core::model::Model::load(&path).unwrap());
    let sim = simulator::SimulationHandle::new(model.clone()).unwrap();
    let state = sim.state();

    let mut first = simulator::ModbusServer::bind(&model, "mb1").expect("bind mb1");
    let mut second = simulator::ModbusServer::bind(&model, "mb2").expect("bind mb2");
    let second_bind = second.bind_addr().to_string();
    let first_bind = first.bind_addr().to_string();
    first
        .start(DriverCtx {
            state: state.clone(),
        })
        .expect("start mb1");
    second
        .start(DriverCtx {
            state: state.clone(),
        })
        .expect("start mb2");
    assert_eq!(first.status().state, DriverState::Running);
    assert_eq!(second.status().state, DriverState::Running);

    // Both serve before the stop.
    assert_eq!(read_holding(&second_bind, 2, 0), Some(7));
    assert_eq!(read_holding(&first_bind, 1, 0), Some(7));

    first.stop().expect("stop mb1");
    assert_eq!(first.status().state, DriverState::Stopped);
    // The stopped face released its listener, so nothing accepts there any more.
    assert!(
        TcpStream::connect(&first_bind).is_err(),
        "a stopped face must not keep accepting connections at {first_bind}"
    );

    // The neighbour is untouched: still Running, still answering on the wire.
    assert_eq!(second.status().state, DriverState::Running);
    assert_eq!(
        read_holding(&second_bind, 2, 0),
        Some(7),
        "the surviving face must keep projecting the model"
    );

    // And the stopped face comes back on its own (D48 rebuild rebinds it),
    // while the neighbour keeps serving throughout.
    first
        .rebuild(&model, state.clone())
        .expect("rebuild reopens the stopped face");
    let revived_bind = first.bind_addr().to_string();
    assert_eq!(first.status().state, DriverState::Running);
    assert_eq!(read_holding(&revived_bind, 1, 0), Some(7));
    assert_eq!(read_holding(&second_bind, 2, 0), Some(7));

    first.stop().expect("stop mb1 again");
    second.stop().expect("stop mb2 again");
    drop(sim);
    let _ = fs::remove_dir_all(dir);
}

/// One plain FC3 read used by the isolation case. `None` means the request did
/// not get a well-formed response, which is how a closed listener shows up.
fn read_holding(bind: &str, unit: u8, address: u16) -> Option<u16> {
    let mut stream = TcpStream::connect(bind).ok()?;
    stream.set_read_timeout(Some(Duration::from_secs(3))).ok()?;
    let mut request = 1u16.to_be_bytes().to_vec();
    request.extend([0, 0]);
    // MBAP length covers the unit id plus the PDU: 1 + (1 + 2 + 2) = 6.
    request.extend(6u16.to_be_bytes());
    request.extend([unit, 3]);
    request.extend(address.to_be_bytes());
    request.extend(1u16.to_be_bytes());
    stream.write_all(&request).ok()?;
    stream.flush().ok()?;
    let mut header = [0u8; 7];
    stream.read_exact(&mut header).ok()?;
    let len = u16::from_be_bytes([header[4], header[5]]) as usize;
    let mut body = vec![0u8; len - 1];
    stream.read_exact(&mut body).ok()?;
    // The 7-byte header already carried the unit id, so body is
    // [function, byte_count, data…].
    if body.len() < 4 || body[0] != 3 {
        return None;
    }
    Some(u16::from_be_bytes([body[2], body[3]]))
}

/// Manager level: disabling one face is a live change that keeps the plant
/// ready, and a full shutdown must be reported truthfully instead of leaving
/// every face looking `running` in `config/status`.
#[test]
fn disabling_a_face_applies_live() {
    let dir = temp_dir("disable-and-stop");
    let path = write_project(&dir);
    let model = std::sync::Arc::new(sim_core::model::Model::load(&path).unwrap());
    let mut manager = DriverManager::start(model).unwrap();
    assert!(manager.is_ready());

    let mut disabled = manager.model().drivers["mb1"].clone();
    disabled.enabled = false;
    assert_eq!(
        manager.apply_driver_cfg("mb1", disabled).unwrap(),
        ApplyMode::Live,
        "`enabled` is not part of the restart-required key set"
    );
    let after = manager.driver_status();
    let mb1 = after
        .iter()
        .find(|face| face.id == "mb1")
        .expect("mb1 listed");
    assert!(!mb1.enabled, "the disabled face reports enabled=false");
    assert!(manager.is_ready(), "ready only needs the *enabled* faces");

    manager.stop();
    let _ = fs::remove_dir_all(dir);
}

/// A shutdown must be reported truthfully.
///
/// `DriverManager::stop()` drives every driver box down, but the state the REST
/// surface exposes comes from the registry. Before the write-back landed, a
/// process on its way out still answered `config/status` with every face
/// `running`, so a supervisor polling during a restart saw a healthy plant.
///
/// The face here is **enabled and running** when `stop()` is called. Asserting
/// this inside the disable case above would pass no matter what, because a
/// disabled face never reaches Running in the first place.
#[test]
fn shutdown_reports_running_faces_as_stopped() {
    let dir = temp_dir("shutdown-status");
    let path = write_project(&dir);
    let model = std::sync::Arc::new(sim_core::model::Model::load(&path).unwrap());
    let mut manager = DriverManager::start(model).unwrap();

    let before = manager.driver_status();
    assert_eq!(before.len(), 1, "{before:?}");
    assert_eq!(
        before[0].state,
        DriverState::Running,
        "the face must be up before the shutdown, or this asserts nothing"
    );

    manager.stop();
    let down = manager.driver_status();
    assert_eq!(
        down[0].state,
        DriverState::Stopped,
        "a stopped manager must not report the face as running: {down:?}"
    );
    assert!(!manager.is_ready());

    let _ = fs::remove_dir_all(dir);
}
