#![cfg(unix)]

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream, UdpSocket};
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

/// A second OPC UA instance on its own dynamic port, exercising the secured
/// endpoint matrix end to end under `simulator run` (T6.11 gate requirement):
/// SignAndEncrypt + Basic256Sha256, anonymous off, one account. The plain
/// `opcua_main` from the example keeps serving unsecured clients, which is what
/// the rest of this smoke relies on.
fn append_secured_opcua(config: &mut String) {
    config.push_str(
        r#"  opcua_secured:
    protocol: opcua
    bind: "127.0.0.1:0"
    devices: [tank2]
    options:
      security_policies: [basic256sha256]
      anonymous: false
      users:
        - { username: simuser, password: simd3v }
      trust_client_certs: true
"#,
    );
}

fn write_project(dir: &Path) -> PathBuf {
    let example =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/plant.example.yaml");
    let mut config = fs::read_to_string(example).unwrap();
    config = config.replace("bind: \"0.0.0.0:1502\"", "bind: \"127.0.0.1:0\"");
    config = config.replace("bind: \"0.0.0.0:4840\"", "bind: \"127.0.0.1:0\"");
    config = config.replace("bind: \"127.0.0.1:28080\"", "bind: \"127.0.0.1:0\"");
    config = config.replace("bind: \"0.0.0.0:2404\"", "bind: \"127.0.0.1:0\"");
    // The example lets opcua_main select every device; the smoke gives it
    // tank1 only so the secured instance can own tank2 without overlapping
    // the same device on the same protocol face (M4 rule).
    let catch_all = "    devices: [\"*\"]";
    let narrowed = "    devices: [tank1]";
    let before = config.clone();
    config = config.replace(catch_all, narrowed);
    assert_ne!(
        before, config,
        "the example lost the catch-all opcua selection the smoke adjusts"
    );
    append_secured_opcua(&mut config);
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
#[cfg(any(feature = "modbus-rtu", feature = "iec101"))]
struct PtyPair {
    child: Child,
    slave: PathBuf,
    master: PathBuf,
    ready: bool,
}

#[cfg(any(feature = "modbus-rtu", feature = "iec101"))]
impl Drop for PtyPair {
    fn drop(&mut self) {
        // Reaping here covers every early exit, so a failing assertion or a
        // panic before the child is handed over cannot leave socat behind.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(any(feature = "modbus-rtu", feature = "iec101"))]
fn spawn_pty_pair(dir: &Path, name: &str) -> PtyPair {
    let slave = dir.join(format!("{name}-pty-slave"));
    let master = dir.join(format!("{name}-pty-master"));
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

#[allow(dead_code)]
fn free_tcp_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .expect("bind an ephemeral tcp port")
        .local_addr()
        .unwrap()
        .port()
}

#[allow(dead_code)]
fn free_udp_port() -> u16 {
    UdpSocket::bind("127.0.0.1:0")
        .expect("bind an ephemeral udp port")
        .local_addr()
        .unwrap()
        .port()
}

#[allow(dead_code)]
fn free_udp_tcp_port() -> u16 {
    for _ in 0..200 {
        let port = free_udp_port();
        if TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
    panic!("no port usable for both FINS/UDP and FINS/TCP");
}

/// PMU derives its data pipe from `bind.port + 1`, so allocate a free pair.
#[allow(dead_code)]
fn free_port_pair() -> (u16, u16) {
    for _ in 0..200 {
        let port = free_tcp_port();
        if TcpListener::bind(("127.0.0.1", port + 1)).is_ok() {
            return (port, port + 1);
        }
    }
    panic!("no adjacent free port pair for PMU");
}

/// Append every M5 driver compiled into this binary. Returns TCP addresses the
/// caller can connect to as a liveness check; protocol services are exercised
/// in their dedicated e2e tests, this smoke proves they all start together.
fn append_m5_drivers(path: &Path, _iec101_slave: Option<&Path>) -> Vec<String> {
    let mut config = fs::read_to_string(path).unwrap();
    if !config.ends_with('\n') {
        config.push('\n');
    }
    #[allow(unused_mut)]
    let mut tcp_checks = Vec::new();

    #[cfg(feature = "iec101")]
    if let Some(slave) = _iec101_slave {
        config.push_str("  iec101_main:\n");
        config.push_str("    protocol: iec101\n");
        config.push_str(&format!("    bind: \"{}\"\n", slave.display()));
        config.push_str("    devices: [tank1]\n");
        config.push_str("    options: { baud: 9600, parity: even, link_addr: 1 }\n");
    }

    #[cfg(feature = "pmu")]
    {
        let (mgmt, data) = free_port_pair();
        tcp_checks.push(format!("127.0.0.1:{mgmt}"));
        tcp_checks.push(format!("127.0.0.1:{data}"));
        config.push_str("  pmu_main:\n");
        config.push_str("    protocol: pmu\n");
        config.push_str(&format!("    bind: \"127.0.0.1:{mgmt}\"\n"));
        config.push_str("    devices: [tank1]\n");
        config.push_str("    options:\n");
        config.push_str("      data_rate_fps: 25\n");
        config.push_str("      channels:\n");
        config.push_str("        idcode: SIMPMU1\n");
        config.push_str("        stn: SMOKE\n");
        config.push_str("        phasors:\n");
        config.push_str("          - { name: Ua, re: tank1.level, im: tank1.outflow }\n");
        config.push_str("        freq: tank1.inflow\n");
    }

    #[cfg(feature = "s7")]
    {
        let port = free_tcp_port();
        tcp_checks.push(format!("127.0.0.1:{port}"));
        config.push_str("  s7_main:\n");
        config.push_str("    protocol: s7\n");
        config.push_str(&format!("    bind: \"127.0.0.1:{port}\"\n"));
        config.push_str("    devices: [tank1]\n");
        config.push_str("    options:\n");
        config.push_str("      mappings:\n");
        config.push_str(
            "        - { point: tank1.valve_cmd, area: db, db: 1, byte: 0, type: f32 }\n",
        );
        config.push_str("        - { point: tank1.level, area: db, db: 1, byte: 4, type: f32 }\n");
    }

    #[cfg(feature = "eip")]
    {
        let explicit = free_tcp_port();
        let io_tcp = free_tcp_port();
        let io_udp = free_udp_port();
        tcp_checks.push(format!("127.0.0.1:{explicit}"));
        tcp_checks.push(format!("127.0.0.1:{io_tcp}"));
        config.push_str("  eip_main:\n");
        config.push_str("    protocol: eip\n");
        config.push_str(&format!("    bind: \"127.0.0.1:{explicit}\"\n"));
        config.push_str("    devices: [tank1]\n");
        config.push_str("    options:\n");
        config.push_str(&format!("      io_tcp_bind: \"127.0.0.1:{io_tcp}\"\n"));
        config.push_str(&format!("      io_udp_bind: \"127.0.0.1:{io_udp}\"\n"));
        config.push_str("      tags:\n");
        config.push_str("        - { point: tank1.valve_cmd, tag: Valve, type: real }\n");
        config.push_str("      assemblies:\n");
        config.push_str("        - { instance: 100, kind: input, size: 8 }\n");
        config.push_str("        - { instance: 101, kind: output, size: 8 }\n");
        config.push_str("      assembly_points:\n");
        config.push_str(
            "        - { point: tank1.valve_cmd, assembly: 101, offset: 0, type: real }\n",
        );
    }

    #[cfg(feature = "melsec")]
    {
        let port = free_tcp_port();
        tcp_checks.push(format!("127.0.0.1:{port}"));
        config.push_str("  melsec_main:\n");
        config.push_str("    protocol: melsec\n");
        config.push_str(&format!("    bind: \"127.0.0.1:{port}\"\n"));
        config.push_str("    devices: [tank1]\n");
        config.push_str("    options:\n");
        config.push_str("      mappings:\n");
        config
            .push_str("        - { point: tank1.valve_cmd, device: D, address: 100, type: f32 }\n");
        config.push_str("        - { point: tank1.level, device: D, address: 102, type: f32 }\n");
    }

    #[cfg(feature = "fins")]
    {
        let port = free_udp_tcp_port();
        tcp_checks.push(format!("127.0.0.1:{port}"));
        config.push_str("  fins_main:\n");
        config.push_str("    protocol: fins\n");
        config.push_str(&format!("    bind: \"127.0.0.1:{port}\"\n"));
        config.push_str("    devices: [tank1]\n");
        config.push_str("    options:\n");
        config.push_str(&format!("      tcp_bind: \"127.0.0.1:{port}\"\n"));
        config.push_str("      node: 1\n");
        config.push_str("      mappings:\n");
        config
            .push_str("        - { point: tank1.valve_cmd, area: DM, address: 100, type: f32 }\n");
        config.push_str("        - { point: tank1.level, area: DM, address: 102, type: f32 }\n");
    }

    #[cfg(feature = "dlms")]
    {
        let port = free_tcp_port();
        tcp_checks.push(format!("127.0.0.1:{port}"));
        config.push_str("  dlms_main:\n");
        config.push_str("    protocol: dlms\n");
        config.push_str(&format!("    bind: \"127.0.0.1:{port}\"\n"));
        config.push_str("    devices: [tank1]\n");
        config.push_str("    options:\n");
        config.push_str("      objects:\n");
        config.push_str(
            "        - { obis: \"1-0:1.8.0*255\", class_id: 3, point: tank1.valve_cmd, access: read_write, scaler: 0, unit: 30 }\n",
        );
        config.push_str(
            "        - { obis: \"1-0:1.7.0*255\", class_id: 3, point: tank1.level, scaler: 0, unit: 27 }\n",
        );
    }

    #[cfg(feature = "dlt645")]
    {
        let port = free_tcp_port();
        tcp_checks.push(format!("127.0.0.1:{port}"));
        config.push_str("  dlt645_main:\n");
        config.push_str("    protocol: dlt645\n");
        config.push_str(&format!("    bind: \"127.0.0.1:{port}\"\n"));
        config.push_str("    devices: [tank1]\n");
        config.push_str("    options:\n");
        config.push_str("      station: \"000000000001\"\n");
        config.push_str("      mappings:\n");
        config.push_str("        - { point: tank1.valve_cmd, di: \"00010000\" }\n");
    }

    fs::write(path, config).unwrap();
    tcp_checks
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
    startup: Vec<String>,
    modbus: String,
    #[cfg(feature = "modbus-rtu")]
    modbus_rtu: String,
    opcua: String,
    /// A second OPC UA instance, configured with a secured endpoint, so the
    /// smoke proves `simulator run` starts one, serves it and stops it.
    opcua_secured: String,
    rest: String,
    iec104: String,
    #[cfg(feature = "pmu")]
    pmu: String,
    #[cfg(feature = "iec101")]
    iec101: String,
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
        startup: Vec::new(),
        modbus: String::new(),
        #[cfg(feature = "modbus-rtu")]
        modbus_rtu: String::new(),
        opcua: String::new(),
        opcua_secured: String::new(),
        rest: String::new(),
        iec104: String::new(),
        #[cfg(feature = "pmu")]
        pmu: String::new(),
        #[cfg(feature = "iec101")]
        iec101: String::new(),
    };
    while Instant::now() < deadline {
        if let Some(status) = child.try_wait().expect("poll simulator startup") {
            anyhow::bail!("simulator exited during startup: {status}");
        }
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
                // The config carries two opcua instances (plain + secured) and
                // the driver id in the third word tells them apart.
                "opcua" => {
                    let id = line.split_whitespace().nth(2).unwrap_or_default();
                    if id == "opcua_secured" {
                        endpoints.opcua_secured = endpoint.to_string();
                    } else {
                        endpoints.opcua = endpoint.to_string();
                    }
                }
                "rest" => endpoints.rest = endpoint.to_string(),
                "iec104" => endpoints.iec104 = endpoint.to_string(),
                #[cfg(feature = "pmu")]
                "pmu" => endpoints.pmu = endpoint.to_string(),
                #[cfg(feature = "iec101")]
                "iec101" => endpoints.iec101 = endpoint.to_string(),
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
            if endpoints.opcua_secured.is_empty() {
                anyhow::bail!("ready without the secured opcua endpoint: {lines:?}");
            }
            if endpoints.modbus.is_empty()
                || endpoints.opcua.is_empty()
                || endpoints.rest.is_empty()
                || endpoints.iec104.is_empty()
            {
                anyhow::bail!("ready without all endpoints: {lines:?}");
            }
            #[cfg(feature = "pmu")]
            if endpoints.pmu.is_empty() {
                anyhow::bail!("ready without the pmu endpoint: {lines:?}");
            }
            #[cfg(feature = "iec101")]
            if endpoints.iec101.is_empty() {
                anyhow::bail!("ready without the iec101 endpoint: {lines:?}");
            }
            endpoints.startup = lines;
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

    /// Read one APDU, acknowledging received I-frames as we go.
    ///
    /// The slave enforces the k-window (T6.3), so a master that never sends an
    /// N(R) stops being served once k frames are outstanding — which is the
    /// correct outcome, not a quirk to work around.
    fn recv(&mut self) -> Vec<u8> {
        let mut head = [0u8; 2];
        self.stream.read_exact(&mut head).unwrap();
        let len = usize::from(head[1]) + 2;
        let mut frame = vec![0u8; len];
        frame[..2].copy_from_slice(&head);
        self.stream.read_exact(&mut frame[2..]).unwrap();
        if let Ok(link::FrameType::I { send_seq, .. }) = link::parse_apci(&frame) {
            self.sequence.rsn = send_seq.wrapping_mul(2).wrapping_add(2);
            self.stream
                .write_all(&link::build_s(self.sequence.rsn))
                .unwrap();
        }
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

/// Connect to the *secured* OPC UA instance: SignAndEncrypt on
/// Basic256Sha256 with a username/password, which is the shape a production
/// client negotiates. Its own pki directory keeps it from colliding with the
/// unsecured client in the same process.
async fn secured_opcua_connect(url: &str) -> (std::sync::Arc<opcua_client::Session>, u16) {
    let mut client = ClientBuilder::new()
        .application_name("simulator-v2-run-smoke-secured")
        .application_uri("urn:simulator-v2:run-smoke-secured")
        .product_uri("urn:simulator-v2:run-smoke-secured")
        .create_sample_keypair(true)
        .trust_server_certs(true)
        .verify_server_certs(false)
        .pki_dir(std::env::temp_dir().join(format!(
            "simulator-v2-run-smoke-secured-pki-{}",
            std::process::id()
        )))
        .client()
        .expect("build secured OPC UA client");
    let endpoint: EndpointDescription = (
        url,
        "http://opcfoundation.org/UA/SecurityPolicy#Basic256Sha256",
        MessageSecurityMode::SignAndEncrypt,
        UserTokenPolicy::anonymous(),
    )
        .into();
    let (session, event_loop) = client
        .connect_to_matching_endpoint(endpoint, IdentityToken::new_user_name("simuser", "simd3v"))
        .await
        .expect("connect secured OPC UA");
    let _handle = event_loop.spawn();
    session.wait_for_connection().await;
    let namespaces = session.read_namespace_array().await.expect("namespaces");
    let ns = namespaces
        .get_index("urn:simulator-v2:model")
        .expect("simulator namespace");
    (session, ns)
}

fn secured_read_id(ns: u16) -> ReadValueId {
    ReadValueId {
        node_id: NodeId::new(ns, "Devices/tank2/valve_cmd"),
        attribute_id: AttributeId::Value as u32,
        index_range: Default::default(),
        data_encoding: Default::default(),
    }
}

async fn read_secured_value(session: &opcua_client::Session, ns: u16) -> f32 {
    let values = session
        .read(&[secured_read_id(ns)], TimestampsToReturn::Both, 0.0)
        .await
        .expect("read tank2 value over the encrypted channel");
    match values[0].value {
        Some(Variant::Float(value)) => value,
        ref other => panic!("unexpected secured OPC UA value: {other:?}"),
    }
}

async fn write_secured_value(session: &opcua_client::Session, ns: u16, value: f32) {
    let statuses = session
        .write(&[WriteValue {
            node_id: NodeId::new(ns, "Devices/tank2/valve_cmd"),
            attribute_id: AttributeId::Value as u32,
            index_range: Default::default(),
            value: DataValue::new_now(Variant::Float(value)),
        }])
        .await
        .expect("write tank2 value over the encrypted channel");
    assert_eq!(statuses, vec![StatusCode::Good]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn simulator_run_smoke_covers_every_protocol_face() {
    let dir = temp_dir();
    let config = write_project(&dir);
    #[cfg(feature = "modbus-rtu")]
    let pty = spawn_pty_pair(&dir, "rtu");
    #[cfg(feature = "modbus-rtu")]
    append_rtu_driver(&config, &pty.slave);
    #[cfg(feature = "iec101")]
    let pty101 = spawn_pty_pair(&dir, "iec101");
    let m5_tcp = append_m5_drivers(&config, {
        #[cfg(feature = "iec101")]
        {
            Some(pty101.slave.as_path())
        }
        #[cfg(not(feature = "iec101"))]
        {
            None
        }
    });
    let mut child = Command::new(env!("CARGO_BIN_EXE_simulator"))
        .args(["run", config.to_str().unwrap()])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .expect("spawn simulator");
    let endpoints = wait_for_ready(&mut child).expect("wait for simulator ready");
    let mut guard = ChildGuard { child };

    // M5 liveness: every compiled face bound its actual (dynamic) address and
    // the serial faces used the socat pty paths. Dedicated e2e tests own the
    // per-protocol read/write matrices; this smoke proves they run together.
    for addr in &m5_tcp {
        TcpStream::connect(addr)
            .unwrap_or_else(|error| panic!("M5 endpoint {addr} is not connectable: {error}"));
    }
    #[cfg(feature = "s7")]
    assert!(endpoints
        .startup
        .iter()
        .any(|line| line.starts_with("[simulator] s7 s7_main listening on 127.0.0.1:")));
    #[cfg(feature = "eip")]
    {
        assert!(endpoints.startup.iter().any(|line| {
            line.starts_with("[simulator] eip eip_main listening on explicit=127.0.0.1:")
        }));
    }
    #[cfg(feature = "melsec")]
    assert!(endpoints
        .startup
        .iter()
        .any(|line| line.starts_with("[simulator] melsec melsec_main listening on 127.0.0.1:")));
    #[cfg(feature = "fins")]
    {
        assert!(endpoints.startup.iter().any(|line| {
            line.starts_with("[simulator] fins fins_main listening on udp=127.0.0.1:")
        }));
    }
    #[cfg(feature = "dlms")]
    assert!(endpoints
        .startup
        .iter()
        .any(|line| line.starts_with("[simulator] dlms dlms_main listening on 127.0.0.1:")));
    #[cfg(feature = "dlt645")]
    assert!(endpoints
        .startup
        .iter()
        .any(|line| line.starts_with("[simulator] dlt645 dlt645_main listening on 127.0.0.1:")));
    #[cfg(feature = "pmu")]
    assert!(endpoints.pmu.starts_with("127.0.0.1:"));
    #[cfg(feature = "iec101")]
    {
        assert_eq!(endpoints.iec101, pty101.slave.to_string_lossy());
        std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&pty101.master)
            .expect("open the IEC101 pty master side");
    }

    // The endpoint must report exactly the compiled faces, and every enabled
    // driver must be Running after startup (no half-started M5 protocol).
    let (status, body) = http(&endpoints.rest, "GET", "/api/v1/features", None);
    assert_eq!(status, 200, "{body}");
    let features: serde_json::Value = serde_json::from_str(&body).unwrap();
    let features = features["features"].as_array().unwrap();
    for (name, compiled) in [
        ("opcua", cfg!(feature = "opcua")),
        ("modbus", cfg!(feature = "modbus")),
        ("modbus-rtu", cfg!(feature = "modbus-rtu")),
        ("iec104", cfg!(feature = "iec104")),
        ("iec101", cfg!(feature = "iec101")),
        ("pmu", cfg!(feature = "pmu")),
        ("s7", cfg!(feature = "s7")),
        ("eip", cfg!(feature = "eip")),
        ("melsec", cfg!(feature = "melsec")),
        ("fins", cfg!(feature = "fins")),
        ("dlms", cfg!(feature = "dlms")),
        ("dlt645", cfg!(feature = "dlt645")),
        ("rest", cfg!(feature = "rest")),
        ("lua", cfg!(feature = "lua")),
    ] {
        assert_eq!(
            features.iter().any(|feature| feature == name),
            compiled,
            "feature {name} in {body}"
        );
    }
    let (status, body) = http(&endpoints.rest, "GET", "/api/v1/config/status", None);
    assert_eq!(status, 200, "{body}");
    let config_status: serde_json::Value = serde_json::from_str(&body).unwrap();
    let running: Vec<&str> = config_status["drivers"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|driver| driver["state"] == "running")
        .filter_map(|driver| driver["id"].as_str())
        .collect();
    for (id, compiled) in [
        ("modbus_gw1", cfg!(feature = "modbus")),
        ("modbus_rtu1", cfg!(feature = "modbus-rtu")),
        ("opcua_main", cfg!(feature = "opcua")),
        ("opcua_secured", cfg!(feature = "opcua")),
        ("iec104_main", cfg!(feature = "iec104")),
        ("iec101_main", cfg!(feature = "iec101")),
        ("pmu_main", cfg!(feature = "pmu")),
        ("s7_main", cfg!(feature = "s7")),
        ("eip_main", cfg!(feature = "eip")),
        ("melsec_main", cfg!(feature = "melsec")),
        ("fins_main", cfg!(feature = "fins")),
        ("dlms_main", cfg!(feature = "dlms")),
        ("dlt645_main", cfg!(feature = "dlt645")),
    ] {
        assert_eq!(running.contains(&id), compiled, "driver {id} in {body}");
    }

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

    // The secured instance has to do more than start: an encrypted session with
    // credentials must read and write the same shared truth. Two OPC UA
    // instances in one process also proves their certificate stores stay apart.
    let (secured, secured_ns) =
        secured_opcua_connect(&format!("opc.tcp://{}", endpoints.opcua_secured)).await;
    write_secured_value(&secured, secured_ns, 61.5).await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert!(
        (read_secured_value(&secured, secured_ns).await - 61.5).abs() < 0.01,
        "an encrypted write must read back over the same session"
    );
    let (sec_status, sec_body) = http(
        &endpoints.rest,
        "GET",
        "/api/v1/values/tank2/valve_cmd",
        None,
    );
    assert_eq!(sec_status, 200, "{sec_body}");
    let cross: serde_json::Value = serde_json::from_str(&sec_body).unwrap();
    assert!(
        (cross["value"].as_f64().unwrap() as f32 - 61.5).abs() < 0.01,
        "a secured OPC UA write must be visible on REST: {sec_body}"
    );

    let status = guard.stop();
    assert!(status.success(), "simulator shutdown status: {status:?}");
    let _ = fs::remove_dir_all(dir);
}
