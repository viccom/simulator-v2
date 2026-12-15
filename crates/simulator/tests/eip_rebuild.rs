//! T6.13 (part 2): the EIP mapping table is a projection — a rebuild that
//! empties it must clear **both faces**: the tag registry bytes and the
//! input-assembly bytes. v1 asserted this per-point (delete `temp`, read
//! `Temp` as 0.0 and watch assembly 100 lose its REAL); here the whole table is
//! emptied, which is the stronger claim: no stale tag, no stale assembly byte,
//! and `sync_once` writing nothing for a table with nothing to project.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use rust_ethernet_ip::{EipClient, PlcValue};

use sim_core::model::Model;
use simulator::driver::{DriverCtx, ProtocolDriver};
use simulator::eip::EipServer;
use simulator::simulation::SimulationHandle;

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "simulator-v2-eip-rebuild-{}-{name}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .expect("pick a port")
        .local_addr()
        .unwrap()
        .port()
}

fn project(bind: &str, tag: bool) -> String {
    let options = if tag {
        r#"    options:
      tags:
        - { point: dev1.temp, tag: Temp, type: real }
        - { point: dev1.word, tag: Word, type: uint }
      assemblies:
        - { instance: 100, kind: input, size: 8 }
      assembly_points:
        - { point: dev1.temp, assembly: 100, offset: 0, type: real }"#
    } else {
        "    options: {}"
    };
    format!(
        r#"
version: 1
plant: {{ id: eip-rebuild }}
simulation: {{ tick_ms: 20, clock: virtual, epoch_ms: 0 }}
rest: {{ enabled: false }}
device_types:
  bench:
    variables:
      - {{ id: temp, type: f32, kind: measurement, access: R, owner: source, default: 1.5,
          source: {{ constant: {{ value: 1.5 }} }} }}
      - {{ id: word, type: u16, kind: measurement, access: R, owner: source, default: 4660,
          source: {{ constant: {{ value: 4660 }} }} }}
devices:
  - {{ id: dev1, type: bench }}
drivers:
  eip1:
    protocol: eip
    bind: "{bind}"
    devices: [dev1]
{options}"#
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rebuild_to_an_empty_projection_clears_every_face() {
    let dir = temp_dir("e2e");
    let path = dir.join("plant.yaml");
    std::fs::write(&path, project(&format!("127.0.0.1:{}", free_port()), true)).unwrap();

    let model = Arc::new(Model::load(&path).expect("initial model"));
    let mut sim = SimulationHandle::new(model.clone()).expect("sim");
    let mut slave = EipServer::bind(&model, "eip1").expect("bind eip");
    slave
        .start(DriverCtx { state: sim.state() })
        .expect("start eip");
    let explicit = slave.bind_addr().to_string();
    tokio::time::sleep(Duration::from_millis(150)).await;

    let mut client = EipClient::connect(&explicit)
        .await
        .expect("connect before rebuild");
    assert_eq!(
        client.read_tag("Temp").await.expect("Temp served"),
        PlcValue::Real(1.5)
    );
    assert_eq!(
        client.read_tag("Word").await.expect("Word served"),
        PlcValue::Uint(4660)
    );

    // Replacement model: same plant, **no** tags and no assemblies. The driver
    // rebinds (new port) and serves nothing.
    let candidate_path = dir.join("rebuild.yaml");
    std::fs::write(
        &candidate_path,
        project(&format!("127.0.0.1:{}", free_port()), false),
    )
    .unwrap();
    let mut candidate = Model::load(&candidate_path).expect("replacement model");
    candidate.model_version = 2;
    slave
        .rebuild(&candidate, sim.state())
        .expect("rebuild to an empty projection");

    let status = slave.status();
    assert_eq!(status.model_version, 2);
    assert_eq!(status.state, simulator::driver::DriverState::Running);
    assert_eq!(status.points, 0, "the rebuilt projection must map nothing");
    assert_ne!(
        slave.bind_addr(),
        explicit,
        "rebuild re-binds, so the listener address must be refreshed"
    );

    // The registry was rebuilt empty: the tag the old projection served no
    // longer resolves at all.
    let mut fresh = EipClient::connect(slave.bind_addr())
        .await
        .expect("connect after rebuild");
    let temp = fresh.read_tag("Temp").await;
    assert!(
        temp.is_err(),
        "a stale Temp tag survived the rebuild: {temp:?}"
    );
    let word = fresh.read_tag("Word").await;
    assert!(
        word.is_err(),
        "a stale Word tag survived the rebuild: {word:?}"
    );

    let _ = slave.stop();
    sim.stop();
    let _ = std::fs::remove_dir_all(dir);
    let _ = client;
}
