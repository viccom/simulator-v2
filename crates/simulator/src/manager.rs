//! Named driver lifecycle and transactional config reload.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use sim_core::config::PlantFile;
#[cfg(any(feature = "modbus", feature = "opcua", feature = "iec104"))]
use sim_core::config::Protocol;
use sim_core::model::Model;
use sim_core::snapshot::Snapshot;
use sim_core::value::Value;
use sim_core::write::{WriteError, WriteSource};
use tokio::sync::broadcast;

use crate::driver::{DriverCtx, DriverError, DriverState, DriverStatus, ProtocolDriver};
use crate::observability::{Observability, TraceRegistry};
use crate::registry::Registry;
use crate::simulation::{SimulationHandle, SimulationState};

type DriverSet = (BTreeMap<String, Box<dyn ProtocolDriver>>, Registry);

/// What happened to the previous runtime set after a candidate failed to start.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum RollbackState {
    Restored,
    Failed,
}

/// Structured apply failure so REST can return `code: "apply_failed"` and the
/// actual rollback outcome instead of flattening both into a string (D91/C7).
#[derive(Debug, thiserror::Error)]
#[error("{message}")]
pub struct ApplyFailure {
    pub message: String,
    pub rollback: RollbackState,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct ConfigReloadReport {
    pub model_version: u64,
    pub etag: String,
    pub warnings: Vec<serde_json::Value>,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct ApplyDriver {
    pub id: String,
    pub protocol: &'static str,
    pub enabled: bool,
    pub state: DriverState,
    pub bind: Option<String>,
    pub devices: usize,
    pub points: usize,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct ApplyReport {
    pub mode: &'static str,
    pub restart_required: bool,
    pub restart_reasons: Vec<String>,
    pub drivers: Vec<ApplyDriver>,
}

#[derive(Debug, Clone)]
pub struct PendingScript {
    pub name: String,
    pub bytes: Vec<u8>,
    pub overwrite: bool,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct SaveOutcome {
    pub model_version: u64,
    pub etag: String,
    pub apply: ApplyReport,
    pub warnings: Vec<serde_json::Value>,
}

/// The plant changed on disk after the last successful read/save.
#[derive(Debug, thiserror::Error)]
#[error("plant file changed externally; reload it before saving")]
pub struct ExternalChange;

/// The candidate could not be written to disk.
#[derive(Debug, thiserror::Error)]
#[error("persist plant: {0}")]
pub struct PersistenceError(pub String);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApplyMode {
    Live,
    Restart,
}

impl ApplyMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Live => "live",
            Self::Restart => "restart-required",
        }
    }
}

/// Failure of a single-instance lifecycle call. Kept separate from
/// [`DriverError`] because the caller's intent (which instance, in what state)
/// is what the REST layer has to map onto an HTTP status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DriverLifecycleError {
    /// No driver with this id in the model.
    Unknown(String),
    /// Declared but `enabled: false`, so no instance exists to act on.
    Disabled(String),
    /// Asked to start a running instance, or stop one that is not running.
    WrongState {
        id: String,
        state: String,
        wanted: &'static str,
    },
    /// The driver refused (socket gone, rebind failed, ...).
    Driver(String),
}

impl std::fmt::Display for DriverLifecycleError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unknown(id) => write!(f, "unknown driver {id:?}"),
            Self::Disabled(id) => write!(f, "driver {id:?} is disabled"),
            Self::WrongState { id, state, wanted } => {
                write!(f, "driver {id:?} is {state}; call {wanted} first")
            }
            Self::Driver(message) => write!(f, "{message}"),
        }
    }
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct RuntimeEvent {
    pub event: String,
    pub model_version: u64,
    pub driver: Option<String>,
    pub message: Option<String>,
}

#[derive(Clone, Default)]
pub struct EventHub {
    sender: Option<broadcast::Sender<RuntimeEvent>>,
}

impl EventHub {
    pub fn new() -> Self {
        let (sender, _) = broadcast::channel(128);
        Self {
            sender: Some(sender),
        }
    }

    pub fn subscribe(&self) -> Option<broadcast::Receiver<RuntimeEvent>> {
        self.sender.as_ref().map(broadcast::Sender::subscribe)
    }

    fn publish(&self, event: RuntimeEvent) {
        if let Some(sender) = &self.sender {
            let _ = sender.send(event);
        }
    }
}

pub struct DriverManager {
    model: Arc<Model>,
    /// Last successfully loaded/saved plant. Runtime `PUT /drivers/{id}` edits
    /// are overlays and never touch this baseline (D89/C4).
    persisted_plant: PlantFile,
    /// Exact bytes last read from / written to `source_path`.
    disk_fingerprint: Vec<u8>,
    /// Opaque per-process generation; keeps ETags from matching after a
    /// restart that resets `model_version` to 1.
    boot_id: String,
    runtime_overlays: std::collections::BTreeSet<String>,
    simulation: SimulationHandle,
    drivers: BTreeMap<String, Box<dyn ProtocolDriver>>,
    registry: Registry,
    apply_modes: BTreeMap<String, ApplyMode>,
    events: EventHub,
    observability: Observability,
    trace: TraceRegistry,
}

impl DriverManager {
    pub fn start(model: Arc<Model>) -> anyhow::Result<Self> {
        let observability = Observability::new(model.log.ring_buffer_capacity);
        Self::start_with_observability(model, observability)
    }

    /// Start with the same observability handle that the tracing layer uses.
    pub fn start_with_observability(
        model: Arc<Model>,
        observability: Observability,
    ) -> anyhow::Result<Self> {
        let disk_fingerprint = std::fs::read(&model.source_path).unwrap_or_default();
        let persisted_plant = model.file.clone();
        let boot_id = fresh_boot_id();
        let simulation = SimulationHandle::new(model.clone())?;
        let events = EventHub::new();
        let trace = TraceRegistry::new(observability.clone());
        simulation.state().set_trace(trace.clone());
        let (drivers, registry) = match start_driver_set(&model, simulation.state(), &events) {
            Ok(set) => set,
            Err(error) => {
                let mut simulation = simulation;
                simulation.stop();
                return Err(error);
            }
        };
        simulation.state().set_ready(true);
        let manager = Self {
            model,
            persisted_plant,
            disk_fingerprint,
            boot_id,
            runtime_overlays: std::collections::BTreeSet::new(),
            simulation,
            drivers,
            registry,
            apply_modes: BTreeMap::new(),
            events,
            observability,
            trace,
        };
        manager.emit_started();
        Ok(manager)
    }

    pub fn model(&self) -> Arc<Model> {
        self.model.clone()
    }

    pub fn state(&self) -> Arc<SimulationState> {
        self.simulation.state()
    }

    pub fn snapshot(&self) -> Arc<Snapshot> {
        self.simulation.state().snapshot()
    }

    pub fn model_version(&self) -> u64 {
        self.model.model_version
    }

    pub fn boot_id(&self) -> &str {
        &self.boot_id
    }

    /// Opaque `<boot_id>:<model_version>` value. JSON responses carry it
    /// without quotes; the HTTP `ETag` header adds quotes around the same text.
    pub fn current_etag(&self) -> String {
        format!("{}:{}", self.boot_id, self.model.model_version)
    }

    pub fn persisted_plant(&self) -> &PlantFile {
        &self.persisted_plant
    }

    /// Exact bytes last read from or written to the plant file.
    pub fn disk_fingerprint(&self) -> &[u8] {
        &self.disk_fingerprint
    }

    /// Whether the file changed behind our back since the last successful
    /// load/save. The config service turns this into 409
    /// `external_change_detected` before writing.
    pub fn disk_changed(&self) -> bool {
        std::fs::read(&self.model.source_path)
            .map(|bytes| bytes != self.disk_fingerprint)
            .unwrap_or(true)
    }

    pub fn runtime_overlays(&self) -> Vec<String> {
        self.runtime_overlays.iter().cloned().collect()
    }

    pub fn write(
        &self,
        device: &str,
        variable: &str,
        value: Value,
        source: WriteSource,
    ) -> Result<(), WriteError> {
        self.simulation
            .state()
            .write(device, variable, value, source)
    }

    pub fn is_ready(&self) -> bool {
        let drivers_ready = self
            .registry
            .status()
            .iter()
            .filter(|driver| driver.enabled)
            .all(|driver| driver.state == DriverState::Running);
        self.simulation.state().is_ready() && drivers_ready
    }

    pub fn driver_status(&self) -> Vec<DriverStatus> {
        self.registry.status()
    }

    pub fn apply_modes(&self) -> &BTreeMap<String, ApplyMode> {
        &self.apply_modes
    }

    pub fn events(&self) -> EventHub {
        self.events.clone()
    }

    pub fn observability(&self) -> Observability {
        self.observability.clone()
    }

    pub fn trace(&self) -> TraceRegistry {
        self.trace.clone()
    }

    pub fn reload_config(&mut self) -> anyhow::Result<ConfigReloadReport> {
        let path = self.model.source_path.clone();
        let overlays = self.runtime_overlays();
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) => return Err(self.reject(None, error.into())),
        };
        let file: PlantFile = match serde_yaml::from_slice(&bytes) {
            Ok(file) => file,
            Err(error) => return Err(self.reject(None, error.into())),
        };
        let mut candidate = match Model::from_file(file, &path) {
            Ok(candidate) => candidate,
            Err(error) => return Err(self.reject(None, error.into())),
        };
        candidate.model_version = self.model.model_version.saturating_add(1);
        let candidate_file = candidate.file.clone();
        if let Err(error) = self.apply_model(Arc::new(candidate)) {
            return Err(self.reject(None, error));
        }
        self.persisted_plant = candidate_file;
        self.disk_fingerprint = bytes;
        self.runtime_overlays.clear();
        self.events.publish(RuntimeEvent {
            event: "config_applied".to_string(),
            model_version: self.model.model_version,
            driver: None,
            message: Some("configuration reloaded".to_string()),
        });
        let warnings = overlays
            .into_iter()
            .map(|driver| {
                serde_json::json!({
                    "code": "runtime_overlay_discarded",
                    "message": format!("runtime overlay for driver {driver:?} was discarded by reload"),
                    "driver_ids": [driver],
                })
            })
            .collect();
        Ok(ConfigReloadReport {
            model_version: self.model.model_version,
            etag: self.current_etag(),
            warnings,
        })
    }

    /// Persist and apply a candidate plant as one transaction.
    ///
    /// Scripts are written first (backed up by [`crate::script_txn::ScriptTxn`])
    /// so candidate validation can see them. The YAML is then written to a
    /// same-directory temp file and re-loaded before the atomic replace. If the
    /// drivers fail to start, both the plant bytes and the scripts are restored
    /// and the failure reports whether that restore actually succeeded (D89/C7).
    pub fn save_plant(
        &mut self,
        candidate_file: PlantFile,
        scripts: Vec<PendingScript>,
        mut warnings: Vec<serde_json::Value>,
    ) -> anyhow::Result<SaveOutcome> {
        if self.disk_changed() {
            return Err(self.reject(None, ExternalChange.into()));
        }
        let path = self.model.source_path.clone();
        let base = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let scripts_root = match sim_core::validate::resolve_root(
            base,
            &candidate_file.scripts_root,
            "/scripts_root",
        ) {
            Ok(root) => root,
            Err(error) => return Err(self.reject(None, error.into())),
        };
        let mut txn = crate::script_txn::ScriptTxn::new(scripts_root);
        for script in &scripts {
            if let Err(error) = txn.write(&script.name, &script.bytes, script.overwrite) {
                return Err(self.reject(None, PersistenceError(error.to_string()).into()));
            }
        }

        let (mut candidate_model, driver_warnings) =
            match crate::validation::validate_candidate(candidate_file.clone(), &path) {
                Ok(validated) => validated,
                Err(error) => return Err(self.reject(None, error)),
            };
        warnings.extend(driver_warnings.into_iter().map(|warning| {
            serde_json::json!({
                "code": warning.code,
                "message": warning.message,
                "driver_ids": [warning.driver],
            })
        }));
        candidate_model.model_version = self.model.model_version.saturating_add(1);
        let bytes = match serde_yaml::to_string(&candidate_file) {
            Ok(text) => text.into_bytes(),
            Err(error) => return Err(self.reject(None, error.into())),
        };
        let temp = path.with_extension(format!("tmp-{}", std::process::id()));
        if let Err(error) = std::fs::write(&temp, &bytes) {
            return Err(self.reject(None, PersistenceError(error.to_string()).into()));
        }
        if let Err(error) = crate::validation::load_and_validate(&temp) {
            let _ = std::fs::remove_file(&temp);
            return Err(self.reject(None, error));
        }

        let restart_reasons = restart_reasons(&self.persisted_plant, &candidate_file);
        let old_bytes = self.disk_fingerprint.clone();
        if let Err(error) = atomic_replace(&temp, &path) {
            let _ = std::fs::remove_file(&temp);
            return Err(self.reject(None, PersistenceError(error.to_string()).into()));
        }

        if let Err(error) = self.apply_model(Arc::new(candidate_model)) {
            let file_restore = std::fs::write(&path, &old_bytes);
            let script_errors = txn.rollback();
            let (mut message, mut rollback) = match error.downcast_ref::<ApplyFailure>() {
                Some(failure) => (failure.message.clone(), failure.rollback),
                None => (error.to_string(), RollbackState::Restored),
            };
            if let Err(restore_error) = file_restore {
                rollback = RollbackState::Failed;
                message.push_str(&format!("; plant restore failed: {restore_error}"));
            }
            if !script_errors.is_empty() {
                rollback = RollbackState::Failed;
                message.push_str(&format!(
                    "; script restore failed: {}",
                    script_errors.join(", ")
                ));
            }
            return Err(self.reject(None, ApplyFailure { message, rollback }.into()));
        }

        txn.commit();
        let overlays = self.runtime_overlays.clone();
        for driver in overlays {
            warnings.push(serde_json::json!({
                "code": "runtime_overlay_discarded",
                "message": format!("runtime overlay for driver {driver:?} was discarded by this save"),
                "driver_ids": [driver],
            }));
        }
        self.runtime_overlays.clear();
        self.persisted_plant = candidate_file;
        self.disk_fingerprint = bytes;
        let restart_required = !restart_reasons.is_empty();
        let apply = self.apply_report(restart_required, restart_reasons);
        self.events.publish(RuntimeEvent {
            event: "config_applied".to_string(),
            model_version: self.model.model_version,
            driver: None,
            message: Some("plant saved".to_string()),
        });
        Ok(SaveOutcome {
            model_version: self.model.model_version,
            etag: self.current_etag(),
            apply,
            warnings,
        })
    }

    pub fn apply_report(
        &self,
        restart_required: bool,
        restart_reasons: Vec<String>,
    ) -> ApplyReport {
        self.apply_report_with_mode("full-model-rebuild", restart_required, restart_reasons)
    }

    fn apply_report_with_mode(
        &self,
        mode: &'static str,
        restart_required: bool,
        restart_reasons: Vec<String>,
    ) -> ApplyReport {
        ApplyReport {
            mode,
            restart_required,
            restart_reasons,
            drivers: self
                .driver_status()
                .into_iter()
                .map(|status| ApplyDriver {
                    id: status.id,
                    protocol: status.protocol,
                    enabled: status.enabled,
                    state: status.state,
                    bind: status.bind,
                    devices: status.devices,
                    points: status.points,
                })
                .collect(),
        }
    }

    /// Toggle one face's `enabled` flag and apply it **to that face alone**.
    ///
    /// `save_plant` is the wrong primitive here: it stops and rebinds every
    /// enabled face, so switching one face off could fail on a port the
    /// operator never touched, and one cold face took the whole plant down with
    /// it (`apply_failed … rollback failed`). Only the named face is stopped or
    /// started; its neighbours keep their sockets, their state and their runtime
    /// overlays. The YAML, ETag and model version still move together with the
    /// runtime, so the console never shows a flag the server has not applied
    /// (D96).
    pub fn set_driver_enabled(
        &mut self,
        driver_id: &str,
        enabled: bool,
    ) -> anyhow::Result<SaveOutcome> {
        if self.disk_changed() {
            return Err(self.reject(Some(driver_id.to_string()), ExternalChange.into()));
        }
        let path = self.model.source_path.clone();
        let mut candidate_file = self.persisted_plant.clone();
        let driver = candidate_file
            .drivers
            .get_mut(driver_id)
            .ok_or_else(|| anyhow::anyhow!("unknown driver {driver_id:?}"))?;
        if enabled && driver.bind.is_none() {
            return Err(self.reject(
                Some(driver_id.to_string()),
                DriverError::Invalid(
                    driver_id.to_string(),
                    "enabled driver requires bind".to_string(),
                )
                .into(),
            ));
        }
        driver.enabled = enabled;

        let (_, driver_warnings) =
            crate::validation::validate_candidate(candidate_file.clone(), &path)
                .map_err(|error| self.reject(Some(driver_id.to_string()), error))?;
        let warnings: Vec<serde_json::Value> = driver_warnings
            .into_iter()
            .map(|warning| {
                serde_json::json!({
                    "code": warning.code,
                    "message": warning.message,
                    "driver_ids": [warning.driver],
                })
            })
            .collect();

        // The runtime model is cloned from the live one, not rebuilt from the
        // file: every other face keeps its runtime overlay (D89/C4), and only
        // this flag changes.
        let mut runtime_model = (*self.model).clone();
        runtime_model
            .drivers
            .get_mut(driver_id)
            .expect("driver exists in the runtime model")
            .enabled = enabled;
        runtime_model.model_version = self.model.model_version.saturating_add(1);
        let runtime_model = Arc::new(runtime_model);

        let bytes = serde_yaml::to_string(&candidate_file)
            .map_err(|error| self.reject(Some(driver_id.to_string()), error.into()))?
            .into_bytes();
        let temp = path.with_extension(format!("tmp-{}", std::process::id()));
        if let Err(error) = std::fs::write(&temp, &bytes) {
            return Err(self.reject(
                Some(driver_id.to_string()),
                PersistenceError(error.to_string()).into(),
            ));
        }
        if let Err(error) = crate::validation::load_and_validate(&temp) {
            let _ = std::fs::remove_file(&temp);
            return Err(self.reject(Some(driver_id.to_string()), error));
        }
        let old_bytes = self.disk_fingerprint.clone();
        if let Err(error) = atomic_replace(&temp, &path) {
            let _ = std::fs::remove_file(&temp);
            return Err(self.reject(
                Some(driver_id.to_string()),
                PersistenceError(error.to_string()).into(),
            ));
        }

        let applied = if enabled {
            self.start_one_face(driver_id, &runtime_model)
        } else {
            self.stop_one_face(driver_id)
        };
        if let Err(error) = applied {
            // The file is the source of truth, so put the old bytes back before
            // reporting. The face keeps whatever its failed stop/start left,
            // and the error says whether the restore held.
            let restore = std::fs::write(&path, &old_bytes);
            let mut message = error.to_string();
            let rollback = if let Err(restore_error) = &restore {
                message.push_str(&format!("; plant restore failed: {restore_error}"));
                RollbackState::Failed
            } else {
                RollbackState::Restored
            };
            return Err(self.reject(
                Some(driver_id.to_string()),
                ApplyFailure { message, rollback }.into(),
            ));
        }

        self.model = runtime_model;
        self.persisted_plant = candidate_file;
        self.disk_fingerprint = bytes;
        self.events.publish(RuntimeEvent {
            event: "config_applied".to_string(),
            model_version: self.model.model_version,
            driver: Some(driver_id.to_string()),
            message: Some(
                if enabled {
                    "driver enabled"
                } else {
                    "driver disabled"
                }
                .to_string(),
            ),
        });
        let apply = self.apply_report_with_mode("driver-toggle", false, Vec::new());
        Ok(SaveOutcome {
            model_version: self.model.model_version,
            etag: self.current_etag(),
            apply,
            warnings,
        })
    }

    /// Stop exactly one face and drop its instance, mirroring what
    /// `start_driver_set` does for a face that boots disabled.
    fn stop_one_face(&mut self, driver_id: &str) -> anyhow::Result<DriverStatus> {
        self.trace.deactivate(driver_id);
        if let Some(driver) = self.drivers.get_mut(driver_id) {
            let outcome = driver.stop();
            let status = driver.status();
            self.registry.set_status(status);
            if let Err(error) = outcome {
                // The stop failed: the face may still own its port, so the
                // Failed state must survive — do not overwrite it with the
                // deliberate-disable state below.
                self.registry.mark_failed(driver_id, error.to_string());
                return Err(anyhow::anyhow!(error.to_string()));
            }
            self.drivers.remove(driver_id);
        }
        self.registry.mark_disabled(driver_id);
        self.events.publish(RuntimeEvent {
            event: "driver_stopped".to_string(),
            model_version: self.model.model_version,
            driver: Some(driver_id.to_string()),
            message: None,
        });
        self.driver(driver_id)
            .ok_or_else(|| anyhow::anyhow!("driver {driver_id:?} disappeared from the registry"))
    }

    /// Start exactly one face from `model`. A face that was stopped while still
    /// enabled (`POST /api/v1/drivers/{id}/stop`) keeps its instance, so it is
    /// rebuilt in place; a face that booted disabled has none and gets one.
    fn start_one_face(
        &mut self,
        driver_id: &str,
        model: &Arc<Model>,
    ) -> anyhow::Result<DriverStatus> {
        let state = self.simulation.state();
        let rebuilt = self.drivers.get_mut(driver_id).map(|driver| {
            let outcome = driver.rebuild(model, state.clone());
            (outcome, driver.status())
        });
        if let Some((outcome, status)) = rebuilt {
            self.registry.set_status(status.clone());
            return match outcome {
                Ok(()) => {
                    self.registry.set_enabled(driver_id, true);
                    self.events.publish(RuntimeEvent {
                        event: "driver_started".to_string(),
                        model_version: model.model_version,
                        driver: Some(driver_id.to_string()),
                        message: status.bind.clone(),
                    });
                    Ok(status)
                }
                Err(error) => {
                    let message = error.to_string();
                    self.registry.mark_failed(driver_id, message.clone());
                    Err(anyhow::anyhow!(message))
                }
            };
        }
        let driver = start_one_driver(
            model,
            driver_id,
            &self.simulation.state(),
            &mut self.registry,
            &self.events,
        )?;
        self.registry.set_enabled(driver_id, true);
        let status = driver.status();
        self.drivers.insert(driver_id.to_string(), driver);
        Ok(status)
    }

    pub fn apply_driver_cfg(
        &mut self,
        driver_id: &str,
        cfg: sim_core::config::DriverCfg,
    ) -> anyhow::Result<ApplyMode> {
        let old = self.model.drivers.get(driver_id);
        let mode = match old {
            Some(old)
                if old.protocol == cfg.protocol
                    && old.bind == cfg.bind
                    && old.options == cfg.options =>
            {
                ApplyMode::Live
            }
            _ => ApplyMode::Restart,
        };
        let mut file = self.model.file.clone();
        file.drivers.insert(driver_id.to_string(), cfg);
        let mut candidate = match Model::from_file(file, &self.model.source_path) {
            Ok(candidate) => candidate,
            Err(error) => return Err(self.reject(Some(driver_id.to_string()), error.into())),
        };
        candidate.model_version = self.model.model_version.saturating_add(1);
        if let Err(error) = self.apply_model(Arc::new(candidate)) {
            return Err(self.reject(Some(driver_id.to_string()), error));
        }
        self.runtime_overlays.insert(driver_id.to_string());
        self.apply_modes.insert(driver_id.to_string(), mode);
        self.events.publish(RuntimeEvent {
            event: "config_applied".to_string(),
            model_version: self.model.model_version,
            driver: Some(driver_id.to_string()),
            message: Some(mode.as_str().to_string()),
        });
        Ok(mode)
    }

    /// Look up one driver's status without cloning the whole table.
    pub fn driver(&self, driver_id: &str) -> Option<DriverStatus> {
        self.registry
            .status()
            .into_iter()
            .find(|status| status.id == driver_id)
    }

    /// Stop **one** instance and leave its neighbours alone.
    ///
    /// This is deliberately not `apply_driver_cfg(.., enabled: false)`: that
    /// path runs `apply_model`, which stops the whole set and re-binds every
    /// driver (D50/D65), so it is not an isolated operation.
    pub fn stop_driver(&mut self, driver_id: &str) -> Result<DriverStatus, DriverLifecycleError> {
        self.trace.deactivate(driver_id);
        let current = self.instance_status(driver_id)?;
        if current.state != DriverState::Running {
            return Err(DriverLifecycleError::WrongState {
                id: driver_id.to_string(),
                state: current.state.to_string(),
                wanted: "start",
            });
        }
        let driver = self.driver_or_error(driver_id)?;
        let outcome = driver.stop();
        let status = driver.status();
        self.registry.set_status(status.clone());
        // A failed stop is reported, not swallowed: the driver says whether the
        // port it owned came free, and `is_ready` follows the registry (D95).
        outcome.map_err(|error| DriverLifecycleError::Driver(error.to_string()))?;
        self.events.publish(RuntimeEvent {
            event: "driver_stopped".to_string(),
            model_version: self.model.model_version,
            driver: Some(driver_id.to_string()),
            message: None,
        });
        Ok(status)
    }

    /// Bring a stopped instance back.
    ///
    /// Drivers differ in whether they can re-open their own socket: modbus
    /// consumes the listener it created at bind time, while S7/EIP bind inside
    /// `start`. So this goes through `rebuild` (D48) for every driver — which
    /// means a `:0` bind can come back on a **different** port, and the
    /// returned status carries the address actually in use.
    pub fn start_driver(&mut self, driver_id: &str) -> Result<DriverStatus, DriverLifecycleError> {
        let current = self.instance_status(driver_id)?;
        if current.state == DriverState::Running {
            return Err(DriverLifecycleError::WrongState {
                id: driver_id.to_string(),
                state: current.state.to_string(),
                wanted: "stop",
            });
        }
        self.rebuild_driver(driver_id, "driver_started")
    }

    /// Re-instantiate one instance from the **current in-memory model**: sockets
    /// reopen and everything a driver reads at bind time (mapping tables,
    /// certificate files) is re-read. Works whether the instance is running or
    /// stopped, and — like `start_driver` — may hand back a new dynamic port.
    ///
    /// Not a config reload: model edits still arrive through
    /// `PUT /api/v1/drivers/{id}` or `POST /api/v1/config/reload`.
    pub fn reload_driver(&mut self, driver_id: &str) -> Result<DriverStatus, DriverLifecycleError> {
        self.instance_status(driver_id)?;
        self.rebuild_driver(driver_id, "driver_reloaded")
    }

    fn rebuild_driver(
        &mut self,
        driver_id: &str,
        event: &str,
    ) -> Result<DriverStatus, DriverLifecycleError> {
        self.trace.deactivate(driver_id);
        // Clone the shared handles first: `driver_or_error` holds a mutable
        // borrow of `self` for as long as the driver reference lives.
        let state = self.simulation.state();
        let model = self.model.clone();
        let driver = self.driver_or_error(driver_id)?;
        let outcome = driver.rebuild(&model, state);
        let status = driver.status();
        let error = match outcome {
            Ok(()) => {
                self.registry.set_status(status.clone());
                self.events.publish(RuntimeEvent {
                    event: event.to_string(),
                    model_version: self.model.model_version,
                    driver: Some(driver_id.to_string()),
                    message: status.bind.clone(),
                });
                return Ok(status);
            }
            Err(error) => error,
        };
        // A refused rebuild is recorded as a refusal. Returning early used to keep
        // whatever the face reported *before* the attempt — `running` when the
        // rebuild died mid-bind, or `stopped` with no error, because a driver that
        // fails inside `rebuild` has no reason to have touched its own state.
        // `config/status` therefore advertised a healthy face that had just refused
        // to come back: the same false report T6.8 removed from `stop()`, on the
        // other lifecycle path (D95).
        self.registry.set_status(status);
        self.registry.mark_failed(driver_id, error.to_string());
        self.events.publish(RuntimeEvent {
            event: "config_rejected".to_string(),
            model_version: self.model.model_version,
            driver: Some(driver_id.to_string()),
            message: Some(error.to_string()),
        });
        Err(DriverLifecycleError::Driver(error.to_string()))
    }

    /// Status of a driver that has a live instance, or why it has none.
    fn instance_status(&self, driver_id: &str) -> Result<DriverStatus, DriverLifecycleError> {
        if !self.model.drivers.contains_key(driver_id) {
            return Err(DriverLifecycleError::Unknown(driver_id.to_string()));
        }
        self.driver_status()
            .into_iter()
            .find(|status| status.id == driver_id)
            .filter(|_| self.drivers.contains_key(driver_id))
            .ok_or(DriverLifecycleError::Disabled(driver_id.to_string()))
    }

    fn driver_or_error(
        &mut self,
        driver_id: &str,
    ) -> Result<&mut (dyn ProtocolDriver + 'static), DriverLifecycleError> {
        if !self.model.drivers.contains_key(driver_id) {
            return Err(DriverLifecycleError::Unknown(driver_id.to_string()));
        }
        self.drivers
            .get_mut(driver_id)
            .map(|driver| &mut **driver)
            .ok_or(DriverLifecycleError::Disabled(driver_id.to_string()))
    }

    pub fn config_status(&self) -> serde_json::Value {
        let drivers = self
            .driver_status()
            .into_iter()
            .map(|driver| {
                serde_json::json!({
                    "id": driver.id,
                    "protocol": driver.protocol,
                    "enabled": driver.enabled,
                    "state": driver.state.to_string(),
                    "bind": driver.bind,
                    "devices": driver.devices,
                    "points": driver.points,
                    "model_version": driver.model_version,
                    "trace_kind": driver.trace_kind.as_str(),
                    "last_error": driver.last_error,
                    "apply_mode": self.apply_modes.get(&driver.id).map(|mode| mode.as_str()),
                })
            })
            .collect::<Vec<_>>();
        serde_json::json!({
            "model_version": self.model.model_version,
            "boot_id": self.boot_id,
            "etag": self.current_etag(),
            "ready": self.is_ready(),
            "runtime_overlays": self.runtime_overlays,
            "drivers": drivers,
        })
    }

    pub fn stop(&mut self) {
        self.trace.clear();
        self.simulation.state().set_ready(false);
        for driver in self.drivers.values_mut() {
            let _ = driver.stop();
            // Publish what actually happened. `is_ready` already goes false with
            // the simulation flag, but `GET /api/v1/config/status` reads the
            // registry, so leaving it at Running told a shutting-down process it
            // was still serving every face.
            self.registry.set_status(driver.status());
            self.events.publish(RuntimeEvent {
                event: "driver_stopped".to_string(),
                model_version: self.model.model_version,
                driver: Some(driver.id().to_string()),
                message: None,
            });
        }
        self.simulation.stop();
    }

    /// Report a rejected candidate on the event stream and hand the error back.
    ///
    /// Both public config entry points route every failure through here, so a
    /// rejected reload is observable even when the candidate never got far enough
    /// to build a model.
    fn reject(&self, driver: Option<String>, error: anyhow::Error) -> anyhow::Error {
        self.events.publish(RuntimeEvent {
            event: "config_rejected".to_string(),
            model_version: self.model.model_version,
            driver,
            message: Some(error.to_string()),
        });
        error
    }

    fn apply_model(&mut self, candidate: Arc<Model>) -> anyhow::Result<()> {
        self.trace.clear();
        let previous = self.simulation.state().snapshot();
        let old_model = self.model.clone();
        let old_state = self.simulation.state();
        let mut new_simulation =
            SimulationHandle::new_with_snapshot(candidate.clone(), Some(previous))?;
        // Drivers resolve the trace registry through the state they were started
        // with, so the fresh state needs the process registry before its faces
        // boot. Without this every raw trace turns into a silent no-op after the
        // first config apply, for the rest of the process.
        new_simulation.state().set_trace(self.trace.clone());

        for driver in self.drivers.values_mut() {
            let _ = driver.stop();
        }
        let new_set = start_driver_set(&candidate, new_simulation.state(), &self.events);
        match new_set {
            Ok((drivers, registry)) => {
                self.simulation.stop();
                self.model = candidate;
                self.drivers = drivers;
                self.registry = registry;
                self.simulation = new_simulation;
                self.simulation.state().set_ready(true);
                Ok(())
            }
            Err(error) => {
                new_simulation.stop();
                let rollback = start_driver_set(&old_model, old_state, &self.events);
                match rollback {
                    Ok((drivers, registry)) => {
                        self.model = old_model;
                        self.drivers = drivers;
                        self.registry = registry;
                    }
                    Err(rollback_error) => {
                        // The previous set could not come back either, so the
                        // reported state must say so instead of leaving stale
                        // Running entries behind.
                        let detail = anyhow::anyhow!(
                            "reload failed: {error}; rollback failed: {rollback_error}"
                        );
                        for driver_id in self.registry.enabled_driver_ids() {
                            self.registry.mark_failed(&driver_id, detail.to_string());
                        }
                        return Err(ApplyFailure {
                            message: detail.to_string(),
                            rollback: RollbackState::Failed,
                        }
                        .into());
                    }
                }
                Err(ApplyFailure {
                    message: error.to_string(),
                    rollback: RollbackState::Restored,
                }
                .into())
            }
        }
    }

    fn emit_started(&self) {
        for status in self
            .registry
            .status()
            .into_iter()
            .filter(|status| status.enabled)
        {
            self.events.publish(RuntimeEvent {
                event: "driver_started".to_string(),
                model_version: self.model.model_version,
                driver: Some(status.id),
                message: status.bind,
            });
        }
    }
}

fn fresh_boot_id() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_default();
    format!("{:x}{:x}", nanos, std::process::id())
}

fn restart_reasons(before: &PlantFile, after: &PlantFile) -> Vec<String> {
    let mut reasons = Vec::new();
    if before.rest.bind != after.rest.bind {
        reasons.push("rest.bind".to_string());
    }
    if before.rest.enabled != after.rest.enabled {
        reasons.push("rest.enabled".to_string());
    }
    if before.log.level != after.log.level {
        reasons.push("log.level".to_string());
    }
    if before.log.format != after.log.format {
        reasons.push("log.format".to_string());
    }
    if before.log.ring_buffer_capacity != after.log.ring_buffer_capacity {
        reasons.push("log.ring_buffer_capacity".to_string());
    }
    reasons
}

fn atomic_replace(temp: &Path, target: &Path) -> std::io::Result<()> {
    match std::fs::rename(temp, target) {
        Ok(()) => Ok(()),
        Err(first) => {
            // Windows refuses to rename over an existing file.
            let backup = target.with_extension(format!("bak-{}", std::process::id()));
            std::fs::rename(target, &backup)?;
            match std::fs::rename(temp, target) {
                Ok(()) => {
                    let _ = std::fs::remove_file(backup);
                    Ok(())
                }
                Err(error) => {
                    let _ = std::fs::rename(&backup, target);
                    Err(if error.kind() == std::io::ErrorKind::NotFound {
                        first
                    } else {
                        error
                    })
                }
            }
        }
    }
}

impl Drop for DriverManager {
    fn drop(&mut self) {
        self.stop();
    }
}

fn start_driver_set(
    model: &Arc<Model>,
    state: Arc<SimulationState>,
    events: &EventHub,
) -> anyhow::Result<DriverSet> {
    let mut registry = Registry::new(model.drivers.clone());
    registry
        .validate_all()
        .map_err(|error| anyhow::anyhow!(error.to_string()))?;
    let mut drivers: BTreeMap<String, Box<dyn ProtocolDriver>> = BTreeMap::new();
    for (driver_id, cfg) in &model.drivers {
        if !cfg.enabled {
            continue;
        }
        match start_one_driver(model, driver_id, &state, &mut registry, events) {
            Ok(driver) => {
                drivers.insert(driver_id.clone(), driver);
            }
            // Every face started before this one owns a live socket. Dropping the
            // map would *not* release the ones whose accept loop took the listener
            // out of the struct (modbus), so the ports stay bound and the caller's
            // rollback fails on them too — the reported
            // `reload failed: …; rollback failed: …` pair (D95).
            Err(error) => {
                stop_driver_set(&mut drivers);
                return Err(error);
            }
        }
    }
    Ok((drivers, registry))
}

/// Bind, validate and start exactly one enabled face, registering its status.
fn start_one_driver(
    model: &Arc<Model>,
    driver_id: &str,
    state: &Arc<SimulationState>,
    registry: &mut Registry,
    events: &EventHub,
) -> anyhow::Result<Box<dyn ProtocolDriver>> {
    let mut driver = build_driver(model, driver_id)?;
    driver
        .validate(model)
        .map_err(|error| anyhow::anyhow!(error.to_string()))?;
    driver
        .start(DriverCtx {
            state: state.clone(),
        })
        .map_err(|error| anyhow::anyhow!(error.to_string()))?;
    let status = driver.status();
    registry.set_status(status.clone());
    events.publish(RuntimeEvent {
        event: "driver_started".to_string(),
        model_version: model.model_version,
        driver: Some(driver_id.to_string()),
        message: status.bind.clone(),
    });
    Ok(driver)
}

/// Stop a partially-or-fully started set so its sockets close, then release the
/// boxes. `stop()` is best-effort here: the first failure is already being
/// reported, and the remaining faces still have to give their ports back.
fn stop_driver_set(drivers: &mut BTreeMap<String, Box<dyn ProtocolDriver>>) {
    for driver in drivers.values_mut() {
        let _ = driver.stop();
    }
    drivers.clear();
}

fn build_driver(model: &Model, driver_id: &str) -> anyhow::Result<Box<dyn ProtocolDriver>> {
    let protocol = model
        .drivers
        .get(driver_id)
        .ok_or_else(|| anyhow::anyhow!("unknown driver {driver_id:?}"))?
        .protocol;
    let (transport, _) = sim_core::transport::parse_transport(
        &model.drivers[driver_id].options,
        &format!("/drivers/{driver_id}/options"),
        protocol,
    )
    .map_err(|error| anyhow::anyhow!(error.to_string()))?;
    match (protocol, transport) {
        #[cfg(feature = "modbus")]
        (Protocol::Modbus, sim_core::transport::Transport::Tcp) => Ok(Box::new(
            crate::driver_modbus::ModbusServer::bind(model, driver_id)?,
        )),
        #[cfg(all(feature = "modbus", feature = "modbus-rtu"))]
        (Protocol::Modbus, sim_core::transport::Transport::Serial) => Ok(Box::new(
            crate::driver_rtu::ModbusRtuServer::bind(model, driver_id)?,
        )),
        #[cfg(feature = "iec101")]
        (Protocol::Iec101, sim_core::transport::Transport::Serial) => Ok(Box::new(
            crate::iec101::Iec101Server::bind(model, driver_id)?,
        )),
        #[cfg(feature = "pmu")]
        (Protocol::Pmu, sim_core::transport::Transport::Tcp) => {
            Ok(Box::new(crate::pmu::PmuServer::bind(model, driver_id)?))
        }
        #[cfg(feature = "opcua")]
        (Protocol::Opcua, sim_core::transport::Transport::Tcp) => Ok(Box::new(
            crate::driver_opcua::OpcuaServer::bind(model, driver_id)?,
        )),
        #[cfg(feature = "iec104")]
        (Protocol::Iec104, sim_core::transport::Transport::Tcp) => Ok(Box::new(
            crate::iec104::Iec104Server::bind(model, driver_id)?,
        )),
        #[cfg(feature = "s7")]
        (Protocol::S7, sim_core::transport::Transport::Tcp) => {
            Ok(Box::new(crate::s7::S7Server::bind(model, driver_id)?))
        }
        #[cfg(feature = "s7-ppi")]
        (Protocol::S7Ppi, sim_core::transport::Transport::Serial) => {
            Ok(Box::new(crate::s7ppi::S7PpiServer::bind(model, driver_id)?))
        }
        #[cfg(feature = "eip")]
        (Protocol::Eip, sim_core::transport::Transport::Tcp) => {
            Ok(Box::new(crate::eip::EipServer::bind(model, driver_id)?))
        }
        #[cfg(feature = "melsec")]
        (Protocol::Melsec, sim_core::transport::Transport::Tcp) => Ok(Box::new(
            crate::melsec::MelsecServer::bind(model, driver_id)?,
        )),
        #[cfg(feature = "fins")]
        (Protocol::Fins, sim_core::transport::Transport::Tcp) => {
            Ok(Box::new(crate::fins::FinsServer::bind(model, driver_id)?))
        }
        #[cfg(feature = "dlms")]
        (Protocol::Dlms, sim_core::transport::Transport::Tcp) => {
            Ok(Box::new(crate::dlms::DlmsDriver::bind(model, driver_id)?))
        }
        #[cfg(feature = "dlt645")]
        (sim_core::config::Protocol::Dlt645, sim_core::transport::Transport::Tcp) => Ok(Box::new(
            crate::dlt645::Dlt645Server::bind(model, driver_id)?,
        )),
        #[cfg(feature = "dlt645")]
        (sim_core::config::Protocol::Dlt645, sim_core::transport::Transport::Serial) => Ok(
            Box::new(crate::dlt645::Dlt645Server::bind(model, driver_id)?),
        ),
        other => Err(DriverError::Unsupported(
            driver_id.to_string(),
            format!("protocol face {other:?} is not compiled in"),
        )
        .into()),
    }
}

/// Resolve every driver's configuration exactly the way `run` will, **without
/// opening a socket**. The three faces whose historical `bind` opened a
/// listener now expose a pure `validate_config`; every other face already
/// defers the socket to `start`. Disabled drivers are validated too, because a
/// broken config must not wait for `enabled: true` to surface (D92/C3).
///
/// `simulator check` calls this so the command cannot accept a plant that then
/// fails at startup. Before it existed, `check` only verified "bind present and
/// face compiled": an S7 face with no `mappings`, or a DLMS face with a bad
/// object table, passed check and only failed when `run` built the driver. That
/// is the defect this closes.
pub fn validate_driver_configs(model: &Model) -> anyhow::Result<()> {
    validate_driver_configs_report(model).map(|_| ())
}

/// A non-fatal configuration finding. A disabled driver whose protocol face
/// is not compiled into this binary is legal to keep in a plant file; enabling
/// it is not (D92/C3).
#[derive(Debug, Clone, serde::Serialize)]
pub struct DriverConfigWarning {
    pub driver: String,
    pub code: String,
    pub message: String,
}

/// Validate every driver, enabled or disabled, and return non-fatal findings.
///
/// Disabled drivers are parsed with the same option/transport/mapping rules as
/// enabled ones. A temporary model enables every device and only this driver
/// so projection-bearing faces can validate mappings even though a disabled
/// driver has no map in the live model.
pub fn validate_driver_configs_report(model: &Model) -> anyhow::Result<Vec<DriverConfigWarning>> {
    let mut warnings = Vec::new();
    for (driver_id, cfg) in &model.drivers {
        let pointer = format!("/drivers/{driver_id}");
        let (transport, _) = sim_core::transport::parse_transport(
            &cfg.options,
            &format!("{pointer}/options"),
            cfg.protocol,
        )?;
        if let Some(bind) = cfg.bind.as_deref() {
            if transport == sim_core::transport::Transport::Serial {
                sim_core::transport::validate_serial_bind(bind, &format!("{pointer}/bind"))?;
            } else {
                sim_core::validate::validate_host_port(bind, &format!("{pointer}/bind"))?;
            }
        } else if cfg.enabled {
            return Err(sim_core::error::ValidationError::new(
                format!("{pointer}/bind"),
                "enabled driver requires bind",
            )
            .into());
        }

        if !crate::registry::face_compiled(cfg.protocol, transport) {
            if cfg.enabled {
                return Err(crate::driver::DriverError::Unsupported(
                    driver_id.clone(),
                    format!(
                        "{} over {} (feature {}) is not compiled in",
                        crate::capability::protocol_name(cfg.protocol),
                        transport.as_str(),
                        crate::capability::feature_name(cfg.protocol, transport),
                    ),
                )
                .into());
            }
            warnings.push(DriverConfigWarning {
                driver: driver_id.clone(),
                code: "protocol_not_compiled".to_string(),
                message: format!(
                    "disabled driver {:?} uses {} over {}, which this binary does not compile",
                    driver_id,
                    crate::capability::protocol_name(cfg.protocol),
                    transport.as_str()
                ),
            });
            continue;
        }

        crate::capability::validate_options(
            cfg.protocol,
            transport,
            &cfg.options,
            &format!("{pointer}/options"),
        )?;
        let validation = validation_model(model, driver_id)?;
        validate_face_config(&validation, driver_id)?;
    }
    Ok(warnings)
}

fn validation_model(model: &Model, driver_id: &str) -> anyhow::Result<Model> {
    let mut validation = model.clone();
    for device in validation.devices.values_mut() {
        device.enabled = true;
    }
    let protocol = validation
        .drivers
        .get(driver_id)
        .ok_or_else(|| anyhow::anyhow!("unknown driver {driver_id:?}"))?
        .protocol;
    let (transport, _) = sim_core::transport::parse_transport(
        &validation.drivers[driver_id].options,
        &format!("/drivers/{driver_id}/options"),
        protocol,
    )?;
    let placeholder = if transport == sim_core::transport::Transport::Serial {
        "/dev/null"
    } else {
        "127.0.0.1:0"
    };
    {
        let driver = validation
            .drivers
            .get_mut(driver_id)
            .expect("checked above");
        driver.enabled = true;
        if driver.bind.is_none() {
            driver.bind = Some(placeholder.to_string());
        }
    }
    let driver = validation
        .drivers
        .get(driver_id)
        .expect("checked above")
        .clone();
    let declared = sim_core::validate::driver_declared_device_set(&validation, driver_id, &driver)?;
    match protocol {
        sim_core::config::Protocol::Modbus => {
            let map = sim_core::modbus_map::ModbusMap::build(&validation.devices, Some(&declared))?;
            validation.modbus.insert(driver_id.to_string(), map);
        }
        sim_core::config::Protocol::Iec104 => {
            let map = sim_core::iec104_map::Iec104Map::build(&validation.devices, Some(&declared))?;
            validation.iec104.insert(driver_id.to_string(), map);
        }
        sim_core::config::Protocol::Iec101 => {
            let map = sim_core::iec101_map::Iec101Map::build(&validation.devices, Some(&declared))?;
            validation.iec101.insert(driver_id.to_string(), map);
        }
        _ => {}
    }
    Ok(validation)
}

fn validate_face_config(model: &Model, driver_id: &str) -> anyhow::Result<()> {
    let cfg = model
        .drivers
        .get(driver_id)
        .ok_or_else(|| anyhow::anyhow!("unknown driver {driver_id:?}"))?;
    let (transport, _) = sim_core::transport::parse_transport(
        &cfg.options,
        &format!("/drivers/{driver_id}/options"),
        cfg.protocol,
    )?;
    match (cfg.protocol, transport) {
        #[cfg(feature = "modbus")]
        (sim_core::config::Protocol::Modbus, sim_core::transport::Transport::Tcp) => {
            crate::driver_modbus::ModbusServer::validate_config(model, driver_id)
        }
        #[cfg(all(feature = "modbus", feature = "modbus-rtu"))]
        (sim_core::config::Protocol::Modbus, sim_core::transport::Transport::Serial) => {
            crate::driver_rtu::ModbusRtuServer::bind(model, driver_id).map(|_| ())
        }
        #[cfg(feature = "opcua")]
        (sim_core::config::Protocol::Opcua, sim_core::transport::Transport::Tcp) => {
            crate::driver_opcua::OpcuaServer::validate_config(model, driver_id)
        }
        #[cfg(feature = "iec104")]
        (sim_core::config::Protocol::Iec104, sim_core::transport::Transport::Tcp) => {
            crate::iec104::Iec104Server::validate_config(model, driver_id)
        }
        _ => build_driver(model, driver_id).map(|_| ()),
    }
}

pub fn available_features() -> Vec<&'static str> {
    let features: &[&'static str] = &[
        #[cfg(feature = "modbus")]
        "modbus",
        #[cfg(feature = "iec101")]
        "iec101",
        #[cfg(feature = "pmu")]
        "pmu",
        #[cfg(feature = "s7")]
        "s7",
        #[cfg(feature = "s7-ppi")]
        "s7-ppi",
        #[cfg(feature = "eip")]
        "eip",
        #[cfg(feature = "melsec")]
        "melsec",
        #[cfg(feature = "fins")]
        "fins",
        #[cfg(feature = "dlms")]
        "dlms",
        #[cfg(feature = "dlt645")]
        "dlt645",
        #[cfg(all(feature = "modbus", feature = "modbus-rtu"))]
        "modbus-rtu",
        #[cfg(feature = "opcua")]
        "opcua",
        #[cfg(feature = "iec104")]
        "iec104",
        #[cfg(feature = "rest")]
        "rest",
        #[cfg(feature = "lua")]
        "lua",
    ];
    features.to_vec()
}

#[cfg(test)]
mod tests {
    use super::{restart_reasons, PlantFile};

    fn plant(ring_buffer_capacity: usize) -> PlantFile {
        let yaml = format!(
            r#"
version: 1
plant: {{ id: restart-reasons }}
device_types: {{}}
devices: []
log: {{ level: info, format: text, ring_buffer_capacity: {ring_buffer_capacity} }}
"#
        );
        serde_yaml::from_str(&yaml).expect("test plant must parse")
    }

    #[test]
    fn log_ring_capacity_change_requires_restart() {
        let reasons = restart_reasons(&plant(2000), &plant(2001));
        assert_eq!(reasons, vec!["log.ring_buffer_capacity"]);
    }
}
