//! Modbus RTU slave e2e over a `socat` pty pair (T5.8).
//!
//! The simulator owns one end as an RTU slave; the test speaks RTU directly on
//! the other end with plain `std::fs::File` I/O, so framing and CRC come from
//! byte vectors computed with the independent `crc16` crate rather than from
//! this repo's encoder. Every expected response is a full pinned frame, which
//! means a wrong CRC, unit byte, or exception code fails the case.
//!
//! RTU and TCP faces are also exercised against the same device at once, since
//! that coexistence is the whole point of the `(protocol, transport)` split.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use sim_core::model::Model;
use sim_core::value::Value;
use sim_core::write::WriteSource;
use simulator::driver::{DriverCtx, ProtocolDriver};
use simulator::driver_modbus::ModbusServer;
use simulator::driver_rtu::ModbusRtuServer;
use simulator::manager::{ApplyMode, DriverManager};
use simulator::SimulationHandle;

/// Requests 1..=6 are 8 bytes; the 9-byte read of an FC3 f32 response covers
/// the whole frame in one shot.
const DEADLINE: Duration = Duration::from_secs(3);

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("simulator-v2-rtu-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// Plant file with one device on both Modbus faces. `sp_final` is RW so both
/// faces can write it and `count` stays source-owned, so a rejected write is
/// observable. `rtu_bind` is substituted verbatim, so a lifecycle case can
/// point the RTU face at a path that does not
/// exist — the only way to exercise "a driver that cannot open its port must not
/// take the process down" without a physical line.
fn write_project_at(dir: &Path, rtu_bind: &str, parity: &str) -> PathBuf {
    let path = dir.join("plant.yaml");
    fs::write(
        &path,
        r#"
version: 1
plant: { id: rtu-bench }
simulation: { tick_ms: 20, clock: real, epoch_ms: 0 }
rest: { enabled: false }
device_types:
  bench:
    bindings:
      modbus:
        blocks:
          holding_register: { base: 0, size: 20 }
          input_register: { base: 0, size: 10 }
          coil: { base: 0, size: 10 }
    variables:
      - { id: value, type: f32, kind: measurement, access: R, owner: source, default: 1.5,
          range: [0, 100], unit: "m",
          source: { constant: { value: 1.5 } },
          bindings: { modbus: { kind: holding_register, address: 0, type: f32, byte_order: ab_cd } } }
      - { id: count, type: u16, kind: measurement, access: R, owner: source, default: 7,
          source: { constant: { value: 7 } },
          bindings: { modbus: { kind: holding_register, address: 2 } } }
      - { id: ain, type: u16, kind: measurement, access: R, owner: source, default: 21,
          source: { constant: { value: 21 } },
          bindings: { modbus: { kind: input_register, address: 0 } } }
      - { id: coil, type: bool, kind: measurement, access: R, owner: source, default: false,
          source: { constant: { value: false } },
          bindings: { modbus: { kind: coil, address: 0 } } }
      - { id: run_cmd, type: bool, kind: control, access: RW, owner: client, default: false,
          bindings: { modbus: { kind: coil, address: 1 } } }
      - { id: setpoint, type: u16, kind: control, access: RW, owner: client, default: 0,
          range: [0, 65535],
          bindings: { modbus: { kind: holding_register, address: 4 } } }
      - { id: sp_final, type: f32, kind: control, access: RW, owner: client, default: 0,
          range: [0, 100],
          bindings: { modbus: { kind: holding_register, address: 6, type: f32, byte_order: ab_cd } } }
devices:
  - { id: dev1, type: bench, bindings: { modbus: { unit_id: 1 } } }
drivers:
  mb_tcp:
    protocol: modbus
    bind: "127.0.0.1:0"
    devices: [dev1]
  mb_rtu:
    protocol: modbus
    bind: {rtu_bind}
    devices: [dev1]
    options: { transport: rtu, baud: 9600, data_bits: 8, stop_bits: 1, parity: {parity} }
"#.replace("{rtu_bind}", rtu_bind)
            .replace("{parity}", parity),
    )
    .unwrap();
    path
}

/// Spawn `socat` so the two pty endpoints exist, and return the child plus the
/// link paths. The links appear asynchronously, so wait for both.
/// Owned pty pair. Reaping happens on drop so a failing assertion cannot leak socat.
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
    let slave_link = dir.join("ptySlave");
    let master_link = dir.join("ptyMaster");
    let _ = fs::remove_file(&slave_link);
    let _ = fs::remove_file(&master_link);
    let mut child = Command::new("socat")
        .args([
            "-d",
            "-d",
            &format!("pty,raw,echo=0,link={}", slave_link.display()),
            &format!("pty,raw,echo=0,link={}", master_link.display()),
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn socat");
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if slave_link.exists() && master_link.exists() {
            return PtyPair {
                child,
                slave: slave_link,
                master: master_link,
            };
        }
        thread::sleep(Duration::from_millis(50));
    }
    let _ = child.kill();
    let _ = child.wait();
    panic!("socat never created the pty links");
}

/// The master end of the link. Reads run on a helper thread so a missing
/// response fails the test on a deadline instead of blocking forever on a pty
/// that has no read timeout of its own.
struct RtuMaster {
    writer: File,
    rx: Receiver<Vec<u8>>,
}

impl RtuMaster {
    fn open(path: &Path) -> Self {
        let writer = OpenOptions::new()
            .write(true)
            .open(path)
            .expect("open master side");
        let reader = OpenOptions::new()
            .read(true)
            .open(path)
            .expect("open master side for reading");
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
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

    /// Drop anything left from a previous exchange.
    fn drain(&mut self) {
        while self.rx.recv_timeout(Duration::from_millis(20)).is_ok() {}
    }

    fn send(&mut self, frame: &[u8]) {
        self.drain();
        self.writer.write_all(frame).expect("write request");
        self.writer.flush().expect("flush request");
    }

    /// Collect exactly `want` bytes, or fail on the deadline.
    fn receive(&mut self, want: usize) -> Vec<u8> {
        let mut got = Vec::new();
        let deadline = Instant::now() + DEADLINE;
        while got.len() < want {
            let budget = deadline.saturating_duration_since(Instant::now());
            assert!(
                !budget.is_zero(),
                "timed out after {} bytes: {got:02X?}",
                got.len()
            );
            let chunk = self
                .rx
                .recv_timeout(budget)
                .unwrap_or_else(|_| panic!("no RTU response, have {got:02X?} of {want} bytes"));
            got.extend_from_slice(&chunk);
        }
        got.truncate(want);
        got
    }

    fn exchange(&mut self, request: &[u8], want: usize) -> Vec<u8> {
        self.send(request);
        self.receive(want)
    }

    /// Nothing may come back: used for the unsupported unit id and the corrupt
    /// frame, both of which RTU answers with silence rather than an exception.
    fn expect_silence(&mut self) {
        match self.rx.recv_timeout(Duration::from_millis(300)) {
            Ok(bytes) => panic!("expected silence, got {bytes:02X?}"),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => panic!("reader died"),
        }
    }
}

/// Minimal MBAP/TCP client, so the coexistence assertion does not depend on a
/// third-party Modbus crate.
struct TcpMaster {
    stream: std::net::TcpStream,
    transaction: u16,
}

impl TcpMaster {
    fn connect(addr: &str) -> Self {
        let stream = std::net::TcpStream::connect(addr).expect("connect modbus tcp");
        stream
            .set_read_timeout(Some(DEADLINE))
            .expect("read timeout");
        Self {
            stream,
            transaction: 0,
        }
    }

    fn read_holding(&mut self, unit: u8, address: u16, quantity: u16) -> Vec<u16> {
        self.transaction = self.transaction.wrapping_add(1);
        let t = self.transaction.to_be_bytes();
        let request = [
            t[0],
            t[1],
            0,
            0,
            0,
            6,
            unit,
            0x03,
            address.to_be_bytes()[0],
            address.to_be_bytes()[1],
            quantity.to_be_bytes()[0],
            quantity.to_be_bytes()[1],
        ];
        self.stream.write_all(&request).expect("tcp write");
        self.stream.flush().expect("tcp flush");
        let mut header = [0u8; 9];
        self.stream.read_exact(&mut header).expect("tcp response");
        assert_eq!(header[2..4], [0, 0], "protocol id");
        let byte_count = usize::from(header[8]);
        let mut data = vec![0u8; byte_count];
        self.stream.read_exact(&mut data).expect("tcp payload");
        data.chunks_exact(2)
            .map(|pair| u16::from_be_bytes([pair[0], pair[1]]))
            .collect()
    }
}

fn f32_from_words(words: [u16; 2]) -> f32 {
    f32::from_bits((u32::from(words[0]) << 16) | u32::from(words[1]))
}

#[test]
fn modbus_rtu_projects_the_model_and_coexists_with_tcp() {
    let dir = temp_dir("rtu");
    let pty = spawn_pty_pair(&dir);
    let slave_link = &pty.slave;
    let master_link = &pty.master;
    let path = write_project_at(&dir, &format!("\"{}\"", slave_link.display()), "none");

    let model = Model::load(&path).expect("tcp + rtu faces on one device must load");
    assert_eq!(model.drivers.len(), 2, "both faces configured");
    // `new` blocks until the tick thread has published its first snapshot, so the
    // declared defaults are already readable once it returns.
    let mut sim = SimulationHandle::new(std::sync::Arc::new(model.clone())).expect("simulation");
    let state = sim.state();

    let mut rtu = ModbusRtuServer::bind(&model, "mb_rtu").expect("bind rtu driver");
    assert_eq!(rtu.protocol(), "modbus-rtu");
    rtu.start(DriverCtx {
        state: state.clone(),
    })
    .expect("open the pty as an RTU slave");

    let mut tcp = ModbusServer::bind(&model, "mb_tcp").expect("bind tcp driver");
    tcp.start(DriverCtx {
        state: state.clone(),
    })
    .expect("start the tcp face");
    let tcp_addr = tcp.bind_addr().to_string();

    let mut master = RtuMaster::open(master_link);
    thread::sleep(Duration::from_millis(150));

    // R1: FC3 across two registers reads the f32 through the RTU face.
    assert_eq!(
        master.exchange(&[0x01, 0x03, 0x00, 0x00, 0x00, 0x02, 0xC4, 0x0B], 9),
        vec![0x01, 0x03, 0x04, 0x3F, 0xC0, 0x00, 0x00, 0xF6, 0x1B],
        "FC3 f32 read"
    );
    // FC3 on the u16 beside it, and FC4 on the input register block.
    assert_eq!(
        master.exchange(&[0x01, 0x03, 0x00, 0x02, 0x00, 0x01, 0x25, 0xCA], 7),
        vec![0x01, 0x03, 0x02, 0x00, 0x07, 0xF9, 0x86],
        "FC3 u16 read"
    );
    assert_eq!(
        master.exchange(&[0x01, 0x04, 0x00, 0x00, 0x00, 0x01, 0x31, 0xCA], 7),
        vec![0x01, 0x04, 0x02, 0x00, 0x15, 0x78, 0xFF],
        "FC4 read"
    );
    // FC1 reads the coil, initially off.
    assert_eq!(
        master.exchange(&[0x01, 0x01, 0x00, 0x00, 0x00, 0x01, 0xFD, 0xCA], 6),
        vec![0x01, 0x01, 0x01, 0x00, 0x51, 0x88],
        "FC1 read"
    );

    // R2: FC6 writes land in the model, and the read-back proves it.
    assert_eq!(
        master.exchange(&[0x01, 0x06, 0x00, 0x04, 0x12, 0x34, 0xC5, 0x7C], 8),
        vec![0x01, 0x06, 0x00, 0x04, 0x12, 0x34, 0xC5, 0x7C],
        "FC6 echo"
    );
    assert_eq!(
        state.value("dev1", "setpoint").map(|v| v.value),
        Some(Value::UInt(4660)),
        "FC6 write must reach the model"
    );
    assert_eq!(
        master.exchange(&[0x01, 0x03, 0x00, 0x04, 0x00, 0x01, 0xC5, 0xCB], 7),
        vec![0x01, 0x03, 0x02, 0x12, 0x34, 0xB5, 0x33],
        "FC3 read-back of the FC6 write"
    );

    // R3: FC16 writes a 32-bit value; a model step must not lose the write.
    assert_eq!(
        master.exchange(
            &[0x01, 0x10, 0x00, 0x06, 0x00, 0x02, 0x04, 0x41, 0xC8, 0x00, 0x00, 0xE6, 0x47],
            8
        ),
        vec![0x01, 0x10, 0x00, 0x06, 0x00, 0x02, 0xA1, 0xC9],
        "FC16 echo"
    );
    assert_eq!(
        master.exchange(&[0x01, 0x03, 0x00, 0x06, 0x00, 0x02, 0x24, 0x0A], 9),
        vec![0x01, 0x03, 0x04, 0x41, 0xC8, 0x00, 0x00, 0x6F, 0xF1],
        "FC16 write survives the source tick"
    );

    // R4: a rejected write maps to an exception, not to a normal echo.
    // `count` is a source-owned measurement, so FC6 on it is refused.
    assert_eq!(
        master.exchange(&[0x01, 0x06, 0x00, 0x02, 0x12, 0x34, 0x25, 0x7D], 5),
        vec![0x01, 0x86, 0x04, 0x43, 0xA3],
        "write to a read-only point"
    );
    assert_eq!(
        state.value("dev1", "count").map(|v| v.value),
        Some(Value::UInt(7)),
        "rejected write must not touch the model"
    );
    // An unmapped address is an illegal-data-address exception.
    assert_eq!(
        master.exchange(&[0x01, 0x03, 0x00, 0x64, 0x00, 0x01, 0xC5, 0xD5], 5),
        vec![0x01, 0x83, 0x02, 0xC0, 0xF1],
        "unmapped address"
    );

    // R5: a frame for a unit id this face does not map is ignored in silence
    // (D58: no broadcast, and answering only for mapped units).
    master.send(&[0x09, 0x03, 0x00, 0x00, 0x00, 0x02, 0xC5, 0x43]);
    master.expect_silence();

    // R6: a corrupt CRC is dropped, and the very next good frame still works —
    // the slave must not desynchronise.
    master.send(&[0x01, 0x03, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00]);
    master.expect_silence();
    assert_eq!(
        master.exchange(&[0x01, 0x03, 0x00, 0x02, 0x00, 0x01, 0x25, 0xCA], 7),
        vec![0x01, 0x03, 0x02, 0x00, 0x07, 0xF9, 0x86],
        "slave still usable after a bad CRC"
    );

    // R7: FC5 on the source-owned coil is refused, and FC5 on the client-owned
    // coil actuates it. Both are read back through FC1 over two coils at once.
    assert_eq!(
        master.exchange(&[0x01, 0x05, 0x00, 0x00, 0xFF, 0x00, 0x8C, 0x3A], 5),
        vec![0x01, 0x85, 0x04, 0x43, 0x53],
        "FC5 on a read-only coil"
    );
    assert_eq!(
        state.value("dev1", "coil").map(|v| v.value),
        Some(Value::Bool(false)),
        "rejected FC5 must not move the source-owned coil"
    );
    assert_eq!(
        master.exchange(&[0x01, 0x05, 0x00, 0x01, 0xFF, 0x00, 0xDD, 0xFA], 8),
        vec![0x01, 0x05, 0x00, 0x01, 0xFF, 0x00, 0xDD, 0xFA],
        "FC5 echo on the writable coil"
    );
    assert_eq!(
        state.value("dev1", "run_cmd").map(|v| v.value),
        Some(Value::Bool(true)),
        "FC5 write must reach the model"
    );
    assert_eq!(
        master.exchange(&[0x01, 0x01, 0x00, 0x00, 0x00, 0x02, 0xBD, 0xCB], 6),
        vec![0x01, 0x01, 0x01, 0x02, 0xD0, 0x49],
        "FC1 sees the FC5 write (coil1 set, coil0 clear)"
    );

    // R8: the RTU write is visible on the TCP face of the same device.
    let mut tcp_master = TcpMaster::connect(&tcp_addr);
    let words = tcp_master.read_holding(1, 4, 1);
    assert_eq!(words, vec![0x1234], "RTU write visible over TCP");
    let value_words = tcp_master.read_holding(1, 0, 2);
    assert!(
        (f32_from_words([value_words[0], value_words[1]]) - 1.5).abs() < 1e-6,
        "source value still projected over TCP: {value_words:?}"
    );

    // R9: a TCP write is visible to the model that the RTU face reads back.
    state
        .write("dev1", "sp_final", Value::Float(88.5), WriteSource::Rest)
        .expect("write through the unified path");
    assert_eq!(
        master.exchange(&[0x01, 0x03, 0x00, 0x06, 0x00, 0x02, 0x24, 0x0A], 9),
        vec![0x01, 0x03, 0x04, 0x42, 0xB1, 0x00, 0x00, 0xBE, 0x6C],
        "a write on the shared path shows up on the RTU face"
    );

    // R10: status reports the serial path plus link, and stop releases the port.
    let status = rtu.status();
    assert_eq!(status.state, simulator::driver::DriverState::Running);
    assert_eq!(status.protocol, "modbus-rtu");
    assert_eq!(status.model_version, 1);
    assert_eq!(status.devices, 1);
    assert_eq!(status.points, 7);
    let bind = status.bind.clone().expect("serial bind reported");
    assert!(
        bind.contains(&slave_link.to_string_lossy().to_string()) && bind.contains("9600 8N1"),
        "bind must name the device and frame: {bind}"
    );

    rtu.stop().expect("stop rtu");
    assert_eq!(rtu.status().state, simulator::driver::DriverState::Stopped);
    // Reopening proves the worker released the handle rather than leaking it.
    rtu.start(DriverCtx {
        state: state.clone(),
    })
    .expect("restart must re-open the freed port");
    assert_eq!(
        master.exchange(&[0x01, 0x03, 0x00, 0x02, 0x00, 0x01, 0x25, 0xCA], 7),
        vec![0x01, 0x03, 0x02, 0x00, 0x07, 0xF9, 0x86],
        "slave answers again after restart"
    );

    rtu.stop().expect("stop rtu again");
    tcp.stop().expect("stop tcp");
    sim.stop();
    let _ = fs::remove_dir_all(dir);
}

/// The RTU face is a first-class DriverManager instance (T4.1), so its serial
/// path must reach `config/status`, a serial-parameter change must be reported
/// as `restart-required`, and a port that cannot be opened must not take the
/// running faces down.
#[test]
fn rtu_face_joins_the_driver_manager_and_requires_restart() {
    let dir = temp_dir("lifecycle");
    let pty = spawn_pty_pair(&dir);
    let path = write_project_at(&dir, &format!("\"{}\"", pty.slave.display()), "none");
    let model = std::sync::Arc::new(Model::load(&path).expect("tcp + rtu faces must load"));

    let mut manager = DriverManager::start(model).expect("manager starts both modbus faces");
    assert!(manager.is_ready(), "both faces running means ready");

    let status = manager.config_status();
    let faces = status["drivers"].as_array().expect("driver array").clone();
    assert_eq!(faces.len(), 2, "one instance per face: {faces:?}");
    let rtu = faces
        .iter()
        .find(|face| face["protocol"] == "modbus-rtu")
        .expect("the rtu instance is reported by its face name");
    assert_eq!(rtu["id"], "mb_rtu");
    assert_eq!(rtu["state"], "running");
    assert_eq!(rtu["model_version"], 1);
    assert_eq!(rtu["points"], 7);
    // `bind` carries the serial device path plus the resolved frame, not a
    // host:port, so an operator can tell which line the face owns.
    let bind = rtu["bind"].as_str().expect("serial bind reported");
    assert!(
        bind.contains(&pty.slave.to_string_lossy().to_string()) && bind.contains("9600 8N1"),
        "config/status must show the device path and frame: {bind}"
    );
    assert_eq!(status["ready"], true);

    // A serial-link change cannot be applied in place: the line has to be
    // reopened at the new settings, so it is restart-required, and the restarted
    // instance reports the new frame.
    let mut retuned = manager.model().drivers["mb_rtu"].clone();
    retuned.options.insert(
        "baud".to_string(),
        serde_yaml::from_str("19200").expect("baud value"),
    );
    assert_eq!(
        manager
            .apply_driver_cfg("mb_rtu", retuned)
            .expect("apply the new link"),
        ApplyMode::Restart
    );
    assert_eq!(manager.model_version(), 2);
    assert!(manager.is_ready(), "the restart must bring the face back");
    let rtu = manager.config_status()["drivers"]
        .as_array()
        .expect("driver array")
        .iter()
        .find(|face| face["protocol"] == "modbus-rtu")
        .expect("rtu face still reported")
        .clone();
    let bind = rtu["bind"].as_str().expect("serial bind reported");
    assert!(
        bind.contains("19200 8N1"),
        "bind must follow the new link: {bind}"
    );

    // A change that touches neither bind, protocol, nor options is live.
    let mut described = manager.model().drivers["mb_rtu"].clone();
    described.description = Some("same line, new label".to_string());
    assert_eq!(
        manager
            .apply_driver_cfg("mb_rtu", described)
            .expect("apply the label"),
        ApplyMode::Live
    );
    assert_eq!(manager.model_version(), 3);

    // Pointing the face at a device that does not exist must fail the candidate
    // and keep the committed set running, with the old model version intact.
    let mut missing = manager.model().drivers["mb_rtu"].clone();
    missing.bind = Some(
        dir.join("no-such-serial-port")
            .to_string_lossy()
            .to_string(),
    );
    let error = manager
        .apply_driver_cfg("mb_rtu", missing)
        .expect_err("an unopenable line must be rejected");
    assert!(
        error.to_string().contains("open serial"),
        "rejection must name the failing open: {error}"
    );
    assert_eq!(
        manager.model_version(),
        3,
        "a rejected change must not bump"
    );
    assert!(
        manager.is_ready(),
        "the tcp face and the old rtu binding must still be running"
    );
    let faces = manager.config_status()["drivers"]
        .as_array()
        .expect("driver array")
        .clone();
    assert!(
        faces.iter().any(|face| face["protocol"] == "modbus"
            && face["state"] == "running"
            && face["model_version"] == 3),
        "the tcp face survives the rejected rtu change: {faces:?}"
    );
    assert!(
        faces.iter().all(|face| face["last_error"].is_null()),
        "no driver may carry a stale error after rollback: {faces:?}"
    );

    manager.stop();
    assert!(
        !manager.is_ready(),
        "a stopped manager must not report ready"
    );
    // Stopping released the handle, so a fresh manager can open the same line.
    let reopened = DriverManager::start(std::sync::Arc::new(
        Model::load(&path).expect("reload the committed config"),
    ))
    .expect("restart must re-open the freed serial device");
    assert!(reopened.is_ready());
    drop(reopened);
    let _ = fs::remove_dir_all(dir);
}

/// T6.14: the RTU face served over an explicit **8E1** frame. The config chain
/// (`parity: even` → `SerialLink` → `serialport::set_parity`) and the startup
/// description are exercised here with real request/response traffic, not just
/// parameter validation.
///
/// Honest scope note: a `socat` pty does not carry parity bits, so this cannot
/// prove "mismatched parity fails" — v1 said the same about its com0com pair
/// (`integration_rtu.rs` phase 2). What is proven is that an 8E1 slave opens,
/// advertises 8E1, and round-trips frames byte-identically to 8N1.
#[test]
fn modbus_rtu_serves_traffic_over_an_8e1_frame() {
    let dir = temp_dir("rtu-8e1");
    let pty = spawn_pty_pair(&dir);
    let path = write_project_at(&dir, &format!("\"{}\"", pty.slave.display()), "even");

    let model = Model::load(&path).expect("8e1 fixture must load");
    let mut sim = SimulationHandle::new(std::sync::Arc::new(model.clone())).expect("simulation");
    let state = sim.state();

    let mut rtu = ModbusRtuServer::bind(&model, "mb_rtu").expect("bind rtu driver");
    rtu.start(DriverCtx {
        state: state.clone(),
    })
    .expect("open the pty as an 8E1 RTU slave");

    // The link description the operator sees at startup must say 8E1.
    let bind = rtu.status().bind.expect("status bind");
    assert!(
        bind.contains("9600 8E1"),
        "status must advertise the configured frame: {bind}"
    );

    // Same pinned frames as the 8N1 case: parity is transparent to the PDU and
    // the CRC, so any drift in the config chain would show up as a mismatch.
    let mut master = RtuMaster::open(&pty.master);
    thread::sleep(Duration::from_millis(150));
    assert_eq!(
        master.exchange(&[0x01, 0x03, 0x00, 0x00, 0x00, 0x02, 0xC4, 0x0B], 9),
        vec![0x01, 0x03, 0x04, 0x3F, 0xC0, 0x00, 0x00, 0xF6, 0x1B],
        "FC3 f32 read over 8E1"
    );
    assert_eq!(
        master.exchange(&[0x01, 0x04, 0x00, 0x00, 0x00, 0x01, 0x31, 0xCA], 7),
        vec![0x01, 0x04, 0x02, 0x00, 0x15, 0x78, 0xFF],
        "FC4 read over 8E1"
    );
    // And a write still lands in the model over the 8E1 face.
    assert_eq!(
        master.exchange(&[0x01, 0x06, 0x00, 0x04, 0x00, 0x2A, 0x49, 0xD4], 8),
        vec![0x01, 0x06, 0x00, 0x04, 0x00, 0x2A, 0x49, 0xD4],
        "FC6 echo over 8E1"
    );
    assert_eq!(
        state.value("dev1", "setpoint").map(|v| v.value),
        Some(Value::UInt(42)),
        "the 8E1 write must reach the model"
    );

    let _ = rtu.stop();
    sim.stop();
    let _ = fs::remove_dir_all(dir);
}
