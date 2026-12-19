//! Regression guard for D114: a monitored item must be sampled at the
//! requested cadence.
//!
//! async-opcua 0.19's `SyncSampler` recorded the wake time (`Instant::now()`)
//! instead of the scheduled tick instant returned by `tick.tick().await`.
//! On the 100 ms sampler loop a requested 200 ms interval slipped to
//! 200/300 ms alternating, so a 5 s window produced ~20 samples per item
//! instead of 25 (~80%). The vendored `async-opcua-server` uses the scheduled
//! instant; 200 ms sampling must now land 25 reads per item in 5 s.

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use opcua_client::{ClientBuilder, DataChangeCallback, IdentityToken, MonitoredItem};
use opcua_types::{
    AttributeId, DataValue as UaDataValue, EndpointDescription, MessageSecurityMode,
    MonitoredItemCreateRequest, MonitoringMode, MonitoringParameters, NodeId, ReadValueId,
    StatusCode, TimestampsToReturn, UserTokenPolicy,
};
use sim_core::model::Model;
use simulator::driver::{DriverCtx, ProtocolDriver};
use simulator::driver_opcua::OpcuaServer;
use simulator::SimulationHandle;

const ITEMS: usize = 10;
const SAMPLE_MS: f64 = 200.0;
const MEASURE: Duration = Duration::from_secs(5);

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "simulator-v2-opcua-cadence-{}-{name}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn plant() -> String {
    let mut s = String::from(
        "version: 1\nplant: { id: sampler-cadence }\nsimulation: { tick_ms: 500, clock: real, epoch_ms: 0 }\nrest: { enabled: false }\n",
    );
    s.push_str("device_types:\n  bench:\n    variables:\n");
    for i in 0..ITEMS {
        s.push_str(&format!(
            "      - {{ id: p{i:04}, type: f32, kind: measurement, access: R, owner: source, source: {{ ramp: {{ step: 1, min: 0, max: 1000000 }} }} }}\n"
        ));
    }
    s.push_str("devices:\n  - { id: dev1, type: bench }\n");
    s.push_str("drivers:\n  ua1:\n    protocol: opcua\n    enabled: true\n    bind: \"127.0.0.1:0\"\n    devices: [dev1]\n    options: {}\n");
    s
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_hundred_ms_sampling_keeps_the_configured_cadence() {
    let dir = temp_dir("200ms");
    let path = dir.join("plant.yaml");
    fs::write(&path, plant()).unwrap();
    let model = Arc::new(Model::load(&path).unwrap());
    let mut sim = SimulationHandle::new(model.clone()).unwrap();
    let mut server = OpcuaServer::bind(&model, "ua1").unwrap();
    let url = format!("opc.tcp://{}", server.bind_addr());
    server.start(DriverCtx { state: sim.state() }).unwrap();
    tokio::time::sleep(Duration::from_millis(250)).await;

    let mut client = ClientBuilder::new()
        .application_name("simulator-v2-cadence-test")
        .application_uri("urn:simulator-v2:cadence-test")
        .product_uri("urn:simulator-v2:cadence-test")
        .create_sample_keypair(true)
        .trust_server_certs(true)
        .verify_server_certs(false)
        .pki_dir(
            std::env::temp_dir().join(format!("simulator-v2-cadence-pki-{}", std::process::id())),
        )
        .client()
        .expect("build client");
    let endpoint: EndpointDescription = (
        url.as_str(),
        "None",
        MessageSecurityMode::None,
        UserTokenPolicy::anonymous(),
    )
        .into();
    let (session, event_loop) = client
        .connect_to_matching_endpoint(endpoint, IdentityToken::Anonymous)
        .await
        .expect("connect");
    let _handle = event_loop.spawn();
    session.wait_for_connection().await;
    let namespaces = session.read_namespace_array().await.expect("namespaces");
    let ns = namespaces.get_index("urn:simulator-v2:model").expect("ns");

    let subscription = session
        .create_subscription(
            Duration::from_millis(200),
            100,
            10,
            0,
            0,
            true,
            DataChangeCallback::new(|_value: UaDataValue, _item: &MonitoredItem| {}),
        )
        .await
        .expect("create_subscription");

    let requests: Vec<MonitoredItemCreateRequest> = (0..ITEMS)
        .map(|i| MonitoredItemCreateRequest {
            item_to_monitor: ReadValueId {
                node_id: NodeId::new(ns, format!("Devices/dev1/p{i:04}")),
                attribute_id: AttributeId::Value as u32,
                index_range: Default::default(),
                data_encoding: Default::default(),
            },
            monitoring_mode: MonitoringMode::Reporting,
            requested_parameters: MonitoringParameters {
                client_handle: (i + 1) as u32,
                sampling_interval: SAMPLE_MS,
                queue_size: 10,
                discard_oldest: true,
                filter: Default::default(),
            },
        })
        .collect();
    let created = session
        .create_monitored_items(subscription, TimestampsToReturn::Both, requests)
        .await
        .expect("create_monitored_items");
    for entry in &created {
        assert_eq!(entry.result.status_code, StatusCode::Good);
    }

    // Let the creation reads and the first sample settle, then measure the
    // sampler's read callbacks over a fixed window.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let reads_before = simulator::driver_opcua::read_callback_count();
    let started = tokio::time::Instant::now();
    tokio::time::sleep(MEASURE).await;
    let elapsed = started.elapsed().as_secs_f64();
    let reads = simulator::driver_opcua::read_callback_count() - reads_before;
    let expected = ITEMS as f64 * elapsed / (SAMPLE_MS / 1000.0);
    println!("OPCUA cadence: {reads} reads in {elapsed:.2}s (expected ~{expected:.0})");
    assert!(
        reads as f64 >= expected * 0.94,
        "sampler cadence regression: {reads} reads in {elapsed:.2}s, expected ~{expected:.0} (>=94%); \
         the 100 ms sampler loop is slipping a tick per sample again"
    );

    let _ = server.stop();
    sim.stop();
    let _ = fs::remove_dir_all(&dir);
}
