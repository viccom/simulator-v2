//! IEC 60870-5-101 unbalanced-slave e2e over a `socat` pty pair (T5.1).
//!
//! The simulator owns one end as an FT1.2 slave; the test speaks FT1.2 directly
//! on the other end with plain `std::fs::File` I/O, so every frame below is a
//! pinned byte vector computed against the FT1.2 checksum rule (mod-256 sum),
//! not through the repo's own encoder. An unbalanced master drives the dialogue:
//! reset → poll → command, and the slave never transmits unprompted.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use sim_core::model::Model;
use sim_core::value::Value;
use simulator::driver::{DriverCtx, ProtocolDriver};
use simulator::iec101::ft12;
use simulator::iec101::Iec101Server;
use simulator::iec104::asdu as asdu104;
use simulator::simulation::SimulationHandle;

const DEADLINE: Duration = Duration::from_secs(5);

fn temp_dir(name: &str) -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("simulator-v2-iec101-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// One device with a writable bool, a writable setpoint and a read-only
/// measurement. The CA is left at the default 1 and the IOAs are explicit, so
/// the master can address each point without any allocation knowledge.
fn write_project(dir: &Path) -> PathBuf {
    let path = dir.join("plant.yaml");
    fs::write(
        &path,
        r#"
version: 1
plant: { id: iec101-bench }
simulation: { tick_ms: 20, clock: virtual, epoch_ms: 0 }
rest: { enabled: false }
device_types:
  bench:
    variables:
      - { id: sw, type: bool, kind: control, access: RW, owner: client, default: false,
          bindings: { iec101: { ioa: 10, access: read_write } } }
      - { id: sp, type: f32, kind: control, access: RW, owner: client, default: 0,
          bindings: { iec101: { ioa: 20, access: read_write } } }
      - { id: mon, type: f32, kind: measurement, access: R, owner: source, default: 3.5,
          source: { constant: { value: 3.5 } }, bindings: { iec101: { ioa: 30 } } }
devices:
  - { id: dev1, type: bench }
drivers:
  iec101_1:
    protocol: iec101
    bind: "PLACEHOLDER"
    devices: [dev1]
    options: { baud: 9600, parity: even, link_addr: 1 }
"#,
    )
    .unwrap();
    path
}

/// Owned pty pair. Reaping happens on drop so a failing assertion cannot leak
/// socat.
struct PtyPair {
    child: Child,
    slave: PathBuf,
    master: PathBuf,
}

impl Drop for PtyPair {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn spawn_pty_pair(dir: &Path) -> PtyPair {
    let slave = dir.join("pty-slave");
    let master = dir.join("pty-master");
    let mut child = Command::new("socat")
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
    while Instant::now() < deadline {
        if slave.exists() && master.exists() {
            return PtyPair {
                child,
                slave,
                master,
            };
        }
        thread::sleep(Duration::from_millis(50));
    }
    let _ = child.kill();
    let _ = child.wait();
    panic!("socat never created the pty links");
}

/// FT1.2 checksum: the mod-256 arithmetic sum (not XOR).
fn checksum(bytes: &[u8]) -> u8 {
    bytes.iter().copied().fold(0u8, u8::wrapping_add)
}

/// Fixed frame `10 C A CS 16`.
fn fixed(c: u8, addr: u8) -> Vec<u8> {
    let mut f = vec![0x10, c, addr];
    f.push(checksum(&f[1..]));
    f.push(0x16);
    f
}

/// Variable frame `68 L L 68 C A ASDU CKS 16`.
fn variable(c: u8, addr: u8, asdu: &[u8]) -> Vec<u8> {
    let mut f = vec![
        0x68,
        (2 + asdu.len()) as u8,
        (2 + asdu.len()) as u8,
        0x68,
        c,
        addr,
    ];
    f.extend_from_slice(asdu);
    f.push(checksum(&f[4..f.len()]));
    f.push(0x16);
    f
}

/// Master-side handle: a helper thread turns the pty into a channel so a missing
/// reply fails on the deadline instead of blocking forever.
struct Master {
    writer: File,
    rx: Receiver<Vec<u8>>,
    fcb: bool,
}

impl Master {
    fn open(path: &Path) -> Self {
        let writer = OpenOptions::new()
            .write(true)
            .open(path)
            .expect("open the master side for writing");
        let reader = OpenOptions::new()
            .read(true)
            .open(path)
            .expect("open the master side for reading");
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let mut reader = reader;
            let mut chunk = [0u8; 512];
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
        Self {
            writer,
            rx,
            fcb: true,
        }
    }

    fn drain(&self) {
        while self.rx.recv_timeout(Duration::from_millis(20)).is_ok() {}
    }

    /// Send one primary FCV=1 request; the FCB alternates like a real master.
    fn send(&mut self, c: u8, asdu: Option<&[u8]>) {
        self.drain();
        let fcb_bit = u8::from(self.fcb) * 0x20;
        self.fcb = !self.fcb;
        let c = c & 0x0F;
        let frame = match asdu {
            Some(asdu) => variable(0x40 | 0x10 | fcb_bit | c, 1, asdu),
            None => fixed(0x40 | 0x10 | fcb_bit | c, 1),
        };
        self.writer.write_all(&frame).expect("write FT1.2 frame");
        self.writer.flush().expect("flush FT1.2 frame");
    }

    /// Send a primary FCV=0 request (RESET / link status).
    fn send_fcv0(&mut self, c: u8) {
        self.drain();
        self.writer
            .write_all(&fixed(0x40 | (c & 0x0F), 1))
            .expect("write FT1.2 fixed frame");
        self.writer.flush().expect("flush FT1.2 fixed frame");
    }

    /// Collect exactly one reply frame, whatever length it has.
    fn receive(&mut self) -> ft12::Frame {
        self.receive_named("unlabeled")
    }

    fn receive_named(&mut self, label: &str) -> ft12::Frame {
        let mut buffer: Vec<u8> = Vec::new();
        let deadline = Instant::now() + DEADLINE;
        loop {
            let budget = deadline.saturating_duration_since(Instant::now());
            assert!(
                !budget.is_zero(),
                "timed out waiting for an FT1.2 reply, have {buffer:02X?}"
            );
            match self.rx.recv_timeout(budget) {
                Ok(chunk) => buffer.extend_from_slice(&chunk),
                Err(error) => {
                    panic!("no FT1.2 reply ({label}), have {buffer:02X?}: {error}")
                }
            }
            match ft12::take_next_frame(&mut buffer) {
                Some(frame) => return frame,
                None => continue,
            }
        }
    }

    /// One full exchange: send, then expect exactly one reply.
    fn exchange(&mut self, c: u8, asdu: Option<&[u8]>) -> ft12::Frame {
        self.send(c, asdu);
        self.receive_named(&format!("exchange fc={c}"))
    }

    /// Drain the whole class-1 queue with FC=10 polls, returning the ASDU bodies.
    fn drain_queue(&mut self) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        loop {
            let frame = self.exchange(10, None);
            match frame {
                ft12::Frame::Variable { asdu, .. } => out.push(asdu),
                ft12::Frame::Fixed { c, .. } => {
                    assert_eq!(c & 0x0F, 0x09, "an empty queue answers no-data");
                    return out;
                }
                ft12::Frame::SingleChar => panic!("no single character is ever sent"),
            }
        }
    }

    /// Nothing may come back.
    fn expect_silence(&mut self) {
        match self.rx.recv_timeout(Duration::from_millis(400)) {
            Ok(bytes) => panic!("expected silence, got {bytes:02X?}"),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => panic!("reader died"),
        }
    }
}

/// Build a 101 command/monitor ASDU: `[TI, VSQ=1, COT, OA=0, CA]` + IOA + elem.
fn asdu(ti: u8, cot: u8, ca: u8, ioa: u32, element: &[u8]) -> Vec<u8> {
    let mut a = vec![ti, 0x01, cot, 0x00, ca];
    a.extend_from_slice(&ioa.to_le_bytes()[..3]);
    a.extend_from_slice(element);
    a
}

fn setpoint_asdu(ioa: u32, value: f32, select: bool) -> Vec<u8> {
    let mut element = value.to_le_bytes().to_vec();
    element.push(u8::from(select) * 0x80);
    asdu(50, asdu104::COT_ACTIVATION, 1, ioa, &element)
}

fn interrogate(qoi: u8) -> Vec<u8> {
    asdu(asdu104::TI_C_IC, asdu104::COT_ACTIVATION, 1, 0, &[qoi])
}

fn fixed_fc(frame: &ft12::Frame) -> u8 {
    match frame {
        ft12::Frame::Fixed { c, .. } => c & 0x0F,
        other => panic!("expected a fixed frame, got {other:?}"),
    }
}

#[test]
fn iec101_unbalanced_slave_serves_the_model_over_pty() {
    let dir = temp_dir("e2e");
    let pty = spawn_pty_pair(&dir);
    let path = write_project(&dir);
    let text = fs::read_to_string(&path)
        .unwrap()
        .replace("PLACEHOLDER", &pty.slave.to_string_lossy());
    fs::write(&path, &text).unwrap();

    let model = Arc::new(Model::load(&path).expect("load"));
    assert_eq!(
        model.iec101_points(),
        3,
        "the 101 projection maps exactly the iec101-bound points"
    );
    let mut sim = SimulationHandle::new(model.clone()).expect("simulation");
    let state = sim.state();

    let mut slave = Iec101Server::bind(&model, "iec101_1").expect("bind iec101");
    assert_eq!(slave.protocol(), "iec101");
    slave
        .start(DriverCtx {
            state: state.clone(),
        })
        .expect("open the pty as an FT1.2 slave");
    let mut master = Master::open(&pty.master);
    thread::sleep(Duration::from_millis(150));

    // L1: link status without a reset first — the session answers regardless.
    let reply = {
        master.send_fcv0(0x09);
        master.receive()
    };
    assert_eq!(fixed_fc(&reply), 0x0B, "link status answers FC=11");

    // L2: RESET (FC=0) primes the FCB expectation and answers ACK (FC=0).
    master.send_fcv0(0x00);
    let reply = master.receive();
    assert_eq!(fixed_fc(&reply), 0x00, "reset answers ACK, got {reply:?}");

    // The worker's first change scan queues the declared defaults; drain that
    // initial burst so the later assertions start from a known queue state.
    let initial = master.drain_queue();
    assert!(
        initial
            .iter()
            .all(|asdu| asdu[2] & 0x3F == asdu104::COT_SPONTANEOUS),
        "the initial scan announces defaults as COT=3: {initial:02X?}"
    );

    // A1: FC=10 on the empty queue answers no-data (FC=9), not E5.
    let reply = master.exchange(10, None);
    assert_eq!(fixed_fc(&reply), 0x09, "an empty queue answers no-data");

    // A2: GI streams ActCon + 3 points + ActTerm, in (CA, TI, IOA) order.
    let gi = master.exchange(3, Some(&interrogate(20)));
    assert_eq!(fixed_fc(&gi), 0x00, "FC=3 is acknowledged immediately");
    let stream = master.drain_queue();
    assert_eq!(stream.len(), 5, "ActCon + 3 points + ActTerm");
    assert_eq!(stream[0][2] & 0x3F, asdu104::COT_ACTCON);
    assert_eq!(stream[4][2] & 0x3F, asdu104::COT_ACTTERM);
    let bodies = &stream[1..4];
    assert_eq!(
        bodies.iter().map(|a| (a[0], a[5])).collect::<Vec<_>>(),
        vec![(1, 10), (13, 20), (13, 30)],
        "ordered by (TI, IOA) under CA 1"
    );
    for body in bodies {
        assert_eq!(body[2] & 0x3F, asdu104::COT_INTERROGATED);
    }
    assert_eq!(
        f32::from_le_bytes(bodies[2][8..12].try_into().unwrap()),
        3.5,
        "the GI carries the current snapshot value"
    );

    // A3: C_SC execute writes the model through the unified path.
    let exec = asdu(45, asdu104::COT_ACTIVATION, 1, 10, &[0x01]);
    let ack = master.exchange(3, Some(&exec));
    assert_eq!(fixed_fc(&ack), 0x00);
    let echoes = master.drain_queue();
    assert_eq!(
        echoes.iter().map(|a| a[2] & 0x3F).collect::<Vec<_>>(),
        vec![asdu104::COT_ACTCON, asdu104::COT_SPONTANEOUS],
        "execute confirms, then the change scan announces the new state"
    );
    assert_eq!(
        state.value("dev1", "sw").map(|v| v.value),
        Some(Value::Bool(true)),
        "the control write must reach the model"
    );
    // Drain the change event A3's write produced before A4 starts its dialogue.
    master.drain_queue();

    // A4: select-then-execute brackets the dialogue with ActTerm. The command
    // toggles the point (A3 left it true), so the value really moves and the
    // change scan announces it after the dialogue closes.
    let select = asdu(45, asdu104::COT_ACTIVATION, 1, 10, &[0x81]);
    master.exchange(3, Some(&select));
    assert_eq!(master.drain_queue().len(), 1, "select only confirms");
    let execute = asdu(45, asdu104::COT_ACTIVATION, 1, 10, &[0x00]);
    master.exchange(3, Some(&execute));
    let echoes = master.drain_queue();
    assert_eq!(
        echoes.iter().map(|a| a[2] & 0x3F).collect::<Vec<_>>(),
        vec![
            asdu104::COT_ACTCON,
            asdu104::COT_ACTTERM,
            asdu104::COT_SPONTANEOUS
        ],
        "a completed selection closes with ActTerm, then the scan announces the value"
    );

    // A5: C_SE_NC setpoint lands in the model, and the change scan announces it
    // with COT=3 (the master sees its own write come back as an event too).
    let set = setpoint_asdu(20, 33.5, false);
    master.exchange(3, Some(&set));
    let echoes = master.drain_queue();
    assert_eq!(
        echoes[0][2] & 0x3F,
        asdu104::COT_ACTCON,
        "setpoint confirms"
    );
    // sw's event from A4's toggle may still be queued here; sp's own event
    // follows on the next scan, which the poll loop below asserts.
    assert_eq!(
        state.value("dev1", "sp").map(|v| v.value),
        Some(Value::Float(33.5))
    );
    // The scan runs on the worker thread; poll the queue for a while. Each FC=10
    // is a full FCV=1 exchange, so a missing event simply answers no-data.
    // Sanity first: the worker must still answer a stateless link-status poll.
    master.send_fcv0(9);
    assert_eq!(
        fixed_fc(&master.receive()),
        0x0B,
        "worker alive before polling"
    );
    let mut saw_event = false;
    for _ in 0..40 {
        thread::sleep(Duration::from_millis(40));
        match master.exchange(10, None) {
            ft12::Frame::Variable { asdu, .. } => {
                assert_eq!(asdu[0], 13, "M_ME_NC_1");
                assert_eq!(asdu[2] & 0x3F, asdu104::COT_SPONTANEOUS);
                assert_eq!(asdu[5], 20, "IOA of the written point");
                saw_event = true;
                break;
            }
            other => {
                assert_eq!(fixed_fc(&other), 0x09, "no-data until the write is scanned");
            }
        }
    }
    assert!(saw_event, "the COT=3 event must surface after the write");

    // A6: a command for a foreign CA is refused with the 46|NEG pseudo cause.
    let foreign = interrogate(20);
    let _ = foreign; // the refusal case uses a command-shaped ASDU below
    let foreign_set = asdu(50, asdu104::COT_ACTIVATION, 6, 20, &[0, 0, 0, 0, 0]);
    let ack = master.exchange(3, Some(&foreign_set));
    assert_eq!(fixed_fc(&ack), 0x00);
    let echoes = master.drain_queue();
    assert_eq!(echoes[0][2], 46 | asdu104::pn::NEG, "unknown CA refuses");

    // A7: a read-only point refuses a control attempt.
    let ro = setpoint_asdu(30, 1.0, false);
    master.exchange(3, Some(&ro));
    let echoes = master.drain_queue();
    assert_eq!(echoes[0][2], asdu104::COT_ACTCON | asdu104::pn::NEG);

    // A8: a frame for another link address is ignored in silence.
    let foreign_addr = fixed(0x40 | 0x10 | 0x20 | 0x09, 7);
    master.drain();
    master.writer.write_all(&foreign_addr).expect("write");
    master.writer.flush().expect("flush");
    master.expect_silence();

    // A9: a corrupted checksum is dropped silently and the next frame works.
    // Build a real FC=10 request, then flip its checksum byte so the frame is
    // genuinely invalid — the slave must discard it without answering, and the
    // FCB expectation must not move.
    let mut corrupt = fixed(0x40 | 0x10 | 0x20 | 0x0A, 1);
    let cs_index = corrupt.len() - 2;
    corrupt[cs_index] ^= 0xFF;
    master.drain();
    master
        .writer
        .write_all(&corrupt)
        .expect("write corrupt frame");
    master.writer.flush().expect("flush");
    master.expect_silence();
    // The next FCV=1 frame carries the FCB the slave still expects.
    master.fcb = !master.fcb;
    // The corrupt frame consumed no state, so the retransmitted FC=10 request
    // (same FCB as the discarded one) is accepted fresh and drains the queue.
    let reply = master.exchange(10, None);
    match &reply {
        ft12::Frame::Fixed { c, .. } => {
            assert_eq!(
                c & 0x0F,
                0x09,
                "an empty queue answers no-data after a bad frame"
            );
        }
        ft12::Frame::Variable { .. } => {
            // A change event was queued meanwhile; drain the rest and confirm
            // the link is healthy, which is the point of this case.
            master.drain_queue();
        }
        ft12::Frame::SingleChar => panic!("no single character is ever sent"),
    }

    // L3: status reports the serial path + link + link address.
    let status = slave.status();
    assert_eq!(status.state, simulator::driver::DriverState::Running);
    assert_eq!(status.protocol, "iec101");
    assert_eq!(status.devices, 1);
    assert_eq!(status.points, 3);
    let bind = status.bind.expect("serial bind reported");
    assert!(
        bind.contains(&pty.slave.to_string_lossy().to_string())
            && bind.contains("9600 8E1")
            && bind.contains("link_addr=1"),
        "bind must name the device, frame and link address: {bind}"
    );

    // L4: stop releases the pty and a restart can open it again.
    slave.stop().expect("stop iec101");
    assert_eq!(
        slave.status().state,
        simulator::driver::DriverState::Stopped
    );
    slave
        .start(DriverCtx {
            state: state.clone(),
        })
        .expect("restart must re-open the freed serial device");
    let reply = master.exchange(9, None);
    assert_eq!(
        fixed_fc(&reply),
        0x0B,
        "the slave answers again after restart"
    );
    slave.stop().expect("stop iec101 again");
    sim.stop();
    let _ = fs::remove_dir_all(dir);
}
