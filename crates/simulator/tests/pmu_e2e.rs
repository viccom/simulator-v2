//! PMU substation e2e (GB/T 26865.2-2011 V3, T5.2): self-constructed frames
//! over both pipes, dynamic ports (mgmt = bound port, data = mgmt+1).
//!
//! The PmuSim third-party master is not in this workspace, so the interop
//! scenario is skipped (recorded in docs/verification.md); this test still
//! exercises the full wire contract with hand-built frames: CFG-1/CFG-2 layout
//! and body identity, DATA pacing/timestamps/channel projection, one-shot
//! trigger, CloseData silence, heartbeat echo, and the two-step CFG-2 rate
//! download with its NACK path.

use std::io::{ErrorKind, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};

use std::time::{Duration, Instant};

use sim_core::model::Model;
use sim_core::value::Value;
use simulator::driver::{DriverCtx, ProtocolDriver};
use simulator::pmu::PmuServer;
use simulator::simulation::SimulationHandle;

const MGMT_TIMEOUT: Duration = Duration::from_secs(3);

const SYNC_DATA: u16 = 0xAA03;
const SYNC_CFG1: u16 = 0xAA23;
const SYNC_CFG2: u16 = 0xAA33;
const SYNC_CMD: u16 = 0xAA43;

const CMD_CLOSE_DATA: u16 = 0x0001;
const CMD_OPEN_DATA: u16 = 0x0002;
const CMD_GET_CFG1: u16 = 0x0004;
const CMD_GET_CFG2: u16 = 0x0005;
const CMD_HEARTBEAT: u16 = 0x4000;
const CMD_CFG_DOWNLOAD: u16 = 0x8000;
const CMD_ACK: u16 = 0xE000;
const CMD_NACK: u16 = 0x2000;
const CMD_TRIGGER: u16 = 0xA000;

const STAT_TRIGGER: u16 = 0x0800;

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("simulator-v2-pmu-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

use std::fs;

fn write_project(dir: &Path, mgmt: &str) -> PathBuf {
    let path = dir.join("plant.yaml");
    fs::write(
        &path,
        format!(
            r#"
version: 1
plant: {{ id: pmu-bench }}
simulation: {{ tick_ms: 40, clock: virtual, epoch_ms: 0 }}
rest: {{ enabled: false }}
device_types:
  bench:
    variables:
      - {{ id: ua_re, type: f32, kind: measurement, access: R, owner: source, default: 100,
          source: {{ constant: {{ value: 100 }} }} }}
      - {{ id: ua_im, type: f32, kind: measurement, access: R, owner: source, default: 0,
          source: {{ constant: {{ value: 0 }} }} }}
      - {{ id: freq, type: f32, kind: measurement, access: R, owner: source, default: 50.02,
          source: {{ constant: {{ value: 50.02 }} }} }}
      - {{ id: rocof, type: f32, kind: measurement, access: R, owner: source, default: 0.12,
          source: {{ constant: {{ value: 0.12 }} }} }}
      - {{ id: an0, type: f32, kind: measurement, access: R, owner: source, default: 300,
          source: {{ constant: {{ value: 300 }} }} }}
      - {{ id: dg0, type: bool, kind: measurement, access: R, owner: source, default: true,
          source: {{ constant: {{ value: true }} }} }}
      - {{ id: dg1, type: bool, kind: measurement, access: R, owner: source, default: false,
          source: {{ constant: {{ value: false }} }} }}
      - {{ id: dg2, type: bool, kind: measurement, access: R, owner: source, default: true,
          source: {{ constant: {{ value: true }} }} }}
      - {{ id: dg3, type: bool, kind: measurement, access: R, owner: source, default: false,
          source: {{ constant: {{ value: false }} }} }}
devices:
  - {{ id: dev1, type: bench }}
drivers:
  pmu1:
    protocol: pmu
    bind: "{mgmt}"
    devices: [dev1]
    options:
      data_rate_fps: 25
      channels:
        idcode: SIMPMU1
        stn: SIM-STN
        phasors:
          - {{ name: Ua, re: dev1.ua_re, im: dev1.ua_im }}
        freq: dev1.freq
        dfreq: dev1.rocof
        analogs:
          - {{ name: Ua_an, point: dev1.an0 }}
        digitals:
          - {{ name: dg0, point: dev1.dg0 }}
          - {{ name: dg1, point: dev1.dg1 }}
          - {{ name: dg2, point: dev1.dg2 }}
          - {{ name: dg3, point: dev1.dg3 }}
"#
        ),
    )
    .unwrap();
    path
}

/// CRC-16/CCITT-XMODEM: poly 0x1021, init 0x0000, MSB-first. The test pins
/// itself against the public XMODEM check value before trusting any frame.
fn crc16(data: &[u8]) -> u16 {
    let mut crc: u16 = 0x0000;
    for &byte in data {
        crc ^= u16::from(byte) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 {
                (crc << 1) ^ 0x1021
            } else {
                crc << 1
            };
        }
    }
    crc
}

fn verify_frame(f: &[u8]) -> bool {
    f.len() >= 6
        && u16::from_be_bytes([f[2], f[3]]) as usize == f.len()
        && crc16(&f[..f.len() - 2]) == u16::from_be_bytes([f[f.len() - 2], f[f.len() - 1]])
}

fn build_cmd_as(idcode: &str, cmd: u16) -> Vec<u8> {
    let mut f = vec![0xAA, 0x43];
    f.extend_from_slice(&24u16.to_be_bytes());
    let id = idcode.as_bytes();
    for i in 0..8 {
        f.push(id.get(i).copied().unwrap_or(0));
    }
    f.extend_from_slice(&0u32.to_be_bytes());
    f.extend_from_slice(&0u32.to_be_bytes());
    f.extend_from_slice(&cmd.to_be_bytes());
    let crc = crc16(&f);
    f.extend_from_slice(&crc.to_be_bytes());
    f
}

fn u16_at(f: &[u8], i: usize) -> u16 {
    u16::from_be_bytes([f[i], f[i + 1]])
}

fn i16_at(f: &[u8], i: usize) -> i16 {
    i16::from_be_bytes([f[i], f[i + 1]])
}

fn u32_at(f: &[u8], i: usize) -> u32 {
    u32::from_be_bytes([f[i], f[i + 1], f[i + 2], f[i + 3]])
}

fn field_str(f: &[u8], at: usize, width: usize) -> String {
    let field = &f[at..at + width];
    let end = field.iter().position(|&b| b == 0).unwrap_or(width);
    String::from_utf8_lossy(&field[..end]).into_owned()
}

/// Read one SIZE-framed frame off the serialized management pipe.
fn read_frame(sock: &mut TcpStream, timeout: Duration) -> Vec<u8> {
    let deadline = Instant::now() + timeout;
    let mut head = [0u8; 4];
    read_exact_deadline(sock, &mut head, deadline);
    let size = u16::from_be_bytes([head[2], head[3]]) as usize;
    assert!(size >= 6, "impossible SIZE {size} on mgmt pipe");
    let mut frame = head.to_vec();
    frame.resize(size, 0);
    read_exact_deadline(sock, &mut frame[4..], deadline);
    frame
}

fn read_exact_deadline(sock: &mut TcpStream, out: &mut [u8], deadline: Instant) {
    let mut filled = 0;
    while filled < out.len() {
        if Instant::now() > deadline {
            panic!("read deadline hit with {filled}/{} bytes", out.len());
        }
        match sock.read(&mut out[filled..]) {
            Ok(0) => panic!("peer closed mid-frame ({filled}/{})", out.len()),
            Ok(n) => filled += n,
            Err(ref e) if e.kind() == ErrorKind::WouldBlock || e.kind() == ErrorKind::TimedOut => {}
            Err(e) => panic!("pmu read: {e}"),
        }
    }
}

fn collect_bytes(sock: &mut TcpStream, window: Duration, buf: &mut Vec<u8>) -> usize {
    let deadline = Instant::now() + window;
    let mut chunk = [0u8; 4096];
    let mut total = 0usize;
    while Instant::now() < deadline {
        match sock.read(&mut chunk) {
            Ok(0) => panic!("data pipe closed unexpectedly"),
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                total += n;
            }
            Err(ref e) if e.kind() == ErrorKind::WouldBlock || e.kind() == ErrorKind::TimedOut => {}
            Err(e) => panic!("pmu data read: {e}"),
        }
    }
    total
}

fn drain_frames(buf: &mut Vec<u8>) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    while buf.len() >= 4 {
        let size = u16::from_be_bytes([buf[2], buf[3]]) as usize;
        assert!(size >= 6, "garbage SIZE {size} in data-pipe stream");
        if buf.len() < size {
            break;
        }
        out.push(buf.drain(..size).collect());
    }
    out
}

/// Clone the substation's own CFG-1 answer into a master CFG-2 download body
/// with a new PERIOD (the reference master's auto-handshake shape).
fn cfg2_download_from(cfg1: &[u8], period: u16, cfg_period_at: usize) -> Vec<u8> {
    let mut f = cfg1.to_vec();
    f[1] = 0x33; // SYNC type nibble → CFG-2
    f[cfg_period_at..cfg_period_at + 2].copy_from_slice(&period.to_be_bytes());
    let n = f.len();
    f.truncate(n - 2);
    let crc = crc16(&f);
    f.extend_from_slice(&crc.to_be_bytes());
    assert!(verify_frame(&f));
    f
}

#[test]
fn pmu_substation_serves_cfg_data_and_rate_download() {
    // Pin the test-side CRC against the public XMODEM check value first.
    assert_eq!(crc16(b"123456789"), 0x31C3);

    let dir = temp_dir("e2e");
    // mgmt port 0 → dynamic; data = mgmt+1, read from the driver's status.
    // `127.0.0.1:0` would give the data pipe port 1 (privileged), so the mgmt
    // port is picked here: bind a scratch listener, read its port, drop it, and
    // configure mgmt with it — the data pipe is mgmt+1 by protocol rule.
    let mgmt_port = pick_free_pair();
    let path = write_project(&dir, &format!("127.0.0.1:{mgmt_port}"));
    let model = std::sync::Arc::new(Model::load(&path).expect("load"));
    let sim = SimulationHandle::new(model.clone()).expect("simulation");
    let mut sim = sim;

    let mut slave = PmuServer::bind(&model, "pmu1").expect("bind pmu");
    assert_eq!(slave.protocol(), "pmu");
    let mgmt_addr = slave.bind_addr().to_string();
    let data_addr = slave.data_addr().to_string();
    assert_ne!(mgmt_addr, data_addr, "dual pipe: mgmt + mgmt+1");
    let mgmt_port: u16 = mgmt_addr.rsplit(':').next().unwrap().parse().unwrap();
    let data_port: u16 = data_addr.rsplit(':').next().unwrap().parse().unwrap();
    assert_eq!(data_port, mgmt_port + 1);

    slave
        .start(DriverCtx { state: sim.state() })
        .expect("start pmu");
    // The driver's status reports the actual addresses.
    let bind = slave.status().bind.expect("status bind");
    assert!(
        bind.contains(&mgmt_addr) && bind.contains(&data_addr) && bind.contains("fps=25"),
        "status must report both pipes and the rate: {bind}"
    );

    let mut mgmt = TcpStream::connect(mgmt_addr.as_str()).expect("connect pmu mgmt");
    mgmt.set_read_timeout(Some(Duration::from_millis(50)))
        .unwrap();

    // S1: CFG-1 layout for this fixture (1 phasor + 1 analog + 4 digitals).
    mgmt.write_all(&build_cmd_as("SIMPMU1", CMD_GET_CFG1))
        .expect("send get-cfg1");
    let cfg1 = read_frame(&mut mgmt, MGMT_TIMEOUT);
    let cfg_len = 20 + 4 + 2 + 16 + 8 + 2 + 6 + 16 * 18 + 4 + 4 + 4 + 2 + 2 + 2;
    assert_eq!(cfg1.len(), cfg_len, "364-byte CFG body for this layout");
    assert_eq!(u16_at(&cfg1, 0), SYNC_CFG1);
    assert!(verify_frame(&cfg1));
    assert_eq!(field_str(&cfg1, 4, 8), "SIMPMU1");
    assert_eq!(u32_at(&cfg1, 20), 1_000_000, "TIME_BASE = µs");
    assert_eq!(u16_at(&cfg1, 24), 1, "NUM_PMU");
    assert_eq!(field_str(&cfg1, 26, 16), "SIM-STN");
    assert_eq!(u16_at(&cfg1, 50), 0, "FORMAT = rectangular int16");
    assert_eq!(u16_at(&cfg1, 52), 1, "PHNMR");
    assert_eq!(u16_at(&cfg1, 54), 1, "ANNMR");
    assert_eq!(u16_at(&cfg1, 56), 1, "4 digitals → one word");
    assert_eq!(field_str(&cfg1, 58, 16), "Ua");
    assert_eq!(field_str(&cfg1, 74, 16), "Ua_an");
    assert_eq!(field_str(&cfg1, 90, 16), "dg0");
    assert_eq!(u16_at(&cfg1, cfg_len - 4), 200, "PERIOD at 25 fps");

    // S1b: the unit words after CHNAM (T6.6). Offsets follow the same layout
    // arithmetic the length assertion above pins: header 20, TIME_BASE 4,
    // NUM_PMU 2, STN 16, IDCODE 8, FORMAT/PHNMR/ANNMR/DGNMR 8, CHNAM 18*16,
    // then PHUNIT/ANUNIT/DIGUNIT (4 bytes each), FNOM, PERIOD, CRC.
    // PHUNIT=volt(V), ANUNIT=100 000 (raw), DIGUNIT=0 (packed flags). The CFG
    // carries one unit word per channel, so this pins that the unit table is
    // present and in channel order rather than silently dropped.
    assert_eq!(u32_at(&cfg1, 346), 1, "PHUNIT word (V) at 346");
    assert_eq!(u32_at(&cfg1, 350), 100_000, "ANUNIT word at 350");
    assert_eq!(u32_at(&cfg1, 354), 0, "DIGUNIT word (packed flags) at 354");
    assert_eq!(u16_at(&cfg1, 358), 0x0001, "FNOM = 50 Hz at 358");

    // S2: CFG-2 shares the whole body (P6), only the SYNC differs.
    mgmt.write_all(&build_cmd_as("SIMPMU1", CMD_GET_CFG2))
        .expect("send get-cfg2");
    let cfg2 = read_frame(&mut mgmt, MGMT_TIMEOUT);
    assert_eq!(u16_at(&cfg2, 0), SYNC_CFG2);
    assert!(verify_frame(&cfg2));
    assert_eq!(&cfg1[2..cfg_len - 2], &cfg2[2..cfg_len - 2]);

    // S3: data pipe first, then OpenData → paced DATA frames.
    let mut data = TcpStream::connect(data_addr.as_str()).expect("connect pmu data");
    data.set_read_timeout(Some(Duration::from_millis(50)))
        .unwrap();
    mgmt.write_all(&build_cmd_as("SIMPMU1", CMD_OPEN_DATA))
        .expect("send open-data");
    let mut buf: Vec<u8> = Vec::new();
    collect_bytes(&mut data, Duration::from_millis(1300), &mut buf);
    let frames = drain_frames(&mut buf);
    assert!(
        (25..=35).contains(&frames.len()),
        "25 fps over 1.3 s ⇒ 25..=35 frames, got {}",
        frames.len()
    );
    let df_len = 36; // 20 header + STAT + re + im + FREQ + DFREQ + an + dg + CRC
    let mut prev_us: Option<u64> = None;
    for (k, f) in frames.iter().enumerate() {
        assert_eq!(f.len(), df_len, "frame #{k} length");
        assert_eq!(u16_at(f, 0), SYNC_DATA);
        assert!(verify_frame(f), "frame #{k} CRC");
        assert_eq!(u16_at(f, 20), 0, "frame #{k} STAT clean");
        assert_eq!(i16_at(f, 22), 100, "frame #{k} phasor re (const source)");
        assert_eq!(i16_at(f, 24), 0, "frame #{k} phasor im");
        assert_eq!(i16_at(f, 26), 20, "frame #{k} FREQ: (50.02−50)×1000");
        assert_eq!(i16_at(f, 28), 12, "frame #{k} DFREQ: 0.12×100");
        assert_eq!(i16_at(f, 30), 300, "frame #{k} analog");
        assert_eq!(u16_at(f, 32), 0b0101, "frame #{k} digitals dg0..dg3");
        let soc = u32_at(f, 12);
        let fracsec = u32_at(f, 16);
        assert!(soc > 0, "frame #{k} SOC unix-anchored");
        let us = u64::from(soc) * 1_000_000 + u64::from(fracsec);
        if let Some(p) = prev_us {
            assert_eq!(us.saturating_sub(p), 40_000, "frame #{k} pacing");
        }
        prev_us = Some(us);
    }

    // S4: one-shot trigger — exactly one STAT 0x0800 frame.
    mgmt.write_all(&build_cmd_as("SIMPMU1", CMD_TRIGGER))
        .expect("send trigger");
    collect_bytes(&mut data, Duration::from_millis(600), &mut buf);
    let post = drain_frames(&mut buf);
    assert!(!post.is_empty(), "stream keeps flowing after a trigger");
    let triggered = post
        .iter()
        .filter(|f| u16_at(f, 20) == STAT_TRIGGER)
        .count();
    assert_eq!(triggered, 1, "exactly one triggered frame");

    // S5: CloseData → byte-silent data pipe.
    mgmt.write_all(&build_cmd_as("SIMPMU1", CMD_CLOSE_DATA))
        .expect("send close-data");
    collect_bytes(&mut data, Duration::from_millis(200), &mut buf);
    drain_frames(&mut buf);
    let quiet = collect_bytes(&mut data, Duration::from_millis(400), &mut buf);
    assert_eq!(quiet, 0, "data pipe leaked {quiet} B after CloseData");

    // S6: heartbeat echo.
    mgmt.write_all(&build_cmd_as("SIMPMU1", CMD_HEARTBEAT))
        .expect("send heartbeat");
    let echo = read_frame(&mut mgmt, MGMT_TIMEOUT);
    assert_eq!(echo.len(), 24);
    assert_eq!(u16_at(&echo, 0), SYNC_CMD);
    assert!(verify_frame(&echo));
    assert_eq!(u16_at(&echo, 20), CMD_HEARTBEAT);

    // S7: two-step CFG download retunes the rate; PERIOD 0 is NACKed.
    mgmt.write_all(&build_cmd_as("SIMPMU1", CMD_CFG_DOWNLOAD))
        .expect("send cfg-download announcement");
    let ack = read_frame(&mut mgmt, MGMT_TIMEOUT);
    assert_eq!(u16_at(&ack, 20), CMD_ACK, "announcement must be ACKed");
    mgmt.write_all(&cfg2_download_from(&cfg1, 50, cfg_len - 4))
        .expect("send cfg-2 body");
    let ack = read_frame(&mut mgmt, MGMT_TIMEOUT);
    assert_eq!(u16_at(&ack, 20), CMD_ACK, "legal download must be accepted");
    mgmt.write_all(&build_cmd_as("SIMPMU1", CMD_GET_CFG2))
        .expect("re-query cfg-2");
    let cfg2_new = read_frame(&mut mgmt, MGMT_TIMEOUT);
    assert_eq!(
        u16_at(&cfg2_new, cfg_len - 4),
        50,
        "post-download CFG must reflect 100 fps"
    );
    mgmt.write_all(&cfg2_download_from(&cfg1, 0, cfg_len - 4))
        .expect("send cfg-2 body with PERIOD 0");
    let nack = read_frame(&mut mgmt, MGMT_TIMEOUT);
    assert_eq!(u16_at(&nack, 20), CMD_NACK, "PERIOD 0 must be refused");

    // S8: own OpenData resumes at the downloaded 100 fps.
    mgmt.write_all(&build_cmd_as("SIMPMU1", CMD_OPEN_DATA))
        .expect("send own open-data");
    collect_bytes(&mut data, Duration::from_millis(600), &mut buf);
    let resumed = drain_frames(&mut buf);
    assert!(
        resumed.len() >= 40,
        "600 ms at 100 fps ⇒ ~60 frames, got {}",
        resumed.len()
    );
    let mut prev_us: Option<u64> = None;
    for (k, f) in resumed.iter().enumerate() {
        assert_eq!(f.len(), df_len);
        assert!(verify_frame(f));
        let us = u64::from(u32_at(f, 12)) * 1_000_000 + u64::from(u32_at(f, 16));
        if let Some(p) = prev_us {
            assert_eq!(us.saturating_sub(p), 10_000, "resumed frame #{k} pacing");
        }
        prev_us = Some(us);
    }

    // S9: stop releases both pipes; restart reopens them.
    slave.stop().expect("stop pmu");
    assert_eq!(
        slave.status().state,
        simulator::driver::DriverState::Stopped
    );
    drop(mgmt);
    drop(data);
    slave
        .start(DriverCtx { state: sim.state() })
        .expect("restart reopens the pipes");
    let mut mgmt2 = TcpStream::connect(slave.bind_addr()).expect("reconnect mgmt");
    mgmt2
        .set_read_timeout(Some(Duration::from_millis(50)))
        .unwrap();
    mgmt2
        .write_all(&build_cmd_as("SIMPMU1", CMD_GET_CFG1))
        .expect("send get-cfg1 after restart");
    let cfg1_again = read_frame(&mut mgmt2, MGMT_TIMEOUT);
    assert_eq!(
        u16_at(&cfg1_again, 0),
        SYNC_CFG1,
        "serves again after restart"
    );

    slave.stop().expect("stop pmu again");
    sim.stop();
    let _ = fs::remove_dir_all(dir);
    let _ = Value::Bool(false); // keep the Value import referenced for doc parity
}

fn pick_free_pair() -> u16 {
    for _ in 0..100 {
        let mgmt = std::net::TcpListener::bind("127.0.0.1:0").expect("pick mgmt port");
        let port = mgmt.local_addr().unwrap().port();
        if port == u16::MAX {
            continue;
        }
        if let Ok(data) = std::net::TcpListener::bind(("127.0.0.1", port + 1)) {
            drop(data);
            drop(mgmt);
            return port;
        }
    }
    panic!("could not find a free PMU mgmt/data port pair");
}
