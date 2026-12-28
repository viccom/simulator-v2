// Adapted from the simulator v1 project (MIT OR Apache-2.0) Copyright (c) 2026 viccom — /home/ncpe/iot-git/simulator

//! PMU V3 dual-pipe session server (GB/T 26865.2-2011, plan task 3):
//! the management pipe serves CMD/CFG exchanges to one serially-accepted
//! master at a time (P8), the data pipe streams DATA frames to whichever
//! client connected last (a new connection replaces the previous writer).
//!
//! Task topology (mirrors `iec104::server`; every blocking point is a
//! tokio-managed resource, so shutdown is a plain task abort — see
//! [`PmuHandle`]):
//!
//! ```text
//! spawn()
//!  ├─ mgmt task    serial accept loop (P8: the second master waits in the backlog)
//!  │     └─ serve_master: buffered SIZE-based frame cut → dispatch_cmd → reply
//!  ├─ data task    accept loop; the newest connection replaces the writer slot (P8)
//!  │     └─ per connection: mpsc receiver → socket write (exits on replacement
//!  │       or on write error)
//!  └─ stream task  interval(1/fps): running && writer → encode_data_frame → send
//! ```
//!
//! The frame-building decisions live in pure functions below (unit-tested;
//! no sockets involved); the socket arms are exercised by the plan's
//! task-5 e2e suite.

use std::collections::HashSet;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use super::codec::{
    append_crc, build_cmd, parse_cfg2, parse_cmd, push_header, CmdFrame, FrameKind, InboundCfg2,
    HEADER_SIZE,
};
use super::config::build_cfg;
use super::types::PmuCfg;
use crate::driver::{
    DriverCtx, DriverError, DriverResult, DriverState, DriverStatus, ProtocolDriver,
};
use crate::observability::{dump, Dir, TraceContext, TraceRegistry};
use crate::simulation::SimulationState;
use sim_core::config::Protocol;
use sim_core::model::Model;
use sim_core::transport::{parse_transport, Transport};

/// Upper sanity bound for inbound frames accepted by the SIZE cut (legal
/// inbound frames are the 24-byte CMD and the master-pushed CFG-2
/// download, whose size tracks our own CFG bodies; the generous ceiling
/// just bounds desync garbage before the connection is dropped).
const MAX_INBOUND_FRAME: usize = 2048;

/// Management-pipe command words (plan P7 support set, plus the download
/// path added for master auto-handshake compatibility).
const CMD_CLOSE_DATA: u16 = 0x0001;
const CMD_OPEN_DATA: u16 = 0x0002;
const CMD_GET_CFG1: u16 = 0x0004;
const CMD_GET_CFG2: u16 = 0x0005;
const CMD_HEARTBEAT: u16 = 0x4000;
/// Master announcing a CFG-2 download; the CFG-2 frame body follows.
const CMD_CFG_DOWNLOAD: u16 = 0x8000;
/// Acceptance word answering [`CMD_CFG_DOWNLOAD`] and a legal CFG-2 body.
const CMD_ACK: u16 = 0xE000;
/// Refusal word answering an illegal CFG-2 download.
const CMD_NACK: u16 = 0x2000;
const CMD_TRIGGER: u16 = 0xA000;

/// STAT bit 11: trigger detected (fact sheet; armed one-shot through
/// [`StreamGate::trigger`], consumed by the stream task).
const STAT_TRIGGER: u16 = 0x0800;

/// Stream state shared by the management task (producer: OpenData/Close/
/// trigger/rate downloads) and the data/stream tasks (consumer): whether
/// DATA frames are being emitted, the frame counter, epoch and effective
/// data rate that stamp and pace them (P9), and the single writer slot
/// toward the current data-pipe client.
pub(crate) struct StreamGate {
    /// OpenData (0x0002) arms it, Close (0x0001) / master disconnect
    /// disarms it. Stream frames are emitted only while this is set —
    /// even with no data client connected (the stream task then idles).
    running: AtomicBool,
    /// P9 timestamp anchor as ONE lock-protected triple: (epoch, frame
    /// index, effective fps). P2: with separate atomics, an OpenData's
    /// epoch/index stores could interleave with the stream tick's
    /// take-a-number / read-epoch, stamping one frame with a new-epoch
    /// timestamp and an old-epoch index (a visible timestamp jump). The
    /// fps rides the same lock for the same reason: a rate download
    /// retunes the pace AND re-anchors the epoch together — carrying the
    /// old index across a rate change would project `idx/new_fps` onto a
    /// time axis that jumps backwards. The Mutex makes every swap and
    /// take mutually atomic. std Mutex like `writer` (guards never
    /// survive an `.await`).
    epoch_idx: Mutex<(u32, u64, u16)>,
    /// One-shot trigger flag: 0xA000 arms it, the next emitted frame
    /// consumes it (STAT |= 0x0800 exactly once).
    trigger: AtomicBool,
    /// The data-pipe writer slot. `Mutex` (std, like the iec104 registry)
    /// because guards never survive an `.await`: every user clones the
    /// sender or swaps the slot inside a short critical section.
    ///
    /// mpsc (not `watch`) on purpose: DATA frames must ALL be delivered
    /// in order, while `watch` keeps only the latest value — a client
    /// reading slower than the tick rate would silently lose frames.
    /// Replacement semantics (P8): installing a new sender drops the old
    /// one, which closes the old channel — the replaced connection's
    /// receive loop ends and its socket task exits.
    writer: Mutex<Option<tokio::sync::mpsc::UnboundedSender<Vec<u8>>>>,
}

impl Default for StreamGate {
    fn default() -> Self {
        // fps default mirrors PmuCfg's default rate (25) so a bare gate
        // answers CFG queries with a sane PERIOD even before spawn wires
        // the configured rate in.
        Self::new(25)
    }
}

impl StreamGate {
    /// A gate paced at `fps` frames per second (the configured startup
    /// rate; a master download retunes it later through
    /// [`Self::reanchor_fps`]).
    pub(crate) fn new(fps: u16) -> Self {
        Self {
            running: AtomicBool::new(false),
            epoch_idx: Mutex::new((0, 0, fps)),
            trigger: AtomicBool::new(false),
            writer: Mutex::new(None),
        }
    }

    /// Atomically reserve the next frame number of the current
    /// generation and return `(epoch, idx, fps)` (P2): one lock covers
    /// the read and the advance, so a racing [`Self::open_generation`]
    /// or [`Self::reanchor_fps`] can never split them.
    pub(crate) fn take_frame_number(&self) -> (u32, u64, u16) {
        let mut g = self.epoch_idx.lock().unwrap_or_else(|e| e.into_inner());
        let out = *g;
        g.1 += 1;
        out
    }

    /// The currently effective data rate (startup config, or the last
    /// applied download).
    pub(crate) fn current_fps(&self) -> u16 {
        self.epoch_idx.lock().unwrap_or_else(|e| e.into_inner()).2
    }

    /// Re-anchor the stream to a fresh generation (P9 + P2): epoch =
    /// OpenData instant, counter back to 0, rate unchanged — one lock
    /// swap, atomic with every [`Self::take_frame_number`].
    pub(crate) fn open_generation(&self, now_unix: u32) {
        let mut g = self.epoch_idx.lock().unwrap_or_else(|e| e.into_inner());
        *g = (now_unix, 0, g.2);
    }

    /// Retune the rate and re-anchor in one atomic swap (the download
    /// path): the first frame of the new generation already paces and
    /// stamps at `fps`.
    pub(crate) fn reanchor_fps(&self, now_unix: u32, fps: u16) {
        *self.epoch_idx.lock().unwrap_or_else(|e| e.into_inner()) = (now_unix, 0, fps);
    }
}

/// Clear the writer slot only when it still holds the FAILED sender
/// (P4): between the failed `send` and this cleanup a new data client
/// may have legitimately replaced the slot — unconditionally clearing
/// it would drop the newcomer's sender and kill a healthy connection.
fn clear_writer_if_same(gate: &StreamGate, failed: &mpsc::UnboundedSender<Vec<u8>>) {
    let mut slot = gate.writer.lock().unwrap_or_else(|e| e.into_inner());
    if slot.as_ref().is_some_and(|cur| cur.same_channel(failed)) {
        *slot = None;
    }
}

/// P9 frame-time projection: `t = idx / fps` seconds past `epoch`.
/// `soc = epoch + idx/fps` (whole seconds), `fracsec = round((idx % fps)
/// / fps × 1e6)` µs — V3 has no quality nibble, so FRACSEC is the raw
/// microsecond count. Integer round-half-up keeps it deterministic (a
/// float `round()` would agree on every fps ≤ 100 anyway: halves cannot
/// occur since gcd(sub, fps) divides 1e6 for these rates).
pub(crate) fn frame_time(epoch: u32, idx: u64, fps: u16) -> (u32, u32) {
    let fps = u64::from(fps);
    let whole = idx / fps;
    let sub = idx % fps;
    let fracsec = (sub * 1_000_000 + fps / 2) / fps;
    // A stream would need >u32::MAX frames at 1 fps (~136 years) to
    // wrap SOC; saturating keeps the projection total either way.
    let soc = epoch.wrapping_add(u32::try_from(whole).unwrap_or(u32::MAX));
    (soc, fracsec as u32)
}

/// Encode one complete V3 DATA frame from the current point snapshot:
/// the 20-byte header (SYNC 0xAA03, idcode, timestamps from
/// `frame_time(epoch, idx, fps)`), then STAT, the per-phasor `(re, im)`
/// i16 pairs, FREQ `((v−50)×1000)` i16, DFREQ `(v×100)` i16, the analog
/// i16s, and the digital words (16 bits per u16, LSB = first configured
/// channel, pad `false`), closed by the CRC.
///
/// Channel points resolve **by name** per call (P3): a missing point
/// samples as the value 0 and is reported in the returned list, so the
/// caller owns the warn-once policy — a pure function must not keep its
/// own logging state. The channel encoding then applies to that 0
/// uniformly (freq: (0−50)×1000 saturates at i16::MIN). FREQ/DFREQ
/// fields are unconditional (fact-sheet layout) and use the same
/// default when the section omits the channel.
///
/// Returns `(frame bytes, names of referenced-but-missing points)`.
/// `fps` is the effective rate stamping the header timestamps (the
/// startup config or the last applied download) — kept an explicit
/// parameter so the pure function never reads gate state.
pub(crate) fn encode_data_frame_state(
    cfg: &PmuCfg,
    state: &SimulationState,
    epoch: u32,
    idx: u64,
    fps: u16,
    stat: u16,
) -> (Vec<u8>, Vec<String>) {
    let dg_words = cfg.digitals.len().div_ceil(16);
    let mut buf = Vec::with_capacity(
        HEADER_SIZE + 2 + 4 * cfg.phasors.len() + 2 + 2 + 2 * cfg.analogs.len() + 2 * dg_words + 2,
    );
    let mut missing: Vec<String> = Vec::new();

    // Sample one referenced point; a miss records the name (caller warns
    // once) and reads 0 (P3).
    // v2 resolves `device.variable` references; a missing point samples 0 and
    // is reported so the caller owns the warn-once policy (v1 P3 semantics).
    let mut sample = |name: &str| -> f64 {
        let (device, variable) = name.split_once('.').unwrap_or((name, ""));
        state
            .project("pmu", device, variable)
            .map(|value| match &value.value {
                sim_core::value::Value::Bool(b) => f64::from(u8::from(*b)),
                v => v.as_f64().unwrap_or(0.0),
            })
            .unwrap_or_else(|| {
                missing.push(name.to_string());
                0.0
            })
    };
    // Round-to-nearest with i16 saturation; NaN falls out as 0 via the
    // `as` cast (defensive — table values are validated reals).
    let push_i16 = |buf: &mut Vec<u8>, v: f64| {
        let w = v.round().clamp(i16::MIN as f64, i16::MAX as f64) as i16;
        buf.extend_from_slice(&w.to_be_bytes());
    };

    let (soc, fracsec) = frame_time(epoch, idx, fps);
    push_header(&mut buf, FrameKind::Data, &cfg.idcode, soc, fracsec, 0);
    buf.extend_from_slice(&stat.to_be_bytes());
    for p in &cfg.phasors {
        push_i16(&mut buf, sample(&p.re));
        push_i16(&mut buf, sample(&p.im));
    }
    // FREQ: deviation from 50 Hz in mHz (P4); DFREQ: Hz/s ×100.
    let freq = cfg.freq.as_deref().map(&mut sample).unwrap_or(0.0);
    push_i16(&mut buf, (freq - 50.0) * 1000.0);
    let dfreq = cfg.dfreq.as_deref().map(&mut sample).unwrap_or(0.0);
    push_i16(&mut buf, dfreq * 100.0);
    for a in &cfg.analogs {
        push_i16(&mut buf, sample(&a.point));
    }
    // Digitals: bit i of word i/16, LSB = first configured channel; a
    // point value of nonzero reads true, missing points read 0 (=false)
    // through `sample` above — but their names must still be reported,
    // so they go through the same sampler.
    let mut word: u16 = 0;
    let mut bit = 0;
    for d in &cfg.digitals {
        if sample(&d.point) != 0.0 {
            word |= 1 << bit;
        }
        bit += 1;
        if bit == 16 {
            buf.extend_from_slice(&word.to_be_bytes());
            word = 0;
            bit = 0;
        }
    }
    if bit > 0 {
        buf.extend_from_slice(&word.to_be_bytes());
    }

    // SIZE counts the CRC still to append and the CRC covers SIZE —
    // backfill before appending (same ordering contract as build_cfg).
    let size = u16::try_from(buf.len() + 2).expect("DATA frame must fit the u16 SIZE field");
    buf[2..4].copy_from_slice(&size.to_be_bytes());
    append_crc(&mut buf);
    (buf, missing)
}

/// Outcome of one framing cut attempt on the management-pipe read buffer.
pub(crate) enum FrameCut {
    /// Fewer bytes than SYNC+SIZE (or than the declared SIZE): keep
    /// reading.
    Need,
    /// Declared SIZE is impossible (below the SYNC+SIZE+CRC floor or
    /// above the sanity ceiling) — the byte stream is garbage from here;
    /// the caller drops the connection (no resync sentinel exists).
    Desync,
    /// One whole frame split off the front; `buf` keeps the remainder.
    Ready(Vec<u8>),
}

/// Buffered SIZE-based frame cut: while ≥4 bytes are buffered, read the
/// SIZE field and split exactly that many bytes off the front. Chosen
/// over "read 4, then read SIZE−4 more" because one code path handles
/// both split and coalesced TCP segments with no extra awaits, and the
/// inbound path is tiny (the only legal inbound frame is the 24-byte
/// CMD). The generous ceiling bounds desync garbage; legal CMD frames
/// cut at their exact 24 bytes.
pub(crate) fn take_next_frame(buf: &mut Vec<u8>) -> FrameCut {
    if buf.len() < 4 {
        return FrameCut::Need;
    }
    let size = u16::from_be_bytes([buf[2], buf[3]]) as usize;
    if !(6..=MAX_INBOUND_FRAME).contains(&size) {
        return FrameCut::Desync;
    }
    if buf.len() < size {
        return FrameCut::Need;
    }
    let frame: Vec<u8> = buf.drain(..size).collect();
    FrameCut::Ready(frame)
}

/// P7 command dispatch: apply the side effect to `gate` and return the
/// reply frame (if any) for `now_unix`.
///
/// Idcode addressing (P1, relaxed for queries): masters that have not
/// learned our IDCODE yet address the first CFG request with a placeholder
/// (e.g. the truncated `"host:port"`), and the query is read-only — so
/// `0x0004`/`0x0005` answer regardless of the addressed idcode (the reply
/// always carries OUR idcode, which is how the master learns it). Every
/// other command — OpenData/Close/Trigger/heartbeat/download — still
/// demands our exact idcode: a foreign PMU's stream commands must never
/// steer our state.
///
/// CFG requests answer via [`build_cfg`] at the **currently effective**
/// rate (startup config, or the last applied download); OpenData
/// re-anchors `epoch = now_unix` and resets the frame counter (P9)
/// regardless of whether a data client is connected (the stream task
/// idles without a writer); heartbeat echoes with our own idcode; the
/// `0x8000` download announcement is acknowledged (the CFG-2 body that
/// follows is validated by [`handle_cfg2_download`]); everything else
/// stays silent.
pub(crate) fn dispatch_cmd(
    frame: &CmdFrame,
    cfg: &PmuCfg,
    gate: &StreamGate,
    now_unix: u32,
) -> Option<Vec<u8>> {
    let cfg_query = matches!(frame.cmd, CMD_GET_CFG1 | CMD_GET_CFG2);
    if !cfg_query && frame.idcode != cfg.idcode {
        eprintln!(
            "[pmu] command for a foreign idcode, ignored (got {:?}, want {:?}, cmd {:#06x})",
            frame.idcode, cfg.idcode, frame.cmd
        );
        return None;
    }
    match frame.cmd {
        CMD_GET_CFG1 => Some(build_cfg(FrameKind::Cfg1, cfg, gate.current_fps())),
        CMD_GET_CFG2 => Some(build_cfg(FrameKind::Cfg2, cfg, gate.current_fps())),
        CMD_OPEN_DATA => {
            gate.running.store(true, Ordering::SeqCst);
            gate.open_generation(now_unix);
            eprintln!(
                "[pmu] data stream opened (epoch {now_unix}, fps {})",
                gate.current_fps()
            );
            None
        }
        CMD_CLOSE_DATA => {
            gate.running.store(false, Ordering::SeqCst);
            eprintln!("[pmu] data stream closed");
            None
        }
        CMD_HEARTBEAT => Some(build_cmd(&cfg.idcode, now_unix, CMD_HEARTBEAT)),
        CMD_TRIGGER => {
            gate.trigger.store(true, Ordering::SeqCst);
            eprintln!("[pmu] trigger armed (next frame gets STAT bit 11)");
            None
        }
        CMD_CFG_DOWNLOAD => {
            eprintln!("[pmu] cfg download announced, expecting the CFG-2 body");
            Some(build_cmd(&cfg.idcode, now_unix, CMD_ACK))
        }
        other => {
            eprintln!("[pmu] ignoring unsupported command {other:#06x}");
            None
        }
    }
}

/// PERIOD → fps, the inverse of `period_units` (round((1000/fps)×5)):
/// period 50 → 100 fps, 100 → 50, 200 → 25, 5000 → 1. Callers must have
/// rejected `period == 0` (division) and must re-check the 1..=100 range
/// — a period below 50 yields an out-of-range rate and is the caller's
/// NACK case.
fn fps_from_period(period: u16) -> u16 {
    let p = u32::from(period);
    ((5_000 + p / 2) / p) as u16
}

/// Validate and apply a master-pushed CFG-2 download body (the frame
/// that follows the `0x8000` announcement). Only the RATE is taken —
/// the channel layout stays owned by the local yaml config (a download
/// is normally a clone of our own CFG-1 with PERIOD overwritten, so the
/// dimensions agree anyway). Acceptance criteria, each failure answered
/// with the NACK word (mirroring the reference substation's
/// PERIOD-legality gate):
///
/// - addressed to OUR idcode (by download time the master has learned
///   it from our CFG-1 — placeholder addressing is not tolerated for a
///   state-changing frame);
/// - exactly one PMU block (this substation is single-PMU);
/// - TIME_BASE 1_000_000 µs (our fixed projection);
/// - PERIOD ≠ 0 and mapping back to a rate within 1..=100.
///
/// On acceptance the stream is retuned atomically: rate applied, epoch
/// re-anchored to `now_unix`, counter to 0 — the next emitted frame
/// already paces and stamps at the new rate (no backwards time axis,
/// no torn old-index/new-rate frame).
pub(crate) fn handle_cfg2_download(
    dl: &InboundCfg2,
    cfg: &PmuCfg,
    gate: &StreamGate,
    now_unix: u32,
) -> Option<Vec<u8>> {
    if dl.idcode != cfg.idcode {
        eprintln!(
            "[pmu] cfg download for a foreign idcode, ignored (got {:?}, want {:?})",
            dl.idcode, cfg.idcode
        );
        return None;
    }
    let reject = |reason: &str| {
        eprintln!(
            "[pmu] cfg download rejected (period {}): {reason}, replying NACK",
            dl.period
        );
        Some(build_cmd(&cfg.idcode, now_unix, CMD_NACK))
    };
    if dl.num_pmu != 1 {
        return reject("download must target exactly this one PMU");
    }
    if dl.time_base != 1_000_000 {
        return reject("TIME_BASE must be 1_000_000 (us)");
    }
    if dl.period == 0 {
        return reject("PERIOD 0 is outside the spec domain");
    }
    let fps = fps_from_period(dl.period);
    if !(1..=100).contains(&fps) {
        return reject("PERIOD maps to a rate outside 1..=100 fps");
    }
    gate.reanchor_fps(now_unix, fps);
    eprintln!(
        "[pmu] cfg download applied (period {}, fps {fps}, epoch {now_unix})",
        dl.period
    );
    Some(build_cmd(&cfg.idcode, now_unix, CMD_ACK))
}

// ---------------------------------------------------------------------------
// Session plumbing (socket behaviour covered by the plan's task-5 e2e)
// ---------------------------------------------------------------------------

/// Per-`recv` chunk of the management read loop — larger than any legal
/// inbound CMD frame (24 B) so coalesced bursts drain in few syscalls.
const READ_CHUNK: usize = 1024;

/// Handle to a running PMU substation. Dropping it does **not** stop
/// the server (tokio tasks are detached); main calls
/// [`abort`](Self::abort) at shutdown — same lifecycle contract as
/// [`crate::iec104::Iec104Handle`].
///
/// # Why `abort()` is safe (same rationale as iec104)
///
/// Every blocking point below is a tokio-managed resource (async
/// sockets/timers owned by the runtime); `JoinHandle::abort` cancels
/// futures between await points and dropped tasks release their socket
/// halves. No OS-exclusive resource (no COM port, no raw-syscall
/// listener) exists here, so the Modbus stop-and-join discipline does
/// not apply. Per-connection data-pipe tasks are detached: they own
/// nothing exclusive and end with the runtime.
#[must_use]
pub struct PmuHandle {
    mgmt: JoinHandle<()>,
    data: JoinHandle<()>,
    stream: JoinHandle<()>,
}

impl PmuHandle {
    /// Cancel the accept loops and the streaming ticker (process-level
    /// shutdown granularity, mirroring the iec104 handle).
    pub fn abort(self) {
        self.mgmt.abort();
        self.data.abort();
        self.stream.abort();
    }
}

/// Bind both pipes and launch the session tasks. Binds synchronously
/// (std listeners flipped non-blocking, then handed to tokio) exactly
/// like [`crate::iec104::server::spawn`], so a busy port fails the
/// caller immediately instead of surfacing later as a dead pipe. The
/// bind resolution: `cfg.bind` defaults to `0.0.0.0:8000`; the data
/// pipe is the same IP at mgmt port + 1.
///
/// Contract: `cfg` passed an enabled section (main gates on
/// `PmuCfg::enabled()` — plan task 4); a stray `bind: "off"` simply
/// fails SocketAddr parsing and returns `Err`.
pub async fn spawn(
    state: Arc<SimulationState>,
    cfg: PmuCfg,
    bind: SocketAddr,
    data: SocketAddr,
    fps: u16,
    driver_id: String,
) -> std::io::Result<PmuHandle> {
    let mgmt_addr = bind;
    let data_addr = data;
    let mgmt_listener = bind_nonblocking(&mgmt_addr)?;
    let data_listener = bind_nonblocking(&data_addr)?;
    eprintln!("[pmu] server listening (mgmt {mgmt_addr}, data {data_addr}, fps {fps})");

    let cfg = Arc::new(cfg);
    let gate = Arc::new(StreamGate::new(fps));
    let trace = state.trace();
    let mgmt = tokio::spawn(mgmt_task(
        mgmt_listener,
        cfg.clone(),
        gate.clone(),
        trace.clone(),
        driver_id.clone(),
    ));
    let data = tokio::spawn(data_task(data_listener, gate.clone(), trace, driver_id));
    let stream = tokio::spawn(stream_task(state, cfg, gate));
    Ok(PmuHandle { mgmt, data, stream })
}

/// Bind a std listener synchronously and flip it non-blocking for tokio.
fn bind_nonblocking(addr: &SocketAddr) -> std::io::Result<TcpListener> {
    let l = std::net::TcpListener::bind(addr)?;
    l.set_nonblocking(true)?;
    TcpListener::from_std(l)
}

/// Management pipe (P8): strictly one master at a time — the accept
/// loop only returns to `accept()` after the current master's read
/// loop ends, so a second master waits in the TCP backlog. A master
/// hanging up disarms the stream (the data pipe itself stays open).
async fn mgmt_task(
    listener: TcpListener,
    cfg: Arc<PmuCfg>,
    gate: Arc<StreamGate>,
    trace: Option<TraceRegistry>,
    driver_id: String,
) {
    loop {
        match listener.accept().await {
            Ok((sock, addr)) => {
                eprintln!("[pmu] master connected (mgmt) {addr}");
                let context = TraceContext::new("pmu")
                    .with_peer(addr.to_string())
                    .with_conn_id(addr.to_string())
                    .with_pipe("mgmt");
                serve_master(sock, &cfg, &gate, trace.as_ref(), &driver_id, &context).await;
                gate.running.store(false, Ordering::SeqCst);
                eprintln!("[pmu] master disconnected (mgmt), data stream stopped: {addr}");
            }
            Err(e) => {
                // Transient accept errors must not kill the pipe; brief
                // sleep so a poisoned listener cannot spin a core.
                eprintln!("[pmu] mgmt accept error: {e}");
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    }
}

/// Management-pipe idle timeout (P5): a master that connects and then
/// sends nothing would hold the exclusively-served mgmt session forever
/// (P8 serial acceptance). 60 s of byte silence ends the session so the
/// next master in the backlog gets served. Deliberately a plain named
/// constant (not e2e-tested — a 60 s test would dominate the suite;
/// tune here).
const MGMT_IDLE_TIMEOUT: Duration = Duration::from_secs(60);

/// One master's command loop: accumulate reads, cut frames by SIZE,
/// dispatch, write the reply (if any). Undecodable-but-well-cut frames
/// (e.g. CRC damage) are dropped silently — the SIZE cut already
/// recovered the boundary, so the stream stays in sync. An impossible
/// SIZE desyncs the byte stream: drop the connection (no resync
/// sentinel exists in the protocol; the master retries). Reading also
/// carries the idle timeout above — `Ok(0)`/errors break as before.
async fn serve_master(
    mut sock: TcpStream,
    cfg: &PmuCfg,
    gate: &StreamGate,
    trace: Option<&TraceRegistry>,
    driver_id: &str,
    context: &TraceContext,
) {
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; READ_CHUNK];
    loop {
        let read = tokio::time::timeout(MGMT_IDLE_TIMEOUT, sock.read(&mut chunk)).await;
        let n = match read {
            // Elapsed: 60 s without a single byte — end the session (P5).
            Err(_idle) => {
                eprintln!("[pmu] mgmt master idle over 60s, closing session");
                break;
            }
            Ok(Ok(0)) | Ok(Err(_)) => break,
            Ok(Ok(n)) => n,
        };
        if let Some(trace) = trace {
            dump(trace, driver_id, Dir::Rx, &chunk[..n], context);
        }
        buf.extend_from_slice(&chunk[..n]);
        loop {
            match take_next_frame(&mut buf) {
                FrameCut::Need => break,
                FrameCut::Desync => {
                    eprintln!("[pmu] mgmt byte stream desynced, dropping master");
                    return;
                }
                FrameCut::Ready(frame) => {
                    // Two legal inbound shapes: the 24-byte CMD frame,
                    // and (after an 0x8000 announcement) the master's
                    // pushed CFG-2 body — distinguished by the SYNC word,
                    // so a failed CMD parse falls through to the CFG-2
                    // parser before the frame is dropped.
                    let reply = match parse_cmd(&frame) {
                        Ok(cmd) => dispatch_cmd(&cmd, cfg, gate, unix_now()),
                        Err(e) => match parse_cfg2(&frame) {
                            Ok(dl) => handle_cfg2_download(&dl, cfg, gate, unix_now()),
                            Err(_) => {
                                eprintln!("[pmu] dropping undecodable command frame ({e})");
                                None
                            }
                        },
                    };
                    if let Some(bytes) = reply {
                        if sock.write_all(&bytes).await.is_err() {
                            return; // master went away mid-reply
                        }
                        if let Some(trace) = trace {
                            dump(trace, driver_id, Dir::Tx, &bytes, context);
                        }
                    }
                }
            }
        }
    }
}

/// Data pipe (P8): every accepted connection becomes the stream target
/// by replacing the writer slot — installing the new sender drops the
/// old one, which ends the replaced connection's receive loop (its
/// socket task exits and TCP closes). The replaced side never observes
/// an error frame; it simply sees EOF, matching the field behaviour of
/// the reference implementations the plan analysed.
async fn data_task(
    listener: TcpListener,
    gate: Arc<StreamGate>,
    trace: Option<TraceRegistry>,
    driver_id: String,
) {
    loop {
        match listener.accept().await {
            Ok((sock, addr)) => {
                eprintln!("[pmu] data client connected (stream target) {addr}");
                let (tx, rx) = mpsc::unbounded_channel::<Vec<u8>>();
                *gate.writer.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
                let context = TraceContext::new("pmu")
                    .with_peer(addr.to_string())
                    .with_conn_id(addr.to_string())
                    .with_pipe("data");
                tokio::spawn(data_conn_task(
                    sock,
                    rx,
                    trace.clone(),
                    driver_id.clone(),
                    context,
                ));
            }
            Err(e) => {
                eprintln!("[pmu] data accept error: {e}");
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    }
}

/// Drain the stream channel into one data-pipe socket. Exits when the
/// channel closes (a newer client took over) or a write fails (peer
/// gone); in the write-failure case the dropped receiver makes the
/// next stream tick's `send` fail, which clears the stale slot.
async fn data_conn_task(
    mut sock: TcpStream,
    mut rx: mpsc::UnboundedReceiver<Vec<u8>>,
    trace: Option<TraceRegistry>,
    driver_id: String,
    context: TraceContext,
) {
    while let Some(frame) = rx.recv().await {
        if sock.write_all(&frame).await.is_err() {
            break;
        }
        if let Some(trace) = &trace {
            dump(trace, &driver_id, Dir::Tx, &frame, &context);
        }
    }
}

/// The single streaming ticker: every 1/fps, when the gate is open and
/// a data client exists, sample the current table snapshot and emit
/// frame `frame_index` (advancing only on emission — timestamps never
/// jump across writer gaps). Missing point references warn once per
/// name for the process lifetime (P3; a REST re-add clears the value
/// gap but the warning stays silenced — acceptable for an operator
/// hint, and re-arming it would need diffing every frame).
///
/// Pacing is a `sleep_until` chain re-reading the effective rate every
/// tick (not a `tokio::time::interval`, which is fixed at construction):
/// an accepted CFG-2 download retunes the rate mid-session, and the
/// schedule must follow. The next wake is always advanced BEFORE the
/// emit decision, so a closed stream does not accumulate debt; when a
/// rate-up wakes us with the schedule in the past (the old slow period
/// still pending), it resets to now+period instead of bursting.
async fn stream_task(state: Arc<SimulationState>, cfg: Arc<PmuCfg>, gate: Arc<StreamGate>) {
    // from_secs_f64 keeps non-divisor rates (fps 30 → 33.333… ms)
    // accurate, where whole-millisecond division would drift.
    let mut next = tokio::time::Instant::now();
    let mut warned: HashSet<String> = HashSet::new();

    loop {
        tokio::time::sleep_until(next).await;
        let now = tokio::time::Instant::now();
        let period = Duration::from_secs_f64(1.0 / f64::from(gate.current_fps()));
        next += period;
        if next <= now {
            next = now + period; // sped up mid-wait: no catch-up burst
        }
        if !gate.running.load(Ordering::SeqCst) {
            continue;
        }
        // Clone under the short lock; the encode + send happen outside.
        let tx = gate
            .writer
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let Some(tx) = tx else {
            continue; // open but no data client: idle (P8, frame counter holds)
        };
        // One lock reserves (epoch, idx, fps) together — a racing
        // OpenData or rate download can no longer stamp this frame with
        // a torn generation (P2).
        let (epoch, idx, fps) = gate.take_frame_number();
        let stat = if gate.trigger.swap(false, Ordering::SeqCst) {
            STAT_TRIGGER
        } else {
            0
        };
        let (frame, missing) = encode_data_frame_state(&cfg, &state, epoch, idx, fps, stat);
        for name in &missing {
            if warned.insert(name.clone()) {
                let reason = state.absence_reason(name);
                eprintln!(
                    "[pmu] mapped point {name} is not projected ({reason}); reads 0 until it is"
                );
            }
        }
        if tx.send(frame).is_err() {
            // Receiver gone (peer disconnect): clear the slot until the
            // next data-pipe connection — but only if the slot still
            // holds THIS sender (a replacement racing the failure must
            // survive, P4).
            clear_writer_if_same(&gate, &tx);
        }
    }
}

/// Current unix time in whole seconds (SOC field granularity; the
/// sub-second part comes from the frame counter per P9, never from the
/// wall clock — so ticks stay evenly spaced even across scheduler
/// jitter).
fn unix_now() -> u32 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as u32)
        .unwrap_or(0)
}

// ---------------------------------------------------------------------------
// v2 driver adapter
// ---------------------------------------------------------------------------

/// v2 [`ProtocolDriver`] adapter around the ported v1 substation server.
///
/// All protocol work lives in the ported session code above; this type only
/// resolves the v2 driver config (bind, dual-pipe ports, rate, channel table),
/// starts/stops the tokio tasks, and reports status. Values are sampled from
/// the shared [`SimulationState`] and there is no write path, so the face holds
/// no truth of its own.
pub struct PmuServer {
    driver_id: String,
    mgmt_bind: String,
    data_bind: String,
    fps: u16,
    cfg: Arc<PmuCfg>,
    handle: Option<PmuHandle>,
    runtime: Option<tokio::runtime::Runtime>,
    driver_state: DriverState,
    last_error: Option<String>,
    model_version: u64,
    devices: usize,
    points: usize,
}

impl PmuServer {
    /// Resolve configuration only; the sockets open in
    /// [`ProtocolDriver::start`], so `simulator check` never binds anything.
    pub fn bind(model: &Model, driver_id: &str) -> anyhow::Result<Self> {
        let cfg_driver = model
            .drivers
            .get(driver_id)
            .ok_or_else(|| anyhow::anyhow!("unknown driver {driver_id:?}"))?;
        if cfg_driver.protocol != Protocol::Pmu {
            anyhow::bail!("driver {driver_id:?} is not pmu");
        }
        let (transport, _) = parse_transport(
            &cfg_driver.options,
            &format!("/drivers/{driver_id}/options"),
            cfg_driver.protocol,
        )?;
        if transport != Transport::Tcp {
            anyhow::bail!("driver {driver_id:?} is not a pmu tcp instance");
        }
        let bind_cfg = cfg_driver
            .bind
            .clone()
            .ok_or_else(|| anyhow::anyhow!("pmu driver {driver_id:?} has no bind"))?;
        let mgmt_addr: SocketAddr = bind_cfg
            .parse()
            .map_err(|error| anyhow::anyhow!("/drivers/{driver_id}/bind {bind_cfg:?}: {error}"))?;
        let data_port = mgmt_addr.port().checked_add(1).ok_or_else(|| {
            anyhow::anyhow!(
                "pmu data port = mgmt({}) + 1 overflows u16",
                mgmt_addr.port()
            )
        })?;
        let data_addr = SocketAddr::new(mgmt_addr.ip(), data_port);
        let fps = cfg_driver
            .options
            .get("data_rate_fps")
            .and_then(serde_yaml::Value::as_u64)
            .unwrap_or(25);
        if !(1..=100).contains(&fps) {
            anyhow::bail!("/drivers/{driver_id}/options/data_rate_fps must be 1..=100 (got {fps})");
        }
        let channels = cfg_driver.options.get("channels").cloned().ok_or_else(|| {
            anyhow::anyhow!(
                "/drivers/{driver_id}/options/channels is required (idcode, stn, phasors…)"
            )
        })?;
        let cfg: PmuCfg = serde_yaml::from_value(channels)
            .map_err(|error| anyhow::anyhow!("/drivers/{driver_id}/options/channels: {error}"))?;
        cfg.validate()
            .map_err(|error| anyhow::anyhow!("/drivers/{driver_id}/options/channels: {error}"))?;
        // D93: a PMU channel references points by name, and an unknown name used
        // to sample a silent 0 on the wire. Check every one of them against the
        // declared scope, keeping the config path that names each reference.
        let mut refs: Vec<sim_core::validate::DriverPointRef> = Vec::new();
        for (index, phasor) in cfg.phasors.iter().enumerate() {
            let base = format!("/drivers/{driver_id}/options/channels/phasors/{index}");
            refs.push(sim_core::validate::DriverPointRef::new(
                format!("{base}/re"),
                phasor.re.clone(),
            ));
            refs.push(sim_core::validate::DriverPointRef::new(
                format!("{base}/im"),
                phasor.im.clone(),
            ));
        }
        for (table, point) in [("freq", cfg.freq.as_ref()), ("dfreq", cfg.dfreq.as_ref())] {
            if let Some(point) = point {
                refs.push(sim_core::validate::DriverPointRef::new(
                    format!("/drivers/{driver_id}/options/channels/{table}"),
                    point.clone(),
                ));
            }
        }
        for (table, entries) in [("analogs", &cfg.analogs), ("digitals", &cfg.digitals)] {
            for (index, entry) in entries.iter().enumerate() {
                refs.push(sim_core::validate::DriverPointRef::new(
                    format!("/drivers/{driver_id}/options/channels/{table}/{index}/point"),
                    entry.point.clone(),
                ));
            }
        }
        let projected =
            sim_core::validate::driver_point_scope(model, driver_id, cfg_driver, &refs)?;
        let devices = projected
            .iter()
            .filter_map(|point| point.split('.').next())
            .collect::<std::collections::BTreeSet<_>>()
            .len();
        // `points` stays the **wire channel** count rather than the projected
        // point count: CFG-2 declares this many channels and DATA must carry
        // exactly that many, so the number describes the frame the master was
        // handed, not how many of its sources are currently live.
        let points = cfg.phasors.len() * 2
            + usize::from(cfg.freq.is_some())
            + usize::from(cfg.dfreq.is_some())
            + cfg.analogs.len()
            + cfg.digitals.len();
        Ok(Self {
            driver_id: driver_id.to_string(),
            mgmt_bind: mgmt_addr.to_string(),
            data_bind: data_addr.to_string(),
            fps: fps as u16,
            cfg: Arc::new(cfg),
            handle: None,
            runtime: None,
            driver_state: DriverState::Stopped,
            last_error: None,
            model_version: model.model_version,
            devices,
            points,
        })
    }

    pub fn bind_addr(&self) -> &str {
        &self.mgmt_bind
    }

    pub fn data_addr(&self) -> &str {
        &self.data_bind
    }
}

impl ProtocolDriver for PmuServer {
    fn id(&self) -> &str {
        &self.driver_id
    }

    fn protocol(&self) -> &'static str {
        "pmu"
    }

    fn validate(&self, _model: &Model) -> DriverResult<()> {
        // The channel table was already validated at bind time; nothing else to
        // check per model version because PMU points resolve by name.
        Ok(())
    }

    fn start(&mut self, ctx: DriverCtx) -> DriverResult<()> {
        if self.handle.is_some() {
            return Err(DriverError::AlreadyRunning(self.driver_id.clone()));
        }
        let mgmt_addr: SocketAddr = self
            .mgmt_bind
            .parse()
            .map_err(|error| DriverError::Failed(self.driver_id.clone(), format!("{error}")))?;
        let data_addr: SocketAddr = self
            .data_bind
            .parse()
            .map_err(|error| DriverError::Failed(self.driver_id.clone(), format!("{error}")))?;
        // The ported substation is async (tokio); v2 drivers are sync, so the
        // face owns a dedicated runtime that `stop` shuts down. Binds happen
        // inside the runtime context (`TcpListener::from_std` needs a reactor).
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .map_err(|error| {
                self.driver_state = DriverState::Failed;
                self.last_error = Some(error.to_string());
                DriverError::Io(self.driver_id.clone(), error.to_string())
            })?;
        // `start` is a sync trait method that may be called from a tokio
        // worker; `block_on` there would panic. Run setup on the driver's own
        // runtime and hand the result back over a channel (same pattern as S7).
        let (tx, rx) = std::sync::mpsc::channel();
        let cfg = (*self.cfg).clone();
        let state = ctx.state;
        let fps = self.fps;
        let driver_id = self.driver_id.clone();
        runtime.spawn(async move {
            let _ = tx.send(spawn(state, cfg, mgmt_addr, data_addr, fps, driver_id).await);
        });
        let handle = rx
            .recv()
            .map_err(|_| {
                DriverError::Io(
                    self.driver_id.clone(),
                    "pmu setup task died before answering".to_string(),
                )
            })?
            .map_err(|error| {
                self.driver_state = DriverState::Failed;
                self.last_error = Some(error.to_string());
                DriverError::Io(self.driver_id.clone(), error.to_string())
            })?;
        self.runtime = Some(runtime);
        self.handle = Some(handle);
        self.driver_state = DriverState::Running;
        self.last_error = None;
        tracing::info!(
            target: "simulator::driver",
            driver_id = self.driver_id.as_str(),
            protocol = "pmu",
            event = "server_start",
            bind = %format!("{}/{}", self.mgmt_bind, self.data_bind),
            "pmu server started"
        );
        Ok(())
    }

    fn stop(&mut self) -> DriverResult<()> {
        if let Some(handle) = self.handle.take() {
            handle.abort();
        }
        if let Some(runtime) = self.runtime.take() {
            // Dropping the runtime is what joins its tasks and closes the
            // sockets they own, and a reload rebinds the same ports right
            // after, so the drop has to be waited on (D95). It still happens
            // off-thread: `Runtime::drop` joins worker threads, which is
            // illegal to trigger from inside an async context.
            if !crate::driver_shutdown::drop_runtime_and_wait(runtime) {
                self.driver_state = DriverState::Failed;
                self.last_error = Some("driver runtime did not release its sockets".to_string());
                return Err(DriverError::Io(
                    self.driver_id.clone(),
                    "timed out releasing the driver runtime".to_string(),
                ));
            }
        }
        self.driver_state = DriverState::Stopped;
        tracing::info!(
            target: "simulator::driver",
            driver_id = self.driver_id.as_str(),
            protocol = "pmu",
            event = "server_stop",
            "pmu server stopped"
        );
        Ok(())
    }

    fn status(&self) -> DriverStatus {
        DriverStatus {
            id: self.driver_id.clone(),
            protocol: "pmu",
            enabled: true,
            state: self.driver_state,
            bind: Some(format!(
                "{}/{} fps={}",
                self.mgmt_bind, self.data_bind, self.fps
            )),
            devices: self.devices,
            points: self.points,
            model_version: self.model_version,
            trace_kind: crate::observability::TraceKind::Raw,
            last_error: self.last_error.clone(),
        }
    }

    fn rebuild(&mut self, model: &Model, state: Arc<SimulationState>) -> DriverResult<()> {
        self.stop()?;
        let refreshed = Self::bind(model, &self.driver_id)
            .map_err(|error| DriverError::Failed(self.driver_id.clone(), error.to_string()))?;
        *self = refreshed;
        self.start(DriverCtx { state })
    }
}
#[cfg(test)]
mod tests {
    use super::super::codec::{build_cmd, parse_cmd, verify_crc};

    #[test]
    fn cmd_roundtrip_and_crc() {
        let f = build_cmd("SIMPMU1", 12345, 0x0002);
        assert_eq!(f.len(), 24);
        assert!(verify_crc(&f));
        let parsed = parse_cmd(&f).expect("our own frame parses");
        assert_eq!(parsed.idcode, "SIMPMU1");
        assert_eq!(parsed.cmd, 0x0002);
    }
}
