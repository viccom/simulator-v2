//! T6.3: IEC 60870-5-104 link supervision — the k send window, t1, t2 and t3.
//!
//! Named after v1's `integration_iec104_flow.rs` because it pins the same
//! contract: the slave paces itself to k unacknowledged APDUs, cuts a master
//! that stops acknowledging after t1, heartbeats with TESTFR after t3 of
//! inbound silence, and answers its own heartbeat's silence the same way.
//!
//! Every case uses a master that deliberately withholds acknowledgements, so
//! these tests also prove the window is real: before T6.3 the slave sent as
//! fast as it liked and a silent master changed nothing.

use std::collections::BTreeSet;
use std::fs;
use std::io::{ErrorKind, Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Tests run in parallel, so every fixture directory needs its own name.
static COUNTER: AtomicUsize = AtomicUsize::new(0);

use sim_core::model::Model;
use simulator::driver::{DriverCtx, ProtocolDriver};
use simulator::iec104::Iec104Server;
use simulator::iec104::{asdu, link};
use simulator::SimulationHandle;

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "simulator-v2-iec104-flow-{name}-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// Four mapped points on **non-consecutive** IOAs: an ungated station
/// interrogation would answer with ActCon + 4 data frames + ACTTERM (6
/// I-frames), so a k of 2 or 3 is small enough to observe the window closing
/// mid-stream. Non-consecutive IOAs are deliberate — these cases are about
/// frame-level withholding, and consecutive points would now be SQ-packed into
/// a single frame (T6.4), leaving the window untested.
fn project(options: &str) -> String {
    format!(
        r#"
version: 1
plant: {{ id: iec104-flow }}
simulation: {{ tick_ms: 20, clock: real, epoch_ms: 0 }}
rest: {{ enabled: false }}
device_types:
  bench:
    variables:
      - {{ id: a, type: f32, kind: measurement, access: R, owner: source, default: 1.0,
          source: {{ constant: {{ value: 1.0 }} }},
          bindings: {{ iec104: {{ ioa: 11, asdu_type: m_me_nc_1 }} }} }}
      - {{ id: b, type: f32, kind: measurement, access: R, owner: source, default: 2.0,
          source: {{ constant: {{ value: 2.0 }} }},
          bindings: {{ iec104: {{ ioa: 13, asdu_type: m_me_nc_1 }} }} }}
      - {{ id: c, type: f32, kind: measurement, access: R, owner: source, default: 3.0,
          source: {{ constant: {{ value: 3.0 }} }},
          bindings: {{ iec104: {{ ioa: 15, asdu_type: m_me_nc_1 }} }} }}
      - {{ id: d, type: f32, kind: measurement, access: R, owner: source, default: 4.0,
          source: {{ constant: {{ value: 4.0 }} }},
          bindings: {{ iec104: {{ ioa: 17, asdu_type: m_me_nc_1 }} }} }}
devices:
  - {{ id: dev1, type: bench, bindings: {{ iec104: {{ ca: 1, ioa_base: 11 }} }} }}
drivers:
  iec1:
    protocol: iec104
    bind: "127.0.0.1:0"
    devices: [dev1]
    options: {{ push_ms: 20, {options} }}
"#
    )
}

struct Slave {
    dir: PathBuf,
    sim: SimulationHandle,
    server: Iec104Server,
    addr: String,
}

impl Slave {
    async fn start(options: &str) -> Self {
        let dir = temp_dir("slave");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("plant.yaml"), project(options)).unwrap();
        let path = dir.join("plant.yaml");
        let model = Arc::new(Model::load(&path).unwrap_or_else(|error| {
            panic!("fixture must load ({options:?}): {error}");
        }));
        let sim = SimulationHandle::new(model.clone()).unwrap();
        let mut server = Iec104Server::bind(&model, "iec1").unwrap();
        let addr = server.bind_addr().to_string();
        server.start(DriverCtx { state: sim.state() }).unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        Self {
            dir,
            sim,
            server,
            addr,
        }
    }
}

impl Drop for Slave {
    fn drop(&mut self) {
        let _ = self.server.stop();
        self.sim.stop();
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// Outcome of one link read.
#[derive(Debug)]
enum Apdu {
    Frame(Vec<u8>),
    /// The slave closed the socket.
    Closed,
    /// Read window elapsed with the connection still open.
    Quiet,
}

/// A master that speaks the link layer by hand, with explicit control over
/// whether it acknowledges — the whole point of these cases.
struct Master {
    stream: TcpStream,
    /// Our sequence state, used to stamp outbound I-frames.
    send: link::SeqState,
    /// Receive-side sequence state: the next N(S) we expect from the slave,
    /// kept in the shifted (wire) representation so it wraps like the
    /// protocol counters. The former `Option<u16>` N(S) high-water mark
    /// overflowed after 32,766 frames and stalled the capacity probe.
    recv: link::SeqState,
}

impl Master {
    fn connect(addr: &str) -> Self {
        let stream = TcpStream::connect(addr).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut master = Self {
            stream,
            send: link::SeqState::default(),
            recv: link::SeqState::default(),
        };
        master.start_dt();
        master
    }

    fn start_dt(&mut self) {
        self.stream
            .write_all(&link::build_u(link::UKind::StartDtAct))
            .unwrap();
        let Apdu::Frame(reply) = self.next_frame(Duration::from_secs(2)) else {
            panic!("slave must confirm STARTDT");
        };
        assert_eq!(
            link::parse_apci(&reply),
            Ok(link::FrameType::U(link::UKind::StartDtCon)),
            "slave must confirm STARTDT"
        );
    }

    /// Read one APDU, tracking the slave's N(S) without acknowledging it.
    fn read_apdu(&mut self) -> Apdu {
        let mut head = [0u8; 2];
        match self.stream.read_exact(&mut head) {
            Ok(()) => {}
            // A zero-length read_exact is how a closed socket surfaces; only
            // WouldBlock/TimedOut mean "still open, nothing to read". Keeping
            // those apart is what makes "the link was cut" assertable instead
            // of merely "we heard nothing".
            Err(error)
                if error.kind() == ErrorKind::WouldBlock || error.kind() == ErrorKind::TimedOut =>
            {
                return Apdu::Quiet;
            }
            Err(_) => return Apdu::Closed,
        }
        let len = usize::from(head[1]) + 2;
        let mut frame = vec![0u8; len];
        frame[..2].copy_from_slice(&head);
        if self.stream.read_exact(&mut frame[2..]).is_err() {
            return Apdu::Closed;
        }
        if let Ok(link::FrameType::I { send_seq, .. }) = link::parse_apci(&frame) {
            let _ = send_seq;
            // Track the peer's N(S) without validating it: several cases
            // below deliberately feed the slave a bad sequence and assert on
            // the *slave's* reaction, so the master must not cut first.
            // `observe_recv_iframe` only advances on an in-order frame; a
            // gap leaves `rsn` where it was, which is the right N(R) to send.
            let _ = self.recv.observe_recv_iframe(&frame);
        }
        Apdu::Frame(frame)
    }

    /// Read until a frame arrives, the link closes, or `limit` elapses.
    fn next_frame(&mut self, limit: Duration) -> Apdu {
        let deadline = Instant::now() + limit;
        loop {
            match self.read_apdu() {
                Apdu::Quiet => {
                    if Instant::now() >= deadline {
                        return Apdu::Quiet;
                    }
                }
                other => return other,
            }
        }
    }

    fn is_i_frame(frame: &[u8]) -> bool {
        matches!(link::parse_apci(frame), Ok(link::FrameType::I { .. }))
    }

    /// Send an I-frame. A compliant master piggybacks N(R) on every one, which
    /// is also what reopens the slave's window.
    fn send_i(&mut self, ti: u8, vsq: u8, body: &[u8]) {
        let mut frame = vec![0x68, 0, 0, 0, 0, 0, ti, vsq, asdu::COT_ACTIVATION, 0];
        frame.extend_from_slice(&1u16.to_le_bytes());
        frame.extend_from_slice(body);
        frame[1] = (frame.len() - 2) as u8;
        // Piggyback the current N(R). `stamp_and_finish` stamps `send.rsn`, and
        // the server takes an I-frame's N(R) at face value; leaving it at 0
        // across a second interrogation would rewind the server's ack
        // watermark and make the already-acknowledged GI look in flight.
        self.send.rsn = self.next_nr();
        let frame = link::stamp_and_finish(&mut self.send, frame);
        self.stream.write_all(&frame).unwrap();
    }

    /// Our N(R) = the next N(S) we expect from the slave, in shifted form.
    fn next_nr(&self) -> u16 {
        self.recv.rsn
    }

    /// S-frame acknowledging everything received so far.
    fn ack(&mut self) {
        let nr = self.next_nr();
        self.stream.write_all(&link::build_s(nr)).unwrap();
    }

    fn gi(&mut self) {
        self.send_i(asdu::TI_C_IC, 1, &[0, 0, 0, 20]);
    }
}

/// The k window is enforced: a master that acknowledges nothing gets exactly k
/// I-frames and is then disconnected at t1 (not silently served forever).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn k_window_stops_at_k_and_t1_cuts_a_silent_master() {
    // k=2, t1=400 ms; t2 < t1 < t3 holds (200 < 400 < 5000).
    let slave = Slave::start("k: 2, w: 1, t1_ms: 400, t2_ms: 200, t3_ms: 5000").await;
    let mut master = Master::connect(&slave.addr);

    master.gi();
    let mut received = Vec::new();
    let started = Instant::now();
    while received.len() < 8 {
        match master.next_frame(Duration::from_secs(3)) {
            Apdu::Frame(frame) if Master::is_i_frame(&frame) => received.push(frame),
            Apdu::Frame(_) => {}
            // Closed = the t1 escape; Quiet = the slave stopped sending but
            // kept the link, which would mean the window is not enforced.
            other => {
                assert!(
                    matches!(other, Apdu::Closed),
                    "slave must disconnect a master that stops acknowledging, got {other:?}"
                );
                break;
            }
        }
        // Never ack: the window must fill and stay full.
    }
    let elapsed = started.elapsed();

    assert!(
        !received.is_empty(),
        "slave must answer the interrogation at all"
    );
    assert!(
        received.len() <= 2,
        "slave sent {} I-frames with k=2 and no acknowledgement",
        received.len()
    );
    // What is deterministic here is the *count*, not which frames won the race:
    // the slave pushes its points once after STARTDT and those pushes compete for
    // the same k window as the interrogation answer, so which of them is first on
    // the wire depends on scheduling. An ungated slave would have sent all 6 GI
    // frames plus the pushes with no acknowledgement ever arriving.
    let echoes: Vec<_> = received
        .iter()
        .filter_map(|frame| asdu::peel(frame).ok())
        .collect();
    assert!(
        !echoes.iter().any(|peeled| peeled.cot == asdu::COT_ACTTERM),
        "the GI stream was cut short, so it must not claim completion"
    );
    // The positive path - a GI that is fully streamed once the master keeps
    // acknowledging, through ActCon to ACTTERM - is asserted by
    // `acknowledging_reopens_the_window_and_the_stream_completes`, which is
    // deterministic because nothing is withheld.

    // The disconnect is the t1 escape, not a coincidence: the read that ends
    // the stream happens only after the window has been full for ~t1.
    assert!(
        elapsed >= Duration::from_millis(300),
        "link died after {elapsed:?}, well before t1 = 400 ms"
    );
    assert!(
        elapsed < Duration::from_secs(3),
        "link took {elapsed:?} to escape a full window; t1 is 400 ms"
    );
}

/// The peer reopening the window unblocks the same connection: ack once the
/// window fills and the rest of the interrogation still arrives.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn acknowledging_reopens_the_window_and_the_stream_completes() {
    let slave = Slave::start("k: 2, w: 1, t1_ms: 2000, t2_ms: 500, t3_ms: 9000").await;
    let mut master = Master::connect(&slave.addr);

    master.gi();
    let mut i_frames = 0usize;
    let mut saw_term = false;
    for _ in 0..40 {
        let Apdu::Frame(frame) = master.next_frame(Duration::from_secs(3)) else {
            break;
        };
        if !Master::is_i_frame(&frame) {
            continue;
        }
        i_frames += 1;
        if let Ok(peeled) = asdu::peel(&frame) {
            if peeled.cot == asdu::COT_ACTTERM {
                saw_term = true;
            }
        }
        // Acknowledge after every frame: the window never stays shut.
        master.ack();
        if saw_term {
            break;
        }
    }
    assert!(
        saw_term,
        "an acking master must receive the whole GI (ActCon + 4 data + ACTTERM), got {i_frames} frames"
    );
    assert!(
        i_frames >= 6,
        "expected at least 6 I-frames, got {i_frames}"
    );
}

/// One station interrogation driven to ACTTERM. Returns the object count, the
/// number of I-frames, the elapsed time, and whether ACT_CON / ACT_TERM were
/// seen. Every I-frame is acknowledged immediately: with the default k = 12,
/// batching acknowledgements would deadlock the window before ACTTERM.
fn run_gi(master: &mut Master) -> (usize, usize, Duration, bool, bool) {
    let started = Instant::now();
    master.gi();
    let mut frames = 0usize;
    let mut objects = 0usize;
    let mut actcon = false;
    let mut term = false;
    let deadline = Instant::now() + Duration::from_secs(60);
    while Instant::now() < deadline {
        match master.next_frame(Duration::from_secs(5)) {
            Apdu::Frame(frame) => {
                if let Ok(link::FrameType::U(kind)) = link::parse_apci(&frame) {
                    if kind == link::UKind::TestFrAct {
                        master
                            .stream
                            .write_all(&link::build_u(link::UKind::TestFrCon))
                            .unwrap();
                    }
                    continue;
                }
                if !Master::is_i_frame(&frame) {
                    continue;
                }
                master.ack();
                frames += 1;
                let peeled = asdu::peel(&frame)
                    .unwrap_or_else(|error| panic!("I-frame {frames} must peel: {error}"));
                // The request is TI 100, but the data frames are the projected
                // monitor types (9/13, …) carrying COT=20. Count by cause, not TI.
                match peeled.cot {
                    asdu::COT_ACTCON => actcon = true,
                    asdu::COT_INTERROGATED => {
                        objects += usize::from(peeled.vsq & 0x7F);
                    }
                    asdu::COT_ACTTERM => {
                        term = true;
                        break;
                    }
                    _ => {}
                }
            }
            Apdu::Closed => panic!("link closed mid-GI after {frames} frames / {objects} objects"),
            Apdu::Quiet => {}
        }
    }
    (objects, frames, started.elapsed(), actcon, term)
}

/// Keep reading until the link has been quiet for `quiet_for`, acknowledging
/// every I-frame. A STARTDT can be followed by a full COT=3 snapshot push; its
/// tail may land after ACTTERM, and leaving it unacknowledged would fill the
/// next interrogation's k-window before its first data frame.
fn drain_pending(master: &mut Master, quiet_for: Duration) {
    let mut last_frame = Instant::now();
    loop {
        match master.next_frame(Duration::from_millis(100)) {
            Apdu::Frame(frame) => {
                last_frame = Instant::now();
                if let Ok(link::FrameType::U(link::UKind::TestFrAct)) = link::parse_apci(&frame) {
                    master
                        .stream
                        .write_all(&link::build_u(link::UKind::TestFrCon))
                        .unwrap();
                }
                if Master::is_i_frame(&frame) {
                    master.ack();
                }
            }
            Apdu::Closed => return,
            Apdu::Quiet => {
                if last_frame.elapsed() >= quiet_for {
                    return;
                }
            }
        }
    }
}

/// Capacity probe: a 1000-device × 100-point fixture must answer a station
/// interrogation with every one of its 100,000 objects. Ignored by default
/// because it needs the external 100K fixture and a release build to be
/// meaningful. Run with:
///
/// ```text
/// SIM_IEC104_CAP_FIXTURE=/tmp/capbench/i104-100k-quiet-bind.yaml \
/// cargo test -j 2 --release -p simulator --test iec104_flow -- \
///     --ignored --nocapture capacity_gi_returns_all_100k_objects
/// ```
///
/// The fixture must give every variable a `bindings.iec104` entry (otherwise
/// the projection is empty and the GI is rejected as an unknown CA) and keeps
/// `push_ms` at 60 s, so the measurement sees only the interrogation stream.
/// The first GI is a warm-up; the reported best/median are the next five.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs SIM_IEC104_CAP_FIXTURE pointing at a 100k-point plant.yaml"]
async fn capacity_gi_returns_all_100k_objects() {
    let path = std::env::var("SIM_IEC104_CAP_FIXTURE")
        .expect("set SIM_IEC104_CAP_FIXTURE to the 100k-point plant.yaml");
    let model = Arc::new(
        Model::load(PathBuf::from(&path).as_path())
            .unwrap_or_else(|error| panic!("fixture {path} must load: {error}")),
    );
    let mut sim = SimulationHandle::new(model.clone()).unwrap();
    let mut server =
        Iec104Server::bind(&model, "i104").expect("the capacity fixture must define driver `i104`");
    let addr = server.bind_addr().to_string();
    server.start(DriverCtx { state: sim.state() }).unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;

    let mut master = Master::connect(&addr);
    let (warm_objects, _, warm_elapsed, warm_actcon, warm_term) = run_gi(&mut master);
    assert!(warm_actcon, "warm-up GI must be accepted (ACT_CON)");
    assert!(warm_term, "warm-up GI must terminate (ACT_TERM)");
    assert_eq!(
        warm_objects, 100_000,
        "warm-up GI must return every object exactly once"
    );
    drain_pending(&mut master, Duration::from_millis(300));

    let mut runs = Vec::new();
    for _ in 0..5 {
        runs.push(run_gi(&mut master));
        drain_pending(&mut master, Duration::from_millis(300));
    }
    for (objects, frames, _, actcon, term) in &runs {
        assert!(actcon, "GI must be accepted (ACT_CON)");
        assert!(term, "GI must terminate (ACT_TERM)");
        assert_eq!(
            *objects, 100_000,
            "GI must return every object exactly once (got {objects} in {frames} frames)"
        );
    }
    runs.sort_by_key(|(_, _, elapsed, _, _)| *elapsed);
    let (_, best_frames, best, _, _) = runs[0];
    let (_, median_frames, median, _, _) = runs[2];

    // Tear down the master before the server: a live peer would keep the
    // driver's accept loop and writer waiting on the socket.
    drop(master);
    let _ = server.stop();
    sim.stop();

    eprintln!(
        "IEC104 GI: objects=100000 warm={:.3} ms; best={:.3} ms / {best_frames} frames ({:.0} obj/s); median={:.3} ms / {median_frames} frames ({:.0} obj/s)",
        warm_elapsed.as_secs_f64() * 1e3,
        best.as_secs_f64() * 1e3,
        100_000.0 / best.as_secs_f64(),
        median.as_secs_f64() * 1e3,
        100_000.0 / median.as_secs_f64()
    );
}

/// t3 idle: with no inbound byte for t3 the slave sends TESTFR ACT itself, and
/// a TESTFR CON is what clears the outstanding heartbeat.
///
/// Capacity probe (T8.2): the same 100K fixture with a short `push_ms` and a
/// fast tick must stream every change as COT=3 spontaneous data. Ignored by
/// default; run with `SIM_IEC104_CAP_FIXTURE` pointing at a plant whose
/// simulation ticks faster than `push_ms` (e.g. `tick_ms: 100`,
/// `push_ms: 200`, so one push cycle sees ~100k changed objects) and
/// `SIM_IEC104_PUSH_SECS` (default 20).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs SIM_IEC104_CAP_FIXTURE pointing at a fast-ticking 100k plant"]
async fn capacity_spontaneous_push_keeps_up_with_the_tick() {
    let seconds: u64 = std::env::var("SIM_IEC104_PUSH_SECS")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(20);
    let path = std::env::var("SIM_IEC104_CAP_FIXTURE")
        .expect("set SIM_IEC104_CAP_FIXTURE to the 100k-point plant.yaml");
    let model = Arc::new(
        Model::load(PathBuf::from(&path).as_path())
            .unwrap_or_else(|error| panic!("fixture {path} must load: {error}")),
    );
    let tick_ms = model.simulation.tick_ms;
    let push_ms = model
        .drivers
        .get("i104")
        .and_then(|driver| driver.options.get("push_ms"))
        .and_then(serde_yaml::Value::as_u64)
        .unwrap_or(200);
    let mut sim = SimulationHandle::new(model.clone()).unwrap();
    let mut server =
        Iec104Server::bind(&model, "i104").expect("the capacity fixture must define driver `i104`");
    let addr = server.bind_addr().to_string();
    server.start(DriverCtx { state: sim.state() }).unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;

    let mut master = Master::connect(&addr);
    // STARTDT is followed by a full COT=3 snapshot push, and the slave keeps
    // pushing every `push_ms` afterwards, so "quiet" never arrives: drain for
    // a fixed window instead and measure the steady state after it.
    let (mut drained_frames, mut drained_objects, mut drain_closed) = (0usize, 0usize, false);
    let drain_deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < drain_deadline {
        match master.next_frame(Duration::from_millis(100)) {
            Apdu::Frame(frame) => {
                if Master::is_i_frame(&frame) {
                    master.ack();
                    drained_frames += 1;
                    if let Ok(peeled) = asdu::peel(&frame) {
                        drained_objects += usize::from(peeled.vsq & 0x7F);
                    }
                }
            }
            Apdu::Closed => {
                drain_closed = true;
                break;
            }
            Apdu::Quiet => {}
        }
    }
    eprintln!(
        "IEC104 drain after STARTDT: {drained_objects} objects in {drained_frames} frames, closed={drain_closed}"
    );
    assert!(
        !drain_closed,
        "link closed while draining the STARTDT snapshot"
    );

    let started = Instant::now();
    let limit = Duration::from_secs(seconds);
    let mut frames = 0usize;
    let mut objects = 0usize;
    let ticks0 = sim.state().counters().ticks;
    while started.elapsed() < limit {
        match master.next_frame(Duration::from_millis(200)) {
            Apdu::Frame(frame) => {
                if let Ok(link::FrameType::U(kind)) = link::parse_apci(&frame) {
                    if kind == link::UKind::TestFrAct {
                        master
                            .stream
                            .write_all(&link::build_u(link::UKind::TestFrCon))
                            .unwrap();
                    }
                    continue;
                }
                if !Master::is_i_frame(&frame) {
                    continue;
                }
                master.ack();
                frames += 1;
                let peeled = asdu::peel(&frame).expect("spontaneous I-frame must peel");
                assert_eq!(
                    peeled.cot,
                    asdu::COT_SPONTANEOUS,
                    "steady-state stream must be COT=3"
                );
                objects += usize::from(peeled.vsq & 0x7F);
            }
            Apdu::Closed => panic!("link closed after {frames} frames / {objects} objects"),
            Apdu::Quiet => {}
        }
    }
    let elapsed = started.elapsed().as_secs_f64();
    let ticks = sim.state().counters().ticks - ticks0;
    // The push diff coalesces every change between two pushes into one value
    // per point, so the supply ceiling is one plant per `push_ms`, not one
    // per tick: at tick 100 ms / push 200 ms the ceiling is 500k obj/s no
    // matter how fast the plant ticks.
    let pushes = (elapsed * 1000.0 / push_ms as f64).floor();
    let supply = 100_000.0 * pushes;
    eprintln!(
        "IEC104 spontaneous: objects={objects} frames={frames} in {elapsed:.1}s = {:.0} obj/s; \
         ticks={ticks} (tick {tick_ms} ms, push {push_ms} ms => {pushes:.0} pushes, \
         ceiling 100k/push = {:.0} obj/s) delivered {supply:.0} ({:.1}%)",
        objects as f64 / elapsed,
        100_000.0 * 1000.0 / push_ms as f64,
        objects as f64 / supply * 100.0
    );
    assert!(
        objects as f64 >= supply * 0.9,
        "spontaneous push delivered {objects} of ~{supply:.0} coalesced objects"
    );

    drop(master);
    let _ = server.stop();
    sim.stop();
}

/// t3 idle: with no inbound byte for t3 the slave sends TESTFR ACT itself, and
/// a TESTFR CON is what clears the outstanding heartbeat.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn t3_idle_sends_testfr_and_the_reply_keeps_the_link_up() {
    let slave = Slave::start("k: 12, w: 8, t1_ms: 900, t2_ms: 200, t3_ms: 1200").await;
    let mut master = Master::connect(&slave.addr);

    // Never interrogate; just wait out t3. Push traffic may arrive in between
    // (the simulation is running), so read until a U frame shows up.
    let mut heartbeat = None;
    let deadline = Instant::now() + Duration::from_secs(4);
    while Instant::now() < deadline {
        let Apdu::Frame(frame) = master.next_frame(Duration::from_millis(500)) else {
            continue;
        };
        if let Ok(link::FrameType::U(kind)) = link::parse_apci(&frame) {
            heartbeat = Some(kind);
            break;
        }
    }
    assert_eq!(
        heartbeat,
        Some(link::UKind::TestFrAct),
        "slave must initiate TESTFR after t3 = 1200 ms of inbound silence"
    );

    // Answering must not disturb the link: the next heartbeat still comes.
    master
        .stream
        .write_all(&link::build_u(link::UKind::TestFrCon))
        .unwrap();
    let mut second = None;
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        let Apdu::Frame(frame) = master.next_frame(Duration::from_millis(500)) else {
            continue;
        };
        if let Ok(link::FrameType::U(link::UKind::TestFrAct)) = link::parse_apci(&frame) {
            second = Some(true);
            // Answer this one too, or t1 would drop the link before the GI below.
            master
                .stream
                .write_all(&link::build_u(link::UKind::TestFrCon))
                .unwrap();
            break;
        }
    }
    assert!(
        second.is_some(),
        "TESTFR CON must clear the outstanding heartbeat and re-arm t3"
    );
    // And the connection is still usable for real work.
    master.gi();
    let mut saw_data = false;
    for _ in 0..20 {
        let Apdu::Frame(frame) = master.next_frame(Duration::from_millis(500)) else {
            break;
        };
        if Master::is_i_frame(&frame)
            && asdu::peel(&frame).is_ok_and(|p| p.cot == asdu::COT_INTERROGATED)
        {
            saw_data = true;
            break;
        }
    }
    assert!(saw_data, "link must survive the heartbeat exchange");
}

/// A master that ignores the heartbeat is cut at t1: only TESTFR CON counts as
/// the answer, so continued I-frame traffic must not hold the link open.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unanswered_testfr_escalates_to_a_t1_disconnect() {
    let slave = Slave::start("k: 12, w: 8, t1_ms: 600, t2_ms: 200, t3_ms: 900").await;
    let mut master = Master::connect(&slave.addr);

    let started = Instant::now();
    let mut saw_heartbeat = false;
    let mut died = None;
    while Instant::now() - started < Duration::from_secs(5) {
        match master.read_apdu() {
            Apdu::Frame(frame) => {
                if let Ok(link::FrameType::U(link::UKind::TestFrAct)) = link::parse_apci(&frame) {
                    saw_heartbeat = true;
                }
            }
            Apdu::Closed => {
                died = Some(started.elapsed());
                break;
            }
            Apdu::Quiet => {}
        }
    }
    assert!(saw_heartbeat, "t3 = 900 ms must produce a heartbeat");
    let died = died.expect("link must come down once the heartbeat goes unanswered");
    // t3 (900 ms) has to elapse before the ACT goes out, then t1 (600 ms) more
    // before the escape, so a healthy link cannot die this early.
    assert!(
        died >= Duration::from_millis(1400),
        "disconnect after {died:?} is earlier than t3 + t1 = 1500 ms"
    );
}

/// An I-frame whose N(S) skips the expected counter is unrecoverable per the
/// standard, so the slave must cut the link rather than resynchronise silently.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn out_of_order_sequence_number_cuts_the_link() {
    let slave = Slave::start("k: 12, w: 8, t1_ms: 2000, t2_ms: 500, t3_ms: 9000").await;
    let mut master = Master::connect(&slave.addr);

    // Skip a send counter: N(S) = 1 (shifted 2) where 0 was expected.
    let mut frame = vec![
        0x68,
        0x0a,
        0,
        0,
        0,
        0,
        asdu::TI_C_IC,
        1,
        asdu::COT_ACTIVATION,
        0,
    ];
    frame[2] = 2;
    frame.extend_from_slice(&[1, 0, 0, 20]);
    frame[1] = (frame.len() - 2) as u8;
    master.stream.write_all(&frame).unwrap();

    // The slave must close the link, not just stop talking: a silent-but-open
    // link would leave the master believing it is still synchronised.
    //
    // Unrelated frames are skipped rather than treated as failures: a slave
    // pushes its points once right after STARTDT (pre-existing behaviour,
    // asserted in iec104_e2e), so "a frame arrived" says nothing about how the
    // bad N(S) was handled. Those pushes are acknowledged so the k-window can
    // never be the reason this link closes - only the sequence error can be.
    // The deadline bounds every branch, so a slave that keeps talking but never
    // closes the link fails here instead of spinning.
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut closed = false;
    while Instant::now() < deadline && !closed {
        match master.next_frame(Duration::from_millis(250)) {
            Apdu::Closed => closed = true,
            Apdu::Quiet => {}
            Apdu::Frame(frame) => {
                assert!(
                    !answers_command(&frame, asdu::TI_C_IC),
                    "slave confirmed a frame whose N(S) was out of order: {:?}",
                    link::parse_apci(&frame)
                );
                if Master::is_i_frame(&frame) {
                    master.ack();
                }
            }
        }
    }
    assert!(closed, "slave kept the link open across an N(S) gap");

    // Reader gave up: the driver still reports Running for its other peers.
    assert_eq!(
        slave.server.status().state,
        simulator::driver::DriverState::Running,
        "one bad master must not take the face down"
    );
}

/// True when `frame` is an I-frame answering a command of type `ti`, as opposed
/// to unrelated traffic the slave decided to send on its own.
fn answers_command(frame: &[u8], ti: u8) -> bool {
    Master::is_i_frame(frame) && asdu::peel(frame).is_ok_and(|peeled| peeled.ti == ti)
}

/// The interrogation gate is strict, and a rejection is a single negative
/// confirm with no data stream behind it (`check_gi`/`GiVerdict`, implemented
/// since M4 but never asserted).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn interrogation_gate_rejects_without_streaming_data() {
    let slave = Slave::start("k: 12, w: 8, t1_ms: 2000, t2_ms: 500, t3_ms: 9000").await;
    let mut master = Master::connect(&slave.addr);

    // VSQ = 2 (multi-object) is not a plausible station interrogation.
    master.send_i(asdu::TI_C_IC, 2, &[0, 0, 0, 20]);
    let echo = read_ic(&mut master).expect("bad VSQ must be answered");
    assert_eq!(echo.cot, asdu::COT_ACTCON, "reject carries cause 7");
    assert!(echo.neg, "reject must set P/N");
    assert_eq!(
        echo.vsq, 2,
        "the reject echoes the offending frame, VSQ included"
    );
    assert!(
        read_ic(&mut master).is_none(),
        "a rejected interrogation must not stream COT=20 data or an ACTTERM"
    );

    // QOI != 20 (not "station total") is likewise refused.
    master.send_i(asdu::TI_C_IC, 1, &[0, 0, 0, 21]);
    let echo = read_ic(&mut master).expect("bad QOI must be answered");
    assert_eq!(echo.cot, asdu::COT_ACTCON);
    assert!(echo.neg, "unknown interrogation qualifier must be refused");
    assert!(
        read_ic(&mut master).is_none(),
        "a refused QOI must not stream data either"
    );

    // A truncated qualifier (body shorter than IOA+QOI) takes the other
    // reachable branch of the same verdict, and must not be misread as QOI 0.
    master.send_i(asdu::TI_C_IC, 1, &[0, 0, 0]);
    let short = read_ic(&mut master).expect("a short QOI must still be answered");
    assert_eq!(short.cot, asdu::COT_ACTCON);
    assert!(short.neg, "truncated interrogation must be refused");
    assert!(
        read_ic(&mut master).is_none(),
        "a truncated interrogation must not stream data"
    );

    // The same master still succeeds with a well-formed request.
    master.gi();
    let accept = read_ic(&mut master).expect("valid GI must be answered");
    assert_eq!(accept.cot, asdu::COT_ACTCON);
    assert!(!accept.neg, "a well-formed GI is accepted");
    let mut saw_data = false;
    let mut saw_term = false;
    for _ in 0..30 {
        let Apdu::Frame(frame) = master.next_frame(Duration::from_millis(800)) else {
            break;
        };
        if !Master::is_i_frame(&frame) {
            continue;
        }
        master.ack();
        let Ok(peeled) = asdu::peel(&frame) else {
            continue;
        };
        if peeled.cot == asdu::COT_INTERROGATED {
            saw_data = true;
        }
        if peeled.cot == asdu::COT_ACTTERM {
            saw_term = true;
            break;
        }
    }
    assert!(saw_data, "the accepted GI must stream its points");
    assert!(saw_term, "the accepted GI must terminate");
}

/// Read the next I-frame **answering an interrogation** (TI 100), acknowledging
/// it. Spontaneous pushes are unrelated traffic and deliberately skipped, so
/// this asserts on the gate's own reply rather than on whatever the running
/// simulation happened to emit.
fn read_ic(master: &mut Master) -> Option<asdu::CmdPeel> {
    let deadline = Instant::now() + Duration::from_millis(900);
    while Instant::now() < deadline {
        let Apdu::Frame(frame) = master.next_frame(Duration::from_millis(300)) else {
            continue;
        };
        if !Master::is_i_frame(&frame) {
            continue;
        }
        master.ack();
        let peeled = asdu::peel(&frame).ok()?;
        if peeled.ti == asdu::TI_C_IC {
            return Some(peeled);
        }
    }
    None
}

/// Impossible window relations must fail at `simulator check`, not on the wire.
#[test]
fn flow_options_are_validated_at_check_time() {
    for (label, options) in [
        (
            "t2 == t1",
            "k: 12, w: 8, t1_ms: 1000, t2_ms: 1000, t3_ms: 2000",
        ),
        (
            "t1 == t3",
            "k: 12, w: 8, t1_ms: 1000, t2_ms: 500, t3_ms: 1000",
        ),
        ("k = 0", "k: 0, w: 0, t1_ms: 1000, t2_ms: 500, t3_ms: 2000"),
        (
            "w > 2k/3",
            "k: 3, w: 3, t1_ms: 1000, t2_ms: 500, t3_ms: 2000",
        ),
        (
            "non-numeric t1",
            "k: 12, w: 8, t1_ms: \"1s\", t2_ms: 500, t3_ms: 2000",
        ),
    ] {
        let dir = temp_dir("bad");
        let path = dir.join("plant.yaml");
        fs::write(&path, project(options)).unwrap();
        let error =
            Model::load(&path).expect_err(&format!("{label} must be rejected at load/check time"));
        let text = error.to_string();
        assert!(
            text.contains("/drivers/iec1/options"),
            "{label}: error must name the option pointer, got {text}"
        );
        let _ = fs::remove_dir_all(dir);
    }
}

/// The CLI must refuse the same configuration, so `simulator check` is the
/// documented place this surfaces.
#[test]
fn check_command_reports_the_flow_error() {
    let dir = temp_dir("cli");
    let path = dir.join("plant.yaml");
    fs::write(
        &path,
        project("k: 12, w: 8, t1_ms: 100, t2_ms: 500, t3_ms: 200"),
    )
    .unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_simulator"))
        .args(["check", path.to_str().unwrap()])
        .output()
        .expect("run simulator check");
    assert!(
        !output.status.success(),
        "check must fail: {}",
        String::from_utf8_lossy(&output.stdout)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("t2_ms < t1_ms"),
        "message must name the violated rule: {stderr}"
    );
    let _ = fs::remove_dir_all(dir);
}

/// T6.3 reached through the **lifecycle**, not only through `check`: a bad
/// window must be refused by `reload_config` while the running face keeps
/// serving the old model, and a legal timing change must classify as
/// restart-required rather than being applied live. Validation living in
/// sim-core is what makes both entry points refuse it, so both are exercised.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn flow_timings_go_through_the_lifecycle_and_apply_mode() {
    let dir = temp_dir("lifecycle");
    let path = dir.join("plant.yaml");
    fs::write(
        &path,
        project("k: 12, w: 8, t1_ms: 3000, t2_ms: 1000, t3_ms: 4000"),
    )
    .unwrap();
    let model = Arc::new(Model::load(&path).expect("valid timings must load"));
    let mut manager = simulator::manager::DriverManager::start(model).expect("start");
    assert!(manager.is_ready());
    let version = manager.model_version();
    let bind = manager.driver_status()[0]
        .bind
        .clone()
        .expect("the iec104 face must report its bound address");

    // t2 >= t1 is impossible, so a reload carrying it must be refused outright.
    fs::write(
        &path,
        project("k: 12, w: 8, t1_ms: 1000, t2_ms: 1000, t3_ms: 4000"),
    )
    .unwrap();
    let error = manager
        .reload_config()
        .expect_err("t2 == t1 must be refused at reload");
    assert!(error.to_string().contains("t2_ms < t1_ms"), "{error}");
    assert_eq!(
        manager.model_version(),
        version,
        "a refused reload must not bump the model version"
    );
    assert!(
        manager.is_ready(),
        "a refused reload must keep the face ready"
    );
    assert_eq!(
        manager.driver_status()[0].bind.as_deref(),
        Some(bind.as_str()),
        "a refused reload must keep the same bound address"
    );
    // The old projection is still answering on that address, not merely
    // reported as running: STARTDT must still get its confirmation.
    let mut probe = TcpStream::connect(&bind).expect("face must still accept");
    probe
        .set_read_timeout(Some(Duration::from_secs(2)))
        .expect("read timeout");
    probe
        .write_all(&link::build_u(link::UKind::StartDtAct))
        .expect("send STARTDT");
    let mut head = [0u8; 2];
    probe.read_exact(&mut head).expect("STARTDT CON");
    let mut rest = vec![0u8; usize::from(head[1])];
    probe.read_exact(&mut rest).expect("STARTDT CON body");
    assert_eq!(
        link::parse_apci(&[head.as_slice(), &rest].concat()),
        Ok(link::FrameType::U(link::UKind::StartDtCon)),
        "the surviving face must still speak the protocol"
    );
    drop(probe);

    // A legal timing change is a protocol-stack parameter: restart-required.
    let mut cfg = manager.model().drivers["iec1"].clone();
    cfg.options
        .insert("t1_ms".to_string(), serde_yaml::from_str("2500").unwrap());
    assert_eq!(
        manager
            .apply_driver_cfg("iec1", cfg)
            .expect("t1=2500 with t2=1000 < t1 < t3=4000 is valid"),
        simulator::manager::ApplyMode::Restart,
        "flow options must never be reported as live"
    );
    assert_eq!(manager.model_version(), version + 1);

    // And the PUT path refuses the same impossible window the reload path does.
    let mut broken = manager.model().drivers["iec1"].clone();
    broken
        .options
        .insert("k".to_string(), serde_yaml::from_str("0").unwrap());
    broken
        .options
        .insert("w".to_string(), serde_yaml::from_str("1").unwrap());
    let error = manager
        .apply_driver_cfg("iec1", broken)
        .expect_err("k = 0 would deadlock the send window");
    assert!(error.to_string().contains("k"), "{error}");
    assert_eq!(
        manager.model_version(),
        version + 1,
        "a refused driver update must not bump the model version either"
    );

    manager.stop();
    let _ = fs::remove_dir_all(dir);
}

/// The window throttles, it does not discard: a master that stops acknowledging
/// is stalled at k frames, and everything withheld while the window was shut
/// still arrives once it resumes - as long as it resumes within t1.
///
/// This is the case neither of the other two covers. Never acknowledging proves
/// only the cut; acknowledging every frame never fills the window at all, so a
/// server that dropped frames while parked would pass both of those and fail
/// here.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn frames_held_by_a_full_window_are_delivered_after_it_reopens() {
    // Four mapped points, k=2: one change burst cannot fit in the window.
    // t1 is generous so the stall below tests recovery, not the escape timer.
    let slave = Slave::start("k: 2, w: 1, t1_ms: 10000, t2_ms: 1000, t3_ms: 30000").await;
    let mut master = Master::connect(&slave.addr);

    // STARTDT opens the gate, and the slave reports every point as an initial
    // change, so four COT=3 frames are queued against a window of two.
    let stalled = collect(&mut master, Duration::from_millis(700));
    let stalled_ioas = monitored_ioas(&stalled);
    assert!(
        !stalled_ioas.is_empty(),
        "the slave pushed nothing after STARTDT"
    );
    assert!(
        stalled_ioas.len() <= 2,
        "window of 2 admitted {} frames without any acknowledgement",
        stalled_ioas.len()
    );
    // The link is merely stalled, not broken: a read timeout rather than a close.
    assert!(
        !matches!(master.next_frame(Duration::from_millis(300)), Apdu::Closed),
        "the slave cut a link that only stopped acknowledging, before t1"
    );
    // Reopening the window must release what was withheld, in order.
    master.ack();
    let resumed = collect(&mut master, Duration::from_millis(900));
    let mut delivered = stalled_ioas.clone();
    delivered.extend(monitored_ioas(&resumed));
    let unique: BTreeSet<u32> = delivered.iter().copied().collect();
    assert_eq!(
        unique.len(),
        4,
        "expected all four pushed points after the window reopened; \
         stalled={:?} resumed={:?}",
        stalled_ioas,
        monitored_ioas(&resumed)
    );
    // N(S) is allocated at stamping time, so the withheld frames must follow the
    // stalled ones with no gap and no duplicate sequence number.
    assert!(
        is_contiguous(&stalled, &resumed),
        "sequence numbers were not contiguous across the stall boundary"
    );
}

/// Collect I-frames for a window without acknowledging any of them. A close
/// ends collection early (that is itself meaningful to the caller); a quiet
/// interval simply keeps polling until the window is used up.
fn collect(master: &mut Master, window: Duration) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let deadline = Instant::now() + window;
    while Instant::now() < deadline {
        match master.next_frame(Duration::from_millis(100)) {
            Apdu::Frame(frame) => {
                if Master::is_i_frame(&frame) {
                    out.push(frame);
                }
            }
            Apdu::Closed => break,
            Apdu::Quiet => {}
        }
    }
    out
}

/// IOA of every monitor-direction frame, i.e. which points were reported.
fn monitored_ioas(frames: &[Vec<u8>]) -> Vec<u32> {
    frames
        .iter()
        .filter_map(|frame| asdu::peel(frame).ok())
        .filter(|peeled| peeled.ti != asdu::TI_C_IC)
        .filter_map(|peeled| {
            (peeled.body.len() >= 3).then(|| {
                u32::from(peeled.body[0])
                    | u32::from(peeled.body[1]) << 8
                    | u32::from(peeled.body[2]) << 16
            })
        })
        .collect()
}

/// N(S) of every I-frame, in receive order.
fn send_counters(frames: &[Vec<u8>]) -> Vec<u16> {
    frames
        .iter()
        .filter_map(|frame| match link::parse_apci(frame) {
            Ok(link::FrameType::I { send_seq, .. }) => Some(send_seq),
            _ => None,
        })
        .collect()
}

/// Withheld frames must resume exactly where the stalled batch stopped:
/// consecutive N(S) from 0, with no gap (a dropped frame) and no repeat.
fn is_contiguous(stalled: &[Vec<u8>], resumed: &[Vec<u8>]) -> bool {
    let all: Vec<u16> = send_counters(stalled)
        .into_iter()
        .chain(send_counters(resumed))
        .collect();
    !all.is_empty()
        && all.first() == Some(&0)
        && all
            .iter()
            .enumerate()
            .all(|(index, value)| *value == index as u16)
}
