//! Shared simulation state and the single-threaded simulation loop.
//!
//! Protocol drivers never own values. They read the latest snapshot and
//! submit writes through `SimulationState`; the simulation thread applies
//! every write through the active engine, publishes a fresh snapshot, and
//! only then acknowledges the request.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, RwLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use sim_core::data::DataValue;
use sim_core::model::Model;
use sim_core::quality::Quality;
use sim_core::snapshot::Snapshot;
use sim_core::value::Value;
use sim_core::write::{WriteError, WriteRequest, WriteSource};

#[cfg(feature = "lua")]
use sim_lua::runtime::LuaRuntime;

#[cfg(not(feature = "lua"))]
use sim_core::scheduler::Scheduler;

pub struct SimulationState {
    pub model: Arc<Model>,
    snapshot: Arc<RwLock<Snapshot>>,
    write_tx: Sender<WriteRequest>,
    /// D37/D63: quality reporting for the protocol faces that have no quality
    /// field on the wire. Shared by every reader so one fault warns once.
    quality: crate::projection::QualityWatcher,
    stop: Arc<AtomicBool>,
    ready: Arc<AtomicBool>,
    started: Instant,
}

impl SimulationState {
    pub fn snapshot(&self) -> Snapshot {
        self.snapshot
            .read()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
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
        self.write_tx
            .send(WriteRequest {
                device: device.to_string(),
                variable: variable.to_string(),
                value,
                source,
                ack: Some(ack_tx),
            })
            .map_err(|_| WriteError::Disconnected)?;
        match ack_rx.recv_timeout(Duration::from_secs(2)) {
            Ok(result) => result,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                Err(WriteError::Rejected("simulation write timeout".to_string()))
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => Err(WriteError::Disconnected),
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

    pub fn model_version(&self) -> u64 {
        self.model.model_version
    }

    pub fn publish(&self, snapshot: Snapshot) {
        *self
            .snapshot
            .write()
            .unwrap_or_else(|error| error.into_inner()) = snapshot;
    }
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
        previous: Option<Snapshot>,
    ) -> anyhow::Result<Self> {
        let initial = previous.clone().unwrap_or_else(|| Snapshot {
            sim_time_s: 0.0,
            epoch_ms: model.simulation.epoch_ms.unwrap_or(0),
            devices: Default::default(),
        });
        let (write_tx, write_rx) = mpsc::channel();
        let (start_tx, start_rx) = mpsc::channel();
        let state = Arc::new(SimulationState {
            model: model.clone(),
            snapshot: Arc::new(RwLock::new(initial)),
            write_tx,
            quality: crate::projection::QualityWatcher::new(),
            stop: Arc::new(AtomicBool::new(false)),
            ready: Arc::new(AtomicBool::new(false)),
            started: Instant::now(),
        });
        let thread_state = state.clone();
        let join = thread::Builder::new()
            .name("simulant-tick".to_string())
            .spawn(move || simulation_loop(thread_state, write_rx, previous, start_tx))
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
    write_rx: Receiver<WriteRequest>,
    previous: Option<Snapshot>,
    start_tx: Sender<Result<(), String>>,
) {
    let mut engine = match Engine::new(state.model.clone(), previous.as_ref()) {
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
    let mut next_tick = Instant::now() + tick;
    let mut last_tick = Instant::now();
    while !state.stop.load(Ordering::SeqCst) {
        let wait = next_tick.saturating_duration_since(Instant::now());
        match write_rx.recv_timeout(wait) {
            Ok(request) => {
                apply_request(&mut engine, &state, request);
                while let Ok(request) = write_rx.try_recv() {
                    apply_request(&mut engine, &state, request);
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }

        let now = Instant::now();
        if now >= next_tick {
            let elapsed = now.duration_since(last_tick).as_secs_f64();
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
    while let Ok(request) = write_rx.try_recv() {
        if let Some(ack) = request.ack {
            let _ = ack.send(Err(WriteError::Rejected("simulator stopped".to_string())));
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
