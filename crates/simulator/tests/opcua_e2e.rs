use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use opcua_client::{ClientBuilder, IdentityToken};
use opcua_types::{
    AttributeId, BrowseDescription, BrowseDirection, DataTypeId, DataValue, EndpointDescription,
    MessageSecurityMode, NodeId, ReadValueId, ReferenceTypeId, StatusCode, TimestampsToReturn,
    UserTokenPolicy, Variant, WriteValue,
};
use sim_core::model::Model;
use simulator::driver::{DriverCtx, ProtocolDriver};
use simulator::driver_opcua::OpcuaServer;
use simulator::SimulationHandle;

fn temp_dir(name: &str) -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("simulator-v2-opcua-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_project(dir: &Path) -> PathBuf {
    let config = r#"
version: 1
plant: { id: opcua-bench }
simulation: { tick_ms: 20, clock: real, epoch_ms: 1700000000000 }
scripts_root: "."
rest: { enabled: false }
device_types:
  bench:
    default_script: bench.lua
    variables:
      - { id: enabled, type: bool, kind: status, access: R, owner: source, unit: "1",
          source: { constant: { value: true } }, bindings: { opcua: {} } }
      - { id: count, type: u16, kind: measurement, access: R, owner: source, unit: "count",
          range: [0, 100], source: { constant: { value: 42 } }, bindings: { opcua: {} } }
      - { id: level, type: f32, kind: measurement, access: R, owner: script, unit: "m",
          range: [0, 10], bindings: { opcua: {} } }
      - { id: setpoint, type: f32, kind: control, access: RW, owner: client, unit: "%",
          range: [0, 100], default: 0, bindings: { opcua: {} } }
devices:
  - id: dev1
    type: bench
    script: bench.lua
    bindings:
      opcua: {}
drivers:
  ua1:
    protocol: opcua
    bind: "127.0.0.1:0"
    devices: [dev1]
"#;
    fs::write(dir.join("plant.yaml"), config).unwrap();
    fs::write(
        dir.join("bench.lua"),
        r#"
function on_init(ctx)
  ctx.state.level = 9.6
end

function on_tick(ctx, dt)
  ctx:set("level", ctx.state.level)
  ctx:set_quality("level", "uncertain", "high level")
end
"#,
    )
    .unwrap();
    dir.join("plant.yaml")
}

struct Harness {
    simulation: SimulationHandle,
    server: OpcuaServer,
    url: String,
    dir: PathBuf,
}

impl Harness {
    fn new(name: &str) -> Self {
        let dir = temp_dir(name);
        let path = write_project(&dir);
        let model = Arc::new(Model::load(&path).unwrap());
        let simulation = SimulationHandle::new(model.clone()).unwrap();
        let mut server = OpcuaServer::bind(&model, "ua1").unwrap();
        let url = format!("opc.tcp://{}", server.bind_addr());
        server
            .start(DriverCtx {
                state: simulation.state(),
            })
            .unwrap();
        std::thread::sleep(Duration::from_millis(250));
        Self {
            simulation,
            server,
            url,
            dir,
        }
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        let _ = self.server.stop();
        self.simulation.stop();
        let _ = fs::remove_dir_all(&self.dir);
    }
}

async fn connect(url: &str) -> (Arc<opcua_client::Session>, u16) {
    let mut client = ClientBuilder::new()
        .application_name("simulator-v2-opcua-test")
        .application_uri("urn:simulator-v2:opcua-test")
        .product_uri("urn:simulator-v2:opcua-test")
        .create_sample_keypair(true)
        .trust_server_certs(true)
        .verify_server_certs(false)
        .pki_dir(
            std::env::temp_dir().join(format!("simulator-v2-opcua-client-{}", std::process::id())),
        )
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
    let _event_loop_handle = event_loop.spawn();
    session.wait_for_connection().await;
    let namespaces = session.read_namespace_array().await.expect("namespaces");
    let index = namespaces
        .get_index("urn:simulator-v2:model")
        .expect("simulator namespace");
    (session, index)
}

fn read_value(node_id: NodeId) -> ReadValueId {
    ReadValueId {
        node_id,
        attribute_id: AttributeId::Value as u32,
        index_range: Default::default(),
        data_encoding: Default::default(),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn opcua_browses_reads_writes_and_projects_quality() {
    let harness = Harness::new("main");
    let (session, ns) = connect(&harness.url).await;

    let folders = session
        .browse(
            &[BrowseDescription {
                node_id: NodeId::new(0, 85),
                browse_direction: BrowseDirection::Forward,
                reference_type_id: ReferenceTypeId::Organizes.into(),
                include_subtypes: false,
                node_class_mask: 0,
                result_mask: 0,
            }],
            0,
            None,
        )
        .await
        .expect("browse objects");
    assert!(!folders.is_empty());

    let device_node = NodeId::new(ns, "Devices/dev1");
    let device_browse = session
        .browse(
            &[BrowseDescription {
                node_id: device_node,
                browse_direction: BrowseDirection::Forward,
                reference_type_id: ReferenceTypeId::Organizes.into(),
                include_subtypes: false,
                node_class_mask: 0,
                result_mask: 0,
            }],
            0,
            None,
        )
        .await
        .expect("browse device");
    let references = device_browse
        .into_iter()
        .flat_map(|result| result.references.unwrap_or_default())
        .collect::<Vec<_>>();
    assert!(references.len() >= 4, "device variables not browsable");

    let values = session
        .read(
            &[
                read_value(NodeId::new(ns, "Devices/dev1/enabled")),
                read_value(NodeId::new(ns, "Devices/dev1/count")),
                read_value(NodeId::new(ns, "Devices/dev1/level")),
                read_value(NodeId::new(ns, "Devices/dev1/setpoint")),
            ],
            TimestampsToReturn::Both,
            0.0,
        )
        .await
        .expect("read values");
    assert_eq!(values.len(), 4);
    assert!(matches!(values[0].value, Some(Variant::Boolean(true))));
    assert!(matches!(values[1].value, Some(Variant::UInt16(42))));
    assert!(matches!(values[2].value, Some(Variant::Float(value)) if (value - 9.6).abs() < 0.001));
    assert_eq!(values[2].status, Some(StatusCode::Uncertain));
    assert!(values[2].source_timestamp.is_some());
    assert!(values[2].server_timestamp.is_some());

    let attributes = session
        .read(
            &[
                ReadValueId {
                    node_id: NodeId::new(ns, "Devices/dev1/count"),
                    attribute_id: AttributeId::DataType as u32,
                    index_range: Default::default(),
                    data_encoding: Default::default(),
                },
                ReadValueId {
                    node_id: NodeId::new(ns, "Devices/dev1/setpoint"),
                    attribute_id: AttributeId::AccessLevel as u32,
                    index_range: Default::default(),
                    data_encoding: Default::default(),
                },
            ],
            TimestampsToReturn::Neither,
            0.0,
        )
        .await
        .expect("read type/access attributes");
    assert!(attributes[0].status.is_none() || attributes[0].status == Some(StatusCode::Good));
    assert!(attributes[1].status.is_none() || attributes[1].status == Some(StatusCode::Good));
    assert!(matches!(
        &attributes[0].value,
        Some(Variant::NodeId(node_id)) if **node_id == DataTypeId::UInt16
    ));
    assert!(matches!(
        &attributes[1].value,
        Some(Variant::Byte(bits)) if bits & 0x03 == 0x03
    ));

    let properties = session
        .read(
            &[
                read_value(NodeId::new(ns, "Devices/dev1/count/EngineeringUnits")),
                read_value(NodeId::new(ns, "Devices/dev1/count/EURange")),
            ],
            TimestampsToReturn::Neither,
            0.0,
        )
        .await
        .expect("read engineering properties");
    assert!(properties[0].status.is_none() || properties[0].status == Some(StatusCode::Good));
    assert!(properties[1].status.is_none() || properties[1].status == Some(StatusCode::Good));
    assert!(matches!(
        properties[0].value,
        Some(Variant::ExtensionObject(_))
    ));
    assert!(matches!(
        properties[1].value,
        Some(Variant::ExtensionObject(_))
    ));

    let write = session
        .write(&[WriteValue {
            node_id: NodeId::new(ns, "Devices/dev1/setpoint"),
            attribute_id: AttributeId::Value as u32,
            index_range: Default::default(),
            value: DataValue::new_now(Variant::Float(37.5)),
        }])
        .await
        .expect("write setpoint");
    assert_eq!(write, vec![StatusCode::Good]);
    tokio::time::sleep(Duration::from_millis(80)).await;
    let after = session
        .read(
            &[read_value(NodeId::new(ns, "Devices/dev1/setpoint"))],
            TimestampsToReturn::Both,
            0.0,
        )
        .await
        .expect("read back");
    assert!(matches!(after[0].value, Some(Variant::Float(value)) if (value - 37.5).abs() < 0.001));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn opcua_rejects_write_to_read_only_node() {
    let harness = Harness::new("readonly");
    let (session, ns) = connect(&harness.url).await;
    let result = session
        .write(&[WriteValue {
            node_id: NodeId::new(ns, "Devices/dev1/count"),
            attribute_id: AttributeId::Value as u32,
            index_range: Default::default(),
            value: DataValue::new_now(Variant::UInt16(1)),
        }])
        .await
        .expect("write call");
    assert!(
        !result[0].is_good(),
        "read-only node accepted write: {result:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn opcua_rebuild_uses_new_model_version_and_invalidates_old_session() {
    let mut harness = Harness::new("rebuild");
    let (old_session, old_ns) = connect(&harness.url).await;
    let mut model = (*harness.simulation.state().model).clone();
    model.model_version = 2;
    harness
        .server
        .rebuild(&model, harness.simulation.state())
        .expect("rebuild OPC UA projection");
    harness.url = format!("opc.tcp://{}", harness.server.bind_addr());
    assert_eq!(harness.server.status().model_version, 2);
    tokio::time::sleep(Duration::from_millis(300)).await;

    let old_read = tokio::time::timeout(
        Duration::from_secs(2),
        old_session.read(
            &[read_value(NodeId::new(old_ns, "Devices/dev1/count"))],
            TimestampsToReturn::Both,
            0.0,
        ),
    )
    .await;
    let old_still_serving = match old_read {
        Ok(Ok(values)) => values
            .first()
            .is_some_and(|value| value.status.is_none() || value.status == Some(StatusCode::Good)),
        _ => false,
    };
    assert!(
        !old_still_serving,
        "old OPC UA session kept serving after rebuild"
    );

    let (new_session, new_ns) = connect(&harness.url).await;
    let values = new_session
        .read(
            &[read_value(NodeId::new(new_ns, "Devices/dev1/count"))],
            TimestampsToReturn::Both,
            0.0,
        )
        .await
        .expect("read from rebuilt session");
    assert!(
        matches!(values[0].value, Some(Variant::UInt16(42))),
        "unexpected rebuilt value: {:?}",
        values[0]
    );
    drop(new_session);
}
