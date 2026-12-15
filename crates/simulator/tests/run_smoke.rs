#![cfg(unix)]

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use opcua_client::{ClientBuilder, IdentityToken};
use opcua_types::{
    AttributeId, DataValue, EndpointDescription, MessageSecurityMode, NodeId, ReadValueId,
    StatusCode, TimestampsToReturn, UserTokenPolicy, Variant, WriteValue,
};
use simulator::iec104::{asdu, link};

fn temp_dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("simulator-v2-run-smoke-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("scripts")).unwrap();
    dir
}

fn write_project(dir: &Path) -> PathBuf {
    let example =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/plant.example.yaml");
    let mut config = fs::read_to_string(example).unwrap();
    config = config.replace("bind: \"0.0.0.0:1502\"", "bind: \"127.0.0.1:0\"");
    config = config.replace("bind: \"0.0.0.0:4840\"", "bind: \"127.0.0.1:0\"");
    config = config.replace("bind: \"127.0.0.1:28080\"", "bind: \"127.0.0.1:0\"");
    config = config.replace("bind: \"0.0.0.0:2404\"", "bind: \"127.0.0.1:0\"");
    let path = dir.join("plant.yaml");
    fs::write(&path, config).unwrap();
    fs::copy(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/scripts/tank.lua"),
        dir.join("scripts/tank.lua"),
    )
    .unwrap();
    path
}

struct ChildGuard {
    child: Child,
}

impl ChildGuard {
    fn stop(&mut self) -> std::process::ExitStatus {
        if let Some(status) = self.child.try_wait().expect("poll simulator") {
            return status;
        }
        let _ = Command::new("kill")
            .args(["-TERM", &self.child.id().to_string()])
            .status();
        self.child.wait().expect("wait for simulator shutdown")
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

/// Serial endpoint pair created by `socat`, kept alive for the run. T5.8 uses
/// this instead of a physical loop-back; a missing `socat` fails the case rather
/// than skipping it, because the serial path is expected to be covered here.
#[cfg(feature = "modbus-rtu")]
struct PtyPair {
    child: Child,
    slave: PathBuf,
    master: PathBuf,
    ready: bool,
}

#[cfg(feature = "modbus-rtu")]
impl Drop for PtyPair {
    fn drop(&mut self) {
        // Reaping here covers every early exit, so a failing assertion or a
        // panic before the child is handed over cannot leave socat behind.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(feature = "modbus-rtu")]
fn spawn_pty_pair(dir: &Path) -> PtyPair {
    let slave = dir.join("pty-slave");
    let master = dir.join("pty-master");
    let child = Command::new("socat")
        .args([
            "-d",
            "-d",
            &format!("pty,raw,echo=0,link={}", slave.display()),
            &format!("pty,raw,echo=0,link={}", master.display()),
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn socat for the pty pair");
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut pair = PtyPair {
        child,
        slave,
        master,
        ready: false,
    };
    while Instant::now() < deadline {
        if pair.slave.exists() && pair.master.exists() {
            pair.ready = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(pair.ready, "socat never created the pty links");
    pair
}

/// Append a second Modbus face (RTU over tank1) to the written plant file. The
/// example ends inside the `drivers:` mapping, so two-space indented lines land
/// under it. This coexistence is only legal because overlap is scoped by
/// (protocol, transport).
#[cfg(feature = "modbus-rtu")]
fn append_rtu_driver(path: &Path, slave: &Path) {
    let mut config = fs::read_to_string(path).unwrap();
    if !config.ends_with('\n') {
        config.push('\n');
    }
    config.push_str("  modbus_rtu1:\n");
    config.push_str("    protocol: modbus\n");
    config.push_str(&format!("    bind: \"{}\"\n", slave.display()));
    config.push_str("    devices: [tank1]\n");
    config.push_str("    options: { transport: rtu, baud: 9600 }\n");
    fs::write(path, config).unwrap();
}

/// RTU master on the free end of the pty pair, using plain file I/O so the test
/// side needs no serial crate. Reads happen on a helper thread because a pty has
/// no read timeout of its own, so a missing response fails on a deadline.
#[cfg(feature = "modbus-rtu")]
struct RtuMaster {
    writer: fs::File,
    rx: mpsc::Receiver<Vec<u8>>,
}

#[cfg(feature = "modbus-rtu")]
impl RtuMaster {
    fn open(path: &Path) -> Self {
        let writer = std::fs::OpenOptions::new()
            .write(true)
            .open(path)
            .expect("open the master side for writing");
        let reader = std::fs::OpenOptions::new()
            .read(true)
            .open(path)
            .expect("open the master side for reading");
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut reader = reader;
            let mut chunk = [0u8; 256];
            loop {
                match reader.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(read) => {
                        if tx.send(chunk[..read].to_vec()).is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
        });
        Self { writer, rx }
    }

    /// Write one request and collect exactly `want` response bytes.
    fn exchange(&mut self, request: &[u8], want: usize) -> Vec<u8> {
        while self.rx.recv_timeout(Duration::from_millis(20)).is_ok() {}
        self.writer.write_all(request).expect("write rtu request");
        self.writer.flush().expect("flush rtu request");
        let mut got = Vec::new();
        while got.len() < want {
            let chunk = self
                .rx
                .recv_timeout(Duration::from_secs(3))
                .unwrap_or_else(|error| panic!("rtu read with {got:02X?} so far: {error}"));
            got.extend_from_slice(&chunk);
        }
        got.truncate(want);
        got
    }
}

/// Holding register 6 is `tank1.valve_cmd`. These are pinned byte vectors whose
/// CRC was computed with the independent `crc16` crate, so a wrong CRC, unit
/// byte, or exception code fails the assertion instead of agreeing with this
/// repository's own encoder.
#[cfg(feature = "modbus-rtu")]
const RTU_WRITE_33: &[u8] = &[
    0x01, 0x10, 0x00, 0x06, 0x00, 0x02, 0x04, 0x42, 0x04, 0x00, 0x00, 0x26, 0x3C,
];

#[cfg(feature = "modbus-rtu")]
const RTU_WRITE_33_ACK: &[u8] = &[0x01, 0x10, 0x00, 0x06, 0x00, 0x02, 0xA1, 0xC9];

#[cfg(feature = "modbus-rtu")]
const RTU_READ_VALVE: &[u8] = &[0x01, 0x03, 0x00, 0x06, 0x00, 0x02, 0x24, 0x0A];

/// Response carrying f32 44.0 (0x42300000) in ab_cd word order.
#[cfg(feature = "modbus-rtu")]
const RTU_VALVE_44: &[u8] = &[0x01, 0x03, 0x04, 0x42, 0x30, 0x00, 0x00, 0xEE, 0x44];

struct Endpoints {
    modbus: String,
    #[cfg(feature = "modbus-rtu")]
    modbus_rtu: String,
    opcua: String,
    rest: String,
    iec104: String,
}

fn wait_for_ready(child: &mut Child) -> anyhow::Result<Endpoints> {
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| anyhow::anyhow!("simulator stdout unavailable"))?;
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            let _ = tx.send(line);
        }
    });
    let deadline = Instant::now() + Duration::from_secs(45);
    let mut lines = Vec::new();
    let mut endpoints = Endpoints {
        modbus: String::new(),
        #[cfg(feature = "modbus-rtu")]
        modbus_rtu: String::new(),
        opcua: String::new(),
        rest: String::new(),
        iec104: String::new(),
    };
    while Instant::now() < deadline {
        let Ok(line) = rx.recv_timeout(Duration::from_millis(200)) else {
            continue;
        };
        lines.push(line.clone());
        if let Some((_, tail)) = line.split_once(" listening on ") {
            let endpoint = tail.split_whitespace().next().unwrap_or_default();
            // Startup lines read `[simulator] <protocol> <id> listening on <addr>`, so
            // the protocol is always the second word. Matching on it (rather than an
            // if/else-if chain carrying the attribute) keeps every branch alive when a
            // feature is compiled out.
            let protocol = line.split_whitespace().nth(1).unwrap_or_default();
            match protocol {
                "modbus" => endpoints.modbus = endpoint.to_string(),
                "opcua" => endpoints.opcua = endpoint.to_string(),
                "rest" => endpoints.rest = endpoint.to_string(),
                "iec104" => endpoints.iec104 = endpoint.to_string(),
                #[cfg(feature = "modbus-rtu")]
                "modbus-rtu" => endpoints.modbus_rtu = endpoint.to_string(),
                _ => {}
            }
        }

        if line.contains("[simulator] ready:") {
            #[cfg(feature = "modbus-rtu")]
            if endpoints.modbus_rtu.is_empty() {
                anyhow::bail!("ready without the rtu endpoint: {lines:?}");
            }
            if endpoints.modbus.is_empty()
                || endpoints.opcua.is_empty()
                || endpoints.rest.is_empty()
                || endpoints.iec104.is_empty()
            {
                anyhow::bail!("ready without all endpoints: {lines:?}");
            }
            return Ok(endpoints);
        }
    }
    anyhow::bail!("simulator did not become ready: {lines:?}")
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

fn read_rest_value(addr: &str) -> f32 {
    let (status, body) = http(addr, "GET", "/api/v1/values/tank1/valve_cmd", None);
    assert_eq!(status, 200, "{body}");
    let value: serde_json::Value = serde_json::from_str(&body).unwrap();
    value["value"].as_f64().unwrap() as f32
}

fn write_rest_value(addr: &str, value: f32) {
    let (status, body) = http(
        addr,
        "PUT",
        "/api/v1/values/tank1/valve_cmd",
        Some(&format!(r#"{{"value":{value}}}"#)),
    );
    assert_eq!(status, 200, "{body}");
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

fn read_modbus_value(addr: &str) -> f32 {
    let mut stream = TcpStream::connect(addr).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let response = modbus_roundtrip(&mut stream, &modbus_request(1, 3, 6, &2u16.to_be_bytes()));
    assert_eq!(response[1], 3, "response: {response:?}");
    let bits = ((response[3] as u32) << 24)
        | ((response[4] as u32) << 16)
        | ((response[5] as u32) << 8)
        | response[6] as u32;
    f32::from_bits(bits)
}

fn write_modbus_value(addr: &str, value: f32) {
    let mut stream = TcpStream::connect(addr).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let mut payload = 2u16.to_be_bytes().to_vec();
    payload.push(4);
    payload.extend(value.to_bits().to_be_bytes());
    let response = modbus_roundtrip(&mut stream, &modbus_request(2, 16, 6, &payload));
    assert_eq!(response[1], 16, "response: {response:?}");
}

async fn opcua_connect(url: &str) -> (std::sync::Arc<opcua_client::Session>, u16) {
    let mut client = ClientBuilder::new()
        .application_name("simulator-v2-run-smoke")
        .application_uri("urn:simulator-v2:run-smoke")
        .product_uri("urn:simulator-v2:run-smoke")
        .create_sample_keypair(true)
        .trust_server_certs(true)
        .verify_server_certs(false)
        .pki_dir(
            std::env::temp_dir().join(format!("simulator-v2-run-smoke-pki-{}", std::process::id())),
        )
        .client()
        .expect("build OPC UA client");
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
        .expect("connect OPC UA");
    let _event_loop_handle = event_loop.spawn();
    session.wait_for_connection().await;
    let namespaces = session.read_namespace_array().await.expect("namespaces");
    let ns = namespaces
        .get_index("urn:simulator-v2:model")
        .expect("simulator namespace");
    (session, ns)
}

fn opcua_node(ns: u16) -> NodeId {
    NodeId::new(ns, "Devices/tank1/valve_cmd")
}

fn opcua_read_id(ns: u16) -> ReadValueId {
    ReadValueId {
        node_id: opcua_node(ns),
        attribute_id: AttributeId::Value as u32,
        index_range: Default::default(),
        data_encoding: Default::default(),
    }
}

async fn read_opcua_value(session: &opcua_client::Session, ns: u16) -> f32 {
    let values = session
        .read(&[opcua_read_id(ns)], TimestampsToReturn::Both, 0.0)
        .await
        .expect("read OPC UA value");
    match values[0].value {
        Some(Variant::Float(value)) => value,
        ref other => panic!("unexpected OPC UA value: {other:?}"),
    }
}

async fn write_opcua_value(session: &opcua_client::Session, ns: u16, value: f32) {
    let statuses = session
        .write(&[WriteValue {
            node_id: opcua_node(ns),
            attribute_id: AttributeId::Value as u32,
            index_range: Default::default(),
            value: DataValue::new_now(Variant::Float(value)),
        }])
        .await
        .expect("write OPC UA value");
    assert_eq!(statuses, vec![StatusCode::Good]);
}

struct Iec104Master {
    stream: TcpStream,
    sequence: link::SeqState,
}

impl Iec104Master {
    fn connect(addr: &str) -> Self {
        let stream = TcpStream::connect(addr).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut master = Self {
            stream,
            sequence: link::SeqState::default(),
        };
        master
            .stream
            .write_all(&link::build_u(link::UKind::StartDtAct))
            .unwrap();
        let response = master.recv();
        assert_eq!(
            link::parse_apci(&response),
            Ok(link::FrameType::U(link::UKind::StartDtCon))
        );
        master
    }

    fn recv(&mut self) -> Vec<u8> {
        let mut head = [0u8; 2];
        self.stream.read_exact(&mut head).unwrap();
        let len = usize::from(head[1]) + 2;
        let mut frame = vec![0u8; len];
        frame[..2].copy_from_slice(&head);
        self.stream.read_exact(&mut frame[2..]).unwrap();
        frame
    }

    fn send(&mut self, ti: u8, body: &[u8]) {
        let mut frame = vec![0x68, 0, 0, 0, 0, 0, ti, 1, asdu::COT_ACTIVATION, 0];
        frame.extend_from_slice(&1u16.to_le_bytes());
        frame.extend_from_slice(body);
        frame[1] = (frame.len() - 2) as u8;
        let frame = link::stamp_and_finish(&mut self.sequence, frame);
        self.stream.write_all(&frame).unwrap();
    }

    fn gi(&mut self) {
        self.send(asdu::TI_C_IC, &[0, 0, 0, 20]);
        for _ in 0..40 {
            let frame = self.recv();
            if let Ok(link::FrameType::I { .. }) = link::parse_apci(&frame) {
                if let Ok(peeled) = asdu::peel(&frame) {
                    if peeled.cot == asdu::COT_INTERROGATED {
                        return;
                    }
                }
            }
        }
        panic!("IEC104 GI returned no interrogated data");
    }

    fn setpoint(&mut self, ioa: u32, value: f32) {
        let ioa = ioa.to_le_bytes();
        let mut body = vec![ioa[0], ioa[1], ioa[2]];
        body.extend(value.to_le_bytes());
        body.push(0);
        self.send(asdu::TI_C_SE_NC, &body);
        for _ in 0..40 {
            let frame = self.recv();
            if let Ok(link::FrameType::I { .. }) = link::parse_apci(&frame) {
                if let Ok(peeled) = asdu::peel(&frame) {
                    if peeled.ti == asdu::TI_C_SE_NC && peeled.cot == asdu::COT_ACTCON {
                        return;
                    }
                }
            }
        }
        panic!("IEC104 setpoint was not accepted");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn simulator_run_smoke_covers_every_protocol_face() {
    let dir = temp_dir();
    let config = write_project(&dir);
    #[cfg(feature = "modbus-rtu")]
    let pty = spawn_pty_pair(&dir);
    #[cfg(feature = "modbus-rtu")]
    append_rtu_driver(&config, &pty.slave);
    let mut child = Command::new(env!("CARGO_BIN_EXE_simulator"))
        .args(["run", config.to_str().unwrap()])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn simulator");
    let endpoints = wait_for_ready(&mut child).expect("wait for simulator ready");
    let mut guard = ChildGuard { child };

    write_modbus_value(&endpoints.modbus, 50.0);
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert!((read_rest_value(&endpoints.rest) - 50.0).abs() < 0.01);

    let (session, ns) = opcua_connect(&format!("opc.tcp://{}", endpoints.opcua)).await;
    assert!((read_opcua_value(&session, ns).await - 50.0).abs() < 0.01);
    write_rest_value(&endpoints.rest, 25.0);
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert!((read_modbus_value(&endpoints.modbus) - 25.0).abs() < 0.01);
    assert!((read_opcua_value(&session, ns).await - 25.0).abs() < 0.01);

    write_opcua_value(&session, ns, 75.0).await;
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert!((read_modbus_value(&endpoints.modbus) - 75.0).abs() < 0.01);
    assert!((read_rest_value(&endpoints.rest) - 75.0).abs() < 0.01);

    let mut iec104 = Iec104Master::connect(&endpoints.iec104);
    iec104.gi();
    iec104.setpoint(4, 60.0);
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert!((read_modbus_value(&endpoints.modbus) - 60.0).abs() < 0.01);
    assert!((read_rest_value(&endpoints.rest) - 60.0).abs() < 0.01);
    assert!((read_opcua_value(&session, ns).await - 60.0).abs() < 0.01);

    #[cfg(feature = "modbus-rtu")]
    {
        // The RTU face is a second Modbus transport over the same device, so an RTU
        // write has to show up everywhere else and a shared-path write has to read
        // back over RTU.
        let mut rtu = RtuMaster::open(&pty.master);
        assert_eq!(
            rtu.exchange(RTU_WRITE_33, 8),
            RTU_WRITE_33_ACK,
            "RTU FC16 must echo"
        );
        tokio::time::sleep(Duration::from_millis(120)).await;
        assert!((read_modbus_value(&endpoints.modbus) - 33.0).abs() < 0.01);
        assert!((read_rest_value(&endpoints.rest) - 33.0).abs() < 0.01);
        assert!((read_opcua_value(&session, ns).await - 33.0).abs() < 0.01);
        write_rest_value(&endpoints.rest, 44.0);
        tokio::time::sleep(Duration::from_millis(120)).await;
        assert_eq!(
            rtu.exchange(RTU_READ_VALVE, 9),
            RTU_VALVE_44,
            "a REST write must read back over RTU"
        );
    }

    let status = guard.stop();
    assert!(status.success(), "simulator shutdown status: {status:?}");
    let _ = fs::remove_dir_all(dir);
}
