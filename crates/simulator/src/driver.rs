use std::fmt;
use std::sync::Arc;

use sim_core::model::Model;

use crate::observability::TraceKind;
use crate::simulation::SimulationState;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum DriverState {
    Stopped,
    Running,
    Failed,
}

impl fmt::Display for DriverState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Stopped => write!(f, "stopped"),
            Self::Running => write!(f, "running"),
            Self::Failed => write!(f, "failed"),
        }
    }
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct DriverStatus {
    pub id: String,
    pub protocol: &'static str,
    pub enabled: bool,
    pub state: DriverState,
    pub bind: Option<String>,
    /// Devices this instance **actually projects** - not the devices its config
    /// names. A device listed in `devices`/`filter` but switched off
    /// (`enabled: false`, D93) is deliberately absent, because the point it
    /// would contribute is absent from the snapshot every face reads.
    pub devices: usize,
    /// Projected points: distinct model points for the mapping faces
    /// (`s7`/`s7ppi`/`eip`/`melsec`/`fins`/`dlms`/`dlt645`), wire channels for
    /// `pmu`, address-table entries for Modbus/IEC104/IEC101, variables for OPC
    /// UA. A count of what is on the wire, so an operator comparing this with
    /// the driver's own table can see what the live model removed.
    pub points: usize,
    pub model_version: u64,
    #[serde(default)]
    pub trace_kind: TraceKind,
    pub last_error: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum DriverError {
    #[error("driver {0} is already running")]
    AlreadyRunning(String),
    #[error("driver {0} is not running")]
    NotRunning(String),
    #[error("driver {0} failed: {1}")]
    Failed(String, String),
    #[error("driver {0} is invalid: {1}")]
    Invalid(String, String),
    #[error("driver {0} is not compiled in: {1}")]
    Unsupported(String, String),
    #[error("driver {0} I/O error: {1}")]
    Io(String, String),
}

pub type DriverResult<T> = std::result::Result<T, DriverError>;

#[derive(Clone)]
pub struct DriverCtx {
    pub state: Arc<SimulationState>,
}

/// Lifecycle contract shared by protocol drivers.
///
/// Drivers only project the model. They read `SimulationState::snapshot`
/// and send writes through `SimulationState::write` (which carries a
/// WriteSource and waits for the simulation thread's acknowledgement).
pub trait ProtocolDriver: Send {
    fn id(&self) -> &str;
    fn protocol(&self) -> &'static str;
    fn validate(&self, model: &Model) -> DriverResult<()>;
    fn start(&mut self, ctx: DriverCtx) -> DriverResult<()>;
    fn stop(&mut self) -> DriverResult<()>;
    fn status(&self) -> DriverStatus;
    fn rebuild(&mut self, model: &Model, state: Arc<SimulationState>) -> DriverResult<()> {
        let _ = (model, state);
        Err(DriverError::Unsupported(
            self.id().to_string(),
            "live projection rebuild is not implemented".to_string(),
        ))
    }
}
