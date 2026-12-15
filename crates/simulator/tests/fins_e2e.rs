//! FINS e2e (T5.6): the third-party `omron-fins` UDP client plus raw
//! FINS/TCP frames, dynamic ports, word/bit matrices, write-back through
//! the unified path, 0104 multi-read with per-item area codes, node-address
//! handshake, and malformed-frame isolation.

use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use omron_fins::{Client, ClientConfig, MemoryArea};

use sim_core::model::Model;
use sim_core::value::Value;
use simulator::driver::{DriverCtx, ProtocolDriver};
use simulator::fins::FinsServer;
use simulator::simulation::SimulationHandle;

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("simulator-v2-fins-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

use std::fs;

fn tcp_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .expect("pick a tcp port")
        .local_addr()
        .unwrap()
        .port()
}

fn udp_port() -> u16 {
    std::net::UdpSocket::bind("127.0.0.1:0")
        .expect("pick a udp port")
        .local_addr()
        .unwrap()
        .port()
}

fn write_project(dir: &Path, udp: u16, tcp: u16, word_order: &str) -> PathBuf {
    let path = dir.join("plant.yaml");
    fs::write(
        &path,
        format!(
            r#"
version: 1
plant: {{ id: fins-bench }}
simulation: {{ tick_ms: 20, clock: virtual, epoch_ms: 0 }}
rest: {{ enabled: false }}
device_types:
  bench:
    variables:
      - {{ id: dm_u16, type: u16, kind: measurement, access: R, owner: source, default: 4660,
          source: {{ constant: {{ value: 4660 }} }} }}
      - {{ id: dm_i16, type: i16, kind: measurement, access: R, owner: source, default: -123,
          source: {{ constant: {{ value: -123 }} }} }}
      - {{ id: dm_f32, type: f32, kind: measurement, access: R, owner: source, default: 1.5,
          source: {{ constant: {{ value: 1.5 }} }} }}
      - {{ id: dm_u32, type: u32, kind: measurement, access: R, owner: source, default: 4000000000,
          source: {{ constant: {{ value: 4000000000 }} }} }}
      - {{ id: dm_i32, type: i32, kind: measurement, access: R, owner: source, default: -123456,
          source: {{ constant: {{ value: -123456 }} }} }}
      - {{ id: hr_u16, type: u16, kind: measurement, access: R, owner: source, default: 111,
          source: {{ constant: {{ value: 111 }} }} }}
      - {{ id: wr_u16, type: u16, kind: measurement, access: R, owner: source, default: 222,
          source: {{ constant: {{ value: 222 }} }} }}
      - {{ id: ar_u16, type: u16, kind: measurement, access: R, owner: source, default: 333,
          source: {{ constant: {{ value: 333 }} }} }}
      - {{ id: cio_on, type: bool, kind: measurement, access: R, owner: source, default: true,
          source: {{ constant: {{ value: true }} }} }}
      - {{ id: wr_bit, type: bool, kind: measurement, access: R, owner: source, default: true,
          source: {{ constant: {{ value: true }} }} }}
      - {{ id: hr_bit, type: bool, kind: measurement, access: R, owner: source, default: false,
          source: {{ constant: {{ value: false }} }} }}
      - {{ id: ar_bit, type: bool, kind: measurement, access: R, owner: source, default: true,
          source: {{ constant: {{ value: true }} }} }}
      - {{ id: dm_set, type: u16, kind: control, access: RW, owner: client, default: 0 }}
      - {{ id: dm_fset, type: f32, kind: control, access: RW, owner: client, default: 0 }}
      - {{ id: cio_cmd, type: bool, kind: control, access: RW, owner: client, default: false }}
      - {{ id: cio_edge2, type: bool, kind: control, access: RW, owner: client, default: false }}
devices:
  - {{ id: dev1, type: bench }}
drivers:
  fins1:
    protocol: fins
    bind: "127.0.0.1:{udp}"
    devices: [dev1]
    options:
      tcp_bind: "127.0.0.1:{tcp}"
      node: 1
      word_order: {word_order}
      mappings:
        - {{ point: dev1.dm_u16, area: DM, address: 100, type: u16 }}
        - {{ point: dev1.dm_i16, area: DM, address: 101, type: i16 }}
        - {{ point: dev1.dm_f32, area: DM, address: 110, type: f32 }}
        - {{ point: dev1.dm_u32, area: DM, address: 120, type: u32 }}
        - {{ point: dev1.dm_i32, area: DM, address: 130, type: i32 }}
        - {{ point: dev1.hr_u16, area: HR, address: 10, type: u16 }}
        - {{ point: dev1.wr_u16, area: WR, address: 7, type: u16 }}
        - {{ point: dev1.ar_u16, area: AR, address: 5, type: u16 }}
        - {{ point: dev1.cio_on, area: CIO, address: 0, bit: 5, type: bool }}
        - {{ point: dev1.wr_bit, area: WR, address: 0, bit: 1, type: bool }}
        - {{ point: dev1.hr_bit, area: HR, address: 0, bit: 2, type: bool }}
        - {{ point: dev1.ar_bit, area: AR, address: 0, bit: 3, type: bool }}
        - {{ point: dev1.dm_set, area: DM, address: 200, type: u16 }}
        - {{ point: dev1.dm_fset, area: DM, address: 210, type: f32 }}
        - {{ point: dev1.cio_cmd, area: CIO, address: 1, bit: 3, type: bool }}
        - {{ point: dev1.cio_edge2, area: CIO, address: 1, bit: 15, type: bool }}
"#
        ),
    )
    .unwrap();
    path
}

fn fins_frame(mrc: u8, src: u8, sid: u8, payload: &[u8]) -> Vec<u8> {
    let mut f = vec![
        0x80, 0x00, 0x02, 0x00, 0x01, 0x00, 0x00, 0x02, 0x00, sid, mrc, src,
    ];
    f.extend_from_slice(payload);
    f
}

fn tcp_exchange_with_error(stream: &mut TcpStream, command: u32, body: &[u8]) -> (u32, Vec<u8>) {
    let length = 8 + body.len();
    let mut req = Vec::with_capacity(8 + length);
    req.extend_from_slice(b"FINS");
    req.extend_from_slice(&(length as u32).to_be_bytes());
    req.extend_from_slice(&command.to_be_bytes());
    req.extend_from_slice(&0u32.to_be_bytes());
    req.extend_from_slice(body);
    stream.write_all(&req).unwrap();
    let mut header = [0u8; 16];
    stream.read_exact(&mut header).unwrap();
    assert_eq!(&header[..4], b"FINS");
    let length = u32::from_be_bytes([header[4], header[5], header[6], header[7]]) as usize;
    let error = u32::from_be_bytes([header[12], header[13], header[14], header[15]]);
    let mut body = vec![0u8; length - 8];
    stream.read_exact(&mut body).unwrap();
    (error, body)
}

fn tcp_exchange(stream: &mut TcpStream, command: u32, body: &[u8]) -> Vec<u8> {
    let (error, body) = tcp_exchange_with_error(stream, command, body);
    assert_eq!(error, 0, "FINS/TCP error {error:#x}");
    body
}

fn tcp_read_dm(stream: &mut TcpStream, address: u16, sid: u8) -> u16 {
    let frame = fins_frame(
        0x01,
        0x01,
        sid,
        &[0x82, (address >> 8) as u8, address as u8, 0x00, 0x00, 0x01],
    );
    let body = tcp_exchange(stream, 0x0002, &frame);
    assert_eq!(&body[..2], &[0xC0, 0x00]);
    assert_eq!(body[9], sid);
    assert_eq!(&body[10..14], &[0x01, 0x01, 0x00, 0x00]);
    u16::from_be_bytes([body[14], body[15]])
}

fn fins_error(stream: &mut TcpStream, mrc: u8, src: u8, sid: u8, payload: &[u8]) -> (u8, u8) {
    let body = tcp_exchange(stream, 0x0002, &fins_frame(mrc, src, sid, payload));
    assert_eq!(&body[..2], &[0xC0, 0x00]);
    (body[12], body[13])
}

async fn wait_value(
    state: &Arc<simulator::simulation::SimulationState>,
    variable: &str,
    expected: Value,
) {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        let current = state.value("dev1", variable).map(|v| v.value);
        if current == Some(expected.clone()) {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "point {variable} never became {expected:?} (last {current:?})"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fins_udp_and_tcp_words_bits_and_writeback() {
    let dir = temp_dir("e2e");
    let pick = || {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let udp = pick();
    let tcp_port = pick();
    let path = write_project(&dir, udp, tcp_port, "low_high");

    let model = Arc::new(Model::load(&path).expect("load"));
    let mut sim = SimulationHandle::new(model.clone()).expect("sim");
    let mut slave = FinsServer::bind(&model, "fins1").expect("bind fins");
    assert_eq!(slave.protocol(), "fins");
    slave
        .start(DriverCtx { state: sim.state() })
        .expect("start fins");
    let status = slave.status();
    let bind = status.bind.expect("status bind");
    assert!(
        bind.contains(&format!("udp=127.0.0.1:{udp}"))
            && bind.contains(&format!("tcp=127.0.0.1:{tcp_port} node=1")),
        "status must name both faces: {bind}"
    );

    let client = Client::new(ClientConfig::new(Ipv4Addr::LOCALHOST, 1, 1).with_port(udp))
        .expect("fins udp client");

    // Word and bit reads across areas.
    assert_eq!(client.read(MemoryArea::DM, 100, 1).unwrap(), [4660]);
    assert_eq!(
        client.read(MemoryArea::DM, 101, 1).unwrap(),
        [(-123i16) as u16]
    );
    assert_eq!(client.read_f32(MemoryArea::DM, 110).unwrap(), 1.5);
    assert_eq!(client.read(MemoryArea::HR, 10, 1).unwrap(), [111]);
    assert_eq!(client.read(MemoryArea::WR, 7, 1).unwrap(), [222]);
    assert_eq!(client.read(MemoryArea::AR, 5, 1).unwrap(), [333]);
    assert!(client.read_bit(MemoryArea::CIO, 0, 5).unwrap());
    assert!(client.read_bit(MemoryArea::WR, 0, 1).unwrap());
    assert!(!client.read_bit(MemoryArea::HR, 0, 2).unwrap());
    assert!(client.read_bit(MemoryArea::AR, 0, 3).unwrap());

    // 32-bit raw words follow low_high order.
    assert_eq!(
        client.read(MemoryArea::DM, 120, 2).unwrap(),
        [0x2800, 0xEE6B]
    );

    // Writes over UDP flow back to the model.
    client.write(MemoryArea::DM, 200, &[1234]).unwrap();
    wait_value(&sim.state(), "dm_set", Value::UInt(1234)).await;
    client.write_f32(MemoryArea::DM, 210, 7.5).unwrap();
    wait_value(&sim.state(), "dm_fset", Value::Float(7.5)).await;
    client.write_bit(MemoryArea::CIO, 1, 3, true).unwrap();
    wait_value(&sim.state(), "cio_cmd", Value::Bool(true)).await;

    // FINS/TCP: node-address handshake, then reads/writes.
    let mut tcp = TcpStream::connect(SocketAddr::from(([127, 0, 0, 1], tcp_port))).unwrap();
    tcp.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let node_reply = tcp_exchange(&mut tcp, 0x0000, &2u32.to_be_bytes());
    assert_eq!(
        u32::from_be_bytes([node_reply[0], node_reply[1], node_reply[2], node_reply[3]]),
        2
    );
    assert_eq!(
        u32::from_be_bytes([node_reply[4], node_reply[5], node_reply[6], node_reply[7]]),
        1
    );
    let auto_reply = tcp_exchange(&mut tcp, 0x0000, &0u32.to_be_bytes());
    assert_eq!(
        u32::from_be_bytes([auto_reply[0], auto_reply[1], auto_reply[2], auto_reply[3]]),
        0xFE
    );
    assert_eq!(tcp_read_dm(&mut tcp, 100, 0x42), 4660);
    assert_eq!(tcp_read_dm(&mut tcp, 200, 0x47), 1234);

    // 0104 response items carry their area code: DM100, DM101, CIO0.05.
    let multi = tcp_exchange(
        &mut tcp,
        0x0002,
        &fins_frame(
            0x01,
            0x04,
            0x48,
            &[0x82, 0, 100, 0, 0x82, 0, 101, 0, 0x30, 0, 0, 5],
        ),
    );
    assert_eq!(&multi[12..14], &[0x00, 0x00]);
    assert_eq!(
        &multi[14..],
        &[0x82, 0x12, 0x34, 0x82, 0xFF, 0x85, 0x30, 0x01]
    );

    let write = fins_frame(
        0x01,
        0x02,
        0x43,
        &[0x82, 0x00, 0xC8, 0x00, 0x00, 0x01, 0x43, 0x21],
    );
    let reply = tcp_exchange(&mut tcp, 0x0002, &write);
    assert_eq!(&reply[12..14], &[0, 0]);
    wait_value(&sim.state(), "dm_set", Value::UInt(0x4321)).await;
    assert_eq!(client.read(MemoryArea::DM, 200, 1).unwrap(), [0x4321]);

    // A malformed FINS frame gets an error notification, then the same
    // TCP connection remains usable.
    let (bad_error, bad) = tcp_exchange_with_error(&mut tcp, 0x0002, &[0x00, 0x01, 0x02]);
    assert_eq!(bad_error, 3);
    assert!(bad.is_empty());
    assert_eq!(tcp_read_dm(&mut tcp, 100, 0x44), 4660);

    // UDP bad datagram does not disturb the client.
    {
        let s = UdpSocket::bind("127.0.0.1:0").unwrap();
        s.send_to(&[0xDE, 0xAD, 0xBE, 0xEF], ("127.0.0.1", udp))
            .unwrap();
    }
    assert_eq!(client.read(MemoryArea::DM, 100, 1).unwrap(), [4660]);

    // FINS end codes follow the Omron error table.
    assert_eq!(
        fins_error(&mut tcp, 0x01, 0x01, 0x50, &[0x82, 0, 100, 0, 0]),
        (0x10, 0x04)
    );
    assert_eq!(
        fins_error(&mut tcp, 0x01, 0x01, 0x51, &[0x82, 0, 100, 0, 0, 0]),
        (0x00, 0x00)
    );
    assert_eq!(
        fins_error(&mut tcp, 0x01, 0x01, 0x52, &[0x82, 0, 100, 1, 0, 1]),
        (0x10, 0x04)
    );
    assert_eq!(
        fins_error(&mut tcp, 0x01, 0x01, 0x53, &[0x82, 0x0F, 0xA0, 0, 0, 1]),
        (0x11, 0x03)
    );
    assert_eq!(
        fins_error(&mut tcp, 0x01, 0x01, 0x54, &[0x99, 0, 0, 0, 0, 1]),
        (0x11, 0x01)
    );
    assert_eq!(fins_error(&mut tcp, 0x02, 0x03, 0x55, &[]), (0x04, 0x01));
    assert_eq!(
        fins_error(&mut tcp, 0x01, 0x02, 0x56, &[0x82, 0, 200, 0, 0, 0]),
        (0x00, 0x00)
    );
    assert_eq!(
        fins_error(&mut tcp, 0x01, 0x02, 0x57, &[0x82, 0, 200, 0, 0, 1]),
        (0x10, 0x03)
    );
    assert_eq!(
        fins_error(&mut tcp, 0x01, 0x04, 0x58, &[0x82, 0, 100, 0, 0]),
        (0x10, 0x04)
    );

    // stop releases both sockets; restart reopens them.
    slave.stop().expect("stop fins");
    assert_eq!(
        slave.status().state,
        simulator::driver::DriverState::Stopped
    );
    drop(client);
    drop(tcp);
    slave
        .start(DriverCtx { state: sim.state() })
        .expect("restart reopens the sockets");
    let mut tcp2 = TcpStream::connect(SocketAddr::from(([127, 0, 0, 1], tcp_port))).unwrap();
    tcp2.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    assert_eq!(tcp_read_dm(&mut tcp2, 100, 0x4A), 4660);

    slave.stop().expect("stop fins again");
    sim.stop();
    let _ = fs::remove_dir_all(dir);
}

/// T5.12: the same point table served with `word_order: high_low` must place
/// the high word at the lower address, and reassemble a client write under the
/// same rule. The main e2e pins the `low_high` wire order; until this case the
/// HighLow branch of the FINS image had no assertion anywhere.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fins_high_low_word_order_reverses_32bit_values() {
    let dir = temp_dir("high-low");
    let pick = || {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let udp = pick();
    let tcp_port = pick();
    let path = write_project(&dir, udp, tcp_port, "high_low");

    let model = Arc::new(Model::load(&path).expect("load"));
    let mut sim = SimulationHandle::new(model.clone()).expect("sim");
    let mut slave = FinsServer::bind(&model, "fins1").expect("bind fins");
    slave
        .start(DriverCtx { state: sim.state() })
        .expect("start fins");

    let client = Client::new(ClientConfig::new(Ipv4Addr::LOCALHOST, 1, 1).with_port(udp))
        .expect("fins udp client");

    // dev1.dm_u32 = 4_000_000_000 = 0xEE6B_2800 → high word first, the exact
    // inverse of the [0x2800, 0xEE6B] the low_high e2e asserts.
    assert_eq!(
        client.read(MemoryArea::DM, 120, 2).unwrap(),
        [0xEE6B, 0x2800],
        "high_low must emit the high word first"
    );
    // dev1.dm_i32 = -123_456 → 0xFFFE_1DC0.
    assert_eq!(
        client.read(MemoryArea::DM, 130, 2).unwrap(),
        [0xFFFE, 0x1DC0]
    );
    // dev1.dm_f32 = 1.5 → 0x3FC0_0000.
    assert_eq!(
        client.read(MemoryArea::DM, 110, 2).unwrap(),
        [0x3FC0, 0x0000]
    );
    // A single-word mapping is unaffected by the order.
    assert_eq!(client.read(MemoryArea::DM, 100, 1).unwrap(), [4660]);

    // Writes use the same rule: [0x4000, 0x0000] is 2.0f32 only when the first
    // word is the high one, so this proves the read and write sides agree.
    client
        .write(MemoryArea::DM, 210, &[0x4000, 0x0000])
        .expect("write DM210 raw words");
    wait_value(&sim.state(), "dm_fset", Value::Float(2.0)).await;

    slave.stop().expect("stop fins");
    sim.stop();
    let _ = fs::remove_dir_all(dir);
}

/// The bench project with one removable far DM mapping (`dm_far` at DM 300).
/// Ports are explicit rather than `:0` because FINS reports the *configured*
/// bind, and `rebuild` re-listens: reusing one port across the handover is the
/// address-reuse race already documented for the PMU face.
fn project_text(udp: u16, tcp: u16, with_far: bool) -> String {
    let far_variable = if with_far {
        "      - { id: dm_far, type: u16, kind: measurement, access: R, owner: source, default: 5150,\n\
         \x20         source: { constant: { value: 5150 } } }"
    } else {
        ""
    };
    let far_mapping = if with_far {
        "        - { point: dev1.dm_far, area: DM, address: 300, type: u16 }"
    } else {
        ""
    };
    format!(
        r#"
version: 1
plant: {{ id: fins-bench }}
simulation: {{ tick_ms: 20, clock: virtual, epoch_ms: 0 }}
rest: {{ enabled: false }}
device_types:
  bench:
    variables:
      - {{ id: dm_u16, type: u16, kind: measurement, access: R, owner: source, default: 4660,
          source: {{ constant: {{ value: 4660 }} }} }}
{far_variable}
      - {{ id: cio_cmd, type: bool, kind: control, access: RW, owner: client, default: false }}
devices:
  - {{ id: dev1, type: bench }}
drivers:
  fins1:
    protocol: fins
    bind: "127.0.0.1:{udp}"
    devices: [dev1]
    options:
      tcp_bind: "127.0.0.1:{tcp}"
      node: 1
      word_order: low_high
      mappings:
        - {{ point: dev1.dm_u16, area: DM, address: 100, type: u16 }}
{far_mapping}
        - {{ point: dev1.cio_cmd, area: CIO, address: 1, bit: 3, type: bool }}
"#
    )
}

/// T6.14: the FINS image is a projection too, so a rebuild must re-derive each
/// area extent from the new mapping table. Dropping DM 300 while DM stays
/// mapped is the case where a stale extent would leak: the address would answer
/// `[0]` instead of the standard 11:03 (first element outside the extent), and a
/// client could not tell "this node has no DM300" from "DM300 is genuinely zero".
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fins_rebuild_removes_points_and_shrinks_the_area_extent() {
    let dir = temp_dir("rebuild");

    let udp1 = udp_port();
    let tcp1 = tcp_port();
    let path = dir.join("rev1.yaml");
    fs::write(&path, project_text(udp1, tcp1, true)).unwrap();
    let model = Arc::new(Model::load(&path).expect("load rev 1"));
    let mut sim = SimulationHandle::new(model.clone()).expect("sim");
    let mut slave = FinsServer::bind(&model, "fins1").expect("bind fins");
    slave
        .start(DriverCtx { state: sim.state() })
        .expect("start fins");
    let before = slave.status().points;
    assert!(
        slave
            .status()
            .bind
            .as_deref()
            .is_some_and(|bind| bind.contains("tcp=")),
        "status must name both sockets: {:?}",
        slave.status().bind
    );

    let mut tcp = TcpStream::connect(SocketAddr::from(([127, 0, 0, 1], tcp1))).unwrap();
    tcp.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    assert_eq!(tcp_read_dm(&mut tcp, 100, 0x41), 4660);
    assert_eq!(tcp_read_dm(&mut tcp, 300, 0x42), 5150);
    drop(tcp);

    // Rev 2: DM 300 is gone; DM itself is still mapped.
    let udp2 = udp_port();
    let tcp2 = tcp_port();
    let candidate_path = dir.join("rev2.yaml");
    fs::write(&candidate_path, project_text(udp2, tcp2, false)).unwrap();
    let mut candidate = Model::load(&candidate_path).expect("load rev 2");
    candidate.model_version = 2;
    slave
        .rebuild(&candidate, sim.state())
        .expect("rebuild fins projection");

    assert_eq!(slave.status().model_version, 2);
    assert_eq!(
        slave.status().state,
        simulator::driver::DriverState::Running,
        "the rebuilt face must be serving"
    );
    assert!(
        slave.status().points < before,
        "the rebuilt table must map fewer points: {} -> {}",
        before,
        slave.status().points
    );

    let mut tcp = TcpStream::connect(SocketAddr::from(([127, 0, 0, 1], tcp2))).unwrap();
    tcp.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    // Outside the new extent: the standard address error, not a zero.
    assert_eq!(
        fins_error(
            &mut tcp,
            0x01,
            0x01,
            0x50,
            &[0x82, 0x01, 0x2C, 0x00, 0x00, 0x01]
        ),
        (0x11, 0x03),
        "DM300 must be refused once its mapping is gone"
    );
    // Inside it: the surviving DM word still projects the model.
    assert_eq!(tcp_read_dm(&mut tcp, 100, 0x51), 4660);

    // The UDP face follows the same table: a fresh client still reads DM100 and
    // the surviving CIO bit write still reaches the model.
    let client = Client::new(ClientConfig::new(Ipv4Addr::LOCALHOST, 1, 1).with_port(udp2))
        .expect("fins udp client");
    assert_eq!(
        client.read(MemoryArea::DM, 100, 1).unwrap(),
        [4660],
        "the UDP face must serve the surviving DM word"
    );
    client
        .write_bit(MemoryArea::CIO, 1, 3, true)
        .expect("CIO1 bit 3 write");
    wait_value(&sim.state(), "cio_cmd", Value::Bool(true)).await;
    // And DM300 is refused over UDP as well.
    assert!(
        client.read(MemoryArea::DM, 300, 1).is_err(),
        "the UDP face must refuse the removed address too"
    );

    slave.stop().expect("stop fins");
    sim.stop();
    let _ = fs::remove_dir_all(dir);
}
