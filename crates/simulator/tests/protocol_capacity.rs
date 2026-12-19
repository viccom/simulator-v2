//! T8.2 capacity probes for the PLC faces (S7comm, MELSEC MC, FINS) on a
//! 100k-point plant. Ignored by default: they take seconds, pin a core and
//! need a release build plus a fixture from `scripts/capacity-bench/`.
//!
//!   SIM_CAP_FIXTURE=/tmp/simcap/t82-s7.yaml \
//!     cargo test -j 2 --release -p simulator --features full \
//!       --test protocol_capacity -- --ignored --nocapture s7_100k_sweep
//!
//! Every probe reads the whole plant in client-sized batches for
//! `SIM_CAP_SECONDS` (default 20 s) and reports read throughput, whole-plant
//! sweep time and tokio-worker CPU / RSS / threads / fds. The clients are the
//! same third-party crates the e2e suites use, so the number includes the
//! full round trip rather than a server-internal timer. Client and server run
//! in one process, so the CPU figure is whole-process.

use std::fs;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use omron_fins::{Client as FinsClient, ClientConfig as FinsConfig, MemoryArea, MultiReadSpec};
use plc_comm_slmp::{
    SlmpAddress, SlmpClient, SlmpConnectionOptions, SlmpPlcProfile, SlmpTargetAddress,
    SlmpTransportMode,
};
use snap7_client::proto::s7::header::{Area, TransportSize};
use snap7_client::{ConnectParams, MultiReadItem, S7Client};

use sim_core::model::Model;
use simulator::driver::{DriverCtx, ProtocolDriver};
use simulator::fins::FinsServer;
use simulator::melsec::MelsecServer;
use simulator::s7::S7Server;
use simulator::SimulationHandle;

const DEVICES: u32 = 1000;
const POINTS: u32 = 100;

fn fixture() -> PathBuf {
    let path = std::env::var("SIM_CAP_FIXTURE").expect("set SIM_CAP_FIXTURE");
    PathBuf::from(path)
}

/// The S7/MELSEC/FINS servers report their *configured* bind, so a `:0`
/// fixture address never tells the client where to connect. Pick a free port
/// and write it into the driver's bind before binding (same approach as the
/// e2e suites).
fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn load_with_port(driver_id: &str, port: u16) -> Arc<Model> {
    let mut model = Model::load(fixture()).unwrap();
    model.drivers.get_mut(driver_id).unwrap().bind = Some(format!("127.0.0.1:{port}"));
    Arc::new(model)
}

fn seconds() -> Duration {
    Duration::from_secs(
        std::env::var("SIM_CAP_SECONDS")
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or(20),
    )
}

fn rss_mib(pid: u32) -> u64 {
    for line in fs::read_to_string(format!("/proc/{pid}/status"))
        .unwrap()
        .lines()
    {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            return rest
                .trim()
                .split(' ')
                .next()
                .unwrap()
                .parse::<u64>()
                .unwrap()
                / 1024;
        }
    }
    0
}

fn counts(pid: u32) -> (usize, usize) {
    let threads = fs::read_dir(format!("/proc/{pid}/task")).unwrap().count();
    let fds = fs::read_dir(format!("/proc/{pid}/fd")).unwrap().count();
    (threads, fds)
}

fn thread_cpu(pid: u32, tid: u32) -> f64 {
    let stat = fs::read_to_string(format!("/proc/{pid}/task/{tid}/schedstat")).unwrap();
    let run_ns: u64 = stat.split(' ').next().unwrap().parse().unwrap();
    run_ns as f64 / 1e9
}

/// Summed CPU seconds of every thread in the process (client and server share
/// it, and several faces run on plain std threads rather than tokio workers).
fn process_cpu(pid: u32) -> f64 {
    let mut total = 0.0;
    for entry in fs::read_dir(format!("/proc/{pid}/task")).unwrap() {
        let task = entry.unwrap().path();
        if let Some(tid) = task.file_name().unwrap().to_str().unwrap().parse().ok() {
            total += thread_cpu(pid, tid);
        }
    }
    total
}

struct Sampler {
    pid: u32,
    started: Instant,
    cpu0: f64,
    rss0: u64,
    counts0: (usize, usize),
}

impl Sampler {
    fn start() -> Self {
        let pid = std::process::id();
        Self {
            pid,
            started: Instant::now(),
            cpu0: process_cpu(pid),
            rss0: rss_mib(pid),
            counts0: counts(pid),
        }
    }

    fn report(&self, label: &str, reads: u64, sweeps: u64) {
        let elapsed = self.started.elapsed().as_secs_f64();
        let cpu = process_cpu(self.pid) - self.cpu0;
        println!(
            "{label}: reads={reads} sweeps={sweeps} in {elapsed:.1}s = {:.0} reads/s; plant sweep {:.1} ms; \
             process cpu={:.1}% of one core (client+server); rss {} -> {} MiB; threads/fds {:?} -> {:?}",
            reads as f64 / elapsed,
            elapsed * 1000.0 / sweeps.max(1) as f64,
            cpu / elapsed * 100.0,
            self.rss0,
            rss_mib(self.pid),
            self.counts0,
            counts(self.pid)
        );
    }
}

/// Word width of the fixture's variable type sequence (every 4th is u16).
fn words_of(index: u32) -> u16 {
    if index % POINTS % 4 == 0 {
        1
    } else {
        2
    }
}

// ---------------------------------------------------------------- S7

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "capacity probe: needs SIM_CAP_FIXTURE and a release build"]
async fn s7_100k_sweep() {
    let port = free_port();
    let model = load_with_port("s7_1", port);
    let mut sim = SimulationHandle::new(model.clone()).unwrap();
    let mut server = S7Server::bind(&model, "s7_1").unwrap();
    server.start(DriverCtx { state: sim.state() }).unwrap();
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    tokio::time::sleep(Duration::from_millis(300)).await;

    let client = S7Client::connect(addr, ConnectParams::default())
        .await
        .unwrap();

    // 20 items per PDU (Siemens limit); each item is one device's whole DB,
    // laid out by the fixture at a 4-byte stride = 400 bytes.
    const PER_PDU: u32 = 20;
    let pdus: Vec<Vec<MultiReadItem>> = (0..DEVICES / PER_PDU)
        .map(|batch| {
            (0..PER_PDU)
                .map(|slot| {
                    let db = batch * PER_PDU + slot + 1;
                    MultiReadItem {
                        area: Area::DataBlock,
                        db_number: db as u16,
                        start: 0,
                        length: 400,
                        transport: TransportSize::Byte,
                    }
                })
                .collect()
        })
        .collect();

    for items in &pdus {
        client.read_multi_vars(items).await.unwrap();
    }
    let sampler = Sampler::start();
    let mut reads = 0u64;
    let mut sweeps = 0u64;
    while sampler.started.elapsed() < seconds() {
        for items in &pdus {
            for value in client.read_multi_vars(items).await.unwrap() {
                assert_eq!(value.len(), 400);
                reads += u64::from(POINTS);
            }
        }
        sweeps += 1;
    }
    sampler.report("S7 100k sweep", reads, sweeps);
    let _ = server.stop();
    sim.stop();
}

// -------------------------------------------------------------- MELSEC

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "capacity probe: needs SIM_CAP_FIXTURE and a release build"]
async fn melsec_100k_sweep() {
    let port = free_port();
    let model = load_with_port("melsec_1", port);
    let mut sim = SimulationHandle::new(model.clone()).unwrap();
    let mut server = MelsecServer::bind(&model, "melsec_1").unwrap();
    server.start(DriverCtx { state: sim.state() }).unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;

    let options = SlmpConnectionOptions::new(
        "127.0.0.1",
        port,
        SlmpTransportMode::Tcp,
        SlmpTargetAddress::default(),
        SlmpPlcProfile::QnU,
    )
    .unwrap();
    let client = SlmpClient::connect(options).await.unwrap();

    // The fixture packs point `index` at D index*2, so the whole plant is the
    // contiguous range D0..D199_999. 960 words is the 3E batch limit, so one
    // sweep is 209 requests (208 x 960 words + one 320-word tail).
    let total_words = DEVICES * POINTS * 2;
    let requests: Vec<(u32, u16)> = (0..total_words)
        .step_by(960)
        .map(|head| (head, (total_words - head).min(960) as u16))
        .collect();

    for (head, len) in &requests {
        let address = SlmpAddress::parse(&format!("D{head}"), SlmpPlcProfile::QnU).unwrap();
        client.read_words(address, *len).await.unwrap();
    }
    let sampler = Sampler::start();
    let mut reads = 0u64;
    let mut sweeps = 0u64;
    while sampler.started.elapsed() < seconds() {
        for (head, len) in &requests {
            let address = SlmpAddress::parse(&format!("D{head}"), SlmpPlcProfile::QnU).unwrap();
            let words = client.read_words(address, *len).await.unwrap();
            assert_eq!(words.len(), *len as usize);
            reads += u64::from(*len) / 2;
        }
        sweeps += 1;
    }
    sampler.report("MELSEC 100k sweep", reads, sweeps);
    let _ = server.stop();
    sim.stop();
}

// ----------------------------------------------------------------- FINS

/// Address of point `index` inside FINS node 1 (200 devices x 100 points),
/// replicating the fixture's DM-then-CIO packing.
fn fins_address(index: u32) -> (MemoryArea, u16) {
    let mut dm = 0u16;
    let mut cio = 0u16;
    for point in 0..=index {
        let cost = words_of(point);
        let fits_dm = dm.saturating_add(cost) <= 32_768;
        if point == index {
            return if fits_dm {
                (MemoryArea::DM, dm)
            } else {
                (MemoryArea::CIO, cio)
            };
        }
        if fits_dm {
            dm += cost;
        } else {
            cio += cost;
        }
    }
    unreachable!()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "capacity probe: needs SIM_CAP_FIXTURE and a release build"]
async fn fins_100k_sweep() {
    let port = free_port();
    let model = load_with_port("fins_1", port);
    let mut sim = SimulationHandle::new(model.clone()).unwrap();
    // The fixture declares one driver per FINS node (five); every node is the
    // same image code path, so the probe binds node 1 only.
    let mut server = FinsServer::bind(&model, "fins_1").unwrap();
    server.start(DriverCtx { state: sim.state() }).unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;

    let client =
        FinsClient::new(FinsConfig::new(Ipv4Addr::LOCALHOST, 1, 1).with_port(port)).unwrap();

    // One multi-read per device: 100 single-point items (0101 has no batch
    // limit beyond the PDU, and the image is sparse).
    let requests: Vec<Vec<MultiReadSpec>> = (0..200u32)
        .map(|device| {
            (0..POINTS)
                .map(|point| {
                    let (area, address) = fins_address(device * POINTS + point);
                    MultiReadSpec {
                        area,
                        address,
                        bit: None,
                    }
                })
                .collect()
        })
        .collect();

    for specs in &requests {
        client.read_multiple(specs).unwrap();
    }
    let sampler = Sampler::start();
    let mut reads = 0u64;
    let mut sweeps = 0u64;
    while sampler.started.elapsed() < seconds() {
        for specs in &requests {
            reads += client.read_multiple(specs).unwrap().len() as u64;
        }
        sweeps += 1;
    }
    sampler.report("FINS node-1 20k sweep", reads, sweeps);
    let _ = server.stop();
    sim.stop();
}

// ------------------------------------------------------------------ EIP

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "capacity probe: needs SIM_CAP_FIXTURE and a release build"]
async fn eip_100k_tag_reads() {
    use rust_ethernet_ip::EipClient;

    // EIP's explicit bind is `bind`; the I/O face binds its own ports, so the
    // fixture's `:0` is fine for the I/O listener but not for the client.
    let port = free_port();
    let mut model = Model::load(fixture()).unwrap();
    let driver = model.drivers.get_mut("eip_1").unwrap();
    driver.bind = Some(format!("127.0.0.1:{port}"));
    driver.options.remove("io_tcp_bind");
    driver.options.remove("io_udp_bind");
    let model = Arc::new(model);
    let mut sim = SimulationHandle::new(model.clone()).unwrap();
    let mut server = simulator::eip::EipServer::bind(&model, "eip_1").unwrap();
    server.start(DriverCtx { state: sim.state() }).unwrap();
    // The plant ticks once a second; before the first tick every point is
    // Null and the faces answer "no value".
    tokio::time::sleep(Duration::from_millis(1200)).await;

    // The third-party client reads one tag per request (there is no batch
    // read), so the figure is a request rate over the whole tag table.
    let mut client = EipClient::connect(&format!("127.0.0.1:{port}"))
        .await
        .expect("eip connect");
    let tags: Vec<String> = (0..DEVICES * POINTS)
        .map(|index| format!("dev_{:05}_p{:04}", index / POINTS, index % POINTS))
        .collect();
    for tag in &tags[..100] {
        client.read_tag(tag).await.expect("warm-up read");
    }

    let sampler = Sampler::start();
    let mut reads = 0u64;
    let mut sweeps = 0u64;
    while sampler.started.elapsed() < seconds() {
        for tag in &tags {
            client.read_tag(tag).await.expect("tag read");
            reads += 1;
        }
        sweeps += 1;
    }
    sampler.report("EIP 100k single-tag reads", reads, sweeps);
    let _ = server.stop();
    sim.stop();
}

// ----------------------------------------------------------------- DLMS

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "capacity probe: needs SIM_CAP_FIXTURE and a release build"]
async fn dlms_100k_register_reads() {
    use dlms_cosem_kit::client::{Client, ClientConfig};
    use dlms_cosem_kit::obis::Obis;
    use dlms_cosem_kit::security::{KeyRing, OsRandom, RustCryptoProvider};
    use dlms_cosem_kit::transport::WrapperTransport;
    use dlms_cosem_kit::xdlms::AttributeDescriptor;

    let port = free_port();
    let model = load_with_port("dlms_1", port);
    let mut sim = SimulationHandle::new(model.clone()).unwrap();
    let mut server = simulator::dlms::DlmsDriver::bind(&model, "dlms_1").unwrap();
    server.start(DriverCtx { state: sim.state() }).unwrap();
    tokio::time::sleep(Duration::from_millis(1200)).await;

    let link = WrapperTransport::connect(&format!("127.0.0.1:{port}"), 0x10, 0x01)
        .expect("wrapper connect");
    type PlainClient = Client<WrapperTransport, RustCryptoProvider<OsRandom>>;
    let mut client: PlainClient = Client::connect(
        link,
        ClientConfig::default(),
        RustCryptoProvider::os(KeyRing::default()),
    )
    .expect("association");

    // One register per request: the realistic shape for a polling master.
    let obis = |index: u32| {
        Obis::new(
            0,
            0,
            (1 + index / 65_536) as u8,
            ((index / 256) % 256) as u8,
            (index % 256) as u8,
            255,
        )
    };
    for index in 0..100u32 {
        client
            .get(AttributeDescriptor::new(3, obis(index), 2))
            .expect("warm-up get");
    }
    let sampler = Sampler::start();
    let mut reads = 0u64;
    let mut sweeps = 0u64;
    while sampler.started.elapsed() < seconds() {
        for index in 0..DEVICES * POINTS {
            client
                .get(AttributeDescriptor::new(3, obis(index), 2))
                .expect("get");
            reads += 1;
        }
        sweeps += 1;
    }
    sampler.report("DLMS 100k single-register reads", reads, sweeps);
    let _ = client.disconnect().ok();
    let _ = server.stop();
    sim.stop();
}

// ---------------------------------------------------------------- DLT645

fn dlt645_frame(addr: [u8; 6], control: u8, data: &[u8]) -> Vec<u8> {
    let mut out = vec![0xFE; 4];
    out.push(0x68);
    out.extend_from_slice(&addr);
    out.push(0x68);
    out.push(control);
    out.push(data.len() as u8);
    for byte in data {
        out.push(byte.wrapping_add(0x33));
    }
    let checksum = out[4..]
        .iter()
        .fold(0u8, |sum, byte| sum.wrapping_add(*byte));
    out.push(checksum);
    out.push(0x16);
    out
}

fn dlt645_take_frame(buf: &mut Vec<u8>) -> Option<(u8, Vec<u8>)> {
    let start = buf.iter().position(|&byte| byte == 0x68)?;
    if start > 0 {
        buf.drain(..start);
    }
    if buf.len() < 12 || buf[7] != 0x68 {
        if buf.len() < 12 {
            return None;
        }
        buf.drain(..1);
        return dlt645_take_frame(buf);
    }
    let len = usize::from(buf[9]);
    let total = 10 + len + 2;
    if buf.len() < total {
        return None;
    }
    let control = buf[8];
    let data = buf[10..10 + len]
        .iter()
        .map(|byte| byte.wrapping_sub(0x33))
        .collect();
    buf.drain(..total);
    Some((control, data))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "capacity probe: needs SIM_CAP_FIXTURE and a release build"]
async fn dlt645_di_reads() {
    use std::io::{Read, Write};

    let port = free_port();
    let model = load_with_port("dlt645_1", port);
    let mut sim = SimulationHandle::new(model.clone()).unwrap();
    let mut server = simulator::dlt645::Dlt645Server::bind(&model, "dlt645_1").unwrap();
    server.start(DriverCtx { state: sim.state() }).unwrap();
    tokio::time::sleep(Duration::from_millis(1200)).await;

    // The fixture maps the 9,152 energy DIs (di2 0..=10, di1 0..=63,
    // di0 0..=12) in order, one per point.
    let dis: Vec<[u8; 4]> = (0..11u32)
        .flat_map(|di2| {
            (0..64u32).flat_map(move |di1| {
                (0..13u32).map(move |di0| {
                    [
                        di0 as u8, di1 as u8, di2 as u8, 0x00, // wire order DI0..DI3
                    ]
                })
            })
        })
        .collect();

    let mut stream = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream.set_nodelay(true).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_millis(500)))
        .unwrap();
    let station = [0x11u8; 6];
    let mut buf = Vec::new();
    let mut exchange = |stream: &mut std::net::TcpStream, di: &[u8; 4]| -> Vec<u8> {
        stream.write_all(&dlt645_frame(station, 0x11, di)).unwrap();
        loop {
            if let Some((control, data)) = dlt645_take_frame(&mut buf) {
                assert_eq!(control, 0x91, "normal read response");
                return data;
            }
            let mut chunk = [0u8; 1024];
            let read = stream.read(&mut chunk).expect("read reply");
            assert!(read > 0, "slave closed the connection");
            buf.extend_from_slice(&chunk[..read]);
        }
    };
    for di in &dis[..100] {
        exchange(&mut stream, di);
    }
    let sampler = Sampler::start();
    let mut reads = 0u64;
    let mut sweeps = 0u64;
    while sampler.started.elapsed() < seconds() {
        for di in &dis {
            let data = exchange(&mut stream, di);
            assert_eq!(data.len(), 8, "DI + 4-byte BCD energy");
            reads += 1;
        }
        sweeps += 1;
    }
    sampler.report("DLT645 9152-DI reads", reads, sweeps);
    let _ = server.stop();
    sim.stop();
}

// ------------------------------------------------------------------ PMU

fn pmu_cmd(idcode: &str, cmd: u16) -> Vec<u8> {
    let mut f = vec![0xAA, 0x43];
    f.extend_from_slice(&24u16.to_be_bytes());
    let id = idcode.as_bytes();
    for i in 0..8 {
        f.push(id.get(i).copied().unwrap_or(0));
    }
    f.extend_from_slice(&[0; 8]);
    f.extend_from_slice(&cmd.to_be_bytes());
    let crc = pmu_crc(&f);
    f.extend_from_slice(&crc.to_be_bytes());
    f
}

fn pmu_crc(data: &[u8]) -> u16 {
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

#[test]
#[ignore = "capacity probe: needs SIM_CAP_FIXTURE and a release build"]
fn pmu_2000_phasor_stream() {
    use std::io::{Read, Write};

    let mut mgmt_port = 0;
    for _ in 0..100 {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        if port != u16::MAX && std::net::TcpListener::bind(("127.0.0.1", port + 1)).is_ok() {
            mgmt_port = port;
            break;
        }
    }
    let mut model = Model::load(fixture()).unwrap();
    model.drivers.get_mut("pmu_1").unwrap().bind = Some(format!("127.0.0.1:{mgmt_port}"));
    let model = Arc::new(model);
    let mut sim = SimulationHandle::new(model.clone()).unwrap();
    let mut server = simulator::pmu::PmuServer::bind(&model, "pmu_1").unwrap();
    server.start(DriverCtx { state: sim.state() }).unwrap();
    std::thread::sleep(Duration::from_millis(300));

    let mut mgmt = std::net::TcpStream::connect(("127.0.0.1", mgmt_port)).unwrap();
    mgmt.write_all(&pmu_cmd("SIMPMU1", 0x0005)).unwrap();
    let mut cfg = vec![0u8; 4];
    mgmt.read_exact(&mut cfg).unwrap();
    let size = u16::from_be_bytes([cfg[2], cfg[3]]) as usize;
    cfg.resize(size, 0);
    mgmt.read_exact(&mut cfg[4..]).unwrap();

    let mut data = std::net::TcpStream::connect(("127.0.0.1", mgmt_port + 1)).unwrap();
    data.set_read_timeout(Some(Duration::from_millis(50)))
        .unwrap();
    mgmt.write_all(&pmu_cmd("SIMPMU1", 0x0002)).unwrap();

    // Read the stream for the whole window, counting SIZE-framed DATA frames.
    let pid = std::process::id();
    let started = Instant::now();
    let cpu0 = process_cpu(pid);
    let rss0 = rss_mib(pid);
    let counts0 = counts(pid);
    let mut buf = Vec::new();
    let mut frames = 0u64;
    let mut frame_len = 0usize;
    while started.elapsed() < seconds() {
        let mut chunk = [0u8; 8192];
        match data.read(&mut chunk) {
            Ok(0) => panic!("data pipe closed"),
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(e) => panic!("pmu read: {e}"),
        }
        while buf.len() >= 4 {
            let size = u16::from_be_bytes([buf[2], buf[3]]) as usize;
            if buf.len() < size {
                break;
            }
            frame_len = size;
            buf.drain(..size);
            frames += 1;
        }
    }
    let elapsed = started.elapsed().as_secs_f64();
    let cpu = process_cpu(pid) - cpu0;
    println!(
        "PMU 2000-phasor stream: {frames} DATA frames in {elapsed:.1}s = {:.1} fps (nominal 25); {frame_len} B/frame; \
         values/frame = 2x2000 phasor + 2 + 1 + 16 digital = 4019 ({:.0} values/s); process cpu={:.1}% of one core (client+server); rss {} -> {} MiB; threads/fds {:?} -> {:?}",
        frames as f64 / elapsed,
        frames as f64 / elapsed * 4019.0,
        cpu / elapsed * 100.0,
        rss0,
        rss_mib(pid),
        counts0,
        counts(pid)
    );
    let _ = server.stop();
    sim.stop();
}
