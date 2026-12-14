use std::fmt;
use std::sync::Arc;

use sim_core::model::Model;

use crate::simulation::SimulationState;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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

#[derive(Debug, Clone)]
pub struct DriverStatus {
    pub id: String,
    pub protocol: &'static str,
    pub enabled: bool,
    pub state: DriverState,
    pub bind: Option<String>,
    pub devices: usize,
    pub points: usize,
    pub model_version: u64,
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
