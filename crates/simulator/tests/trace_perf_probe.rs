//! LTM-12: trace off/on overhead probes on the raw-trace faces.
//!
//! Ignored by default — these are throughput measurements, not behaviour
//! assertions, and they are only meaningful on a release build:
//!
//! ```text
//!   cargo test -j 2 --release -p simulator --features "modbus,iec104,pmu" \
//!     --test trace_perf_probe -- --ignored --nocapture --test-threads=1
//! ```
//!
//! IEC104 has **no throughput probe here, deliberately**. Its slave gates the
//! monitor direction on the `push_ms` tick and on the k=12 window, so a GI per
//! request measures that cadence rather than the trace cost: an un-armed probe
//! stalled for minutes at ~0.25 CPU while waiting on the next push. Its raw
//! trace is covered behaviourally by `trace_iec104_e2e`; the numeric overhead on
//! that face is recorded as **not measured** in `docs/verification.md`.
//!
//! What each arm of a probe measures:
//!
//! * **trace off** is *not* free. Every frame still calls `dump`, which takes a
//!   read lock on the registry to discover the driver is not armed. That is the
//!   path every operator pays while tracing is disabled, so it is the baseline
//!   the feature must not regress.
//! * **trace on** adds hex formatting, the field `BTreeMap`, the ring push and an
//!   SSE publish attempt per frame.
//!
//! Rounds alternate off/on/off/on so thermal drift and page-cache effects hit both
//! arms equally, and each arm reports its own run-to-run spread. Every request is a
//! full client-visible round trip, so the number includes the socket rather than a
//! server-internal timer.
//!
//! Stated limits: one client, loopback, server and client in the same process, on a
//! machine that may be doing other things. These are **relative** costs for one
//! change, not absolute capacity figures for the product.

use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use sim_core::model::Model;
use simulator::driver::{DriverCtx, ProtocolDriver};
use simulator::driver_modbus::ModbusServer;
use simulator::observability::{Observability, TraceRegistry};
use simulator::pmu::server::spawn as spawn_pmu;
use simulator::pmu::types::{PmuCfg, PmuPhasor};
use simulator::SimulationHandle;

/// Requests per round. 2000 keeps a round short on release and well above the
/// noise floor of a single timing.
const REQUESTS_PER_ROUND: usize = 2000;
/// Off/on alternations. Three pairs is enough to see whether the delta is
/// stable; more would only cost wall-clock time.
const ROUNDS: usize = 3;

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "simulator-v2-trace-perf-{}-{name}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn project(dir: &Path, plant_id: &str, body: &str, devices: &str, driver: &str) -> PathBuf {
    let path = dir.join("plant.yaml");
    fs::write(
        &path,
        format!(
            r#"
version: 1
plant: {{ id: {plant_id} }}
simulation: {{ tick_ms: 20, clock: virtual, epoch_ms: 0 }}
rest: {{ enabled: false }}
device_types:
  bench:
    variables:
{body}
devices:
{devices}
drivers:
{driver}
"#
        ),
    )
    .unwrap();
    path
}

fn modbus_project(dir: &Path) -> PathBuf {
    project(
        dir,
        "perf-modbus",
        r#"      - { id: value, type: u16, kind: measurement, access: R, owner: source, default: 7,
          source: { constant: { value: 7 } },
          bindings: { modbus: { kind: input_register, address: 0 } } }"#,
        "  - { id: dev1, type: bench, bindings: { modbus: { unit_id: 1 } } }",
        r#"  mb1:
    protocol: modbus
    bind: "127.0.0.1:0"
    devices: [dev1]"#,
    )
}

fn pmu_project(dir: &Path) -> PathBuf {
    let path = dir.join("plant.yaml");
    fs::write(
        &path,
        r#"
version: 1
plant: { id: perf-pmu }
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

#[derive(Debug)]
struct Sample {
    reqs: usize,
    elapsed: Duration,
    latencies: Vec<Duration>,
}

impl Sample {
    fn reqs_per_sec(&self) -> f64 {
        self.reqs as f64 / self.elapsed.as_secs_f64()
    }

    fn percentile(&self, fraction: f64) -> Duration {
        let index = ((self.latencies.len() as f64 - 1.0) * fraction).round() as usize;
        self.latencies[index]
    }
}

fn mean(values: &[f64]) -> f64 {
    values.iter().sum::<f64>() / values.len() as f64
}

fn spread(values: &[f64]) -> f64 {
    let min = values.iter().cloned().fold(f64::INFINITY, f64::min);
    let max = values.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
    (max - min) / mean(values) * 100.0
}

fn report(label: &str, samples: &[Sample]) -> f64 {
    let rates: Vec<f64> = samples.iter().map(Sample::reqs_per_sec).collect();
    let p50: Vec<f64> = samples
        .iter()
        .map(|s| s.percentile(0.50).as_secs_f64() * 1_000.0)
        .collect();
    let p99: Vec<f64> = samples
        .iter()
        .map(|s| s.percentile(0.99).as_secs_f64() * 1_000.0)
        .collect();
    println!(
        "{label:>10}: {:>9.0} req/s (run spread {:.1}%)  p50 {:.3} ms  p99 {:.3} ms  rounds [{}]",
        mean(&rates),
        spread(&rates),
        mean(&p50),
        mean(&p99),
        rates
            .iter()
            .map(|value| format!("{value:.0}"))
            .collect::<Vec<_>>()
            .join(", ")
    );
    mean(&rates)
}

/// Drive `requests` round trips with the face armed or not, then return the sample.
fn measure(mut drive: impl FnMut(), trace: &TraceRegistry, driver_id: &str, armed: bool) -> Sample {
    if armed {
        trace.activate_for(driver_id, 600_000);
    } else {
        trace.deactivate(driver_id);
    }
    // Warm up: the first touches page in the code and the allocator.
    for _ in 0..50 {
        drive();
    }
    let mut latencies = Vec::with_capacity(REQUESTS_PER_ROUND);
    let started = Instant::now();
    for _ in 0..REQUESTS_PER_ROUND {
        let each = Instant::now();
        drive();
        latencies.push(each.elapsed());
    }
    let elapsed = started.elapsed();
    latencies.sort_unstable();
    trace.clear();
    Sample {
        reqs: REQUESTS_PER_ROUND,
        elapsed,
        latencies,
    }
}

fn summarize(face: &str, unit: &str, off_rate: f64, on_rate: f64) {
    println!(
        "{face}: arming the trace costs {:.1}% of throughput ({:.0} -> {:.0} {unit}/s)",
        (1.0 - on_rate / off_rate) * 100.0,
        off_rate,
        on_rate
    );
}

/// One FC=04 read. Reusing one connection per round is deliberate: the Modbus
/// accept loop polls on a 5 ms sleep, so a connection-per-request probe measures
/// that sleep (~5 ms p50, identical with and without tracing) instead of the cost
/// the trace adds.
fn modbus_roundtrip(stream: &mut TcpStream) {
    stream
        .write_all(&[
            0x00, 0x01, 0x00, 0x00, 0x00, 0x06, 0x01, 0x04, 0x00, 0x00, 0x00, 0x01,
        ])
        .unwrap();
    let mut header = [0u8; 7];
    stream.read_exact(&mut header).unwrap();
    let len = u16::from_be_bytes([header[4], header[5]]) as usize;
    let mut body = vec![0u8; len - 1];
    stream.read_exact(&mut body).unwrap();
    // One input register: 7-byte MBAP prefix + 4 payload bytes.
    assert_eq!(7 + body.len(), 11);
}

fn connect(bind: &str) -> TcpStream {
    let stream = TcpStream::connect(bind).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    stream
}

fn pick_pair() -> (u16, u16) {
    loop {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let mgmt = listener.local_addr().unwrap().port();
        drop(listener);
        if mgmt == u16::MAX {
            continue;
        }
        // PMU takes a mgmt/data pair and derives the second port as mgmt + 1.
        if std::net::TcpListener::bind(("127.0.0.1", mgmt + 1)).is_ok() {
            return (mgmt, mgmt + 1);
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

/// C37.118 command frame (get cfg = 0x0004).
fn pmu_cmd(idcode: &str, cmd: u16) -> Vec<u8> {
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

fn pmu_read_frame(sock: &mut TcpStream) -> Vec<u8> {
    let mut head = [0u8; 4];
    sock.read_exact(&mut head).unwrap();
    let size = u16::from_be_bytes([head[2], head[3]]) as usize;
    let mut frame = vec![0u8; size];
    frame[..4].copy_from_slice(&head);
    sock.read_exact(&mut frame[4..]).unwrap();
    frame
}

#[test]
#[ignore]
fn modbus_tcp_trace_off_on_overhead() {
    let dir = temp_dir("modbus");
    let path = modbus_project(&dir);
    let model = Arc::new(Model::load(&path).unwrap());
    let mut sim = SimulationHandle::new(model.clone()).unwrap();
    // Big enough that 2000 rounds x 2 frames never evict mid-run, so the measured
    // push cost never silently turns into an eviction cost.
    let observability = Observability::new(1_000_000);
    let trace = TraceRegistry::new(observability);
    sim.state().set_trace(trace.clone());
    let mut server = ModbusServer::bind(&model, "mb1").unwrap();
    server.start(DriverCtx { state: sim.state() }).unwrap();
    let bind = server.bind_addr().to_string();

    let mut off = Vec::new();
    let mut on = Vec::new();
    for _ in 0..ROUNDS {
        let bind = bind.clone();
        let mut stream = connect(&bind);
        off.push(measure(
            || modbus_roundtrip(&mut stream),
            &trace,
            "mb1",
            false,
        ));
        let bind = bind.clone();
        let mut stream = connect(&bind);
        on.push(measure(
            || modbus_roundtrip(&mut stream),
            &trace,
            "mb1",
            true,
        ));
    }
    let off_rate = report("off", &off);
    let on_rate = report("on", &on);
    summarize("modbus tcp", "req", off_rate, on_rate);

    let _ = server.stop();
    sim.stop();
    let _ = fs::remove_dir_all(dir);
}

/// PMU: one management command/answer round trip per request. The data pipe is
/// deliberately left alone — it streams at 25 fps whether or not a client asks, so
/// counting it would measure the frame rate rather than the trace cost.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore]
async fn pmu_trace_off_on_overhead() {
    let dir = temp_dir("pmu");
    let path = pmu_project(&dir);
    let model = Arc::new(Model::load(&path).unwrap());
    let mut sim = SimulationHandle::new(model).unwrap();
    let observability = Observability::new(1_000_000);
    let trace = TraceRegistry::new(observability);
    sim.state().set_trace(trace.clone());
    let (mgmt_port, data_port) = pick_pair();
    let mgmt_addr = format!("127.0.0.1:{mgmt_port}");
    let data_addr = format!("127.0.0.1:{data_port}");
    let cfg = PmuCfg {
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
    };
    let handle = spawn_pmu(
        sim.state(),
        cfg,
        mgmt_addr.parse().unwrap(),
        data_addr.parse().unwrap(),
        25,
        "pmu1".to_string(),
    )
    .await
    .expect("spawn the pmu substation");
    std::thread::sleep(Duration::from_millis(200));

    // The management pipe serves one master at a time (P8 serial acceptance), so
    // both arms reuse a single connection. Opening one per arm leaves the second
    // sitting in the backlog until its read timeout fires.
    let mut sock = connect(&mgmt_addr);
    let mut off = Vec::new();
    let mut on = Vec::new();
    for _ in 0..ROUNDS {
        off.push(measure(
            || {
                sock.write_all(&pmu_cmd("SIMPMU1", 0x0004)).unwrap();
                let frame = pmu_read_frame(&mut sock);
                assert!(frame.len() > 24, "get cfg must answer with a frame");
            },
            &trace,
            "pmu1",
            false,
        ));
        on.push(measure(
            || {
                sock.write_all(&pmu_cmd("SIMPMU1", 0x0004)).unwrap();
                let frame = pmu_read_frame(&mut sock);
                assert!(frame.len() > 24, "get cfg must answer with a frame");
            },
            &trace,
            "pmu1",
            true,
        ));
    }
    let off_rate = report("off", &off);
    let on_rate = report("on", &on);
    summarize("pmu mgmt", "cmd", off_rate, on_rate);

    handle.abort();
    sim.stop();
    let _ = fs::remove_dir_all(dir);
}
