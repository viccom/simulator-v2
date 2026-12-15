//! T6.12 (part 2): S7 connection lifecycle, concurrency and framing.
//!
//! `max_connections` and `idle_timeout_s` are parsed and threaded into the
//! vendored server (`s7/server.rs:29-30,86-87,116-117`) but nothing ever proved
//! they do anything. These cases also pin what a real PLC client does at the
//! framing layer: two requests in flight on one connection, a truncated TPKT,
//! and a garbage frame — each must disturb only its own connection.

use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use snap7_client::proto::s7::header::{Area, TransportSize};
use snap7_client::transport::TcpTransport;
use snap7_client::types::{ConnectParams, PlcStatus};
use snap7_client::S7Client;

use sim_core::model::Model;
use sim_core::value::Value;
use simulator::driver::{DriverCtx, ProtocolDriver};
use simulator::s7::S7Server;
use simulator::simulation::SimulationHandle;

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "simulator-v2-s7-life-{}-{name}",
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

fn write_project(dir: &Path, bind: &str, options: &str) -> PathBuf {
    let path = dir.join("plant.yaml");
    std::fs::write(
        &path,
        format!(
            r#"
version: 1
plant: {{ id: s7-lifecycle }}
simulation: {{ tick_ms: 20, clock: virtual, epoch_ms: 0 }}
rest: {{ enabled: false }}
device_types:
  bench:
    variables:
      - {{ id: temp, type: f32, kind: measurement, access: R, owner: source, default: 1.5,
          source: {{ constant: {{ value: 1.5 }} }} }}
      - {{ id: word, type: u16, kind: measurement, access: R, owner: source, default: 4660,
          source: {{ constant: {{ value: 4660 }} }} }}
      - {{ id: sp, type: f32, kind: control, access: RW, owner: client, default: 0 }}
devices:
  - {{ id: dev1, type: bench }}
drivers:
  s7_1:
    protocol: s7
    bind: "{bind}"
    devices: [dev1]
    options:
{options}
      mappings:
        - {{ point: dev1.temp, area: db, db: 1, byte: 0, type: f32 }}
        - {{ point: dev1.word, area: mk, byte: 10, type: u16 }}
        - {{ point: dev1.sp, area: db, db: 1, byte: 8, type: f32 }}
"#
        ),
    )
    .unwrap();
    path
}

struct Slave {
    dir: PathBuf,
    sim: SimulationHandle,
    server: S7Server,
    addr: SocketAddr,
}

impl Slave {
    async fn start(name: &str, options: &str) -> Self {
        let dir = temp_dir(name);
        let path = write_project(&dir, &format!("127.0.0.1:{}", free_port()), options);
        let model = Arc::new(Model::load(&path).expect("fixture must load"));
        let sim = SimulationHandle::new(model.clone()).expect("sim");
        let mut server = S7Server::bind(&model, "s7_1").expect("bind");
        server
            .start(DriverCtx { state: sim.state() })
            .expect("start s7");
        let addr = server.bind_addr().parse().expect("addr");
        tokio::time::sleep(Duration::from_millis(120)).await;
        Self {
            dir,
            sim,
            server,
            addr,
        }
    }

    async fn client(&self) -> S7Client<TcpTransport> {
        S7Client::connect(self.addr, ConnectParams::default())
            .await
            .expect("connect")
    }
}

impl Drop for Slave {
    fn drop(&mut self) {
        let _ = self.server.stop();
        self.sim.stop();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Bare TCP + COTP CR + S7 negotiate, without a client library. Used to prove
/// a connection was refused *after* accept (the excess-client path) and to feed
/// the server frames no library would produce.
struct Raw {
    stream: TcpStream,
    pdu_ref: u16,
}

impl Raw {
    /// Connect and complete the handshake. `None` means the server closed us
    /// before answering the CR — which is what it must do once its permit pool
    /// is exhausted.
    fn connect(addr: SocketAddr) -> Option<Self> {
        let stream = TcpStream::connect(addr).expect("tcp connect");
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut client = Self { stream, pdu_ref: 1 };
        // COTP CR: length indicator 0x11, param CR + dst-ref + src-ref + class.
        client.write_all(&[
            0x03, 0x00, 0x00, 0x16, 0x11, 0xE0, 0x00, 0x00, 0x00, 0x01, 0x00, 0xC0, 0x01, 0x09,
            0x00, 0xC1, 0x01, 0x00, 0xC2, 0x02, 0x40, 0x01,
        ]);
        client.read_tpkt()?;
        client.negotiate();
        Some(client)
    }

    fn write_all(&mut self, bytes: &[u8]) {
        self.stream.write_all(bytes).expect("raw write");
    }

    fn read_tpkt(&mut self) -> Option<Vec<u8>> {
        let mut head = [0u8; 4];
        match self.stream.read_exact(&mut head) {
            Ok(()) => {}
            Err(_) => return None,
        }
        let total = u16::from_be_bytes([head[2], head[3]]) as usize;
        let mut body = vec![0u8; total.saturating_sub(4)];
        if self.stream.read_exact(&mut body).is_err() {
            return None;
        }
        Some(body)
    }

    /// True only when the peer closed the connection (EOF), as opposed to the
    /// read simply timing out.
    fn is_closed(&mut self) -> bool {
        let mut byte = [0u8; 1];
        match self.stream.read(&mut byte) {
            Ok(0) => true,
            Ok(_) => false,
            Err(error)
                if error.kind() == ErrorKind::WouldBlock || error.kind() == ErrorKind::TimedOut =>
            {
                false
            }
            Err(_) => true, // ECONNRESET also means the peer is gone
        }
    }

    fn s7_job(&mut self, param: &[u8]) {
        self.pdu_ref = self.pdu_ref.wrapping_add(1);
        let pdu_ref = self.pdu_ref;
        // S7 header: magic, pdu_type, reserved(u16), pdu_ref(u16),
        // param_len(u16), data_len(u16) — all 16-bit fields big-endian.
        let mut payload: Vec<u8> = vec![0x32, 0x01];
        payload.extend_from_slice(&0u16.to_be_bytes()); // reserved
        payload.extend_from_slice(&pdu_ref.to_be_bytes());
        payload.extend_from_slice(&(param.len() as u16).to_be_bytes());
        payload.extend_from_slice(&0u16.to_be_bytes()); // data_len
        payload.extend_from_slice(param);
        let total = 4 + 3 + payload.len();
        let mut frame = vec![
            0x03,
            0x00,
            (total >> 8) as u8,
            total as u8,
            0x02,
            0xF0,
            0x80,
        ];
        frame.extend_from_slice(&payload);
        self.write_all(&frame);
    }

    /// One ReadVar item asking for `count` bytes of `area` at `start`
    /// (`db` is the block number; the S7 bit address is start * 8).
    fn read_item(&mut self, area: u8, db: u16, start: u32, count: u16) {
        // S7 carries the byte offset as a 24-bit *bit* address: the low three
        // big-endian bytes of start * 8, not the top three.
        let bit_address: [u8; 3] = (start * 8).to_be_bytes()[1..4]
            .try_into()
            .expect("24-bit address");
        self.s7_job(&[
            0x04,
            0x01,
            0x12,
            0x0A,
            0x10,
            0x02,
            (count >> 8) as u8,
            count as u8,
            (db >> 8) as u8,
            db as u8,
            area,
            bit_address[0],
            bit_address[1],
            bit_address[2],
        ]);
    }

    fn negotiate(&mut self) {
        self.s7_job(&[0xF0, 0x00, 0x00, 0x01, 0x00, 0x01, 0x01, 0xE0]);
        let _ = self.read_tpkt();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_cpu_state_option_reaches_the_plc_status() {
    // The option is parsed at bind time; before T6.12 the parsed value was
    // dropped (`let _ = cpu_state;`), so a `cpu_state: stop` server still
    // advertised RUN. Both arms are asserted so the test cannot pass by
    // hard-coding either state.
    let run = Slave::start("cpu-run", "      cpu_state: run").await;
    let client = run.client().await;
    assert_eq!(
        client.get_plc_status().await.expect("plc status (run)"),
        PlcStatus::Run
    );
    drop(client);
    drop(run);

    let stop = Slave::start("cpu-stop", "      cpu_state: stop").await;
    let client = stop.client().await;
    assert_eq!(
        client.get_plc_status().await.expect("plc status (stop)"),
        PlcStatus::Stop,
        "`cpu_state: stop` must be visible to the client"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_excess_client_is_closed_and_the_slot_frees_up() {
    let slave = Slave::start("conn-limit", "      max_connections: 1").await;

    let first = slave.client().await;
    assert_eq!(
        first
            .read_area(Area::DataBlock, 1, 0, 1, TransportSize::Real)
            .await
            .expect("first client is served")
            .as_ref(),
        1.5f32.to_be_bytes()
    );

    // The server accepts then closes the excess connection (it drains the
    // backlog rather than leaving a client hanging), so the handshake CR gets
    // no reply.
    let rejected_addr = slave.addr;
    let rejected = tokio::task::spawn_blocking(move || Raw::connect(rejected_addr))
        .await
        .expect("spawn");
    assert!(
        rejected.is_none(),
        "a second client was admitted despite max_connections = 1"
    );

    // Releasing the first permit must make the server usable again.
    drop(first);
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let addr = slave.addr;
        let admitted = tokio::task::spawn_blocking(move || Raw::connect(addr))
            .await
            .expect("spawn");
        if admitted.is_some() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the slot never freed up after the first client disconnected"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_silent_connection_is_closed_on_the_idle_timeout() {
    let slave = Slave::start("idle", "      idle_timeout_s: 1").await;
    let mut idle = tokio::task::spawn_blocking(move || {
        let mut raw = Raw::connect(slave.addr).expect("handshake");
        // Handshake done, then nothing: the dispatch loop must drop us.
        raw.read_item(0x84, 1, 0, 4);
        raw.read_tpkt().expect("first answer");
        raw
    })
    .await
    .expect("spawn");

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if idle.is_closed() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "a connection idle past idle_timeout_s was never closed"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    // The server is not wedged: a fresh client still gets the model.
    let fresh = slave.client().await;
    assert_eq!(
        fresh
            .read_area(Area::DataBlock, 1, 0, 1, TransportSize::Real)
            .await
            .expect("read after idle close")
            .as_ref(),
        1.5f32.to_be_bytes()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_clients_read_the_same_truth_at_once() {
    let slave = Slave::start("concurrent", "      max_connections: 4").await;
    let a = slave.client().await;
    let b = slave.client().await;

    let (ra, rb) = tokio::join!(
        a.read_area(Area::Marker, 0, 10, 1, TransportSize::Word),
        b.read_area(Area::Marker, 0, 10, 1, TransportSize::Word)
    );
    assert_eq!(ra.expect("client A read").as_ref(), [0x12, 0x34]);
    assert_eq!(rb.expect("client B read").as_ref(), [0x12, 0x34]);

    // A write by one client is visible to the other, and to the model.
    a.write_area(
        Area::DataBlock,
        1,
        8,
        TransportSize::Real,
        &12.25f32.to_be_bytes(),
    )
    .await
    .expect("A writes");
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        if slave
            .sim
            .state()
            .value("dev1", "sp")
            .is_some_and(|v| v.value == Value::Float(12.25))
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the write from client A never reached the model"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        b.read_area(Area::DataBlock, 1, 8, 1, TransportSize::Real)
            .await
            .expect("B reads after A wrote")
            .as_ref(),
        12.25f32.to_be_bytes()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pipelined_requests_are_answered_in_order() {
    // Two *different* requests go out before any answer is read, so the server
    // must pair each response with its own request: right PDU reference, right
    // payload. Two identical reads could not prove that.
    let slave = Slave::start("pipeline", "      max_connections: 4").await;
    let addr = slave.addr;
    let (first, second) = tokio::task::spawn_blocking(move || {
        let mut raw = Raw::connect(addr).expect("handshake");
        raw.read_item(0x84, 1, 0, 4); // DB1.DBD0 -> f32 1.5
        raw.read_item(0x83, 0, 10, 2); // MW10     -> 0x1234
        (
            raw.read_tpkt().expect("first answer"),
            raw.read_tpkt().expect("second answer"),
        )
    })
    .await
    .expect("spawn");

    // AckData layout after the 3-byte COTP header: 0x32, pdu_type, reserved(2),
    // pdu_ref(2), param_len(2), data_len(2), error_class, error_code.
    let refs: Vec<u16> = [&first, &second]
        .iter()
        .map(|answer| {
            let payload = &answer[3..];
            assert_eq!(payload[0], 0x32, "answer is not an S7 header");
            assert_eq!(payload[1], 0x03, "answer is not AckData (0x03)");
            assert_eq!(
                payload[10..12],
                [0x00, 0x00],
                "answer carries an error class/code: {payload:?}"
            );
            u16::from_be_bytes([payload[4], payload[5]])
        })
        .collect();
    // negotiate consumed reference 2, so the two reads are 3 and 4 and must
    // come back in the order they were asked.
    assert_eq!(
        refs,
        vec![3, 4],
        "responses are not paired with their requests"
    );
    assert!(
        first.windows(4).any(|w| w == 1.5f32.to_be_bytes()),
        "the first answer does not carry DB1.DBD0 = 1.5: {first:?}"
    );
    assert!(
        second.windows(2).any(|w| w == [0x12, 0x34]),
        "the second answer does not carry MW10 = 0x1234: {second:?}"
    );
    assert!(
        !second.windows(4).any(|w| w == 1.5f32.to_be_bytes()),
        "the two answers were swapped or duplicated: {second:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn malformed_frames_are_refused_without_harming_the_neighbour() {
    let slave = Slave::start("malformed", "      max_connections: 4").await;
    let healthy = slave.client().await;

    // (a) a TPKT header announcing more bytes than ever arrive: the server
    // cannot frame it, so it must give up on *that* connection only.
    let addr_a = slave.addr;
    let truncated_died = tokio::task::spawn_blocking(move || {
        let mut raw = Raw::connect(addr_a).expect("handshake A");
        raw.write_all(&[0x03, 0x00, 0x00, 0xFF, 0x02, 0xF0, 0x80, 0x32, 0x01]);
        raw.read_tpkt().is_none() || raw.is_closed()
    })
    .await
    .expect("spawn A");
    assert!(truncated_died, "the server answered a truncated TPKT");

    // (b) a well-framed request whose S7 payload does not start with 0x32: the
    // server refuses it in place with an S7 error and keeps the session, so a
    // client that sends one bad frame is not silently disconnected.
    let addr_b = slave.addr;
    let refused = tokio::task::spawn_blocking(move || {
        let mut raw = Raw::connect(addr_b).expect("handshake B");
        let payload: Vec<u8> = vec![0x11, 0x70, 0x00, 0x00, 0x00, 0x00];
        let total = 4 + 3 + payload.len();
        let mut frame = vec![
            0x03,
            0x00,
            (total >> 8) as u8,
            total as u8,
            0x02,
            0xF0,
            0x80,
        ];
        frame.extend_from_slice(&payload);
        raw.write_all(&frame);
        let answer = raw.read_tpkt().expect("error answer");
        let body = &answer[3..];
        let refused = body[10] == 0x81 && body[11] == 0x04;
        // ... and the same connection still serves a valid request afterwards.
        raw.read_item(0x84, 1, 0, 4);
        let recovered = raw
            .read_tpkt()
            .is_some_and(|a| a.windows(4).any(|w| w == 1.5f32.to_be_bytes()));
        (refused, recovered)
    })
    .await
    .expect("spawn B");
    assert!(refused.0, "a non-S7 frame was not refused with 0x81/0x04");
    assert!(
        refused.1,
        "the offending connection was not usable after its refusal"
    );

    // Neither experiment may disturb the established client or the listener.
    let still = healthy
        .read_area(Area::DataBlock, 1, 0, 1, TransportSize::Real)
        .await
        .expect("the established client must survive malformed traffic");
    assert_eq!(still.as_ref(), 1.5f32.to_be_bytes());
    let fresh = slave.client().await;
    assert_eq!(
        fresh
            .read_area(Area::Marker, 0, 10, 1, TransportSize::Word)
            .await
            .expect("new client after malformed frames")
            .as_ref(),
        [0x12, 0x34]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn plc_control_commands_move_the_reported_cpu_state() {
    // Function 0x29 (stop) and 0x28 (hot start) must change what every client
    // sees through SZL 0x0424 — that is how an HMI notices the simulated CPU
    // was stopped, and it is the same store the config option feeds.
    let slave = Slave::start("control", "      cpu_state: run").await;
    let client = slave.client().await;
    assert_eq!(
        client.get_plc_status().await.expect("initial"),
        PlcStatus::Run
    );

    client.plc_stop().await.expect("plc_stop (0x29)");
    assert_eq!(
        client.get_plc_status().await.expect("after stop"),
        PlcStatus::Stop,
        "0x29 must move the CPU to STOP"
    );

    // A second connection sees it too: the state lives in the shared store,
    // not in the session that issued the command.
    let other = slave.client().await;
    assert_eq!(
        other.get_plc_status().await.expect("other client"),
        PlcStatus::Stop,
        "the stop must be visible to clients that did not ask for it"
    );

    // The raw SZL payload carries the same status byte at offset 11.
    let szl = other
        .read_szl(0x0424, 0x0000)
        .await
        .expect("read SZL 0x0424");
    assert!(!szl.data.is_empty(), "SZL 0x0424 must return a block");

    client.plc_hot_start().await.expect("plc_hot_start (0x28)");
    assert_eq!(
        other.get_plc_status().await.expect("after start"),
        PlcStatus::Run,
        "0x28 must bring the CPU back to RUN"
    );
}
