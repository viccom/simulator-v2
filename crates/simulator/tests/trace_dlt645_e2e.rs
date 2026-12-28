//! LTM-10: DLT645 complete-frame trace and write-frame credential redaction.

use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use sim_core::model::Model;
use simulator::dlt645::frame::FrameDecoder;
use simulator::dlt645::Dlt645Server;
use simulator::driver::{DriverCtx, ProtocolDriver};
use simulator::observability::{LogQuery, Observability, TraceRegistry};
use simulator::SimulationHandle;

const START: u8 = 0x68;
const END: u8 = 0x16;
const CTL_WRITE: u8 = 0x14;
const CTL_WRITE_ACK: u8 = 0x94;

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "simulator-v2-trace-dlt645-{}-{name}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn project(dir: &Path) -> PathBuf {
    let path = dir.join("plant.yaml");
    fs::write(
        &path,
        r#"
version: 1
plant: { id: trace-dlt645 }
simulation: { tick_ms: 20, clock: virtual, epoch_ms: 0 }
rest: { enabled: false }
device_types:
  meter:
    variables:
      - { id: period, type: u16, kind: control, access: RW, owner: client, default: 1 }
devices:
  - { id: devM, type: meter }
drivers:
  dlt_1:
    protocol: dlt645
    bind: "127.0.0.1:0"
    devices: [devM]
    options:
      station: "111111111111"
      password: "04000000"
      mappings:
        - { point: devM.period, di: "04000103" }
"#,
    )
    .unwrap();
    path
}

fn encode_di(di: &str) -> [u8; 4] {
    let canonical = (0..4)
        .map(|index| u8::from_str_radix(&di[index * 2..index * 2 + 2], 16).unwrap())
        .collect::<Vec<_>>();
    [canonical[3], canonical[2], canonical[1], canonical[0]]
}

fn encode_request(addr: [u8; 6], control: u8, data: &[u8]) -> Vec<u8> {
    let mut out = vec![0xFE; 4];
    out.push(START);
    out.extend_from_slice(&addr);
    out.push(START);
    out.push(control);
    out.push(data.len() as u8);
    for byte in data {
        out.push(byte.wrapping_add(0x33));
    }
    let checksum = out[4..]
        .iter()
        .fold(0u8, |sum, byte| sum.wrapping_add(*byte));
    out.push(checksum);
    out.push(END);
    out
}

fn read_response(stream: &mut TcpStream) -> Vec<u8> {
    let mut head = [0u8; 10];
    stream.read_exact(&mut head).unwrap();
    let len = usize::from(head[9]);
    let total = 10 + len + 2;
    let mut frame = vec![0u8; total];
    frame[..10].copy_from_slice(&head);
    stream.read_exact(&mut frame[10..]).unwrap();
    frame
}

fn packets(observability: &Observability) -> Vec<simulator::observability::LogEntry> {
    observability.logs().query(
        LogQuery {
            target: Some("io_trace"),
            ..LogQuery::default()
        },
        64,
    )
}

#[test]
fn ltm_dlt645_trace_redacts_write_password_and_operator() {
    let dir = temp_dir("redact");
    let path = project(&dir);
    let model = Arc::new(Model::load(&path).unwrap());
    let mut sim = SimulationHandle::new(model.clone()).unwrap();
    let observability = Observability::new(64);
    let trace = TraceRegistry::new(observability.clone());
    sim.state().set_trace(trace.clone());
    trace.activate_for("dlt_1", 60_000);
    let mut server = Dlt645Server::bind(&model, "dlt_1").unwrap();
    server.start(DriverCtx { state: sim.state() }).unwrap();

    let mut stream = TcpStream::connect(server.bind_addr()).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let read_request = encode_request([0x11; 6], 0x11, &encode_di("04000103"));
    stream.write_all(&read_request).unwrap();
    let read_reply = read_response(&mut stream);
    eprintln!("read reply: {read_reply:02X?}");
    let mut data = encode_di("04000103").to_vec();
    data.extend_from_slice(&[0x04, 0, 0, 0]);
    data.extend_from_slice(&[0, 0, 0, 0]);
    data.push(0x15);
    let request = encode_request([0x11; 6], CTL_WRITE, &data);
    let mut decoder = FrameDecoder::default();
    decoder.feed(&request);
    let (decoded, _) = decoder.next_frame_raw().expect("test request must decode");
    assert_eq!(decoded.addr.to_string(), "111111111111");
    assert_eq!(decoded.control, CTL_WRITE);
    assert_eq!(&decoded.data[4..12], &[0x04, 0, 0, 0, 0, 0, 0, 0]);
    stream.write_all(&request).unwrap();
    let _ = read_response(&mut stream);
    std::thread::sleep(Duration::from_millis(80));

    let packets = packets(&observability);
    let rx = packets
        .iter()
        .find(|entry| {
            entry.fields.get("dir").map(String::as_str) == Some("rx")
                && entry.fields.get("total_len").map(String::as_str) == Some("25")
        })
        .expect("rx packet");
    let tx = packets
        .iter()
        .find(|entry| {
            entry.fields.get("dir").map(String::as_str) == Some("tx")
                && entry
                    .fields
                    .get("hex")
                    .map(String::as_str)
                    .is_some_and(|hex| hex.contains("94"))
        })
        .expect("tx packet");
    let rx_bytes = rx
        .fields
        .get("hex")
        .unwrap()
        .split_whitespace()
        .map(|byte| u8::from_str_radix(byte, 16).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(&rx_bytes[14..22], &[0; 8], "password/operator redacted");
    assert!(!rx.fields["hex"].contains("04 00 00 00 00 00 00 00"));
    assert_eq!(
        rx.fields.get("driver_id").map(String::as_str),
        Some("dlt_1")
    );
    assert_eq!(rx.fields.get("total_len").map(String::as_str), Some("25"));
    assert_eq!(tx.fields.get("dir").map(String::as_str), Some("tx"));
    let _ = server.stop();
    trace.clear();
    sim.stop();
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn ltm_dlt645_trace_off_emits_no_packet() {
    let dir = temp_dir("off");
    let path = project(&dir);
    let model = Arc::new(Model::load(&path).unwrap());
    let mut sim = SimulationHandle::new(model.clone()).unwrap();
    let observability = Observability::new(64);
    let mut server = Dlt645Server::bind(&model, "dlt_1").unwrap();
    server.start(DriverCtx { state: sim.state() }).unwrap();
    let mut stream = TcpStream::connect(server.bind_addr()).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let mut data = encode_di("04000103").to_vec();
    data.extend_from_slice(&[0x04, 0, 0, 0, 0, 0, 0, 0, 0x15]);
    stream
        .write_all(&encode_request([0x11; 6], CTL_WRITE, &data))
        .unwrap();
    let _ = read_response(&mut stream);
    std::thread::sleep(Duration::from_millis(80));
    assert!(packets(&observability).is_empty());
    let _ = server.stop();
    sim.stop();
    let _ = fs::remove_dir_all(dir);
}

// ---------------------------------------------------------------------------
// Serial (RS-485 style) face over a `socat` pty pair.
//
// The plan's LTM-10 definition of done covers both faces, and the serial line
// is the one real DL/T645 meters are attached to. It shares `Handler::handle`
// with the TCP wrapper, so the risk is not the dump itself but the wiring on
// the serial worker path: a trace that only ever worked on TCP would be a
// silent lie for the face an operator is most likely to debug.
// ---------------------------------------------------------------------------

#[cfg(unix)]
mod serial {
    use super::*;
    use simulator::observability::LogEntry;
    use std::path::Path;
    use std::process::{Child, Command, Stdio};
    use std::sync::mpsc;
    use std::thread;
    use std::time::Instant;

    pub struct PtyPair {
        child: Child,
        pub slave: PathBuf,
        pub master: PathBuf,
    }

    impl Drop for PtyPair {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    pub fn spawn_pty_pair(dir: &Path) -> PtyPair {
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
        // `PtyPair::drop` only reaps on the success path. Panicking here would
        // discard the still-running `socat` without waiting on it, leaving a
        // zombie behind (and tripping `clippy::zombie_processes`).
        let _ = child.kill();
        let _ = child.wait();
        panic!("socat never created the pty links");
    }

    /// Master side of the line: a reader thread turns the pty into a channel so
    /// a missing reply fails on the deadline instead of blocking forever.
    pub struct Line {
        writer: fs::File,
        rx: mpsc::Receiver<Vec<u8>>,
        buf: Vec<u8>,
    }

    impl Line {
        pub fn open(path: &Path) -> Self {
            let writer = fs::OpenOptions::new()
                .write(true)
                .open(path)
                .expect("open pty master for writing");
            let mut reader = fs::OpenOptions::new()
                .read(true)
                .open(path)
                .expect("open pty master for reading");
            let (tx, rx) = mpsc::channel();
            thread::spawn(move || {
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
                buf: Vec::new(),
            }
        }

        /// Send one frame and return the slave's reply, anchored at its first
        /// `0x68` so the fixed offsets (control at 8, length at 9) hold.
        pub fn exchange(&mut self, request: &[u8]) -> Vec<u8> {
            self.writer.write_all(request).expect("write serial frame");
            self.writer.flush().expect("flush serial frame");
            let deadline = Instant::now() + Duration::from_secs(3);
            loop {
                if let Some(frame) = self.take_frame() {
                    return frame;
                }
                let budget = deadline.saturating_duration_since(Instant::now());
                assert!(!budget.is_zero(), "timed out waiting for a reply");
                match self.rx.recv_timeout(budget) {
                    Ok(chunk) => self.buf.extend_from_slice(&chunk),
                    Err(_) => panic!("timed out waiting for a serial reply"),
                }
            }
        }

        /// Pop the next complete `68 A.. 68 C L DATA CS 16` frame, skipping any
        /// `FE` wake-up prelude in front of it.
        fn take_frame(&mut self) -> Option<Vec<u8>> {
            let start = self.buf.iter().position(|&byte| byte == START)?;
            if self.buf.len() < start + 10 {
                return None;
            }
            if self.buf[start + 7] != START {
                // Not a frame start after all: drop the byte and resynchronise.
                self.buf.drain(..start + 1);
                return None;
            }
            let len = usize::from(self.buf[start + 9]);
            let end = start + 10 + len + 2;
            if self.buf.len() < end {
                return None;
            }
            Some(self.buf.drain(..end).collect())
        }
    }
    fn serial_project(dir: &Path, bind: &str) -> PathBuf {
        let path = dir.join("plant.yaml");
        fs::write(
            &path,
            format!(
                r#"
version: 1
plant: {{ id: trace-dlt645-serial }}
simulation: {{ tick_ms: 20, clock: real }}
rest: {{ enabled: false }}
device_types:
  meter:
    variables:
      - {{ id: period, type: u16, kind: control, access: RW, owner: client, default: 1 }}
devices:
  - {{ id: devM, type: meter }}
drivers:
  dlt_1:
    protocol: dlt645
    bind: "{bind}"
    devices: [devM]
    options:
      transport: rtu
      baud: 2400
      parity: even
      station: "111111111111"
      password: "04000000"
      mappings:
        - {{ point: devM.period, di: "04000103" }}
"#
            ),
        )
        .unwrap();
        path
    }

    #[test]
    fn ltm_dlt645_serial_trace_redacts_write_password_and_operator() {
        let dir = temp_dir("serial");
        let pty = spawn_pty_pair(&dir);
        let path = serial_project(&dir, &pty.slave.to_string_lossy());
        let model = Arc::new(Model::load(&path).expect("load serial project"));
        let mut sim = SimulationHandle::new(model.clone()).unwrap();
        let observability = Observability::new(64);
        let trace = TraceRegistry::new(observability.clone());
        sim.state().set_trace(trace.clone());
        trace.activate_for("dlt_1", 60_000);
        let mut server = Dlt645Server::bind(&model, "dlt_1").expect("bind serial dlt645");
        server
            .start(DriverCtx { state: sim.state() })
            .expect("open pty as dlt645 slave");
        thread::sleep(Duration::from_millis(150));

        let mut line = Line::open(&pty.master);
        line.exchange(&encode_request([0x11; 6], 0x11, &encode_di("04000103")));

        // The same 25-byte write frame as the TCP case: DI + password + operator
        // code + selector. The password must reach the meter untouched (or the
        // write is refused), and must never reach the trace.
        let mut data = encode_di("04000103").to_vec();
        data.extend_from_slice(&[0x04, 0, 0, 0]);
        data.extend_from_slice(&[0, 0, 0, 0]);
        data.push(0x15);
        let request = encode_request([0x11; 6], CTL_WRITE, &data);
        let reply = line.exchange(&request);
        assert_eq!(reply[8], CTL_WRITE_ACK, "write must be accepted");

        let mut verify = encode_di("04000103").to_vec();
        verify.push(0x15);
        let _ = line.exchange(&encode_request([0x11; 6], 0x11, &verify));
        thread::sleep(Duration::from_millis(80));

        let packets = packets(&observability);
        let dumps = packets
            .iter()
            .filter(|entry| entry.fields.get("driver_id").map(String::as_str) == Some("dlt_1"))
            .collect::<Vec<_>>();
        assert!(!dumps.is_empty(), "serial trace must capture frames");

        let bytes_of = |entry: &LogEntry| -> Vec<u8> {
            entry
                .fields
                .get("hex")
                .unwrap()
                .split_whitespace()
                .map(|byte| u8::from_str_radix(byte, 16).unwrap())
                .collect()
        };
        let write = dumps
            .iter()
            .find(|entry| {
                entry.fields.get("dir").map(String::as_str) == Some("rx")
                    && entry.fields.get("total_len").map(String::as_str) == Some("25")
            })
            .expect("write rx dump");
        let shown = bytes_of(write);
        assert_eq!(shown[14..22], [0; 8], "password/operator must be zeroed");
        assert_eq!(shown.len(), 25, "the dump keeps the full frame length");
        assert_eq!(
            write.fields.get("peer").map(String::as_str),
            Some(pty.slave.to_string_lossy().as_ref()),
            "the serial peer must be the line the frame came from"
        );
        assert!(dumps.iter().any(|entry| {
            entry.fields.get("dir").map(String::as_str) == Some("tx")
                && entry.fields.get("hex").unwrap().contains("94")
        }));

        // The trace is a redacted *copy*, never the bytes on the wire. DL/T645
        // sends every data byte +0x33. The transmitted frame carries a 4-byte
        // `FE` wake-up prelude the decoder strips, so the password sits at 18..22
        // on the wire and 14..18 in the dump: 37 33 33 33 (password 04000000)
        // followed by 33 33 33 33 (a zero operator code). If the wire were zeroed
        // too, the meter would refuse the write and redaction would be a bug, not
        // a feature.
        assert_eq!(
            &request[18..26],
            &[0x37, 0x33, 0x33, 0x33, 0x33, 0x33, 0x33, 0x33],
            "the frame on the wire must keep the credential"
        );
        assert_eq!(shown[14..22], [0; 8], "the dumped copy must not carry it");
        let _ = server.stop();
        trace.clear();
        sim.stop();
        let _ = fs::remove_dir_all(dir);
    }
}
