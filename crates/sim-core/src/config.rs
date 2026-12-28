use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::value::{DataType, Scalar};

pub type Bindings = BTreeMap<String, serde_yaml::Value>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Access {
    R,
    #[serde(rename = "RW")]
    Rw,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Owner {
    Source,
    Script,
    Client,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VariableKind {
    Measurement,
    Status,
    Control,
    Setpoint,
    Configuration,
    Diagnostic,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ClockMode {
    Real,
    Virtual,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Protocol {
    Opcua,
    Modbus,
    Iec104,
    Iec101,
    Pmu,
    S7,
    /// S7-200 PPI over an RS-485 serial line. A separate protocol key rather
    /// than `s7` + `transport: rtu`, because PPI is a different species: its
    /// area codes (AI/AQ/SM/V) and SD1/SD2 framing do not overlap S7comm over
    /// ISO-on-TCP (rs-iot ADR 2026-12-16).
    S7Ppi,
    Eip,
    Melsec,
    Fins,
    Dlms,
    /// DL/T 645-2007 electricity-meter bus. Has both a TCP wrapper face
    /// (default, like Modbus) and an RS-485 serial face (`transport: rtu`).
    Dlt645,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlantFile {
    pub version: u32,
    pub plant: PlantCfg,
    #[serde(default)]
    pub simulation: SimulationCfg,
    #[serde(default)]
    pub lua: LuaCfg,
    #[serde(default = "default_scripts_root")]
    pub scripts_root: String,
    #[serde(default = "default_types_root")]
    pub types_root: String,
    #[serde(default)]
    pub rest: RestCfg,
    #[serde(default)]
    pub log: LogCfg,
    pub device_types: BTreeMap<String, DeviceTypeCfg>,
    pub devices: Vec<DeviceCfg>,
    #[serde(default)]
    pub drivers: BTreeMap<String, DriverCfg>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlantCfg {
    pub id: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SimulationCfg {
    #[serde(default = "default_tick_ms")]
    pub tick_ms: u64,
    #[serde(default = "default_clock")]
    pub clock: ClockMode,
    #[serde(default)]
    pub seed: u64,
    #[serde(default = "default_time_scale")]
    pub time_scale: f64,
    #[serde(default)]
    pub epoch_ms: Option<i64>,
}

impl Default for SimulationCfg {
    fn default() -> Self {
        Self {
            tick_ms: default_tick_ms(),
            clock: default_clock(),
            seed: 0,
            time_scale: default_time_scale(),
            epoch_ms: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LuaCfg {
    #[serde(default = "default_mem_limit_mb")]
    pub mem_limit_mb: u64,
    #[serde(default = "default_hook_instr_limit")]
    pub hook_instr_limit: u64,
    #[serde(default = "default_callback_timeout_ms")]
    pub callback_timeout_ms: u64,
    #[serde(default = "default_fail_threshold")]
    pub fail_threshold: u32,
    #[serde(default = "default_watch")]
    pub watch: bool,
    #[serde(default)]
    pub io: IoCfg,
}

impl Default for LuaCfg {
    fn default() -> Self {
        Self {
            mem_limit_mb: default_mem_limit_mb(),
            hook_instr_limit: default_hook_instr_limit(),
            callback_timeout_ms: default_callback_timeout_ms(),
            fail_threshold: default_fail_threshold(),
            watch: default_watch(),
            io: IoCfg::default(),
        }
    }
}

/// Opt-in client-mode transport for device scripts (D124). Off by default so
/// the sandbox keeps its documented "no io" shape; when enabled, scripts can
/// open named TCP/UDP/serial client connections through `ctx.io`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct IoCfg {
    #[serde(default)]
    pub enable: bool,
    #[serde(default = "default_io_timeout_ms")]
    pub timeout_ms: u64,
    #[serde(default = "default_io_idle_gap_ms")]
    pub idle_gap_ms: u64,
    #[serde(default = "default_io_max_connections")]
    pub max_connections: u32,
    #[serde(default)]
    pub allow: Vec<String>,
}

impl Default for IoCfg {
    fn default() -> Self {
        Self {
            enable: false,
            timeout_ms: default_io_timeout_ms(),
            idle_gap_ms: default_io_idle_gap_ms(),
            max_connections: default_io_max_connections(),
            allow: Vec::new(),
        }
    }
}

/// Per-device override for `lua.io` (D124). Every field is optional so a
/// device can opt in without enabling the capability for the whole plant.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IoOverrideCfg {
    pub enable: Option<bool>,
    pub timeout_ms: Option<u64>,
    pub idle_gap_ms: Option<u64>,
    pub max_connections: Option<u32>,
    pub allow: Option<Vec<String>>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LuaOverrideCfg {
    pub mem_limit_mb: Option<u64>,
    pub hook_instr_limit: Option<u64>,
    pub callback_timeout_ms: Option<u64>,
    pub fail_threshold: Option<u32>,
    pub watch: Option<bool>,
    pub io: Option<IoOverrideCfg>,
}

impl LuaCfg {
    pub fn apply_override(&self, over: &LuaOverrideCfg) -> Self {
        let mut io = self.io.clone();
        if let Some(over_io) = &over.io {
            if let Some(value) = over_io.enable {
                io.enable = value;
            }
            if let Some(value) = over_io.timeout_ms {
                io.timeout_ms = value;
            }
            if let Some(value) = over_io.idle_gap_ms {
                io.idle_gap_ms = value;
            }
            if let Some(value) = over_io.max_connections {
                io.max_connections = value;
            }
            if let Some(value) = &over_io.allow {
                io.allow = value.clone();
            }
        }
        Self {
            mem_limit_mb: over.mem_limit_mb.unwrap_or(self.mem_limit_mb),
            hook_instr_limit: over.hook_instr_limit.unwrap_or(self.hook_instr_limit),
            callback_timeout_ms: over.callback_timeout_ms.unwrap_or(self.callback_timeout_ms),
            fail_threshold: over.fail_threshold.unwrap_or(self.fail_threshold),
            watch: over.watch.unwrap_or(self.watch),
            io,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RestCfg {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_rest_bind")]
    pub bind: String,
    #[serde(default = "default_true")]
    pub enable_web: bool,
    /// 可选外置控制台目录（`index.html` + `assets/{app.js,app.css,generation.js}`）。
    /// 未设 = 使用编译期内嵌控制台；相对路径按 plant 文件所在目录解析。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub console_dir: Option<String>,
}

impl Default for RestCfg {
    fn default() -> Self {
        Self {
            enabled: true,
            bind: default_rest_bind(),
            enable_web: true,
            console_dir: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LogCfg {
    #[serde(default = "default_log_level")]
    pub level: String,
    #[serde(default = "default_log_format")]
    pub format: String,
    /// Maximum number of entries retained by the in-memory observability ring.
    ///
    /// The ring is a recent-snapshot facility, not durable storage. It is
    /// process-wide and is cleared when the simulator restarts.
    #[serde(default = "default_log_ring_capacity")]
    pub ring_buffer_capacity: usize,
}

impl Default for LogCfg {
    fn default() -> Self {
        Self {
            level: default_log_level(),
            format: default_log_format(),
            ring_buffer_capacity: default_log_ring_capacity(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeviceTypeCfg {
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub default_script: Option<String>,
    pub variables: Vec<VariableCfg>,
    #[serde(default)]
    pub bindings: Bindings,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeviceCfg {
    pub id: String,
    #[serde(rename = "type")]
    pub device_type: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub location: Option<String>,
    #[serde(default)]
    pub vendor: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub serial: Option<String>,
    #[serde(default)]
    pub firmware: Option<String>,
    #[serde(default)]
    pub script: Option<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub tick_ms: Option<u64>,
    #[serde(default)]
    pub lua: Option<LuaOverrideCfg>,
    #[serde(default)]
    pub params: BTreeMap<String, Scalar>,
    #[serde(default)]
    pub overrides: BTreeMap<String, VariableOverrideCfg>,
    #[serde(default)]
    pub bindings: Bindings,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VariableCfg {
    pub id: String,
    #[serde(rename = "type")]
    pub data_type: DataType,
    pub kind: VariableKind,
    pub access: Access,
    pub owner: Owner,
    #[serde(default)]
    pub group: Option<String>,
    #[serde(default)]
    pub unit: Option<String>,
    #[serde(default)]
    pub range: Option<[f64; 2]>,
    #[serde(default)]
    pub precision: Option<u8>,
    #[serde(default)]
    pub interval_ms: Option<u64>,
    #[serde(default, rename = "enum")]
    pub enum_values: Vec<EnumEntry>,
    #[serde(default)]
    pub default: Option<Scalar>,
    #[serde(default)]
    pub source: Option<SourceCfg>,
    #[serde(default)]
    pub script_override: bool,
    #[serde(default)]
    pub script_writable: bool,
    #[serde(default)]
    pub depends_on: Vec<String>,
    #[serde(default)]
    pub bindings: Bindings,
    #[serde(default)]
    pub description: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VariableOverrideCfg {
    #[serde(rename = "type")]
    pub data_type: Option<DataType>,
    pub kind: Option<VariableKind>,
    pub access: Option<Access>,
    pub owner: Option<Owner>,
    pub group: Option<String>,
    pub unit: Option<String>,
    pub range: Option<[f64; 2]>,
    pub precision: Option<u8>,
    pub interval_ms: Option<u64>,
    #[serde(rename = "enum")]
    pub enum_values: Option<Vec<EnumEntry>>,
    pub default: Option<Scalar>,
    pub source: Option<SourceCfg>,
    pub script_override: Option<bool>,
    pub script_writable: Option<bool>,
    pub depends_on: Option<Vec<String>>,
    pub bindings: Option<Bindings>,
    pub description: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnumEntry {
    pub value: Scalar,
    pub label: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceCfg {
    pub constant: Option<ConstantSrc>,
    pub sine: Option<SineSrc>,
    pub random: Option<RandomSrc>,
    pub ramp: Option<RampSrc>,
    pub step: Option<StepSrc>,
    pub expr: Option<ExprSrc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConstantSrc {
    pub value: Scalar,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SineSrc {
    pub amplitude: f64,
    pub period_s: f64,
    #[serde(default)]
    pub offset: f64,
    #[serde(default)]
    pub phase: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RandomSrc {
    pub min: f64,
    pub max: f64,
    pub seed: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RampSrc {
    pub step: f64,
    pub min: f64,
    pub max: f64,
    pub initial: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StepSrc {
    pub values: Vec<Scalar>,
    #[serde(default)]
    pub hold_s: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExprSrc {
    pub expr: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DriverCfg {
    pub protocol: Protocol,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub bind: Option<String>,
    #[serde(default)]
    pub devices: Option<Vec<String>>,
    #[serde(default)]
    pub filter: Option<DriverFilterCfg>,
    #[serde(default)]
    pub options: BTreeMap<String, serde_yaml::Value>,
    #[serde(default)]
    pub description: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DriverFilterCfg {
    #[serde(default)]
    pub types: Option<Vec<String>>,
    #[serde(default)]
    pub groups: Option<Vec<String>>,
}

pub fn default_tick_ms() -> u64 {
    100
}

pub fn default_clock() -> ClockMode {
    ClockMode::Real
}

pub fn default_time_scale() -> f64 {
    1.0
}

pub fn default_scripts_root() -> String {
    "scripts".to_string()
}

pub fn default_types_root() -> String {
    "types".to_string()
}

pub fn default_rest_bind() -> String {
    "127.0.0.1:8080".to_string()
}

pub fn default_log_level() -> String {
    "info".to_string()
}

pub fn default_log_format() -> String {
    "text".to_string()
}

/// Default number of structured log entries retained in memory.
pub const DEFAULT_LOG_RING_CAPACITY: usize = 2000;

/// Serde default for [`LogCfg::ring_buffer_capacity`].
#[must_use]
pub fn default_log_ring_capacity() -> usize {
    DEFAULT_LOG_RING_CAPACITY
}

pub fn default_mem_limit_mb() -> u64 {
    32
}

pub fn default_hook_instr_limit() -> u64 {
    1_000_000
}

pub fn default_callback_timeout_ms() -> u64 {
    1000
}

pub fn default_fail_threshold() -> u32 {
    3
}

pub fn default_watch() -> bool {
    true
}

/// Default per-call IO ceiling (D124). The Lua tick loop is single-threaded, so
/// a slow peer must not be able to hold it for longer than roughly one tick.
pub fn default_io_timeout_ms() -> u64 {
    200
}

/// Default gap that ends a framed response after the first byte (D124).
pub fn default_io_idle_gap_ms() -> u64 {
    20
}

/// Default per-device connection cap (D124).
pub fn default_io_max_connections() -> u32 {
    8
}

pub fn default_true() -> bool {
    true
}
