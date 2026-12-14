use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use iec104sim_core::data_point::DataPointValue;
use iec104sim_core::master::{MasterConfig, MasterConnection, MasterState};
use iec104sim_core::types::AsduTypeId;
use sim_core::model::Model;
use simulator::driver::{DriverCtx, ProtocolDriver};
use simulator::iec104::Iec104Server;
use simulator::SimulationHandle;

fn temp_dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("simulator-v2-iec104-tp-{}", std::process::id()));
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
plant: { id: iec104-third-party }
simulation: { tick_ms: 20, clock: real, epoch_ms: 0 }
rest: { enabled: false }
device_types:
  bench:
    variables:
      - { id: toggle, type: bool, kind: measurement, access: R, owner: source, default: false,
          source: { step: { values: [true, false], hold_s: 0.04 } },
          bindings: { iec104: { ioa: 1, asdu_type: m_sp_na_1 } } }
      - { id: locked, type: f32, kind: measurement, access: R, owner: source, default: 1234,
          source: { constant: { value: 1234 } },
          bindings: { iec104: { ioa: 100, asdu_type: m_me_nc_1 } } }
      - { id: wave, type: f32, kind: measurement, access: R, owner: source, default: 0,
          source: { sine: { amplitude: 1000, period_s: 30 } },
          bindings: { iec104: { ioa: 200, asdu_type: m_me_nc_1 } } }
devices:
  - { id: dev1, type: bench, bindings: { iec104: { ca: 1, ioa_base: 1 } } }
drivers:
  iec1:
    protocol: iec104
    bind: "127.0.0.1:0"
    devices: [dev1]
    options: { push_ms: 80 }
"#,
    )
    .unwrap();
    path
}

async fn wait_for<F>(master: &MasterConnection, what: &str, mut predicate: F)
where
    F: FnMut(&iec104sim_core::master::MasterReceivedData) -> bool,
{
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        {
            let data = master.received_data.read().await;
            if predicate(&data) {
                return;
            }
        }
        assert!(
            tokio::time::Instant::now() <= deadline,
            "third-party master did not observe {what}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn iec104_interops_with_independent_master() {
    let dir = temp_dir();
    let path = write_project(&dir);
    let model = Arc::new(Model::load(&path).unwrap());
    let mut simulation = SimulationHandle::new(model.clone()).unwrap();
    let mut server = Iec104Server::bind(&model, "iec1").unwrap();
    let port = server
        .bind_addr()
        .rsplit_once(':')
        .unwrap()
        .1
        .parse::<u16>()
        .unwrap();
    server
        .start(DriverCtx {
            state: simulation.state(),
        })
        .unwrap();
    tokio::time::sleep(Duration::from_millis(150)).await;

    let mut master = MasterConnection::new(MasterConfig {
        target_address: "127.0.0.1".into(),
        port,
        common_address: 1,
        ..Default::default()
    });
    master.connect().await.expect("third-party master connects");
    let state = master.subscribe_state();
    assert!(matches!(*state.borrow(), MasterState::Connected));
    tokio::time::sleep(Duration::from_millis(300)).await;

    master
        .send_interrogation(1)
        .await
        .expect("send interrogation");
    wait_for(&master, "GI points", |data| {
        data.ca_map(1).is_some_and(|map| {
            map.points.contains_key(&(1, AsduTypeId::MSpNa1))
                && map.points.contains_key(&(100, AsduTypeId::MMeNc1))
                && map.points.contains_key(&(200, AsduTypeId::MMeNc1))
        })
    })
    .await;
    {
        let data = master.received_data.read().await;
        let map = data.ca_map(1).expect("CA1");
        match map.points[&(100, AsduTypeId::MMeNc1)].value {
            DataPointValue::ShortFloat { value } => assert!((value - 1234.0).abs() < 0.01),
            ref value => panic!("locked point decoded as {value:?}"),
        }
    }

    master.send_clock_sync(1).await.expect("clock sync");
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(matches!(*state.borrow(), MasterState::Connected));
    master.disconnect().await.expect("disconnect");

    let _ = server.stop();
    simulation.stop();
    let _ = fs::remove_dir_all(dir);
}
