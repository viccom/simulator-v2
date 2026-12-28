//! LTM-4: high-risk protocol logs and non-trace slave lifecycle/error logs.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use opcua_client::{ClientBuilder, IdentityToken};
use opcua_types::{
    AttributeId, DataValue, EndpointDescription, MessageSecurityMode, NodeId, UserTokenPolicy,
    Variant, WriteValue,
};
use rust_ethernet_ip::{EipClient, PlcValue};
use snap7_client::types::ConnectParams;
use snap7_client::S7Client;

use sim_core::model::Model;
use simulator::driver::{DriverCtx, ProtocolDriver};
use simulator::driver_opcua::OpcuaServer;
use simulator::eip::EipServer;
use simulator::fins::FinsServer;
use simulator::observability::{LogEntry, LogQuery, Observability, RingBufferLayer};
use simulator::s7::S7Server;
use simulator::simulation::SimulationHandle;
use tracing_subscriber::layer::SubscriberExt;

fn observability() -> &'static Observability {
    static OBS: OnceLock<Observability> = OnceLock::new();
    OBS.get_or_init(|| {
        let observability = Observability::new(8192);
        tracing::subscriber::set_global_default(
            tracing_subscriber::registry().with(RingBufferLayer::new(observability.clone())),
        )
        .expect("global observability subscriber");
        observability
    })
}

fn entries(driver_id: &str, event: &str) -> Vec<LogEntry> {
    observability()
        .logs()
        .query(
            LogQuery {
                target: Some("simulator::driver"),
                driver_id: Some(driver_id),
                ..LogQuery::default()
            },
            8192,
        )
        .into_iter()
        .filter(|entry| entry.fields.get("event").map(String::as_str) == Some(event))
        .collect()
}

fn assert_no_secret_markers() {
    for entry in observability().logs().query(
        LogQuery {
            target: Some("simulator::driver"),
            ..LogQuery::default()
        },
        8192,
    ) {
        let text = format!("{entry:?}").to_ascii_lowercase();
        for marker in ["s3cr3t-marker", "begin private key", "password", "token="] {
            assert!(
                !text.contains(marker),
                "observability entry leaked {marker:?}: {entry:#?}"
            );
        }
    }
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "simulator-v2-driver-logs-{}-{name}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn opcua_project(dir: &Path) -> PathBuf {
    let path = dir.join("plant.yaml");
    fs::write(
        &path,
        r#"
version: 1
plant: { id: opcua-log }
simulation: { tick_ms: 20, clock: real, epoch_ms: 1700000000000 }
rest: { enabled: false }
device_types:
  bench:
    variables:
      - { id: count, type: u16, kind: measurement, access: R, owner: source, default: 42,
          source: { constant: { value: 42 } }, bindings: { opcua: {} } }
      - { id: setpoint, type: f32, kind: control, access: RW, owner: client, default: 0,
          bindings: { opcua: {} } }
devices:
  - { id: dev1, type: bench, bindings: { opcua: {} } }
drivers:
  ua_log:
    protocol: opcua
    bind: "127.0.0.1:0"
    devices: [dev1]
    options:
      security_policies: [none, basic256sha256]
      users:
        - { username: audit, password: "S3CR3T-MARKER" }
"#,
    )
    .unwrap();
    path
}

async fn opcua_connect(url: &str, name: &str) -> (Arc<opcua_client::Session>, u16) {
    let mut client = ClientBuilder::new()
        .application_name("simulator-v2-driver-logs")
        .application_uri("urn:simulator-v2:driver-logs")
        .product_uri("urn:simulator-v2:driver-logs")
        .create_sample_keypair(true)
        .trust_server_certs(true)
        .verify_server_certs(false)
        .pki_dir(std::env::temp_dir().join(format!(
            "simulator-v2-driver-logs-opcua-client-{}-{name}",
            std::process::id()
        )))
        .client()
        .expect("build client");
    let endpoint: EndpointDescription = (
        url,
        "None",
        MessageSecurityMode::None,
        UserTokenPolicy::anonymous(),
    )
        .into();
    let (session, event_loop) = client
        .connect_to_matching_endpoint(endpoint, IdentityToken::Anonymous)
        .await
        .expect("connect");
    let _event_loop = event_loop.spawn();
    session.wait_for_connection().await;
    let namespaces = session.read_namespace_array().await.expect("namespaces");
    let index = namespaces
        .get_index("urn:simulator-v2:model")
        .expect("simulator namespace");
    (session, index)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ltm_opcua_logs_write_with_device_and_node() {
    let _ = observability();
    let dir = temp_dir("opcua");
    let path = opcua_project(&dir);
    let model = Arc::new(Model::load(&path).unwrap());
    let mut sim = SimulationHandle::new(model.clone()).unwrap();
    let mut server = OpcuaServer::bind(&model, "ua_log").unwrap();
    let url = format!("opc.tcp://{}", server.bind_addr());
    server.start(DriverCtx { state: sim.state() }).unwrap();
    tokio::time::sleep(Duration::from_millis(250)).await;
    let (session, ns) = opcua_connect(&url, "write").await;

    let status = session
        .write(&[WriteValue {
            node_id: NodeId::new(ns, "Devices/dev1/setpoint"),
            attribute_id: AttributeId::Value as u32,
            index_range: Default::default(),
            value: DataValue::new_now(Variant::Float(4.25)),
        }])
        .await
        .expect("write setpoint");
    assert!(status[0].is_good(), "{status:?}");
    tokio::time::sleep(Duration::from_millis(80)).await;

    let writes = entries("ua_log", "write");
    assert!(
        writes.iter().any(|entry| {
            entry.fields.get("device_id").map(String::as_str) == Some("dev1")
                && entry.fields.get("variable").map(String::as_str) == Some("setpoint")
        }),
        "{writes:#?}"
    );
    assert_no_secret_markers();
    let _ = session.disconnect().await;
    server.stop().unwrap();
    sim.stop();
    let _ = fs::remove_dir_all(dir);
}

fn s7_project(dir: &Path, bind: &str) -> PathBuf {
    let path = dir.join("plant.yaml");
    fs::write(
        &path,
        format!(
            r#"
version: 1
plant: {{ id: s7-log }}
simulation: {{ tick_ms: 20, clock: virtual, epoch_ms: 0 }}
rest: {{ enabled: false }}
device_types:
  bench:
    variables:
      - {{ id: temp, type: f32, kind: measurement, access: R, owner: source, default: 1.5,
          source: {{ constant: {{ value: 1.5 }} }} }}
      - {{ id: setpoint, type: f32, kind: control, access: RW, owner: client, default: 0 }}
devices:
  - {{ id: dev1, type: bench }}
drivers:
  s7_log:
    protocol: s7
    bind: "{bind}"
    devices: [dev1]
    options:
      mappings:
        - {{ point: dev1.temp, area: db, db: 1, byte: 0, type: f32 }}
        - {{ point: dev1.setpoint, area: db, db: 1, byte: 8, type: f32 }}
"#
        ),
    )
    .unwrap();
    path
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ltm_s7_logs_area_read_write_summary() {
    let _ = observability();
    let dir = temp_dir("s7");
    let scratch = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = scratch.local_addr().unwrap().port();
    drop(scratch);
    let path = s7_project(&dir, &format!("127.0.0.1:{port}"));
    let model = Arc::new(Model::load(&path).unwrap());
    let mut sim = SimulationHandle::new(model.clone()).unwrap();
    let mut server = S7Server::bind(&model, "s7_log").unwrap();
    server.start(DriverCtx { state: sim.state() }).unwrap();
    let addr = server.bind_addr().parse().unwrap();
    let client = S7Client::connect(addr, ConnectParams::default())
        .await
        .expect("s7 connect");
    client
        .db_write(1, 8, &9.5f32.to_be_bytes())
        .await
        .expect("s7 write setpoint");
    tokio::time::sleep(Duration::from_millis(80)).await;

    let writes = entries("s7_log", "write");
    assert!(
        writes.iter().any(|entry| {
            entry.fields.get("area").map(String::as_str) == Some("132")
                && entry.fields.get("db").map(String::as_str) == Some("1")
                && entry.fields.get("start").map(String::as_str) == Some("8")
                && entry.fields.get("count").map(String::as_str) == Some("4")
        }),
        "{writes:#?}"
    );
    assert_no_secret_markers();
    server.stop().unwrap();
    sim.stop();
    let _ = fs::remove_dir_all(dir);
}

fn eip_project(dir: &Path, bind: &str) -> PathBuf {
    let path = dir.join("plant.yaml");
    fs::write(
        &path,
        format!(
            r#"
version: 1
plant: {{ id: eip-log }}
simulation: {{ tick_ms: 20, clock: virtual, epoch_ms: 0 }}
rest: {{ enabled: false }}
device_types:
  bench:
    variables:
      - {{ id: temp, type: f32, kind: measurement, access: R, owner: source, default: 1.5,
          source: {{ constant: {{ value: 1.5 }} }} }}
      - {{ id: setpoint, type: f32, kind: control, access: RW, owner: client, default: 0 }}
devices:
  - {{ id: dev1, type: bench }}
drivers:
  eip_log:
    protocol: eip
    bind: "{bind}"
    devices: [dev1]
    options:
      tags:
        - {{ point: dev1.temp, tag: Temp, type: real }}
        - {{ point: dev1.setpoint, tag: Setpoint, type: real }}
"#
        ),
    )
    .unwrap();
    path
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ltm_eip_logs_server_lifecycle_and_writeback() {
    let _ = observability();
    let dir = temp_dir("eip");
    let scratch = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = scratch.local_addr().unwrap().port();
    drop(scratch);
    let path = eip_project(&dir, &format!("127.0.0.1:{port}"));
    let model = Arc::new(Model::load(&path).unwrap());
    let mut sim = SimulationHandle::new(model.clone()).unwrap();
    let mut server = EipServer::bind(&model, "eip_log").unwrap();
    server.start(DriverCtx { state: sim.state() }).unwrap();

    let mut client = EipClient::connect(&format!("127.0.0.1:{port}"))
        .await
        .expect("eip connect");
    client
        .write_tag("Setpoint", PlcValue::Real(6.5))
        .await
        .expect("eip write setpoint");
    tokio::time::sleep(Duration::from_millis(300)).await;

    assert!(!entries("eip_log", "server_start").is_empty());
    let writes = entries("eip_log", "write");
    assert!(
        writes.iter().any(|entry| {
            entry.fields.get("point").map(String::as_str) == Some("dev1.setpoint")
        }),
        "{writes:#?}"
    );
    assert_no_secret_markers();
    drop(client);
    server.stop().unwrap();
    sim.stop();
    let _ = fs::remove_dir_all(dir);
}

fn fins_project(dir: &Path, good_udp: u16, bad_udp: u16) -> PathBuf {
    let path = dir.join("plant.yaml");
    fs::write(
        &path,
        format!(
            r#"
version: 1
plant: {{ id: fins-log }}
simulation: {{ tick_ms: 20, clock: virtual, epoch_ms: 0 }}
rest: {{ enabled: false }}
device_types:
  bench:
    variables:
      - {{ id: value, type: u16, kind: measurement, access: R, owner: source, default: 1,
          source: {{ constant: {{ value: 1 }} }} }}
devices:
  - {{ id: dev1, type: bench }}
  - {{ id: dev2, type: bench }}
drivers:
  fins_log:
    protocol: fins
    bind: "127.0.0.1:{good_udp}"
    devices: [dev1]
    options:
      node: 1
      mappings:
        - {{ point: dev1.value, area: DM, address: 0, type: u16 }}
  fins_err:
    protocol: fins
    bind: "127.0.0.1:{bad_udp}"
    devices: [dev2]
    options:
      node: 2
      mappings:
        - {{ point: dev2.value, area: DM, address: 0, type: u16 }}
"#
        ),
    )
    .unwrap();
    path
}

#[test]
fn ltm_non_trace_driver_has_lifecycle_and_error_log() {
    let dir = temp_dir("fins");
    let good_udp = std::net::UdpSocket::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let occupied = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let bad_udp = occupied.local_addr().unwrap().port();
    let path = fins_project(&dir, good_udp, bad_udp);
    let model = Arc::new(Model::load(&path).unwrap());
    let mut sim = SimulationHandle::new(model.clone()).unwrap();
    let mut good = FinsServer::bind(&model, "fins_log").unwrap();
    good.start(DriverCtx { state: sim.state() }).unwrap();
    assert!(!entries("fins_log", "server_start").is_empty());
    good.stop().unwrap();
    assert!(!entries("fins_log", "server_stop").is_empty());

    let mut bad = FinsServer::bind(&model, "fins_err").unwrap();
    assert!(bad.start(DriverCtx { state: sim.state() }).is_err());
    assert!(!entries("fins_err", "server_error").is_empty());
    assert_no_secret_markers();
    sim.stop();
    let _ = fs::remove_dir_all(dir);
    drop(occupied);
}
