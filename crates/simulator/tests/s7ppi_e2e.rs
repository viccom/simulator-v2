//! S7-200 PPI slave e2e over a `socat` pty pair (T3.1c, step 1 of the rs-iot
//! PPI verification plan).
//!
//! The simulator owns one end as the PPI slave; this file drives the other end as
//! a PPI master with **hand-rolled frames** — every byte below is computed
//! against the SD1/SD2/SC layout and the mod-256 arithmetic-sum rule, not through
//! the repo's own encoder. A codec that only ever talks to itself proves nothing;
//! this proves the slave answers a master that was written against the protocol
//! description independently. `tests/s7ppi_interop.rs` then repeats the same
//! dialogue against two real third-party clients.
//!
//! The pty carries raw bytes, so the 8E1 framing PPI specifies on real hardware
//! is not exercised here — only frame content and the E5/poll cadence are. That
//! is the same limitation the 101 face accepts, and it is why a real RS-485
//! adapter remains an open verification item (rs-iot TODO T3.1c).

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use sim_core::model::Model;
use simulator::driver::{DriverCtx, ProtocolDriver};
use simulator::s7ppi::S7PpiServer;
use simulator::simulation::SimulationHandle;

const DEADLINE: Duration = Duration::from_secs(5);
/// Silence window: long enough that the slave's 20 ms scan would have produced
/// anything it intended to, short enough not to slow the suite.
const SILENCE: Duration = Duration::from_millis(400);

const SD1: u8 = 0x10;
const SD2: u8 = 0x68;
const SC: u8 = 0xE5;
const END: u8 = 0x16;
const CTL_REQUEST: u8 = 0x6C;
const CTL_POLL: u8 = 0x5C;
const CTL_POLL_ALT: u8 = 0x7C;

const SLAVE: u8 = 2;
const MASTER: u8 = 0;

fn temp_dir(name: &str) -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("simulator-v2-s7ppi-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// One S7-200 with analog inputs, a V-memory word, a marker bit and an
/// out-of-window mapping target the master can probe for the item error path.
fn write_project(dir: &Path) -> PathBuf {
    let path = dir.join("plant.yaml");
    fs::write(
        &path,
        r#"
version: 1
plant: { id: s7ppi-bench }
simulation: { tick_ms: 20, clock: virtual, epoch_ms: 0 }
rest: { enabled: false }
device_types:
  bench:
    variables:
      - { id: ai0, type: i16, kind: measurement, access: R, owner: source, default: 1000,
          source: { constant: { value: 1000 } } }
      - { id: ai1, type: i16, kind: measurement, access: R, owner: source, default: 2000,
          source: { constant: { value: 2000 } } }
      - { id: word, type: u16, kind: control, access: RW, owner: client, default: 7 }
      - { id: real, type: f32, kind: measurement, access: R, owner: source, default: 2.5,
          source: { constant: { value: 2.5 } } }
      - { id: count, type: u16, kind: control, access: RW, owner: client, default: 77 }
      - { id: flag, type: bool, kind: control, access: RW, owner: client, default: false }
devices:
  - { id: dev1, type: bench }
drivers:
  ppi_1:
    protocol: s7ppi
    bind: "PLACEHOLDER"
    devices: [dev1]
    options:
      station: 2
      baud: 9600
      parity: even
      mappings:
        - { point: dev1.ai0, area: ai, byte: 0, type: i16 }
        - { point: dev1.ai1, area: ai, byte: 2, type: i16 }
        - { point: dev1.word, area: v, byte: 0, type: u16 }
        - { point: dev1.real, area: v, byte: 4, type: f32 }
        - { point: dev1.count, area: c, byte: 3, type: u16 }
        - { point: dev1.flag, area: sm, byte: 0, bit: 0, type: bool }
"#,
    )
    .unwrap();
    path
}

/// Owned pty pair; reaped on drop so a failing assertion cannot leak socat.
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

/// mod-256 arithmetic sum, computed here rather than borrowed from the driver.
fn cs(bytes: &[u8]) -> u8 {
    bytes.iter().copied().fold(0u8, u8::wrapping_add)
}

fn sd2(payload: &[u8], destination: u8, control: u8) -> Vec<u8> {
    let mut addressed = vec![destination, MASTER, control];
    addressed.extend_from_slice(payload);
    let len = addressed.len() as u8;
    let mut out = vec![SD2, len, len, SD2];
    out.extend_from_slice(&addressed);
    out.push(cs(&addressed));
    out.push(END);
    out
}

fn sd1(destination: u8, control: u8) -> Vec<u8> {
    let addressed = [destination, MASTER, control];
    vec![
        SD1,
        addressed[0],
        addressed[1],
        addressed[2],
        cs(&addressed),
        END,
    ]
}

/// Master-side handle: a helper thread turns the pty into a channel so a missing
/// reply fails on the deadline instead of blocking forever.
struct Master {
    writer: File,
    rx: Receiver<Vec<u8>>,
    buffer: Vec<u8>,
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
            buffer: Vec::new(),
        }
    }

    fn drain(&mut self) {
        while let Ok(chunk) = self.rx.recv_timeout(Duration::from_millis(20)) {
            self.buffer.extend_from_slice(&chunk);
        }
    }

    fn send(&mut self, frame: &[u8]) {
        self.writer.write_all(frame).expect("write PPI frame");
        self.writer.flush().expect("flush PPI frame");
    }

    /// Wait for at least `n` bytes on the line.
    fn wait_bytes(&mut self, n: usize, label: &str) {
        let deadline = Instant::now() + DEADLINE;
        while self.buffer.len() < n {
            let budget = deadline.saturating_duration_since(Instant::now());
            assert!(!budget.is_zero(), "timed out waiting for {label}");
            match self.rx.recv_timeout(budget) {
                Ok(chunk) => self.buffer.extend_from_slice(&chunk),
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    panic!("timed out waiting for {label}, have {:02X?}", self.buffer)
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => panic!("reader died"),
            }
        }
    }

    /// Consume the next complete frame, decoding it independently of the driver.
    fn next_frame(&mut self) -> Frame {
        loop {
            if let Some(frame) = self.try_take() {
                return frame;
            }
            let needed = match self.buffer.first().copied() {
                // An E5 is a whole frame on its own; asking for more here would
                // hold back the acknowledge until the deadline.
                None | Some(SC) => 1,
                Some(SD1) => 6,
                Some(SD2) => {
                    if self.buffer.len() >= 4 {
                        usize::from(self.buffer[1]) + 6
                    } else {
                        4
                    }
                }
                Some(_) => 1,
            };
            self.wait_bytes(needed, "a complete PPI frame");
        }
    }

    fn try_take(&mut self) -> Option<Frame> {
        let start = *self.buffer.first()?;
        if start == SC {
            self.buffer.remove(0);
            return Some(Frame::Ack);
        }
        let total = match start {
            SD1 => 6,
            SD2 => {
                if self.buffer.len() < 4 {
                    return None;
                }
                usize::from(self.buffer[1]) + 6
            }
            other => panic!(
                "unexpected start delimiter {other:#04x} in {:02X?}",
                self.buffer
            ),
        };
        if self.buffer.len() < total {
            return None;
        }
        let raw = self.buffer[..total].to_vec();
        self.buffer.drain(..total);
        // Verify the frame independently: length, checksum, terminator.
        assert_eq!(raw[total - 1], END, "frame must end with 0x16: {raw:02X?}");
        let addressed = match start {
            SD1 => &raw[1..4],
            _ => &raw[4..total - 2],
        };
        assert_eq!(
            cs(addressed),
            raw[total - 2],
            "checksum mismatch in {raw:02X?}"
        );
        if start == SD2 {
            assert_eq!(raw[1], raw[2], "length bytes must agree");
            assert_eq!(raw[3], SD2, "second delimiter must be 0x68");
        }
        Some(Frame::Data {
            delimiter: start,
            destination: addressed[0],
            source: addressed[1],
            control: addressed[2],
            payload: addressed[3..].to_vec(),
        })
    }

    /// Nothing may come back.
    fn expect_silence(&mut self) {
        match self.rx.recv_timeout(SILENCE) {
            Ok(bytes) => panic!("expected silence, got {bytes:02X?}"),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => panic!("reader died"),
        }
    }

    /// One full PPI exchange: SD2 request, expect `E5`, SD1 poll, expect the
    /// answer. Returns the S7 PDU inside the reply.
    fn exchange(&mut self, pdu: &[u8]) -> Vec<u8> {
        self.drain();
        self.send(&sd2(pdu, SLAVE, CTL_REQUEST));
        match self.next_frame() {
            Frame::Ack => {}
            other => panic!("a request must be acked with E5 first, got {other:?}"),
        }
        self.send(&sd1(SLAVE, CTL_POLL));
        match self.next_frame() {
            Frame::Data {
                delimiter,
                destination,
                source,
                control,
                payload,
            } => {
                assert_eq!(delimiter, SD2, "the answer is an SD2");
                assert_eq!(
                    (destination, source, control),
                    (MASTER, SLAVE, 0x08),
                    "the answer goes back to the master from the slave"
                );
                payload
            }
            other => panic!("expected an SD2 answer, got {other:?}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Frame {
    Ack,
    Data {
        delimiter: u8,
        destination: u8,
        source: u8,
        control: u8,
        payload: Vec<u8>,
    },
}

/// `[32 01 reserved ref param_len data_len]` + params + data.
fn job(reference: u16, params: &[u8], data: &[u8]) -> Vec<u8> {
    let mut out = vec![0x32, 0x01, 0x00, 0x00];
    out.extend_from_slice(&reference.to_be_bytes());
    out.extend_from_slice(&(params.len() as u16).to_be_bytes());
    out.extend_from_slice(&(data.len() as u16).to_be_bytes());
    out.extend_from_slice(params);
    out.extend_from_slice(data);
    out
}

fn setup(reference: u16, pdu: u16) -> Vec<u8> {
    // `f0 00 <caller_jobs u16> <callee_jobs u16> <pdu_len u16>` — all of it in
    // the parameter section; a setup request has no data section.
    let mut params = vec![0xF0, 0x00, 0x00, 0x01, 0x00, 0x01];
    params.extend_from_slice(&pdu.to_be_bytes());
    job(reference, &params, &[])
}

/// A read of an element-indexed area (C/T). The address is the element number,
/// not a byte offset scaled by 8.
fn read_element(reference: u16, area: u8, transport: u8, count: u16, element: u32) -> Vec<u8> {
    let params = vec![
        0x04,
        0x01,
        0x12,
        0x0A,
        0x10,
        transport,
        (count >> 8) as u8,
        count as u8,
        0,
        0,
        area,
        (element >> 16) as u8,
        (element >> 8) as u8,
        element as u8,
    ];
    job(reference, &params, &[])
}

/// A write of an element-indexed area, with an explicit data-section transport:
/// python-snap7 sends counters as `0x04` (bits) because its map has no
/// COUNTER_200 entry, while rs-snap7 sends `0x09` (bytes). Both must work.
fn write_element(
    reference: u16,
    area: u8,
    transport: u8,
    element: u32,
    data_transport: u8,
    value: &[u8],
) -> Vec<u8> {
    let params = vec![
        0x05,
        0x01,
        0x12,
        0x0A,
        0x10,
        transport,
        0x00,
        0x01,
        0,
        0,
        area,
        (element >> 16) as u8,
        (element >> 8) as u8,
        element as u8,
    ];
    let length = if matches!(data_transport, 0x04 | 0x05) {
        value.len() * 8
    } else {
        value.len()
    };
    let mut data = vec![0x00, data_transport];
    data.extend_from_slice(&(length as u16).to_be_bytes());
    data.extend_from_slice(value);
    job(reference, &params, &data)
}

fn read_job(
    reference: u16,
    area: u8,
    transport: u8,
    count: u16,
    byte_addr: u32,
    db: u16,
) -> Vec<u8> {
    let bit_address = byte_addr * 8;
    let params = vec![
        0x04,
        0x01,
        0x12,
        0x0A,
        0x10,
        transport,
        (count >> 8) as u8,
        count as u8,
        (db >> 8) as u8,
        db as u8,
        area,
        (bit_address >> 16) as u8,
        (bit_address >> 8) as u8,
        bit_address as u8,
    ];
    job(reference, &params, &[])
}

fn write_job(
    reference: u16,
    area: u8,
    transport: u8,
    byte_addr: u32,
    db: u16,
    value: &[u8],
) -> Vec<u8> {
    let bit_address = byte_addr * 8;
    let params = vec![
        0x05,
        0x01,
        0x12,
        0x0A,
        0x10,
        transport,
        0x00,
        0x01,
        (db >> 8) as u8,
        db as u8,
        area,
        (bit_address >> 16) as u8,
        (bit_address >> 8) as u8,
        bit_address as u8,
    ];
    let mut data = vec![0x00, transport];
    data.extend_from_slice(&((value.len() * 8) as u16).to_be_bytes());
    data.extend_from_slice(value);
    job(reference, &params, &data)
}

/// Assert a well-formed AckData response and return its parameter section.
fn assert_ack_data(pdu: &[u8], reference: u16) -> &[u8] {
    assert!(pdu.len() >= 12, "response too short: {pdu:02X?}");
    assert_eq!(pdu[0], 0x32, "protocol id");
    assert_eq!(
        pdu[1],
        0x03,
        "pdu type must be AckData, got {:?}",
        &pdu[..12]
    );
    assert_eq!(
        u16::from_be_bytes([pdu[4], pdu[5]]),
        reference,
        "reference must echo"
    );
    assert_eq!(&pdu[10..12], &[0, 0], "error class/code must be zero");
    let param_len = usize::from(u16::from_be_bytes([pdu[6], pdu[7]]));
    let data_len = usize::from(u16::from_be_bytes([pdu[8], pdu[9]]));
    assert_eq!(
        pdu.len(),
        12 + param_len + data_len,
        "section lengths must account for the whole PDU: {pdu:02X?}"
    );
    &pdu[12..12 + param_len]
}

fn data_of(pdu: &[u8]) -> &[u8] {
    let param_len = usize::from(u16::from_be_bytes([pdu[6], pdu[7]]));
    &pdu[12 + param_len..]
}

fn boot(dir: &Path) -> (SimulationHandle, S7PpiServer, Master, PtyPair) {
    let pty = spawn_pty_pair(dir);
    let path = write_project(dir);
    let text = fs::read_to_string(&path)
        .unwrap()
        .replace("PLACEHOLDER", &pty.slave.to_string_lossy());
    fs::write(&path, &text).unwrap();

    let model = Arc::new(Model::load(&path).expect("load"));
    let sim = SimulationHandle::new(model.clone()).expect("simulation");
    let mut slave = S7PpiServer::bind(&model, "ppi_1").expect("bind s7ppi");
    assert_eq!(slave.protocol(), "s7ppi");
    slave
        .start(DriverCtx { state: sim.state() })
        .expect("open the pty as a PPI slave");
    let master = Master::open(&pty.master);
    thread::sleep(Duration::from_millis(150));
    (sim, slave, master, pty)
}

#[test]
fn ppi_slave_serves_the_model_over_pty() {
    let dir = temp_dir("e2e");
    let (_sim, mut slave, mut master, _pty) = boot(&dir);

    // N0: a poll before any request has nothing buffered, so the line stays
    // quiet. (After a served request the buffered answer is *intentionally*
    // re-sent for either FCB value — that is W7.)
    master.drain();
    master.send(&sd1(SLAVE, CTL_POLL));
    master.expect_silence();

    // W0: the status line names the face, its link and its station.
    let status = slave.status();
    assert!(status
        .bind
        .as_deref()
        .is_some_and(|b| b.contains("station=2")));
    assert!(status.bind.as_deref().is_some_and(|b| b.contains("8E1")));
    assert_eq!(status.points, 6);
    assert_eq!(status.devices, 1);

    // N1: a frame addressed to another station gets no answer at all. A slave
    // that chattered on the bus would break every other node on a real network.
    master.drain();
    master.send(&sd2(&setup(1, 240), 7, CTL_REQUEST));
    master.expect_silence();
    // The ignored request must not have armed a reply either.
    master.send(&sd1(7, CTL_POLL));
    master.expect_silence();

    // W1: setup negotiates a PDU the master can actually carry.
    let reply = master.exchange(&setup(1, 240));
    assert_ack_data(&reply, 1);
    assert_eq!(&reply[12..14], &[0xF0, 0x00]);
    let granted = u16::from_be_bytes([reply[12 + 6], reply[12 + 7]]);
    assert!((128..=240).contains(&granted), "granted PDU {granted}");

    // W2: AIW0 and AIW2 carry the two analog points, big-endian i16.
    let reply = master.exchange(&read_job(2, 0x06, 0x04, 1, 0, 0));
    assert_ack_data(&reply, 2);
    assert_eq!(&reply[12..14], &[0x04, 0x01], "read ack, one item");
    let data = data_of(&reply);
    assert_eq!(data[0], 0xFF, "item return code");
    assert_eq!(data[1], 0x04, "transport size word");
    assert_eq!(
        u16::from_be_bytes([data[2], data[3]]),
        16,
        "16 bits = one word"
    );
    assert_eq!(&data[4..6], &[0x03, 0xE8], "1000 as a big-endian i16");

    let reply = master.exchange(&read_job(3, 0x06, 0x04, 2, 0, 0));
    let data = data_of(&reply);
    assert_eq!(&data[4..8], &[0x03, 0xE8, 0x07, 0xD0], "both channels");

    // W3: V memory travels as DB1 and reads back the control point.
    let reply = master.exchange(&read_job(4, 0x84, 0x04, 1, 0, 1));
    assert_eq!(data_of(&reply)[4..6], [0x00, 0x07]);
    // A *byte*-transport request must still be answered as WORD (0x04) with a
    // bit count: the response transport size describes what the CPU sends, it is
    // not an echo of the 0x02 asked with. (Mutation-checked: echoing the request
    // fails here and in the python-snap7 interop case.)
    let reply = master.exchange(&read_job(41, 0x84, 0x02, 2, 0, 1));
    let data = data_of(&reply);
    assert_eq!(
        data[1], 0x04,
        "byte read is answered as WORD, not echoed 0x02"
    );
    assert_eq!(
        u16::from_be_bytes([data[2], data[3]]),
        16,
        "two bytes = 16 bits"
    );
    assert_eq!(&data[4..6], [0x00, 0x07], "same value W3 read, two bytes");

    // W3b: a REAL request carries S7-ANY 0x08 — not the 0x07 that means DINT,
    // and not the 0x07 a data section would carry. It must be four bytes wide;
    // neither reference client ever sends 0x08 (both read V as BYTE and decode
    // client-side), so this path is only reachable by a hand-rolled master.
    let reply = master.exchange(&read_job(42, 0x84, 0x08, 1, 4, 1));
    let data = data_of(&reply);
    assert_eq!(data[1], 0x04, "answered as WORD");
    assert_eq!(
        u16::from_be_bytes([data[2], data[3]]),
        32,
        "4 bytes = 32 bits"
    );
    assert_eq!(
        &data[4..8],
        [0x40, 0x20, 0x00, 0x00],
        "f32 2.5, not a truncated word"
    );

    // W3c: counters are element-indexed on the wire. Element 3 sits at wire
    // bytes 6..8 (the store scales the index by two); using the index as a byte
    // offset would answer the zero bytes at 3..5. The write goes out as OCTET
    // (0x09), whose length field counts bytes — the shape rs-snap7 emits.
    let reply = master.exchange(&read_element(51, 0x1E, 0x1E, 1, 3));
    let data = data_of(&reply);
    assert_eq!(data[1], 0x09, "octet transport");
    assert_eq!(&data[4..6], [0x00, 0x4D], "77 from element 3");

    let reply = master.exchange(&write_element(52, 0x1E, 0x1E, 3, 0x09, &[0x12, 0x34]));
    assert_eq!(&reply[12..], [0x05, 0x01, 0xFF]);
    let reply = master.exchange(&read_element(53, 0x1E, 0x1E, 1, 3));
    assert_eq!(
        &data_of(&reply)[4..6],
        [0x12, 0x34],
        "the whole 2-byte value landed, not a truncated first byte"
    );

    // W4: writing V pushes the value into the model, which is the whole point of
    // the face (a slave that only echoes bytes would not prove projection).
    let reply = master.exchange(&write_job(5, 0x84, 0x04, 0, 1, &[0x12, 0x34]));
    assert_ack_data(&reply, 5);
    assert_eq!(&reply[12..], &[0x05, 0x01, 0xFF], "write ack per item");
    let deadline = Instant::now() + DEADLINE;
    loop {
        let value = _sim
            .state()
            .value("dev1", "word")
            .and_then(|v| v.value.as_f64());
        if value == Some(4660.0) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the write never reached the model, got {value:?}"
        );
        thread::sleep(Duration::from_millis(10));
    }

    // W5: reads reflect the write on the next scan.
    let reply = master.exchange(&read_job(6, 0x84, 0x04, 1, 0, 1));
    assert_eq!(data_of(&reply)[4..6], [0x12, 0x34]);

    // W6: repeat poll returns the identical PDU.
    let pdu = setup(9, 240);
    master.drain();
    master.send(&sd2(&pdu, SLAVE, CTL_REQUEST));
    match master.next_frame() {
        Frame::Ack => {}
        other => panic!("expected E5, got {other:?}"),
    }
    master.send(&sd1(SLAVE, CTL_POLL));
    let first = master.next_frame();
    master.send(&sd1(SLAVE, CTL_POLL_ALT));
    let second = master.next_frame();
    assert_eq!(
        first, second,
        "a missed answer must be re-sent verbatim on the FCB-set poll"
    );

    // W7: SM is byte-addressed; bit 0 of SM0 carries the bool point. A bit read
    // is answered with transport size 0x03 and one byte of payload — not with
    // the 0x01 the request asked with, which is an address width, not a data
    // width (the python-snap7 interop run rejects an echo).
    let reply = master.exchange(&read_job(8, 0x05, 0x01, 1, 0, 0));
    let data = data_of(&reply);
    assert_eq!(data[0], 0xFF, "bit read succeeded");
    assert_eq!(data[1], 0x03, "bit value transport size");
    assert_eq!(u16::from_be_bytes([data[2], data[3]]), 1, "one bit");
    assert_eq!(data[4], 0x00, "flag defaults false");

    // W8: a request the slave will not serve is answered with an S7 error, not
    // silence — a master waiting on a refused service is a hung plant.
    let reply = master.exchange(&job(10, &[0x1A, 0x01], &[]));
    assert!(reply.len() >= 12);
    assert_eq!(reply[1], 0x03, "still an AckData");
    assert_eq!(
        u16::from_be_bytes([reply[4], reply[5]]),
        10,
        "reference echoes even on error"
    );
    assert_ne!(&reply[10..12], &[0, 0], "an error pair must be set");

    // W8a: an overrun *inside* a mapped area is also an item error, not a
    // zero fill. AI maps two words (bytes 0..4), so asking for three runs off
    // the end of a live area. A slave that padded zeros here would tell a client
    // "channel 2 reads 0" when the honest answer is "this CPU has no such channel".
    let reply = master.exchange(&read_job(31, 0x06, 0x04, 3, 0, 0));
    assert_ack_data(&reply, 31);
    let data = data_of(&reply);
    assert_eq!(data[0], 0x0A, "address invalid, not a zeroed item");
    assert_eq!(data.len(), 4, "a failed item carries no payload");

    // W9: an unmapped area fails at the item level with the address code.
    let reply = master.exchange(&read_job(11, 0x07, 0x04, 1, 0, 0));
    assert_ack_data(&reply, 11);
    let data = data_of(&reply);
    assert_eq!(data[0], 0x0A, "address invalid");
    assert_eq!(data.len(), 4, "a failed item carries no payload");

    slave.stop().expect("stop the slave");
    // After stop the worker is joined and the port released: the line is dead.
    master.drain();
    master.send(&sd2(&setup(12, 240), SLAVE, CTL_REQUEST));
    assert!(
        master.rx.recv_timeout(SILENCE).is_err(),
        "a stopped slave must not answer"
    );
}

#[test]
fn a_stopped_slave_releases_the_line_for_the_next_start() {
    // The worker must drop the device handle when it exits, or every restart
    // would find the port busy. Each round needs its own pty pair: closing the
    // slave end tears the socat channel down, so reusing one pair would test
    // socat rather than the driver.
    let dir = temp_dir("reopen");
    for round in 0..2 {
        let round_dir = dir.join(format!("round-{round}"));
        fs::create_dir_all(&round_dir).expect("round dir");
        let pty = spawn_pty_pair(&round_dir);
        let path = write_project(&round_dir);
        let text = fs::read_to_string(&path)
            .unwrap()
            .replace("PLACEHOLDER", &pty.slave.to_string_lossy());
        fs::write(&path, &text).unwrap();
        let model = Arc::new(Model::load(&path).expect("load"));
        let sim = SimulationHandle::new(model.clone()).expect("simulation");

        let mut slave = S7PpiServer::bind(&model, "ppi_1").expect("bind s7ppi");
        slave
            .start(DriverCtx { state: sim.state() })
            .unwrap_or_else(|error| panic!("round {round} could not open the line: {error}"));
        let mut master = Master::open(&pty.master);
        thread::sleep(Duration::from_millis(120));
        let reply = master.exchange(&setup(1, 240));
        assert_ack_data(&reply, 1);
        slave.stop().expect("stop joins the worker");

        // Reopening the very same device proves the handle came back.
        let mut again = S7PpiServer::bind(&model, "ppi_1").expect("rebind");
        again
            .start(DriverCtx { state: sim.state() })
            .unwrap_or_else(|error| {
                panic!("round {round}: the line was still held after stop: {error}")
            });
        again.stop().expect("stop the second run");
    }
}
