//! LTM-9: PMU management/data pipe raw trace.

use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use sim_core::model::Model;
use simulator::observability::{LogQuery, Observability, TraceRegistry};
use simulator::pmu::server::spawn;
use simulator::pmu::types::{PmuCfg, PmuPhasor};
use simulator::SimulationHandle;

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "simulator-v2-trace-pmu-{}-{name}",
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
plant: { id: trace-pmu }
simulation: { tick_ms: 20, clock: virtual, epoch_ms: 0 }
rest: { enabled: false }
device_types:
  bench:
    variables:
      - { id: ua_re, type: f32, kind: measurement, access: R, owner: source, default: 100,
          source: { constant: { value: 100 } } }
      - { id: ua_im, type: f32, kind: measurement, access: R, owner: source, default: 0,
          source: { constant: { value: 0 } } }
devices:
  - { id: dev1, type: bench }
"#,
    )
    .unwrap();
    path
}

fn pmu_cfg() -> PmuCfg {
    PmuCfg {
        idcode: "SIMPMU1".into(),
        stn: "SIM-STN".into(),
        phasors: vec![PmuPhasor {
            name: "Ua".into(),
            re: "dev1.ua_re".into(),
            im: "dev1.ua_im".into(),
        }],
        freq: None,
        dfreq: None,
        analogs: Vec::new(),
        digitals: Vec::new(),
    }
}

fn pick_pair() -> (u16, u16) {
    loop {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let mgmt = listener.local_addr().unwrap().port();
        drop(listener);
        if mgmt == u16::MAX {
            continue;
        }
        let data = mgmt + 1;
        if std::net::TcpListener::bind(("127.0.0.1", data)).is_ok() {
            return (mgmt, data);
        }
    }
}

fn crc16(data: &[u8]) -> u16 {
    let mut crc = 0u16;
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

fn build_cmd(idcode: &str, cmd: u16) -> Vec<u8> {
    let mut frame = vec![0xAA, 0x43];
    frame.extend_from_slice(&24u16.to_be_bytes());
    let id = idcode.as_bytes();
    for index in 0..8 {
        frame.push(id.get(index).copied().unwrap_or(0));
    }
    frame.extend_from_slice(&0u32.to_be_bytes());
    frame.extend_from_slice(&0u32.to_be_bytes());
    frame.extend_from_slice(&cmd.to_be_bytes());
    let crc = crc16(&frame);
    frame.extend_from_slice(&crc.to_be_bytes());
    frame
}

fn read_frame(sock: &mut TcpStream) -> Vec<u8> {
    let mut head = [0u8; 4];
    sock.read_exact(&mut head).unwrap();
    let size = u16::from_be_bytes([head[2], head[3]]) as usize;
    let mut frame = vec![0u8; size];
    frame[..4].copy_from_slice(&head);
    sock.read_exact(&mut frame[4..]).unwrap();
    frame
}

struct Harness {
    sim: SimulationHandle,
    handle: Option<simulator::pmu::server::PmuHandle>,
    observability: Observability,
    trace: TraceRegistry,
    mgmt_addr: String,
    data_addr: String,
    dir: PathBuf,
}

impl Harness {
    async fn new(name: &str, active: bool) -> Self {
        let dir = temp_dir(name);
        let path = project(&dir);
        let model = Arc::new(Model::load(&path).unwrap());
        let sim = SimulationHandle::new(model).unwrap();
        let observability = Observability::new(128);
        let trace = TraceRegistry::new(observability.clone());
        sim.state().set_trace(trace.clone());
        if active {
            trace.activate_for("pmu1", 60_000);
        }
        let (mgmt, data) = pick_pair();
        let mgmt_addr = format!("127.0.0.1:{mgmt}");
        let data_addr = format!("127.0.0.1:{data}");
        let handle = spawn(
            sim.state(),
            pmu_cfg(),
            mgmt_addr.parse().unwrap(),
            data_addr.parse().unwrap(),
            25,
            "pmu1".to_string(),
        )
        .await
        .unwrap();
        tokio::time::sleep(Duration::from_millis(120)).await;
        Self {
            sim,
            handle: Some(handle),
            observability,
            trace,
            mgmt_addr,
            data_addr,
            dir,
        }
    }

    fn packets(&self, pipe: &str) -> Vec<simulator::observability::LogEntry> {
        self.observability
            .logs()
            .query(
                LogQuery {
                    target: Some("io_trace"),
                    ..LogQuery::default()
                },
                128,
            )
            .into_iter()
            .filter(|entry| entry.fields.get("pipe").map(String::as_str) == Some(pipe))
            .collect()
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        if let Some(handle) = self.handle.take() {
            handle.abort();
        }
        self.trace.clear();
        self.sim.stop();
        let _ = fs::remove_dir_all(&self.dir);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ltm_pmu_trace_captures_mgmt_and_data_pipe() {
    let h = Harness::new("active", true).await;
    let mut mgmt = TcpStream::connect(&h.mgmt_addr).unwrap();
    mgmt.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    mgmt.write_all(&build_cmd("SIMPMU1", 0x0004)).unwrap();
    let _ = read_frame(&mut mgmt);

    let mut data = TcpStream::connect(&h.data_addr).unwrap();
    data.set_read_timeout(Some(Duration::from_millis(500)))
        .unwrap();
    mgmt.write_all(&build_cmd("SIMPMU1", 0x0002)).unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut buf = [0u8; 4096];
    while Instant::now() < deadline {
        match data.read(&mut buf) {
            Ok(n) if n > 0 => break,
            Ok(_) => break,
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(error) => panic!("pmu data read: {error}"),
        }
    }
    tokio::time::sleep(Duration::from_millis(100)).await;

    let mgmt_packets = h.packets("mgmt");
    assert!(
        mgmt_packets
            .iter()
            .any(|entry| entry.fields.get("dir").map(String::as_str) == Some("rx")),
        "{mgmt_packets:#?}"
    );
    assert!(
        mgmt_packets
            .iter()
            .any(|entry| entry.fields.get("dir").map(String::as_str) == Some("tx")),
        "{mgmt_packets:#?}"
    );
    let data_packets = h.packets("data");
    assert!(
        data_packets
            .iter()
            .any(|entry| entry.fields.get("dir").map(String::as_str) == Some("tx")),
        "{data_packets:#?}"
    );
    assert!(mgmt_packets
        .iter()
        .all(|entry| entry.fields.get("driver_id").map(String::as_str) == Some("pmu1")));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ltm_pmu_trace_off_emits_no_packet() {
    let h = Harness::new("off", false).await;
    let mut mgmt = TcpStream::connect(&h.mgmt_addr).unwrap();
    mgmt.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    mgmt.write_all(&build_cmd("SIMPMU1", 0x0004)).unwrap();
    let _ = read_frame(&mut mgmt);
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert!(h.packets("mgmt").is_empty());
}
