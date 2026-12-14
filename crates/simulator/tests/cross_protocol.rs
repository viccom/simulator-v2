use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use opcua_client::{ClientBuilder, IdentityToken};
use opcua_types::{
    AttributeId, EndpointDescription, MessageSecurityMode, NodeId, ReadValueId, StatusCode,
    TimestampsToReturn, UserTokenPolicy, Variant,
};
use sim_core::model::Model;
use simulator::driver::{DriverCtx, ProtocolDriver};
use simulator::driver_modbus::ModbusServer;
use simulator::driver_opcua::OpcuaServer;
use simulator::registry::Registry;
use simulator::rest::RestServer;
use simulator::SimulationHandle;

fn temp_dir(name: &str) -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("simulator-v2-cross-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_project(dir: &Path) -> PathBuf {
    fs::write(
        dir.join("plant.yaml"),
        r#"
version: 1
plant: { id: cross-bench }
simulation: { tick_ms: 20, clock: real, epoch_ms: 0 }
rest: { enabled: true, bind: "127.0.0.1:0" }
device_types:
  bench:
    variables:
      - { id: value, type: f32, kind: control, access: RW, owner: client, default: 0, unit: "u",
          bindings: { modbus: { kind: holding_register, address: 0, type: f32, byte_order: ab_cd }, opcua: {} } }
      - { id: counter, type: u16, kind: measurement, access: R, owner: source, default: 7,
          source: { constant: { value: 7 } }, bindings: { modbus: { kind: holding_register, address: 2 }, opcua: {} } }
devices:
  - { id: dev1, type: bench, bindings: { modbus: { unit_id: 1 } } }
drivers:
  mb1:
    protocol: modbus
    bind: "127.0.0.1:0"
    devices: [dev1]
  ua1:
    protocol: opcua
    bind: "127.0.0.1:0"
    devices: [dev1]
"#,
    )
    .unwrap();
    dir.join("plant.yaml")
}

struct Harness {
    simulation: SimulationHandle,
    modbus: ModbusServer,
    opcua: OpcuaServer,
    rest: RestServer,
    modbus_addr: String,
    opcua_url: String,
    rest_addr: String,
    dir: PathBuf,
}

impl Harness {
    async fn new(name: &str) -> Self {
        let dir = temp_dir(name);
        let path = write_project(&dir);
        let model = Arc::new(Model::load(&path).unwrap());
        let simulation = SimulationHandle::new(model.clone()).unwrap();
        let state = simulation.state();
        let mut modbus = ModbusServer::bind(&model, "mb1").unwrap();
        let modbus_addr = modbus.bind_addr().to_string();
        modbus
            .start(DriverCtx {
                state: state.clone(),
            })
            .unwrap();
        let mut opcua = OpcuaServer::bind(&model, "ua1").unwrap();
        let opcua_url = format!("opc.tcp://{}", opcua.bind_addr());
        opcua
            .start(DriverCtx {
                state: state.clone(),
            })
            .unwrap();
        let registry = Arc::new(Mutex::new(Registry::new(model.drivers.clone())));
        registry.lock().unwrap().mark_running("mb1");
        registry.lock().unwrap().mark_running("ua1");
        let mut rest = RestServer::bind(&model).unwrap();
        let rest_addr = rest.bind_addr().to_string();
        rest.start(state.clone(), registry).unwrap();
        state.set_ready(true);
        tokio::time::sleep(Duration::from_millis(250)).await;
        Self {
            simulation,
            modbus,
            opcua,
            rest,
            modbus_addr,
            opcua_url,
            rest_addr,
            dir,
        }
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.rest.stop();
        let _ = self.opcua.stop();
        let _ = self.modbus.stop();
        self.simulation.stop();
        let _ = fs::remove_dir_all(&self.dir);
    }
}

async fn opcua_connect(url: &str) -> (Arc<opcua_client::Session>, u16) {
    let mut client = ClientBuilder::new()
        .application_name("simulator-v2-cross-client")
        .application_uri("urn:simulator-v2:cross-client")
        .product_uri("urn:simulator-v2:cross-client")
        .create_sample_keypair(true)
        .trust_server_certs(true)
        .verify_server_certs(false)
        .pki_dir(
            std::env::temp_dir().join(format!("simulator-v2-cross-pki-{}", std::process::id())),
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
    let ns = namespaces
        .get_index("urn:simulator-v2:model")
        .expect("namespace");
    (session, ns)
}

fn read_value(node_id: NodeId) -> ReadValueId {
    ReadValueId {
        node_id,
        attribute_id: AttributeId::Value as u32,
        index_range: Default::default(),
        data_encoding: Default::default(),
    }
}

fn http(addr: &str, method: &str, path: &str, body: Option<&str>) -> (u16, String) {
    let mut stream = TcpStream::connect(addr).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    let body = body.unwrap_or("");
    let request = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes()).unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    let status = response
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|status| status.parse().ok())
        .unwrap_or(0);
    let body = response
        .split_once("\r\n\r\n")
        .map(|(_, body)| body.to_string())
        .unwrap_or_default();
    (status, body)
}

fn modbus_request(transaction: u16, function: u8, address: u16, payload: &[u8]) -> Vec<u8> {
    let mut frame = transaction.to_be_bytes().to_vec();
    frame.extend([0, 0]);
    frame.extend(((4 + payload.len()) as u16).to_be_bytes());
    frame.extend([1, function]);
    frame.extend(address.to_be_bytes());
    frame.extend(payload);
    frame
}

fn modbus_roundtrip(stream: &mut TcpStream, request: &[u8]) -> Vec<u8> {
    stream.write_all(request).unwrap();
    let mut header = [0u8; 7];
    stream.read_exact(&mut header).unwrap();
    let len = u16::from_be_bytes([header[4], header[5]]) as usize;
    let mut body = vec![0u8; len - 1];
    stream.read_exact(&mut body).unwrap();
    let mut response = vec![header[6]];
    response.extend(body);
    response
}

fn modbus_read_value(addr: &str) -> f32 {
    let mut stream = TcpStream::connect(addr).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let response = modbus_roundtrip(&mut stream, &modbus_request(1, 3, 0, &2u16.to_be_bytes()));
    assert_eq!(response[1], 3, "response: {response:?}");
    let bits = ((response[3] as u32) << 24)
        | ((response[4] as u32) << 16)
        | ((response[5] as u32) << 8)
        | response[6] as u32;
    f32::from_bits(bits)
}

fn modbus_write_value(addr: &str, value: f32) {
    let mut stream = TcpStream::connect(addr).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let bits = value.to_bits();
    let mut payload = 2u16.to_be_bytes().to_vec();
    payload.push(4);
    payload.extend(bits.to_be_bytes());
    let response = modbus_roundtrip(&mut stream, &modbus_request(2, 16, 0, &payload));
    assert_eq!(response[1], 16, "response: {response:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn same_variable_is_consistent_across_three_protocols() {
    let harness = Harness::new("same").await;
    let (session, ns) = opcua_connect(&harness.opcua_url).await;

    modbus_write_value(&harness.modbus_addr, 1.25);
    tokio::time::sleep(Duration::from_millis(80)).await;
    let (status, rest_body) = http(&harness.rest_addr, "GET", "/api/v1/values/dev1/value", None);
    assert_eq!(status, 200);
    let rest_value: serde_json::Value = serde_json::from_str(&rest_body).unwrap();
    assert_eq!(rest_value["value"], 1.25);
    assert!((modbus_read_value(&harness.modbus_addr) - 1.25).abs() < 1e-6);

    let opcua_value = session
        .read(
            &[read_value(NodeId::new(ns, "Devices/dev1/value"))],
            TimestampsToReturn::Both,
            0.0,
        )
        .await
        .expect("read opcua");
    assert!(
        matches!(opcua_value[0].value, Some(Variant::Float(value)) if (value - 1.25).abs() < 1e-6)
    );

    let (status, _) = http(
        &harness.rest_addr,
        "PUT",
        "/api/v1/values/dev1/value",
        Some(r#"{"value":2.5}"#),
    );
    assert_eq!(status, 200);
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert!((modbus_read_value(&harness.modbus_addr) - 2.5).abs() < 1e-6);
    let opcua_value = session
        .read(
            &[read_value(NodeId::new(ns, "Devices/dev1/value"))],
            TimestampsToReturn::Both,
            0.0,
        )
        .await
        .expect("read opcua after rest write");
    assert!(
        matches!(opcua_value[0].value, Some(Variant::Float(value)) if (value - 2.5).abs() < 1e-6)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cross_protocol_quality_and_timestamps_are_the_same_datavalue() {
    let harness = Harness::new("quality").await;
    let (session, ns) = opcua_connect(&harness.opcua_url).await;
    tokio::time::sleep(Duration::from_millis(80)).await;

    let (status, rest_body) = http(
        &harness.rest_addr,
        "GET",
        "/api/v1/values/dev1/counter",
        None,
    );
    assert_eq!(status, 200);
    let rest: serde_json::Value = serde_json::from_str(&rest_body).unwrap();
    assert_eq!(rest["value"], 7);
    assert_eq!(rest["quality"], "good");

    let opcua = session
        .read(
            &[read_value(NodeId::new(ns, "Devices/dev1/counter"))],
            TimestampsToReturn::Both,
            0.0,
        )
        .await
        .expect("read opcua");
    assert!(matches!(opcua[0].value, Some(Variant::UInt16(7))));
    assert!(opcua[0].status.is_none() || opcua[0].status == Some(StatusCode::Good));
    let source_ts = opcua[0]
        .source_timestamp
        .as_ref()
        .map(|timestamp| timestamp.ticks() / 10_000 - 11_644_473_600_000)
        .unwrap();
    let server_ts = opcua[0]
        .server_timestamp
        .as_ref()
        .map(|timestamp| timestamp.ticks() / 10_000 - 11_644_473_600_000)
        .unwrap();
    assert_eq!(source_ts, rest["source_ts"].as_i64().unwrap());
    assert_eq!(server_ts, rest["server_ts"].as_i64().unwrap());
}
