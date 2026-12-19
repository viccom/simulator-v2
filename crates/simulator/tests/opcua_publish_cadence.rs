//! Regression guard for D116: a subscription must publish on the configured
//! publishing cadence.
//!
//! async-opcua 0.19's `run_subscription_ticks` dropped the scheduled instant
//! returned by `tick.tick().await` and `periodic_tick` used the wake time
//! (`Instant::now()`) for the publishing-interval check. On the 100 ms poll
//! loop a requested 200 ms publishing interval slipped to 200/300 ms
//! alternating, so a 5 s window produced ~20 publishes instead of 25 (~80%).
//! With `queue_size = 1` every skipped publish loses the value it should have
//! carried, which is the production symptom: a 1 s publishing interval over a
//! 1 s source delivered only 56 of 60 ticks to the subscriber.
//!
//! The source changes every 50 ms (faster than the 100 ms sampler), so every
//! sampler tick produces a fresh value and the notification count tracks the
//! publish count alone.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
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
const SAMPLE_MS: f64 = 100.0;
const PUBLISH_MS: u64 = 200;
const MEASURE: Duration = Duration::from_secs(5);

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "simulator-v2-opcua-publish-{}-{name}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn plant() -> String {
    let mut s = String::from(
        "version: 1\nplant: { id: publish-cadence }\nsimulation: { tick_ms: 50, clock: real, epoch_ms: 0 }\nrest: { enabled: false }\n",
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
async fn two_hundred_ms_publishing_keeps_the_configured_cadence() {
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
        .application_name("simulator-v2-publish-cadence-test")
        .application_uri("urn:simulator-v2:publish-cadence-test")
        .product_uri("urn:simulator-v2:publish-cadence-test")
        .create_sample_keypair(true)
        .trust_server_certs(true)
        .verify_server_certs(false)
        .pki_dir(std::env::temp_dir().join(format!(
            "simulator-v2-publish-cadence-pki-{}",
            std::process::id()
        )))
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

    let values = Arc::new(AtomicU64::new(0));
    // Arrival instants of the first item: a publish-cadence histogram for the
    // failure message (the D113/D116 diagnostic).
    let arrivals = Arc::new(Mutex::new(Vec::new()));
    let values_cb = values.clone();
    let arrivals_cb = arrivals.clone();
    let callback = DataChangeCallback::new(move |_value: UaDataValue, item: &MonitoredItem| {
        values_cb.fetch_add(1, Ordering::Relaxed);
        if item.client_handle() == 1 {
            arrivals_cb.lock().unwrap().push(std::time::Instant::now());
        }
    });

    let subscription = session
        .create_subscription(
            Duration::from_millis(PUBLISH_MS),
            100,
            10,
            0,
            0,
            true,
            callback,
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
                // queue_size=1: every skipped publish loses the value it
                // should have carried, exactly like the production config.
                queue_size: 1,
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

    // Let the creation reads and the first publish settle, then count the
    // values delivered over a fixed window.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let before = values.load(Ordering::Relaxed);
    arrivals.lock().unwrap().clear();
    let started = tokio::time::Instant::now();
    tokio::time::sleep(MEASURE).await;
    let elapsed = started.elapsed().as_secs_f64();
    let delivered = values.load(Ordering::Relaxed) - before;
    let expected = ITEMS as f64 * elapsed / (PUBLISH_MS as f64 / 1000.0);
    let gaps: BTreeMap<u64, usize> =
        arrivals
            .lock()
            .unwrap()
            .windows(2)
            .fold(BTreeMap::new(), |mut acc, pair| {
                *acc.entry((pair[1] - pair[0]).as_millis() as u64)
                    .or_insert(0) += 1;
                acc
            });
    println!(
        "OPCUA publish cadence: {delivered} values in {elapsed:.2}s (expected ~{expected:.0}); \
         first-item arrival gap histogram {gaps:?}"
    );
    assert!(
        delivered as f64 >= expected * 0.94,
        "publishing cadence regression: {delivered} values in {elapsed:.2}s, expected ~{expected:.0} (>=94%); \
         the 100 ms subscription poll is slipping a publish again"
    );

    let _ = server.stop();
    sim.stop();
    let _ = fs::remove_dir_all(&dir);
}
