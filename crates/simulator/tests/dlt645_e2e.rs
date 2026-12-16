//! DL/T 645-2007 slave e2e (T3.2f).
//!
//! The master side below is hand-written from the 2007 frame layout — it does
//! not reuse `simulator::dlt645::frame`, so the slave is checked against an
//! independent encoder/decoder rather than against its own codec. Two faces
//! are covered: the TCP wrapper (dynamic `127.0.0.1:0`) and an RS-485-style
//! serial line over a `socat` pty pair.

use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use sim_core::model::Model;
use sim_core::value::Value;
use simulator::dlt645::Dlt645Server;
use simulator::driver::{DriverCtx, DriverState, ProtocolDriver};
use simulator::simulation::SimulationHandle;

const START: u8 = 0x68;
const END: u8 = 0x16;
const PRELUDE: u8 = 0xFE;

fn station() -> [u8; 6] {
    [0x11; 6]
}

fn temp_dir(name: &str) -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("simulator-v2-dlt645-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_project(dir: &Path, bind: &str, serial: bool) -> PathBuf {
    let path = dir.join("plant.yaml");
    let transport_line = if serial {
        "      transport: rtu\n      baud: 2400\n      parity: even\n"
    } else {
        ""
    };
    let text = format!(
        r#"version: 1
plant: {{ id: dlt645-bench }}
simulation: {{ tick_ms: 20, clock: real }}
rest: {{ enabled: false }}
device_types:
  meter:
    variables:
      - {{ id: energy, type: f32, kind: measurement, access: R, owner: source, default: 123456.78,
          source: {{ constant: {{ value: 123456.78 }} }} }}
      - {{ id: rate_energy, type: f32, kind: measurement, access: R, owner: source, default: 10.25,
          source: {{ constant: {{ value: 10.25 }} }} }}
      - {{ id: voltage, type: f32, kind: measurement, access: R, owner: source, default: 220.5,
          source: {{ constant: {{ value: 220.5 }} }} }}
      - {{ id: current, type: f32, kind: measurement, access: R, owner: source, default: -12.345,
          source: {{ constant: {{ value: -12.345 }} }} }}
      - {{ id: power, type: f32, kind: measurement, access: R, owner: source, default: 1.2345,
          source: {{ constant: {{ value: 1.2345 }} }} }}
      - {{ id: pf, type: f32, kind: measurement, access: R, owner: source, default: 0.987,
          source: {{ constant: {{ value: 0.987 }} }} }}
      - {{ id: freq, type: f32, kind: measurement, access: R, owner: source, default: 50.0,
          source: {{ constant: {{ value: 50.0 }} }} }}
      - {{ id: meter_no, type: string, kind: measurement, access: R, owner: source, default: "123456789012",
          source: {{ constant: {{ value: "123456789012" }} }} }}
      - {{ id: asset, type: string, kind: measurement, access: R, owner: source, default: "SIM-645",
          source: {{ constant: {{ value: "SIM-645" }} }} }}
      - {{ id: demand, type: string, kind: measurement, access: R, owner: source, default: "12.3456,2612161930",
          source: {{ constant: {{ value: "12.3456,2612161930" }} }} }}
      - {{ id: period, type: u16, kind: control, access: RW, owner: client, default: 1 }}
devices:
  - {{ id: devM, type: meter }}
drivers:
  dlt_1:
    protocol: dlt645
    bind: "{bind}"
    devices: [devM]
    options:
{transport_line}      station: "111111111111"
      password: "04000000"
      mappings:
        - {{ point: devM.energy, di: "00010000" }}
        - {{ point: devM.rate_energy, di: "00010001" }}
        - {{ point: devM.voltage, di: "02010100" }}
        - {{ point: devM.current, di: "02020100" }}
        - {{ point: devM.power, di: "02030000" }}
        - {{ point: devM.pf, di: "02060000" }}
        - {{ point: devM.freq, di: "02800002" }}
        - {{ point: devM.meter_no, di: "04000402" }}
        - {{ point: devM.asset, di: "04000403" }}
        - {{ point: devM.demand, di: "01010000" }}
        - {{ point: devM.period, di: "04000103" }}
"#
    );
    fs::write(&path, text).unwrap();
    path
}

/// Independent master-side frame encoder: `FE*4 [optional] 68 A0..A5 68 C L DATA+0x33 CS 16`.
fn encode_request(addr: [u8; 6], control: u8, data: &[u8], with_prelude: bool) -> Vec<u8> {
    let mut out = Vec::new();
    if with_prelude {
        out.extend_from_slice(&[PRELUDE; 4]);
    }
    out.push(START);
    out.extend_from_slice(&addr);
    out.push(START);
    out.push(control);
    out.push(data.len() as u8);
    for &byte in data {
        out.push(byte.wrapping_add(0x33));
    }
    let checksum = out
        .iter()
        .skip(if with_prelude { 4 } else { 0 })
        .fold(0u8, |sum, byte| sum.wrapping_add(*byte));
    out.push(checksum);
    out.push(END);
    out
}

/// Independent master-side frame decoder; returns `(control, plain data)`.
fn take_frame(buf: &mut Vec<u8>) -> Option<(u8, Vec<u8>)> {
    loop {
        let Some(start) = buf.iter().position(|&byte| byte == START) else {
            buf.clear();
            return None;
        };
        if start > 0 {
            buf.drain(..start);
        }
        if buf.len() < 10 {
            return None;
        }
        if buf[7] != START {
            buf.drain(..1);
            continue;
        }
        let len = usize::from(buf[9]);
        let total = 10 + len + 2;
        if buf.len() < total {
            return None;
        }
        let expected = buf[..10 + len]
            .iter()
            .fold(0u8, |sum, byte| sum.wrapping_add(*byte));
        if buf[10 + len] != expected || buf[total - 1] != END {
            buf.drain(..1);
            continue;
        }
        let control = buf[8];
        let data = buf[10..10 + len]
            .iter()
            .map(|byte| byte.wrapping_sub(0x33))
            .collect();
        buf.drain(..total);
        return Some((control, data));
    }
}

struct TcpMaster {
    stream: TcpStream,
    buf: Vec<u8>,
}

impl TcpMaster {
    fn connect(addr: &str) -> Self {
        let stream = TcpStream::connect(addr).expect("connect dlt645 slave");
        stream
            .set_read_timeout(Some(Duration::from_millis(200)))
            .unwrap();
        Self {
            stream,
            buf: Vec::new(),
        }
    }

    fn exchange(&mut self, addr: [u8; 6], control: u8, data: &[u8]) -> (u8, Vec<u8>) {
        let request = encode_request(addr, control, data, true);
        self.stream.write_all(&request).unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            if let Some(frame) = take_frame(&mut self.buf) {
                return frame;
            }
            assert!(Instant::now() < deadline, "timed out waiting for a reply");
            let mut chunk = [0u8; 512];
            match self.stream.read(&mut chunk) {
                Ok(0) => panic!("slave closed the connection"),
                Ok(read) => self.buf.extend_from_slice(&chunk[..read]),
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) => {}
                Err(error) => panic!("read failed: {error}"),
            }
        }
    }

    /// Send a frame and assert the slave stays silent for a short window.
    fn expect_silence(&mut self, addr: [u8; 6], control: u8, data: &[u8]) {
        let request = encode_request(addr, control, data, false);
        self.stream.write_all(&request).unwrap();
        let mut chunk = [0u8; 512];
        let read = self.stream.read(&mut chunk);
        assert!(
            matches!(
                read,
                Err(ref error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    )
            ),
            "expected silence, got {read:?}"
        );
        assert!(
            take_frame(&mut self.buf).is_none(),
            "unexpected buffered reply"
        );
    }

    fn read(&mut self, di: &str) -> (u8, Vec<u8>) {
        self.exchange(station(), 0x11, &encode_di(di))
    }

    fn write(&mut self, di: &str, password: &[u8; 4], payload: &[u8]) -> (u8, Vec<u8>) {
        let mut data = encode_di(di).to_vec();
        data.extend_from_slice(password);
        data.extend_from_slice(&[0, 0, 0, 0]);
        data.extend_from_slice(payload);
        self.exchange(station(), 0x14, &data)
    }
}

fn encode_di(di: &str) -> [u8; 4] {
    let canonical: Vec<u8> = (0..4)
        .map(|index| u8::from_str_radix(&di[index * 2..index * 2 + 2], 16).unwrap())
        .collect();
    [canonical[3], canonical[2], canonical[1], canonical[0]]
}

fn expected_read(di: &str, value: &[u8]) -> Vec<u8> {
    let mut out = encode_di(di).to_vec();
    out.extend_from_slice(value);
    out
}

fn boot_tcp(dir: &Path) -> (SimulationHandle, Dlt645Server, String) {
    let path = write_project(dir, "127.0.0.1:0", false);
    let model = std::sync::Arc::new(Model::load(&path).expect("load"));
    let sim = SimulationHandle::new(model.clone()).expect("simulation");
    let mut server = Dlt645Server::bind(&model, "dlt_1").expect("bind dlt645");
    assert_eq!(server.protocol(), "dlt645");
    server
        .start(DriverCtx { state: sim.state() })
        .expect("start dlt645");
    let addr = server.status().bind.expect("bind reported");
    assert!(addr.starts_with("127.0.0.1:"), "{addr}");
    (sim, server, addr)
}

#[test]
fn tcp_slave_serves_reads_writes_and_exceptions() {
    let dir = temp_dir("tcp");
    let (sim, mut server, addr) = boot_tcp(&dir);
    let status = server.status();
    assert_eq!(status.points, 11);
    assert_eq!(status.devices, 1);
    assert_eq!(status.state, DriverState::Running);
    assert_eq!(server.station().to_string(), "111111111111");

    let mut master = TcpMaster::connect(&addr);

    let checks: [(&str, Vec<u8>); 11] = [
        ("00010000", vec![0x78, 0x56, 0x34, 0x12]),
        ("00010001", vec![0x25, 0x10, 0x00, 0x00]),
        ("02010100", vec![0x05, 0x22]),
        ("02020100", vec![0x45, 0x23, 0x81]),
        ("02030000", vec![0x45, 0x23, 0x01]),
        ("02060000", vec![0x87, 0x09]),
        ("02800002", vec![0x00, 0x50]),
        ("04000402", vec![0x12, 0x90, 0x78, 0x56, 0x34, 0x12]),
        ("04000403", {
            let mut bytes = b"SIM-645".to_vec();
            bytes.resize(32, 0);
            bytes
        }),
        (
            "01010000",
            vec![0x56, 0x34, 0x12, 0x30, 0x19, 0x16, 0x12, 0x26],
        ),
        ("04000103", vec![0x01]),
    ];
    for (di, value) in &checks {
        let (control, data) = master.read(di);
        assert_eq!(control, 0x91, "DI {di} read response control");
        assert_eq!(data, expected_read(di, value), "DI {di} response bytes");
    }

    // Wrong station is ignored silently and does not break the connection.
    master.expect_silence([0x22; 6], 0x11, &encode_di("00010000"));
    let (control, _) = master.read("02010100");
    assert_eq!(
        control, 0x91,
        "session survives a frame for another station"
    );

    // Unsupported control code (follow-up read request 0x12) is ignored.
    master.expect_silence(station(), 0x12, &encode_di("00010000"));

    // Writable parameter: correct password writes 15 and reads it back.
    let (control, data) = master.write("04000103", &[0x04, 0, 0, 0], &[0x15]);
    assert_eq!(control, 0x94);
    assert!(data.is_empty());
    let (control, data) = master.read("04000103");
    assert_eq!(control, 0x91);
    assert_eq!(data, expected_read("04000103", &[0x15]));
    let model_value = sim
        .state()
        .value("devM", "period")
        .expect("period value in snapshot");
    assert_eq!(model_value.value, Value::UInt(15));

    // Wrong password: 0xD4 ERR=0x04; the connection stays usable.
    let (control, data) = master.write("04000103", &[0x00, 0, 0, 0], &[0x10]);
    assert_eq!(control, 0xD4);
    assert_eq!(data, vec![0x04]);
    let (control, data) = master.read("04000103");
    assert_eq!(control, 0x91);
    assert_eq!(data, expected_read("04000103", &[0x15]));

    // Writing a read-only DI is refused with the same "not authorised" code,
    // even though the model point exists and is writable.
    let (control, data) = master.write("00010000", &[0x04, 0, 0, 0], &[0x00, 0, 0, 0]);
    assert_eq!(control, 0xD4);
    assert_eq!(data, vec![0x04]);

    // Unmapped DI (valid but absent from the table): ERR=0x02 for read/write.
    let (control, data) = master.read("02010200");
    assert_eq!(control, 0xD1);
    assert_eq!(data, vec![0x02]);
    let (control, data) = master.write("02010200", &[0x04, 0, 0, 0], &[0x01, 0x00]);
    assert_eq!(control, 0xD4);
    assert_eq!(data, vec![0x02]);

    // Unknown DI and wrong payload length also answer 0x02.
    let (control, data) = master.read("99000000");
    assert_eq!(control, 0xD1);
    assert_eq!(data, vec![0x02]);
    let (control, data) = master.write("04000103", &[0x04, 0, 0, 0], &[0x01, 0x02]);
    assert_eq!(control, 0xD4);
    assert_eq!(data, vec![0x02]);

    // A corrupted checksum frame is dropped; the next valid frame is answered.
    let mut bad = encode_request(station(), 0x11, &encode_di("02010100"), false);
    let cs = bad.len() - 2;
    bad[cs] ^= 0xFF;
    master.stream.write_all(&bad).unwrap();
    let (control, data) = master.read("02010100");
    assert_eq!(control, 0x91);
    assert_eq!(data, expected_read("02010100", &[0x05, 0x22]));

    server.stop().expect("stop");
    assert_eq!(server.status().state, DriverState::Stopped);
    let _ = sim;
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn stop_releases_the_listener_and_rebuild_reopens() {
    let dir = temp_dir("lifecycle");
    let (sim, mut server, addr) = boot_tcp(&dir);
    let mut master = TcpMaster::connect(&addr);
    assert_eq!(master.read("02010100").0, 0x91);
    drop(master);

    server.stop().expect("stop");
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        if TcpStream::connect(&addr).is_err() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "listener {addr} stayed open after stop"
        );
        thread::sleep(Duration::from_millis(20));
    }

    let model =
        std::sync::Arc::new(Model::load(write_project(&dir, "127.0.0.1:0", false)).unwrap());
    server
        .rebuild(&model, sim.state())
        .expect("rebuild reopens the listener");
    let status = server.status();
    assert_eq!(status.state, DriverState::Running);
    let reopened = status.bind.clone().expect("bind");
    let mut master = TcpMaster::connect(&reopened);
    assert_eq!(master.read("02010100").0, 0x91);
    server.stop().expect("stop");
    let _ = fs::remove_dir_all(dir);
}

#[cfg(unix)]
struct PtyPair {
    child: Child,
    slave: PathBuf,
    master: PathBuf,
}

#[cfg(unix)]
impl Drop for PtyPair {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(unix)]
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

#[cfg(unix)]
#[test]
fn serial_slave_serves_the_model_over_pty() {
    let dir = temp_dir("serial");
    let pty = spawn_pty_pair(&dir);
    let path = write_project(&dir, &pty.slave.to_string_lossy(), true);
    let model = std::sync::Arc::new(Model::load(&path).expect("load serial project"));
    let sim = SimulationHandle::new(model.clone()).expect("simulation");
    let mut server = Dlt645Server::bind(&model, "dlt_1").expect("bind serial dlt645");
    assert_eq!(server.link().describe(), "2400 8E1");
    server
        .start(DriverCtx { state: sim.state() })
        .expect("open pty as dlt645 slave");
    let status = server.status();
    let bind = status.bind.clone().unwrap();
    assert!(bind.contains("2400 8E1"), "{bind}");
    assert!(bind.contains("station=111111111111"), "{bind}");
    thread::sleep(Duration::from_millis(150));

    let mut master = SerialMaster::open(&pty.master);

    let read_request = encode_request(station(), 0x11, &encode_di("02010100"), true);
    let (control, data) = master.exchange(&read_request);
    assert_eq!(control, 0x91);
    assert_eq!(data, expected_read("02010100", &[0x05, 0x22]));

    let mut write_data = encode_di("04000103").to_vec();
    write_data.extend_from_slice(&[0x04, 0, 0, 0]);
    write_data.extend_from_slice(&[0, 0, 0, 0]);
    write_data.push(0x15);
    let write_request = encode_request(station(), 0x14, &write_data, true);
    let (control, data) = master.exchange(&write_request);
    assert_eq!(control, 0x94);
    assert!(data.is_empty());

    let read_request = encode_request(station(), 0x11, &encode_di("04000103"), true);
    let (control, data) = master.exchange(&read_request);
    assert_eq!(control, 0x91);
    assert_eq!(data, expected_read("04000103", &[0x15]));

    server.stop().expect("stop serial slave");
    let _ = sim;
    let _ = fs::remove_dir_all(dir);
}

#[cfg(unix)]
struct SerialMaster {
    writer: fs::File,
    rx: std::sync::mpsc::Receiver<Vec<u8>>,
    buf: Vec<u8>,
}

#[cfg(unix)]
impl SerialMaster {
    fn open(path: &Path) -> Self {
        let writer = fs::OpenOptions::new()
            .write(true)
            .open(path)
            .expect("open pty master for writing");
        let mut reader = fs::OpenOptions::new()
            .read(true)
            .open(path)
            .expect("open pty master for reading");
        let (tx, rx) = std::sync::mpsc::channel();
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

    fn exchange(&mut self, request: &[u8]) -> (u8, Vec<u8>) {
        self.writer.write_all(request).expect("write serial frame");
        self.writer.flush().expect("flush serial frame");
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            if let Some(frame) = take_frame(&mut self.buf) {
                return frame;
            }
            let budget = deadline.saturating_duration_since(Instant::now());
            assert!(!budget.is_zero(), "timed out waiting for a serial reply");
            match self.rx.recv_timeout(budget) {
                Ok(chunk) => self.buf.extend_from_slice(&chunk),
                Err(_) => panic!("timed out waiting for a serial reply"),
            }
        }
    }
}

#[test]
fn config_errors_are_reported_at_bind_time() {
    // No mapping table: `simulator check` runs the same `bind` constructor, so
    // this must fail before any socket is opened.
    let dir = temp_dir("bad-config");
    let path = dir.join("bad.yaml");
    fs::write(
        &path,
        r#"version: 1
plant: { id: bad }
rest: { enabled: false }
device_types:
  meter:
    variables:
      - { id: energy, type: f32, kind: measurement, access: R, owner: source, default: 1.0,
          source: { constant: { value: 1.0 } } }
devices:
  - { id: devM, type: meter }
drivers:
  dlt_1:
    protocol: dlt645
    bind: "127.0.0.1:0"
    devices: [devM]
    options:
      mappings:
        - { point: devM.energy, di: "000100FF" }
"#,
    )
    .unwrap();
    let model = Model::load(&path).expect("model loads; mapping check is driver-side");
    let error = Dlt645Server::bind(&model, "dlt_1")
        .err()
        .expect("unsupported DI must fail bind");
    assert!(error.to_string().contains("unsupported DI"), "{error}");

    // A serial bind with a host:port shape is rejected as a serial address.
    let path = write_project(&dir, "127.0.0.1:2404", true);
    let error = Model::load(&path)
        .err()
        .map(|error| error.to_string())
        .unwrap_or_else(|| {
            panic!("expected validation error for socket-shaped serial bind; station parse ok")
        });
    assert!(
        error.contains("serial") || error.contains("bind"),
        "{error}"
    );

    let _ = fs::remove_dir_all(dir);
}
