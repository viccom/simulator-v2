//! An OPC UA subscription must be able to cover more than the async-opcua
//! default of 1000 monitored items, and its notifications must fit the
//! decoding limits of a default client.
//!
//! A simulator projects the whole plant; the stock server cap (1000 items per
//! subscription x 10 subscriptions per session) silently limited a session to
//! 10k points and answered anything larger with BadTooManyMonitoredItems.
//! Here a single subscription carries 1200 items over two create calls
//! (max_monitored_items_per_call stays 1000, so the client batches).
//!
//! The client also runs with its stock decode limits: `max_array_length` is
//! 1000. A server that honours a client's `max_notifications_per_publish = 0`
//! literally would put all 1200 initial values in one array, which the client
//! rejects with BadDecodingError and drops the connection. The server must
//! cap a publish message at what a default client can decode.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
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

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "simulator-v2-opcua-sublimit-{}-{name}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn plant(per: usize) -> String {
    let mut s = String::from(
        "version: 1\nplant: { id: sublimit }\nsimulation: { tick_ms: 200, clock: real, epoch_ms: 0 }\nrest: { enabled: false }\n",
    );
    s.push_str("device_types:\n  bench:\n    variables:\n");
    for i in 0..per {
        s.push_str(&format!(
            "      - {{ id: p{i:04}, type: f32, kind: measurement, access: R, owner: source, source: {{ constant: {{ value: 1.0 }} }} }}\n"
        ));
    }
    s.push_str("devices:\n  - { id: dev1, type: bench }\n");
    s.push_str("drivers:\n  ua1:\n    protocol: opcua\n    enabled: true\n    bind: \"127.0.0.1:0\"\n    devices: [dev1]\n    options: {}\n");
    s
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_subscription_holds_more_than_the_default_1000_items() {
    let per = 1200usize;
    let dir = temp_dir("1200");
    let path = dir.join("plant.yaml");
    fs::write(&path, plant(per)).unwrap();
    let model = Arc::new(Model::load(&path).unwrap());
    let mut sim = SimulationHandle::new(model.clone()).unwrap();
    let mut server = OpcuaServer::bind(&model, "ua1").unwrap();
    let url = format!("opc.tcp://{}", server.bind_addr());
    server.start(DriverCtx { state: sim.state() }).unwrap();
    tokio::time::sleep(Duration::from_millis(250)).await;

    let mut client = ClientBuilder::new()
        .application_name("simulator-v2-sublimit-test")
        .application_uri("urn:simulator-v2:sublimit-test")
        .product_uri("urn:simulator-v2:sublimit-test")
        .create_sample_keypair(true)
        .trust_server_certs(true)
        .verify_server_certs(false)
        .pki_dir(
            std::env::temp_dir().join(format!("simulator-v2-sublimit-pki-{}", std::process::id())),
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

    #[derive(Default)]
    struct Counter {
        values: AtomicU64,
    }
    let counter = Arc::new(Counter::default());
    let callback_counter = counter.clone();
    let subscription = session
        .create_subscription(
            Duration::from_millis(200),
            100,
            10,
            // 0 means "no limit from the client". The server still has to keep
            // each publish response decodable by a default client.
            0,
            0,
            true,
            DataChangeCallback::new(move |_value: UaDataValue, _item: &MonitoredItem| {
                callback_counter.values.fetch_add(1, Ordering::Relaxed);
            }),
        )
        .await
        .expect("create_subscription");

    let item = |i: usize| MonitoredItemCreateRequest {
        item_to_monitor: ReadValueId {
            node_id: NodeId::new(ns, format!("Devices/dev1/p{i:04}")),
            attribute_id: AttributeId::Value as u32,
            index_range: Default::default(),
            data_encoding: Default::default(),
        },
        monitoring_mode: MonitoringMode::Reporting,
        requested_parameters: MonitoringParameters {
            client_handle: (i + 1) as u32,
            sampling_interval: 100.0,
            queue_size: 1,
            discard_oldest: true,
            filter: Default::default(),
        },
    };

    // Two calls: the server's per-call ceiling is 1000, the per-subscription
    // ceiling is what this test is about.
    let mut good = 0usize;
    for chunk in (0..per).collect::<Vec<_>>().chunks(1000) {
        let created = session
            .create_monitored_items(
                subscription,
                TimestampsToReturn::Both,
                chunk.iter().map(|&i| item(i)).collect(),
            )
            .await
            .expect("create_monitored_items must not be refused by a 1000-item subscription cap");
        for entry in &created {
            assert_eq!(
                entry.result.status_code,
                StatusCode::Good,
                "every item in a 1200-item subscription must be accepted"
            );
            good += 1;
        }
    }
    assert_eq!(good, per);

    // The subscription sends one initial value per item. With a 1200-item
    // array the stock client cannot decode the publish response at all and
    // silently delivers 0 notifications, so wait for every item to arrive.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
    while counter.values.load(Ordering::Relaxed) < per as u64
        && tokio::time::Instant::now() < deadline
    {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(
        counter.values.load(Ordering::Relaxed),
        per as u64,
        "every one of the 1200 initial notifications must reach a default client"
    );

    let _ = server.stop();
    sim.stop();
    let _ = fs::remove_dir_all(&dir);
}
