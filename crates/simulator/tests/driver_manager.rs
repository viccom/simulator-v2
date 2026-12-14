use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use sim_core::config::DriverCfg;
use simulator::driver::DriverState;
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
