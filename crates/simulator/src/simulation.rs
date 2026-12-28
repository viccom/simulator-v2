//! Shared simulation state and the single-threaded simulation loop.
//!
//! Protocol drivers never own values. They read the latest snapshot and
//! submit writes through `SimulationState`; the simulation thread applies
//! every write through the active engine, publishes a fresh snapshot, and
//! only then acknowledges the request.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, OnceLock, RwLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use sim_core::data::DataValue;
use sim_core::model::Model;
use sim_core::quality::Quality;
use sim_core::snapshot::Snapshot;
use sim_core::value::Value;
use sim_core::write::{WriteError, WriteRequest, WriteSource};

use crate::observability::TraceRegistry;

#[cfg(feature = "lua")]
use sim_lua::runtime::LuaRuntime;

#[cfg(not(feature = "lua"))]
use sim_core::scheduler::Scheduler;

/// A request the simulation thread handles between ticks.
///
/// Writes are the hot path; `ReloadDevice` is how a caller reaches the engine,
/// which only the simulation thread may touch (D81).
pub enum SimulationRequest {
    Write(WriteRequest),
    ReloadDevice {
        device: String,
        reset_state: bool,
        ack: Sender<Result<LoadedScript, String>>,
    },
}

/// What a device reload actually re-read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedScript {
    /// Script file name from the device definition.
    pub script: String,
    /// Whether the device had to leave `degraded` to accept the new script.
    pub recovered: bool,
}

pub struct SimulationState {
    pub model: Arc<Model>,
    /// Published snapshots are shared: a read grabs the `Arc` (O(1)) and never
    /// copies the plant. The tick loop swaps in a fresh `Arc` per tick.
    snapshot: Arc<RwLock<Arc<Snapshot>>>,
    request_tx: Sender<SimulationRequest>,
    /// D37/D63: quality reporting for the protocol faces that have no quality
    /// field on the wire. Shared by every reader so one fault warns once.
    quality: crate::projection::QualityWatcher,
    stop: Arc<AtomicBool>,
    ready: Arc<AtomicBool>,
    started: Instant,
    /// RED counters for `GET /metrics` (D81): the unified write path and the
    /// tick loop, which is what a shared-truth simulator actually has to say
    /// about itself.
    writes_ok: AtomicU64,
    writes_rejected: AtomicU64,
    ticks: AtomicU64,
    loop_tick_ms: AtomicU64,
    /// Process observability trace handle, injected by `DriverManager` after
    /// the shared state is built. Direct driver test harnesses may leave it
    /// empty; drivers must treat that as trace-disabled.
    trace: OnceLock<TraceRegistry>,
}

impl SimulationState {
    pub fn snapshot(&self) -> Arc<Snapshot> {
        self.snapshot
            .read()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }

    /// Attach the process trace registry once. Returns false when a registry
    /// was already installed.
    pub fn set_trace(&self, trace: TraceRegistry) -> bool {
        self.trace.set(trace).is_ok()
    }

    /// Trace registry shared by protocol drivers, if the host installed one.
    #[must_use]
    pub fn trace(&self) -> Option<TraceRegistry> {
        self.trace.get().cloned()
    }

    pub fn value(&self, device: &str, variable: &str) -> Option<DataValue> {
        self.snapshot()
            .device(device)
            .and_then(|device| device.get(variable))
            .cloned()
    }

    /// Project one point for a protocol face that cannot carry quality
    /// (Modbus TCP/RTU, S7, EtherNet/IP, MELSEC, FINS, PMU, DLMS).
    ///
    /// The value is returned **unchanged** — these protocols have no quality
    /// field, and inventing one would be a lie on the wire (D37). What this
    /// adds is visibility: the first projection of a degraded point warns once
    /// per episode, so an operator can tell a stale/bad value from a healthy
    /// one without a protocol-level quality nibble.
    pub fn project(&self, face: &str, device: &str, variable: &str) -> Option<DataValue> {
        let value = self.value(device, variable)?;
        self.quality.check(face, device, variable, value.quality);
        Some(value)
    }

    /// Record a degraded projection taken from an already-cloned snapshot.
    /// Batched readers (Modbus) use this so one snapshot clone still feeds
    /// every point through the same episode tracker.
    pub fn observe_projected(&self, face: &str, device: &str, variable: &str, quality: Quality) {
        self.quality.check(face, device, variable, quality);
    }

    /// Why a mapped `device.variable` currently has no value, phrased for a log
    /// line.
    ///
    /// [`Self::project`] returns `None` for a point the model *does* have
    /// whenever its device is switched off (D93), so the bare word "missing"
    /// would send an operator hunting for a typo in a config that is fine. Every
    /// mapping face reports an unserved point through here so the eight faces
    /// cannot drift into eight different explanations of one state.
    #[must_use]
    pub fn absence_reason(&self, point: &str) -> String {
        let Some((device, variable)) = point.split_once('.') else {
            return format!("{point:?} is not a `device.variable` reference");
        };
        match self.model.devices.get(device) {
            None => format!("device {device:?} is not in the model"),
            Some(device) if !device.enabled => {
                format!("device {device:?} is disabled")
            }
            Some(_) => format!("variable {variable:?} is not in device {device:?}"),
        }
    }

    /// Points currently inside a degradation episode (sorted). Observability
    /// surface for tests and for a future `/metrics` face.
    pub fn degraded_points(&self) -> Vec<String> {
        self.quality.degraded_points()
    }

    pub fn write(
        &self,
        device: &str,
        variable: &str,
        value: Value,
        source: WriteSource,
    ) -> Result<(), WriteError> {
        let (ack_tx, ack_rx) = mpsc::channel();
        self.request_tx
            .send(SimulationRequest::Write(WriteRequest {
                device: device.to_string(),
                variable: variable.to_string(),
                value,
                source,
                ack: Some(ack_tx),
            }))
            .map_err(|_| WriteError::Disconnected)?;
        let result = match ack_rx.recv_timeout(Duration::from_secs(2)) {
            Ok(result) => result,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                Err(WriteError::Rejected("simulation write timeout".to_string()))
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => Err(WriteError::Disconnected),
        };
        match &result {
            Ok(()) => {
                self.writes_ok.fetch_add(1, Ordering::Relaxed);
            }
            Err(WriteError::Disconnected) => {}
            Err(_) => {
                self.writes_rejected.fetch_add(1, Ordering::Relaxed);
            }
        }
        result
    }

    /// Re-read one device's Lua script on the simulation thread.
    ///
    /// `reset_state` picks between keeping `ctx.state` and starting fresh;
    /// a device in `degraded` recovers either way (the fresh script is the
    /// operator's declared fix).
    ///
    /// # Errors
    /// [`WriteError::Rejected`] when the device has no script, the file fails
    /// to load, or the script exports no lifecycle hooks;
    /// [`WriteError::UnknownDevice`] when the model has no such device.
    pub fn reload_device(
        &self,
        device: &str,
        reset_state: bool,
    ) -> Result<LoadedScript, WriteError> {
        let _ = self
            .model
            .devices
            .get(device)
            .ok_or_else(|| WriteError::UnknownDevice(device.to_string()))?;
        let (ack_tx, ack_rx) = mpsc::channel();
        self.request_tx
            .send(SimulationRequest::ReloadDevice {
                device: device.to_string(),
                reset_state,
                ack: ack_tx,
            })
            .map_err(|_| WriteError::Disconnected)?;
        match ack_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(loaded)) => Ok(loaded),
            Ok(Err(error)) => Err(WriteError::Rejected(error)),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                Err(WriteError::Rejected("device reload timeout".to_string()))
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => Err(WriteError::Disconnected),
        }
    }

    /// Counter snapshot for `GET /metrics`.
    #[must_use]
    pub fn counters(&self) -> SimulationCounters {
        SimulationCounters {
            writes_ok: self.writes_ok.load(Ordering::Relaxed),
            writes_rejected: self.writes_rejected.load(Ordering::Relaxed),
            ticks: self.ticks.load(Ordering::Relaxed),
            degraded_points: self.quality.degraded_points().len() as u64,
        }
    }

    pub fn is_ready(&self) -> bool {
        self.ready.load(Ordering::SeqCst)
    }

    pub fn set_ready(&self, ready: bool) {
        self.ready.store(ready, Ordering::SeqCst);
    }

    pub fn stop_requested(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    pub fn uptime_s(&self) -> f64 {
        self.started.elapsed().as_secs_f64()
    }

    /// Period the loop actually advances at (GCD of device ticks).
    pub fn loop_tick_ms(&self) -> u64 {
        self.loop_tick_ms.load(Ordering::Relaxed)
    }

    pub fn model_version(&self) -> u64 {
        self.model.model_version
    }

    pub fn publish(&self, snapshot: Snapshot) {
        *self
            .snapshot
            .write()
            .unwrap_or_else(|error| error.into_inner()) = Arc::new(snapshot);
    }
}

/// Monotonic counters exposed through `GET /metrics` (D81).
#[derive(Debug, Clone, Copy, Default)]
pub struct SimulationCounters {
    pub writes_ok: u64,
    pub writes_rejected: u64,
    pub ticks: u64,
    pub degraded_points: u64,
}

pub struct SimulationHandle {
    state: Arc<SimulationState>,
    join: Option<JoinHandle<()>>,
}

impl SimulationHandle {
    pub fn new(model: Arc<Model>) -> anyhow::Result<Self> {
        Self::new_with_snapshot(model, None)
    }

    /// Start a fresh simulation, optionally seeding compatible values from a
    /// previous snapshot. This is the value-preservation primitive used by
    /// M4 config reloads.
    pub fn new_with_snapshot(
        model: Arc<Model>,
        previous: Option<Arc<Snapshot>>,
    ) -> anyhow::Result<Self> {
        let initial = previous.clone().unwrap_or_else(|| {
            Arc::new(Snapshot {
                sim_time_s: 0.0,
                epoch_ms: model.simulation.epoch_ms.unwrap_or(0),
                devices: Default::default(),
            })
        });
        let (request_tx, request_rx) = mpsc::channel();
        let (start_tx, start_rx) = mpsc::channel();
        let state = Arc::new(SimulationState {
            model: model.clone(),
            snapshot: Arc::new(RwLock::new(initial)),
            request_tx,
            quality: crate::projection::QualityWatcher::new(),
            stop: Arc::new(AtomicBool::new(false)),
            ready: Arc::new(AtomicBool::new(false)),
            started: Instant::now(),
            writes_ok: AtomicU64::new(0),
            writes_rejected: AtomicU64::new(0),
            ticks: AtomicU64::new(0),
            loop_tick_ms: AtomicU64::new(0),
            trace: OnceLock::new(),
        });
        let thread_state = state.clone();
        let join = thread::Builder::new()
            .name("simulant-tick".to_string())
            .spawn(move || simulation_loop(thread_state, request_rx, previous, start_tx))
            .map_err(|error| anyhow::anyhow!("spawn simulation thread: {error}"))?;
        match start_rx.recv() {
            Ok(Ok(())) => Ok(Self {
                state,
                join: Some(join),
            }),
            Ok(Err(error)) => {
                let _ = join.join();
                Err(anyhow::anyhow!(error))
            }
            Err(error) => {
                let _ = join.join();
                Err(anyhow::anyhow!("simulation startup failed: {error}"))
            }
        }
    }

    pub fn state(&self) -> Arc<SimulationState> {
        self.state.clone()
    }

    pub fn stop(&mut self) {
        self.state.stop.store(true, Ordering::SeqCst);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

impl Drop for SimulationHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

enum Engine {
    #[cfg(feature = "lua")]
    Lua(LuaRuntime),
    #[cfg(not(feature = "lua"))]
    Core(Scheduler),
}

impl Engine {
    fn new(model: Arc<Model>, previous: Option<&Snapshot>) -> Result<Self, String> {
        #[cfg(feature = "lua")]
        {
            let mut runtime = LuaRuntime::new(model).map_err(|error| error.to_string())?;
            if let Some(previous) = previous {
                runtime.core.adopt_snapshot(previous);
            }
            Ok(Self::Lua(runtime))
        }
        #[cfg(not(feature = "lua"))]
        {
            let mut runtime =
                sim_core::runtime::Runtime::new(model).map_err(|error| error.to_string())?;
            if let Some(previous) = previous {
                runtime.adopt_snapshot(previous);
            }
            Ok(Self::Core(Scheduler::new(runtime)))
        }
    }

    fn base_tick_ms(&self) -> u64 {
        match self {
            #[cfg(feature = "lua")]
            Self::Lua(runtime) => runtime.base_tick_ms(),
            #[cfg(not(feature = "lua"))]
            Self::Core(scheduler) => scheduler.base_tick_ms(),
        }
    }

    fn step_real(&mut self, elapsed: f64) -> Result<(), String> {
        match self {
            #[cfg(feature = "lua")]
            Self::Lua(runtime) => runtime
                .step_real(elapsed)
                .map_err(|error| error.to_string()),
            #[cfg(not(feature = "lua"))]
            Self::Core(scheduler) => scheduler
                .step_real(elapsed)
                .map_err(|error| error.to_string()),
        }
    }

    fn snapshot(&self) -> Snapshot {
        match self {
            #[cfg(feature = "lua")]
            Self::Lua(runtime) => runtime.snapshot(),
            #[cfg(not(feature = "lua"))]
            Self::Core(scheduler) => scheduler.snapshot(),
        }
    }

    #[cfg(feature = "lua")]
    fn reload_device(&mut self, device: &str, reset_state: bool) -> Result<LoadedScript, String> {
        match self {
            Self::Lua(runtime) => {
                let script = runtime
                    .core
                    .model
                    .devices
                    .get(device)
                    .and_then(|entry| entry.script.clone())
                    .unwrap_or_default();
                let recovered = runtime.is_degraded(device);
                runtime
                    .reload_device(device, reset_state)
                    .map_err(|error| error.to_string())?;
                Ok(LoadedScript { script, recovered })
            }
        }
    }

    #[cfg(not(feature = "lua"))]
    fn reload_device(&mut self, _device: &str, _reset_state: bool) -> Result<LoadedScript, String> {
        Err("this build has no Lua engine; device script reload is unavailable".to_string())
    }

    fn reload_if_changed(&mut self) -> Vec<(String, String)> {
        match self {
            #[cfg(feature = "lua")]
            Self::Lua(runtime) => runtime.reload_if_changed(),
            #[cfg(not(feature = "lua"))]
            Self::Core(_) => Vec::new(),
        }
    }
}

fn simulation_loop(
    state: Arc<SimulationState>,
    request_rx: Receiver<SimulationRequest>,
    previous: Option<Arc<Snapshot>>,
    start_tx: Sender<Result<(), String>>,
) {
    let mut engine = match Engine::new(state.model.clone(), previous.as_deref()) {
        Ok(engine) => engine,
        Err(error) => {
            let _ = start_tx.send(Err(error));
            return;
        }
    };
    state.publish(engine.snapshot());
    if start_tx.send(Ok(())).is_err() {
        return;
    }

    let tick = Duration::from_millis(engine.base_tick_ms().max(1));
    state
        .loop_tick_ms
        .store(tick.as_millis() as u64, Ordering::Relaxed);
    let mut next_tick = Instant::now() + tick;
    let mut last_tick = Instant::now();
    while !state.stop.load(Ordering::SeqCst) {
        let wait = next_tick.saturating_duration_since(Instant::now());
        match request_rx.recv_timeout(wait) {
            Ok(request) => {
                handle_request(&mut engine, &state, request);
                while let Ok(request) = request_rx.try_recv() {
                    handle_request(&mut engine, &state, request);
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }

        let now = Instant::now();
        if now >= next_tick {
            let elapsed = now.duration_since(last_tick).as_secs_f64();
            state.ticks.fetch_add(1, Ordering::Relaxed);
            if let Err(error) = engine.step_real(elapsed) {
                eprintln!("[simulator] simulation step failed: {error}");
            }
            last_tick = now;
            next_tick += tick;
            if next_tick <= now {
                next_tick = now + tick;
            }
            for (device, error) in engine.reload_if_changed() {
                eprintln!("[simulator] reload {device} failed: {error}");
            }
            state.publish(engine.snapshot());
        }
    }

    state.set_ready(false);
    while let Ok(request) = request_rx.try_recv() {
        match request {
            SimulationRequest::Write(write) => {
                if let Some(ack) = write.ack {
                    let _ = ack.send(Err(WriteError::Rejected("simulator stopped".to_string())));
                }
            }
            SimulationRequest::ReloadDevice { ack, .. } => {
                let _ = ack.send(Err("simulator stopped".to_string()));
            }
        }
    }
}

/// One simulation-thread request: write (hot path) or device script reload.
fn handle_request(engine: &mut Engine, state: &SimulationState, request: SimulationRequest) {
    match request {
        SimulationRequest::Write(write) => apply_request(engine, state, write),
        SimulationRequest::ReloadDevice {
            device,
            reset_state,
            ack,
        } => {
            let outcome = engine.reload_device(&device, reset_state);
            if outcome.is_ok() {
                state.publish(engine.snapshot());
            }
            let _ = ack.send(outcome);
        }
    }
}

fn apply_request(engine: &mut Engine, state: &SimulationState, request: WriteRequest) {
    match engine {
        #[cfg(feature = "lua")]
        Engine::Lua(runtime) => {
            let (inner_tx, inner_rx) = mpsc::channel();
            let result = runtime.write_with_ack(
                &request.device,
                &request.variable,
                request.value,
                request.source,
                Some(inner_tx),
            );
            let outcome = match result {
                Ok(_) => inner_rx.recv().unwrap_or_else(|_| {
                    Err(WriteError::Rejected(
                        "simulation did not acknowledge write".to_string(),
                    ))
                }),
                Err(error) => Err(WriteError::Rejected(error.to_string())),
            };
            state.publish(runtime.snapshot());
            if let Some(ack) = request.ack {
                let _ = ack.send(outcome);
            }
        }
        #[cfg(not(feature = "lua"))]
        Engine::Core(scheduler) => {
            let outcome = scheduler.runtime.apply_external_write(
                &request.device,
                &request.variable,
                request.value,
                request.source,
            );
            state.publish(scheduler.snapshot());
            if let Some(ack) = request.ack {
                let _ = ack.send(outcome);
            }
        }
    }
}
