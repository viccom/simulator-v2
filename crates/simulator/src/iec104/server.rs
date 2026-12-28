//! IEC 60870-5-104 slave over the v1 link/ASDU codecs.
//!
//! Supports STARTDT/STOPDT, GI, COT=3 change push, clock sync and the 45..=51
//! control matrix; all values come from the shared snapshot and all writes go
//! through `SimulationState::write` with an ack.
//!
//! Task topology per connection (T6.3, mirroring v1's flow-control split):
//!
//! ```text
//! serve_connection
//!  ├─ reader  select{ socket.read(), t2 ack, t3 idle heartbeat, t1 heartbeat
//!  │                                 reply, push tick, stop }
//!  │     └─ enqueues unstamped OutItem's, never awaits the window
//!  └─ writer  (sole stamper) FIFO drain -> k-window gate -> batched write_all
//! ```
//!
//! The reader must not park on a full window: the S/I frame that reopens the
//! window arrives on the read half, so blocking there deadlocks the link it is
//! waiting for. Keeping stamping in one task is also what makes an echo land
//! strictly ahead of the data frames queued after it.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::net::{SocketAddr, TcpListener};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::tcp::OwnedWriteHalf;
use tokio::net::TcpStream;
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::{watch, Mutex};

use sim_core::config::Protocol;
use sim_core::data::DataValue;
use sim_core::iec104_map::{Iec104Map, Iec104Point};
use sim_core::model::Model;
use sim_core::quality::Quality;
use sim_core::value::{DataType, Value};
use sim_core::write::WriteSource;

use crate::driver::{
    DriverCtx, DriverError, DriverResult, DriverState, DriverStatus, ProtocolDriver,
};
use crate::iec104::{asdu, link};
use crate::observability::{dump, Dir, TraceContext, TraceRegistry};
use crate::simulation::SimulationState;

/// Cause-of-transmission pseudo codes for a rejected-but-plausible command:
/// the type id / CA that the slave does not serve becomes the cause it answers
/// with, P/N set. Same convention the 101 face uses (`iec101::session`).
const PSEUDO_UNKNOWN_TYPE: u8 = 44;
const PSEUDO_UNKNOWN_COT: u8 = 45;
const PSEUDO_UNKNOWN_CA: u8 = 46;

#[derive(Debug, Clone)]
struct Config {
    max_connections: usize,
    push_ms: u64,
    /// t1/t2/t3 + k/w, validated at load (`simulator check`) and again here.
    flow: sim_core::iec104_flow::Iec104Flow,
}

impl Config {
    fn from_model(model: &Model, driver_id: &str) -> anyhow::Result<Self> {
        let driver = model
            .drivers
            .get(driver_id)
            .ok_or_else(|| anyhow::anyhow!("unknown driver {driver_id:?}"))?;
        let number = |key: &str, fallback: u64| {
            driver
                .options
                .get(key)
                .and_then(serde_yaml::Value::as_u64)
                .unwrap_or(fallback)
        };
        Ok(Self {
            max_connections: number("max_connections", 8).max(1) as usize,
            push_ms: number("push_ms", 200).max(10),
            flow: sim_core::iec104_flow::Iec104Flow::from_options(
                &driver.options,
                &format!("/drivers/{driver_id}/options"),
            )?,
        })
    }
}

pub struct Iec104Server {
    driver_id: String,
    configured_bind: String,
    bind: String,
    listener: Option<TcpListener>,
    state: Option<Arc<SimulationState>>,
    map: Arc<Iec104Map>,
    selected: BTreeSet<String>,
    push_ms: u64,
    max_connections: usize,
    flow: sim_core::iec104_flow::Iec104Flow,
    stop: Option<watch::Sender<bool>>,
    task: Option<tokio::task::JoinHandle<()>>,
    /// The accept task runs on a **private** runtime, not the process runtime:
    /// `stop()` has to block while it waits, and a task woken onto the queue of
    /// the very worker that is blocking never gets polled (the same cold-stop
    /// hang OPC UA had). Dropping this runtime is the teardown signal.
    runtime: Option<tokio::runtime::Runtime>,
    driver_state: DriverState,
    last_error: Option<String>,
    model_version: u64,
}

impl Iec104Server {
    /// Parse the option table, map and supervision timers without binding
    /// (D92/C3).
    pub fn validate_config(model: &Model, driver_id: &str) -> anyhow::Result<()> {
        let cfg = model
            .drivers
            .get(driver_id)
            .ok_or_else(|| anyhow::anyhow!("unknown driver {driver_id:?}"))?;
        if cfg.protocol != Protocol::Iec104 {
            anyhow::bail!("driver {driver_id:?} is not iec104");
        }
        let bind = cfg
            .bind
            .as_deref()
            .ok_or_else(|| anyhow::anyhow!("iec104 driver {driver_id:?} has no bind"))?;
        sim_core::validate::validate_host_port(bind, &format!("/drivers/{driver_id}/bind"))
            .map_err(|error| anyhow::anyhow!(error.to_string()))?;
        model
            .iec104_map(driver_id)
            .ok_or_else(|| anyhow::anyhow!("iec104 projection {driver_id:?} missing"))?;
        Config::from_model(model, driver_id)?;
        Ok(())
    }

    pub fn bind(model: &Model, driver_id: &str) -> anyhow::Result<Self> {
        let cfg = model
            .drivers
            .get(driver_id)
            .ok_or_else(|| anyhow::anyhow!("unknown driver {driver_id:?}"))?;
        if cfg.protocol != Protocol::Iec104 {
            anyhow::bail!("driver {driver_id:?} is not iec104");
        }
        let configured_bind = cfg
            .bind
            .clone()
            .ok_or_else(|| anyhow::anyhow!("iec104 driver {driver_id:?} has no bind"))?;
        let (host, port) = parse_host_port(&configured_bind)?;
        let listener = TcpListener::bind((host.as_str(), port))
            .map_err(|error| anyhow::anyhow!("bind iec104 {host}:{port}: {error}"))?;
        let bind = listener.local_addr()?.to_string();
        let map = model
            .iec104_map(driver_id)
            .ok_or_else(|| anyhow::anyhow!("iec104 projection {driver_id:?} missing"))?
            .clone();
        let selected = map
            .points
            .iter()
            .map(|point| point.device.clone())
            .collect();
        let config = Config::from_model(model, driver_id)?;
        Ok(Self {
            driver_id: driver_id.to_string(),
            configured_bind,
            bind,
            listener: Some(listener),
            state: None,
            map: Arc::new(map),
            selected,
            push_ms: config.push_ms,
            max_connections: config.max_connections,
            flow: config.flow,
            stop: None,
            task: None,
            runtime: None,
            driver_state: DriverState::Stopped,
            last_error: None,
            model_version: model.model_version,
        })
    }

    pub fn bind_addr(&self) -> &str {
        &self.bind
    }
}

impl ProtocolDriver for Iec104Server {
    fn id(&self) -> &str {
        &self.driver_id
    }

    fn protocol(&self) -> &'static str {
        "iec104"
    }

    fn validate(&self, model: &Model) -> DriverResult<()> {
        model
            .iec104_map(&self.driver_id)
            .map(|_| ())
            .ok_or_else(|| {
                DriverError::Invalid(
                    self.driver_id.clone(),
                    "iec104 projection missing".to_string(),
                )
            })
    }

    fn start(&mut self, ctx: DriverCtx) -> DriverResult<()> {
        if self.task.is_some() {
            return Err(DriverError::AlreadyRunning(self.driver_id.clone()));
        }
        let listener = self
            .listener
            .take()
            .ok_or_else(|| DriverError::NotRunning(self.driver_id.clone()))?;
        listener
            .set_nonblocking(true)
            .map_err(|error| DriverError::Io(self.driver_id.clone(), error.to_string()))?;
        let tokio_listener = tokio::net::TcpListener::from_std(listener)
            .map_err(|error| DriverError::Io(self.driver_id.clone(), error.to_string()))?;
        let (stop_tx, stop_rx) = watch::channel(false);
        self.stop = Some(stop_tx);
        self.state = Some(ctx.state.clone());
        self.driver_state = DriverState::Running;
        self.last_error = None;
        let map = self.map.clone();
        let state = ctx.state;
        let trace = state.trace();
        let driver_id = self.driver_id.clone();
        let config = Config {
            max_connections: self.max_connections,
            push_ms: self.push_ms,
            flow: self.flow,
        };
        // Same ownership shape as OPC UA: the task holds the listener, so only
        // its completion frees the port a reload wants back (D95). It runs on a
        // private runtime so `stop()` can block without stranding it.
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .map_err(|error| {
                DriverError::Io(
                    self.driver_id.clone(),
                    format!("build iec104 runtime: {error}"),
                )
            })?;
        self.task = Some(runtime.spawn(async move {
            run_server(
                tokio_listener,
                map,
                state,
                config,
                stop_rx,
                trace,
                driver_id,
            )
            .await;
        }));
        self.runtime = Some(runtime);
        tracing::info!(
            target: "simulator::driver",
            driver_id = self.driver_id.as_str(),
            protocol = "iec104",
            event = "server_start",
            bind = %self.bind,
            "iec104 server started"
        );
        Ok(())
    }

    fn stop(&mut self) -> DriverResult<()> {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(true);
        }
        if let Some(task) = self.task.take() {
            task.abort();
        }
        if let Some(runtime) = self.runtime.take() {
            if !crate::driver_shutdown::drop_runtime_and_wait(runtime) {
                self.driver_state = DriverState::Failed;
                self.last_error = Some("iec104 runtime did not release its sockets".to_string());
                return Err(DriverError::Io(
                    self.driver_id.clone(),
                    "timed out releasing the iec104 runtime".to_string(),
                ));
            }
        }
        self.driver_state = DriverState::Stopped;
        tracing::info!(
            target: "simulator::driver",
            driver_id = self.driver_id.as_str(),
            protocol = "iec104",
            event = "server_stop",
            "iec104 server stopped"
        );
        Ok(())
    }

    fn status(&self) -> DriverStatus {
        DriverStatus {
            id: self.driver_id.clone(),
            protocol: "iec104",
            enabled: true,
            state: self.driver_state,
            bind: Some(self.bind.clone()),
            devices: self.selected.len(),
            points: self.map.points.len(),
            model_version: self.model_version,
            trace_kind: crate::observability::TraceKind::Raw,
            last_error: self.last_error.clone(),
        }
    }

    fn rebuild(&mut self, model: &Model, state: Arc<SimulationState>) -> DriverResult<()> {
        self.stop()?;
        let (host, port) = parse_host_port(&self.configured_bind)
            .map_err(|error| DriverError::Failed(self.driver_id.clone(), error.to_string()))?;
        let listener = TcpListener::bind((host.as_str(), port))
            .map_err(|error| DriverError::Io(self.driver_id.clone(), error.to_string()))?;
        self.bind = listener
            .local_addr()
            .map_err(|error| DriverError::Io(self.driver_id.clone(), error.to_string()))?
            .to_string();
        self.map = Arc::new(
            model
                .iec104_map(&self.driver_id)
                .ok_or_else(|| {
                    DriverError::Invalid(
                        self.driver_id.clone(),
                        "iec104 projection missing".to_string(),
                    )
                })?
                .clone(),
        );
        self.selected = self
            .map
            .points
            .iter()
            .map(|point| point.device.clone())
            .collect();
        let config = Config::from_model(model, &self.driver_id)
            .map_err(|error| DriverError::Failed(self.driver_id.clone(), error.to_string()))?;
        self.max_connections = config.max_connections;
        self.push_ms = config.push_ms;
        self.flow = config.flow;
        self.model_version = model.model_version;
        self.listener = Some(listener);
        self.driver_state = DriverState::Stopped;
        self.start(DriverCtx { state })
    }
}

fn parse_host_port(endpoint: &str) -> anyhow::Result<(String, u16)> {
    let (host, port) = endpoint
        .rsplit_once(':')
        .ok_or_else(|| anyhow::anyhow!("IEC104 bind must be host:port, got {endpoint:?}"))?;
    let port = port
        .parse::<u16>()
        .map_err(|error| anyhow::anyhow!("invalid IEC104 port: {error}"))?;
    Ok((host.to_string(), port))
}

async fn run_server(
    listener: tokio::net::TcpListener,
    map: Arc<Iec104Map>,
    state: Arc<SimulationState>,
    config: Config,
    mut stop: watch::Receiver<bool>,
    trace: Option<TraceRegistry>,
    driver_id: String,
) {
    let active = Arc::new(AtomicUsize::new(0));
    while !*stop.borrow() {
        tokio::select! {
            _ = stop.changed() => break,
            accepted = listener.accept() => {
                let Ok((stream, addr)) = accepted else { continue };
                if active.fetch_add(1, Ordering::SeqCst) >= config.max_connections {
                    active.fetch_sub(1, Ordering::SeqCst);
                    drop(stream);
                    continue;
                }
                let guard = ActiveGuard(active.clone());
                let map = map.clone();
                let state = state.clone();
                let config = config.clone();
                let stop = stop.clone();
                let trace = trace.clone();
                let driver_id = driver_id.clone();
                tokio::spawn(async move {
                    let _guard = guard;
                    let _ = serve_connection(
                        stream, addr, map, state, config, stop, trace, driver_id,
                    )
                    .await;
                });
            }
        }
    }
}

struct ActiveGuard(Arc<AtomicUsize>);

impl Drop for ActiveGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

#[allow(clippy::too_many_arguments)]
async fn serve_connection(
    stream: TcpStream,
    addr: SocketAddr,
    map: Arc<Iec104Map>,
    state: Arc<SimulationState>,
    config: Config,
    stop: watch::Receiver<bool>,
    trace: Option<TraceRegistry>,
    driver_id: String,
) -> anyhow::Result<()> {
    let (reader, writer) = stream.into_split();
    let shared = Arc::new(ConnShared {
        addr,
        seq: Mutex::new(link::SeqState::default()),
        started: AtomicBool::new(false),
        closed: watch::channel(false).0,
        window_open: tokio::sync::Notify::new(),
    });
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<OutItem>();
    let context = TraceContext::new("iec104")
        .with_peer(addr.to_string())
        .with_conn_id(addr.to_string());
    let writer_task = tokio::spawn(run_writer(
        writer,
        rx,
        shared.clone(),
        config.clone(),
        stop.clone(),
        trace.clone(),
        driver_id.clone(),
        context.clone(),
    ));
    let reader_result = run_reader(
        reader,
        map,
        state,
        config,
        stop,
        shared.clone(),
        tx,
        trace,
        driver_id,
        context,
    )
    .await;
    // Dropping the sender ends the writer's drain; a t1 escape inside the
    // writer already set `closed`, so both halves converge on teardown.
    shared.close();
    drop(reader_result);
    let _ = writer_task.await;
    Ok(())
}

/// Per-connection flow-control state shared by the reader and the writer.
struct ConnShared {
    /// Peer address, for the link-level warnings only (the log lines name the
    /// master that misbehaved).
    addr: SocketAddr,
    /// Sequence counters. Only the writer stamps (which is what keeps N(S)
    /// monotonic and echoes ordered ahead of their data), but the reader
    /// observes the peer's counters, so it lives behind a lock.
    seq: Mutex<link::SeqState>,
    /// STARTDT gate: monitor-direction frames (GI data, spontaneous pushes)
    /// owe a stopped peer silence; command replies answer regardless.
    started: AtomicBool,
    /// Teardown signal honoured by both halves. A watch rather than a plain
    /// flag so a reader parked in `read()` wakes the moment the writer gives
    /// up on the window; with an atomic the socket would stay half-open until
    /// the peer noticed, which is exactly the wedge t1 exists to prevent.
    closed: watch::Sender<bool>,
    /// Wakes a writer parked on a full k-window as soon as the peer
    /// acknowledges something (or the link changes state). Without it the
    /// writer polled every 5 ms, capping a session at k frames per poll
    /// (~2400 frames/s) regardless of peer latency.
    window_open: tokio::sync::Notify,
}

impl ConnShared {
    fn close(&self) {
        let _ = self.closed.send(true);
        self.window_open.notify_one();
    }

    fn is_closed(&self) -> bool {
        *self.closed.borrow()
    }
}

/// One outbound APDU awaiting the k-window gate.
enum OutItem {
    /// ASDU template missing its four control bytes; stamped on the way out.
    Template(Vec<u8>),
    /// Echo of a received I-frame with a substituted cause (also stamped).
    Echo { recv: Vec<u8>, cot: u8 },
    /// Already-complete APDU (U/S frames): no sequence number, never gated.
    Raw(Vec<u8>),
}

impl OutItem {
    /// Whether this item is monitor-direction traffic, i.e. subject to the
    /// STARTDT gate. Command echoes answer even while stopped (the decision
    /// matrix keeps rejecting unknown/malformed commands regardless of state).
    fn monitor_direction(&self) -> bool {
        matches!(self, Self::Template(_))
    }
}

/// The connection's sequencer: sole stamper of outbound I-frames, sole writer
/// of the socket, sole waiter on the k-window.
///
/// Every producer (reader dispatch, GI stream, push diff) only enqueues an
/// unstamped [`OutItem`], so a master that stops acknowledging parks *its own*
/// writer for at most t1 and then gets disconnected — never the global push
/// loop, never another peer, and never the read half that would have to carry
/// the S-frame reopening the window.
#[allow(clippy::too_many_arguments)]
async fn run_writer(
    mut sock: OwnedWriteHalf,
    mut rx: tokio::sync::mpsc::UnboundedReceiver<OutItem>,
    conn: Arc<ConnShared>,
    config: Config,
    mut stop: watch::Receiver<bool>,
    trace: Option<TraceRegistry>,
    driver_id: String,
    context: TraceContext,
) {
    let k = config.flow.k;
    let t1 = config.flow.t1;
    // Popped from the queue but not yet sendable because the window is full:
    // parked for the next iteration so the batch in hand is always flushed
    // before anything waits.
    let mut parked: Option<OutItem> = None;
    loop {
        let mut out: Vec<u8> = Vec::new();
        let mut escaped = false;
        // `parked` precedes the channel: it *is* the next outbound frame.
        let first = match parked.take() {
            Some(item) => Some(item),
            None => tokio::select! {
                item = rx.recv() => item,
                _ = stop.changed() => None,
            },
        };
        let Some(item) = first else { break };
        let mut slot = Some(item);
        // Coalesce everything already queued into ONE write. Waiting on the
        // window is only allowed for the item that starts the batch: once frames
        // are stamped, withholding them to wait for room would stall the very
        // acknowledgement that reopens the window (their N(S) is already spent,
        // and the peer cannot ack bytes it never received). So a later item that
        // does not fit is parked for the next round, after this batch is written.
        while let Some(item) = slot.take() {
            if out.is_empty() || admits(&conn, k, item.monitor_direction()).await {
                match gate_one(&conn, &mut out, item, k, t1).await {
                    Gate::Handled => {}
                    Gate::Escaped => {
                        escaped = true;
                        break;
                    }
                }
                slot = rx.try_recv().ok();
            } else {
                slot = Some(item);
                break;
            }
        }
        // Re-queue what the window refused so the next round starts on it.
        if let Some(item) = slot {
            parked = Some(item);
        }
        if !out.is_empty() {
            if sock.write_all(&out).await.is_err() {
                break;
            }
            if let Some(trace) = &trace {
                dump(trace, &driver_id, Dir::Tx, &out, &context);
            }
        }
        if escaped {
            eprintln!(
                "[iec104] k-window unacknowledged past t1 ({} ms, k={k}), disconnecting master",
                t1.as_millis()
            );
            conn.close();
            break;
        }
    }
    conn.close();
    let _ = sock.shutdown().await;
}

/// Outcome of passing one item through the flow-control gate.
enum Gate {
    /// Stamped and appended to the batch, or legitimately dropped (link gone,
    /// or a stopped peer owed silence for monitor-direction traffic).
    Handled,
    /// The window stayed full for a whole t1: the peer stopped acknowledging
    /// and the protocol-correct answer is to disconnect it.
    Escaped,
}

/// Gate one item into the batch.
async fn gate_one(
    conn: &Arc<ConnShared>,
    out: &mut Vec<u8>,
    item: OutItem,
    k: u16,
    t1: Duration,
) -> Gate {
    // Raw APDUs (U/S frames) carry no sequence number: never window-limited.
    // This is what lets a STARTDT CON or a t2 acknowledgement still flow while
    // the I-frame window is saturated by an unresponsive master.
    if let OutItem::Raw(bytes) = item {
        out.extend_from_slice(&bytes);
        return Gate::Handled;
    }
    match wait_window(conn, k, t1, item.monitor_direction()).await {
        Window::Open => {}
        // Link gone or the STARTDT gate closed: nothing to send, nothing wrong.
        Window::Closed => return Gate::Handled,
        Window::TimedOut => return Gate::Escaped,
    }
    let frame = {
        let mut seq = conn.seq.lock().await;
        match item {
            OutItem::Template(template) => link::stamp_and_finish(&mut seq, template),
            OutItem::Echo { recv, cot } => match asdu::build_response_echo(&recv, cot, &mut seq) {
                Some(frame) => frame,
                None => return Gate::Handled,
            },
            OutItem::Raw(_) => return Gate::Handled,
        }
    };
    out.extend_from_slice(&frame);
    Gate::Handled
}

/// Non-blocking half of the gate: does this item pass right now?
///
/// Shares its preconditions with [`wait_window`], and only this task stamps, so
/// a pass here cannot turn into a park inside the gate.
async fn admits(conn: &Arc<ConnShared>, k: u16, monitor: bool) -> bool {
    if conn.is_closed() || (monitor && !conn.started.load(Ordering::SeqCst)) {
        return false;
    }
    conn.seq.lock().await.in_flight() < k
}

/// Why [`wait_window`] returned.
#[derive(PartialEq, Eq)]
enum Window {
    /// Room for one more frame; go ahead and stamp.
    Open,
    /// Link is gone, or the STARTDT gate closed for monitor-direction traffic.
    Closed,
    /// A full window survived a whole t1.
    TimedOut,
}

/// Park until the k-window admits another frame, bounded by t1.
///
/// A `false` return means either the connection is already going away, the
/// STARTDT gate closed for monitor-direction traffic, or the window stayed
/// full for a whole t1 — the caller distinguishes those; only the last one is
/// worth a warning, and only the last one was true a moment ago.
async fn wait_window(conn: &Arc<ConnShared>, k: u16, t1: Duration, monitor: bool) -> Window {
    let deadline = Instant::now() + t1;
    let mut closed_rx = conn.closed.subscribe();
    loop {
        if conn.is_closed() || (monitor && !conn.started.load(Ordering::SeqCst)) {
            return Window::Closed;
        }
        if conn.seq.lock().await.in_flight() < k {
            return Window::Open;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Window::TimedOut;
        }
        tokio::select! {
            _ = conn.window_open.notified() => {}
            _ = closed_rx.changed() => {}
            _ = tokio::time::sleep(remaining) => {}
        }
    }
}

/// The reader: socket intake, the protocol machine, and the three timers that
/// do not involve sending numbered frames (t2 ack, t3 heartbeat, t1 reply wait).
#[allow(clippy::too_many_arguments)]
async fn run_reader(
    mut sock: tokio::net::tcp::OwnedReadHalf,
    map: Arc<Iec104Map>,
    state: Arc<SimulationState>,
    config: Config,
    mut stop: watch::Receiver<bool>,
    conn: Arc<ConnShared>,
    tx: UnboundedSender<OutItem>,
    trace: Option<TraceRegistry>,
    driver_id: String,
    context: TraceContext,
) -> anyhow::Result<()> {
    let mut buffer = Vec::with_capacity(1024);
    let mut chunk = [0u8; 4096];
    let mut last_rx = Instant::now();
    let mut testfr_sent: Option<Instant> = None;
    let mut t2_armed: Option<Instant> = None;
    let mut closed_rx = conn.closed.subscribe();
    let mut pending_selects: HashSet<(u32, u8)> = HashSet::new();
    let mut last_sent: BTreeMap<(u16, u32), Vec<u8>> = BTreeMap::new();
    let mut push = tokio::time::interval(Duration::from_millis(config.push_ms));
    push.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    loop {
        if conn.is_closed() {
            return Ok(());
        }
        // t3 fires only while no heartbeat is outstanding; once TESTFR ACT is
        // out, t1 waits for the CON. Any inbound byte resets t3 (the peer
        // proved the link alive) but only TESTFR CON clears the outstanding ACT.
        let t3_timer = async {
            match testfr_sent {
                Some(_) => std::future::pending::<()>().await,
                None => {
                    tokio::time::sleep_until(tokio::time::Instant::from_std(
                        last_rx + config.flow.t3,
                    ))
                    .await
                }
            }
        };
        let t1_timer = async {
            match testfr_sent {
                Some(sent) => {
                    tokio::time::sleep_until(tokio::time::Instant::from_std(sent + config.flow.t1))
                        .await
                }
                None => std::future::pending::<()>().await,
            }
        };
        let t2_timer = async {
            match t2_armed {
                Some(deadline) => {
                    tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)).await
                }
                None => std::future::pending::<()>().await,
            }
        };

        tokio::select! {
            _ = stop.changed() => return Ok(()),
            _ = closed_rx.changed() => return Ok(()),
            read = sock.read(&mut chunk) => {
                let n = match read {
                    Ok(0) | Err(_) => return Ok(()),
                    Ok(n) => n,
                };
                last_rx = Instant::now();
                if let Some(trace) = &trace {
                    dump(trace, &driver_id, Dir::Rx, &chunk[..n], &context);
                }
                buffer.extend_from_slice(&chunk[..n]);
                while let Some(frame) = link::take_next_apdu(&mut buffer) {
                    if !process_apdu(
                        &frame,
                        &conn,
                        &config,
                        &map,
                        &state,
                        &tx,
                        &mut t2_armed,
                        &mut testfr_sent,
                        &mut pending_selects,
                    ).await {
                        return Ok(());
                    }
                }
            }
            _ = t2_timer => {
                t2_armed = None;
                // The deadline may have been armed before a STARTDT reset the
                // epoch; with no debt left there is nothing to acknowledge and
                // an idle S-frame would only confuse the peer's counters.
                let mut seq = conn.seq.lock().await;
                if seq.unacked_recv != 0 {
                    let ack = seq.take_s_ack();
                    drop(seq);
                    if tx.send(OutItem::Raw(ack.to_vec())).is_err() {
                        return Ok(());
                    }
                }
            }
            _ = t3_timer => {
                testfr_sent = Some(Instant::now());
                if tx.send(OutItem::Raw(link::build_u(link::UKind::TestFrAct).to_vec())).is_err() {
                    return Ok(());
                }
            }
            _ = t1_timer => {
                eprintln!(
                    "[iec104] {}: TESTFR unanswered past t1, disconnecting master",
                    conn.addr
                );
                conn.close();
                return Ok(());
            }
            _ = push.tick() => {
                if conn.started.load(Ordering::SeqCst) {
                    plan_changes(&conn, &map, &state, &mut last_sent, &tx);
                }
            }
        }
    }
}

/// Feed one reassembled APDU through the protocol machine. Returns false when
/// the connection must come down (sequence error, dead channel).
#[allow(clippy::too_many_arguments)]
async fn process_apdu(
    frame: &[u8],
    conn: &Arc<ConnShared>,
    config: &Config,
    map: &Arc<Iec104Map>,
    state: &Arc<SimulationState>,
    tx: &UnboundedSender<OutItem>,
    t2_armed: &mut Option<Instant>,
    testfr_sent: &mut Option<Instant>,
    pending_selects: &mut HashSet<(u32, u8)>,
) -> bool {
    match link::parse_apci(frame) {
        Ok(link::FrameType::U(kind)) => {
            // TESTFR CON is the only answer that satisfies an outstanding ACT.
            if matches!(kind, link::UKind::TestFrCon) {
                *testfr_sent = None;
            }
            if let Some(con) = apply_u_frame(conn, kind).await {
                return tx.send(OutItem::Raw(link::build_u(con).to_vec())).is_ok();
            }
            true
        }
        Ok(link::FrameType::S { .. }) => {
            let accepted = conn.seq.lock().await.observe_recv_sframe(frame);
            if !accepted {
                eprintln!(
                    "[iec104] {}: S-frame N(R) outside the send window, cutting link",
                    conn.addr
                );
                conn.close();
                return false;
            }
            conn.window_open.notify_one();
            true
        }
        Ok(link::FrameType::I { .. }) => {
            let mut seq = conn.seq.lock().await;
            let accepted = seq.observe_recv_iframe(frame);
            let outcome = if accepted {
                t2_after_recv(
                    Instant::now(),
                    *t2_armed,
                    seq.unacked_recv,
                    config.flow.w,
                    config.flow.t2,
                )
            } else {
                T2Outcome {
                    ack_now: false,
                    arm_at: *t2_armed,
                }
            };
            drop(seq);
            if !accepted {
                // N(S) errors are unrecoverable on a 104 connection.
                eprintln!(
                    "[iec104] {}: I-frame N(S) out of order, cutting link",
                    conn.addr
                );
                conn.close();
                return false;
            }
            conn.window_open.notify_one();
            if outcome.ack_now {
                let ack = conn.seq.lock().await.take_s_ack();
                if tx.send(OutItem::Raw(ack.to_vec())).is_err() {
                    return false;
                }
                *t2_armed = None;
            } else {
                *t2_armed = outcome.arm_at;
            }
            dispatch_asdu(frame, conn, map, state, tx, pending_selects).await
        }
        Err(_) => {
            // Desync inside an APDU body: stay silent and resync on the next START.
            true
        }
    }
}

/// STARTDT/STOPDT/TESTFR handling. A STARTDT restarts the sequence counters:
/// the new epoch's numbers have nothing to do with the previous one.
async fn apply_u_frame(conn: &Arc<ConnShared>, kind: link::UKind) -> Option<link::UKind> {
    match kind {
        link::UKind::StartDtAct => {
            // A new data-transfer epoch starts with fresh counters: the
            // peer's numbers from the previous STARTDT have nothing to do
            // with this one, and carrying our own in-flight watermark over
            // would mis-age the new epoch's window.
            *conn.seq.lock().await = link::SeqState::default();
            conn.started.store(true, Ordering::SeqCst);
            conn.window_open.notify_one();
            Some(link::UKind::StartDtCon)
        }
        link::UKind::StopDtAct => {
            conn.started.store(false, Ordering::SeqCst);
            conn.window_open.notify_one();
            Some(link::UKind::StopDtCon)
        }
        link::UKind::TestFrAct => Some(link::UKind::TestFrCon),
        link::UKind::StartDtCon | link::UKind::StopDtCon | link::UKind::TestFrCon => None,
    }
}

/// Acknowledgement decision after one inbound I-frame (mirrors v1's E3 rule):
/// reaching `w` frames of debt acks immediately, otherwise the deadline
/// anchored at the *first* unconfirmed frame wins and is never extended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct T2Outcome {
    ack_now: bool,
    arm_at: Option<Instant>,
}

fn t2_after_recv(
    now: Instant,
    armed: Option<Instant>,
    unacked_recv_shifted: u16,
    w_frames: u16,
    t2: Duration,
) -> T2Outcome {
    let threshold = u32::from(w_frames) * 2;
    let unacked = u32::from(unacked_recv_shifted);
    if unacked >= threshold && threshold > 0 {
        T2Outcome {
            ack_now: true,
            arm_at: None,
        }
    } else if unacked == 0 {
        T2Outcome {
            ack_now: false,
            arm_at: None,
        }
    } else {
        T2Outcome {
            ack_now: false,
            arm_at: Some(armed.unwrap_or(now + t2)),
        }
    }
}

/// ASDU-side dispatch of a received I-frame. Framing and sequence checks
/// already passed upstream.
async fn dispatch_asdu(
    frame: &[u8],
    conn: &Arc<ConnShared>,
    map: &Arc<Iec104Map>,
    state: &Arc<SimulationState>,
    tx: &UnboundedSender<OutItem>,
    pending_selects: &mut HashSet<(u32, u8)>,
) -> bool {
    let peeled = match asdu::peel(frame) {
        Ok(peeled) => peeled,
        Err(_) => {
            return tx
                .send(OutItem::Echo {
                    recv: frame.to_vec(),
                    cot: PSEUDO_UNKNOWN_TYPE | asdu::pn::NEG,
                })
                .is_ok()
        }
    };
    if !map.has_ca(peeled.ca) {
        return tx
            .send(OutItem::Echo {
                recv: frame.to_vec(),
                cot: PSEUDO_UNKNOWN_CA | asdu::pn::NEG,
            })
            .is_ok();
    }
    match peeled.ti {
        asdu::TI_C_IC => {
            let verdict = asdu::check_gi(&peeled);
            let Some(cot) = verdict.response_cot() else {
                return true;
            };
            if tx
                .send(OutItem::Echo {
                    recv: frame.to_vec(),
                    cot,
                })
                .is_err()
            {
                return false;
            }
            if verdict != asdu::GiVerdict::Accept {
                return true;
            }
            let snapshot = state.snapshot();
            let mut items: Vec<(&Iec104Point, Vec<u8>)> = map
                .points
                .iter()
                .filter(|point| point.ca == peeled.ca)
                .filter_map(|point| {
                    let value = snapshot
                        .device(&point.device)
                        .and_then(|device| device.get(&point.variable))?;
                    Some((point, project_element(point.ti, point.data_type, value)))
                })
                .collect();
            if !send_monitored_set(&mut items, asdu::COT_INTERROGATED, tx) {
                return false;
            }
            tx.send(OutItem::Echo {
                recv: frame.to_vec(),
                cot: asdu::COT_ACTTERM,
            })
            .is_ok()
        }
        asdu::TI_C_CS => {
            let verdict = asdu::check_clock_sync(&peeled);
            match verdict.response_cot() {
                Some(cot) => tx.send(OutItem::Echo {
                    recv: frame.to_vec(),
                    cot,
                }),
                None => Ok(()),
            }
            .is_ok()
        }
        ti @ 45..=51 => {
            deny_or_execute(frame, &peeled, ti, conn, map, state, tx, pending_selects).await
        }
        _ => tx
            .send(OutItem::Echo {
                recv: frame.to_vec(),
                cot: PSEUDO_UNKNOWN_TYPE | asdu::pn::NEG,
            })
            .is_ok(),
    }
}

/// The 45..=51 control matrix: same outcome ladder as before, only the reply
/// path changed (enqueue instead of write).
#[allow(clippy::too_many_arguments)]
async fn deny_or_execute(
    frame: &[u8],
    peeled: &asdu::CmdPeel,
    ti: u8,
    _conn: &Arc<ConnShared>,
    map: &Arc<Iec104Map>,
    state: &Arc<SimulationState>,
    tx: &UnboundedSender<OutItem>,
    pending_selects: &mut HashSet<(u32, u8)>,
) -> bool {
    let deny = |cot: u8, tx: &UnboundedSender<OutItem>| {
        tx.send(OutItem::Echo {
            recv: frame.to_vec(),
            cot,
        })
        .is_ok()
    };
    let Some(control) = (peeled.cot == asdu::COT_ACTIVATION)
        .then(|| asdu::decode_control(peeled))
        .flatten()
        .filter(|control| control.ti() == ti)
    else {
        let reply = match peeled.cot {
            asdu::COT_ACTIVATION => asdu::COT_ACTCON | asdu::pn::NEG,
            asdu::COT_DEACT => asdu::COT_DEACTCON | asdu::pn::NEG,
            _ => PSEUDO_UNKNOWN_COT | asdu::pn::NEG,
        };
        return deny(reply, tx);
    };
    let Some(point) = map
        .get(peeled.ca, control.ioa())
        .filter(|point| point.ti == control.monitor_ti() && point.writable)
    else {
        return deny(asdu::COT_ACTCON | asdu::pn::NEG, tx);
    };
    let current = state
        .value(&point.device, &point.variable)
        .map(|value| value_as_f64(&value))
        .unwrap_or(0.0);
    let asdu::CommandOutcome::Write(value) = asdu::apply_control(control, current) else {
        return deny(asdu::COT_ACTCON | asdu::pn::NEG, tx);
    };
    let key = (control.ioa(), control.ti());
    if control.select() {
        pending_selects.insert(key);
        return deny(asdu::COT_ACTCON, tx);
    }
    let selected = pending_selects.remove(&key);
    let value = if point.data_type == DataType::Bool {
        Value::Bool(value != 0.0)
    } else {
        Value::Float(value)
    };
    if state
        .write(&point.device, &point.variable, value, WriteSource::Protocol)
        .is_err()
    {
        return deny(asdu::COT_ACTCON | asdu::pn::NEG, tx);
    }
    if !deny(asdu::COT_ACTCON, tx) {
        return false;
    }
    if selected {
        return deny(asdu::COT_ACTTERM, tx);
    }
    true
}

/// Queue COT=3 frames for points whose projected element or quality moved
/// since we last told the peer. A control-path write deliberately leaves
/// `last_sent` untouched: the master needs the new value back as a
/// spontaneous (v1 did the same; rs-iot's client uses it to refresh rtdata).
///
/// Comparison happens on the **encoded element**, not on the model value: that
/// is what the master can observe, and it is the only exact comparison for
/// `bytes` (T6.4/D78).
fn plan_changes(
    conn: &Arc<ConnShared>,
    map: &Arc<Iec104Map>,
    state: &Arc<SimulationState>,
    last_sent: &mut BTreeMap<(u16, u32), Vec<u8>>,
    tx: &UnboundedSender<OutItem>,
) {
    let snapshot = state.snapshot();
    let mut changed: Vec<(&Iec104Point, Vec<u8>)> = Vec::new();
    for point in &map.points {
        let Some(value) = snapshot
            .device(&point.device)
            .and_then(|device| device.get(&point.variable))
        else {
            continue;
        };
        let element = project_element(point.ti, point.data_type, value);
        if last_sent.get(&(point.ca, point.ioa)) == Some(&element) {
            continue;
        }
        changed.push((point, element));
    }
    if changed.is_empty() || conn.is_closed() {
        return;
    }
    if send_monitored_set(&mut changed, asdu::COT_SPONTANEOUS, tx) {
        for (point, element) in changed {
            last_sent.insert((point.ca, point.ioa), element);
        }
    }
}

/// Lay out monitor data for `items`, packing consecutive IOAs of one
/// `(CA, TI)` into SQ=1 frames (D78). Returns false when the outbound queue is
/// gone (the connection is being torn down).
fn send_monitored_set(
    items: &mut [(&Iec104Point, Vec<u8>)],
    cot: u8,
    tx: &UnboundedSender<OutItem>,
) -> bool {
    items.sort_by_key(|(point, _)| (point.ca, point.ti, point.ioa));
    let mut group_start = 0;
    while group_start < items.len() {
        let ca = items[group_start].0.ca;
        let ti = items[group_start].0.ti;
        let mut group_end = group_start;
        while group_end < items.len() && items[group_end].0.ca == ca && items[group_end].0.ti == ti
        {
            group_end += 1;
        }
        let group = &items[group_start..group_end];
        let elem_len = group[0].1.len();
        let capacity = asdu::sequence_capacity(elem_len);

        let mut run_start = 0;
        while run_start < group.len() {
            let mut run_end = run_start + 1;
            while run_end < group.len()
                && run_end - run_start < capacity
                && group[run_end].0.ioa == group[run_end - 1].0.ioa + 1
            {
                run_end += 1;
            }
            let run = &group[run_start..run_end];
            let template = if run.len() == 1 {
                asdu::assemble_monitored(ti, cot, ca, run[0].0.ioa, &run[0].1)
            } else {
                let mut elements = Vec::with_capacity(run.len() * elem_len);
                for (_, element) in run {
                    elements.extend_from_slice(element);
                }
                asdu::assemble_monitored_sequence(
                    ti,
                    cot,
                    ca,
                    run[0].0.ioa,
                    run.len() as u8,
                    &elements,
                )
            };
            if tx.send(OutItem::Template(template)).is_err() {
                return false;
            }
            run_start = run_end;
        }
        group_start = group_end;
    }
    true
}

/// QDS "invalid" bit (IV): the projection cannot represent this value.
const QDS_INVALID: u8 = 0x80;

/// Encode one point's information element. `bytes` longer than the 32-bit
/// bitstring cannot be represented: the element is zeroed and QDS.IV is set
/// (D78), never truncated behind the master's back.
pub(crate) fn project_element(ti: u8, data_type: DataType, value: &DataValue) -> Vec<u8> {
    if data_type == DataType::Bytes
        && matches!(&value.value, Value::Bytes(bytes) if bytes.len() > 4)
    {
        return asdu::encode_element_quality(ti, 0.0, qds(value) | QDS_INVALID);
    }
    asdu::encode_element_quality(ti, value_as_f64(value), qds(value))
}

/// Project a model value onto the f64 the ASDU element encoders expect.
///
/// `bytes` are read as a little-endian 32-bit word (zero-extended when
/// shorter); anything longer than four octets is reported as 0.0 here and
/// marked invalid by [`project_element`], so no caller can truncate silently.
pub(crate) fn value_as_f64(value: &DataValue) -> f64 {
    match &value.value {
        Value::Bool(value) => f64::from(u8::from(*value)),
        Value::Bytes(bytes) if bytes.len() <= 4 => {
            let mut word = [0u8; 4];
            word[..bytes.len()].copy_from_slice(bytes);
            f64::from(u32::from_le_bytes(word))
        }
        Value::Bytes(_) => 0.0,
        value => value.as_f64().unwrap_or(0.0),
    }
}

/// Model quality -> IEC 60870-5-4 QDS bits. Shared with the 101 face so both
/// companions stamp the same quality onto identical values.
pub(crate) fn qds(value: &DataValue) -> u8 {
    match value.quality {
        Quality::Good => 0,
        Quality::Uncertain => 0x40,
        Quality::Bad => 0x80,
    }
}
