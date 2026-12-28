use std::collections::BTreeMap;
use std::fmt;

use sim_core::config::DriverCfg;
use sim_core::transport::Transport;

use crate::driver::{DriverResult, DriverState, DriverStatus};
use crate::observability::TraceKind;

pub struct DriverHandle {
    pub id: String,
    pub cfg: DriverCfg,
    pub state: DriverState,
    pub last_error: Option<String>,
    pub bind: Option<String>,
    pub devices: usize,
    pub points: usize,
    pub model_version: u64,
    pub trace_kind: TraceKind,
    /// Transport face parsed from `cfg.options`; `cfg.protocol` alone cannot
    /// name the face, so status and the compile check both key on this pair.
    pub transport: Transport,
}

impl fmt::Display for DriverHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.id, protocol_name(self.cfg.protocol))
    }
}

pub struct Registry {
    drivers: BTreeMap<String, DriverHandle>,
}

impl Registry {
    pub fn new(drivers: BTreeMap<String, DriverCfg>) -> Self {
        Self {
            drivers: drivers
                .into_iter()
                .map(|(id, cfg)| {
                    // Resolved before `cfg` moves into the handle.
                    let transport = transport_of(&cfg);
                    let trace_kind = trace_kind_for(cfg.protocol, transport);
                    (
                        id.clone(),
                        DriverHandle {
                            id,
                            cfg,
                            state: DriverState::Stopped,
                            last_error: None,
                            transport,
                            bind: None,
                            devices: 0,
                            points: 0,
                            model_version: 0,
                            trace_kind,
                        },
                    )
                })
                .collect(),
        }
    }

    pub fn validate_all(&self) -> DriverResult<()> {
        for handle in self.drivers.values() {
            if !handle.cfg.enabled {
                continue;
            }
            if handle.cfg.bind.is_none() {
                return Err(crate::driver::DriverError::Invalid(
                    handle.id.clone(),
                    "enabled driver requires bind".to_string(),
                ));
            }
            let transport = handle.transport;
            if !face_compiled(handle.cfg.protocol, transport) {
                return Err(crate::driver::DriverError::Unsupported(
                    handle.id.clone(),
                    face_name(handle.cfg.protocol, transport).to_string(),
                ));
            }
        }
        Ok(())
    }

    pub fn mark_running(&mut self, id: &str) {
        if let Some(handle) = self.drivers.get_mut(id) {
            handle.state = DriverState::Running;
            handle.last_error = None;
        }
    }

    pub fn mark_stopped(&mut self, id: &str) {
        if let Some(handle) = self.drivers.get_mut(id) {
            handle.state = DriverState::Stopped;
        }
    }

    pub fn mark_failed(&mut self, id: &str, error: String) {
        if let Some(handle) = self.drivers.get_mut(id) {
            handle.state = DriverState::Failed;
            handle.last_error = Some(error);
        }
    }

    /// Record a deliberate `enabled: false`: stopped, with no stale failure.
    /// Disabling a face that had failed to start must not leave it advertising
    /// that old error as if the face were broken.
    pub fn mark_disabled(&mut self, id: &str) {
        if let Some(handle) = self.drivers.get_mut(id) {
            handle.cfg.enabled = false;
            handle.state = DriverState::Stopped;
            handle.last_error = None;
        }
    }

    pub fn set_status(&mut self, status: DriverStatus) {
        if let Some(handle) = self.drivers.get_mut(&status.id) {
            handle.state = status.state;
            handle.bind = status.bind;
            handle.devices = status.devices;
            handle.points = status.points;
            handle.model_version = status.model_version;
            handle.last_error = status.last_error;
            handle.trace_kind = status.trace_kind;
        }
    }

    /// Flip the persisted `enabled` flag for one face. Status reports read the
    /// handle's own config copy, so a toggle has to update it here as well as in
    /// the model — otherwise `/api/v1/drivers` keeps showing the old flag.
    pub fn set_enabled(&mut self, id: &str, enabled: bool) {
        if let Some(handle) = self.drivers.get_mut(id) {
            handle.cfg.enabled = enabled;
        }
    }

    pub fn status(&self) -> Vec<DriverStatus> {
        self.drivers
            .values()
            .map(|handle| DriverStatus {
                id: handle.id.clone(),
                protocol: face_name(handle.cfg.protocol, handle.transport),
                enabled: handle.cfg.enabled,
                state: handle.state,
                bind: handle.bind.clone().or_else(|| handle.cfg.bind.clone()),
                devices: handle.devices,
                points: handle.points,
                model_version: handle.model_version,
                trace_kind: handle.trace_kind,
                last_error: handle.last_error.clone(),
            })
            .collect()
    }

    pub fn enabled_driver_ids(&self) -> Vec<String> {
        self.drivers
            .iter()
            .filter(|(_, handle)| handle.cfg.enabled)
            .map(|(id, _)| id.clone())
            .collect()
    }
}

fn protocol_name(protocol: sim_core::config::Protocol) -> &'static str {
    match protocol {
        sim_core::config::Protocol::Opcua => "opcua",
        sim_core::config::Protocol::Modbus => "modbus",
        sim_core::config::Protocol::Iec104 => "iec104",
        sim_core::config::Protocol::Iec101 => "iec101",
        sim_core::config::Protocol::Pmu => "pmu",
        sim_core::config::Protocol::S7 => "s7",
        sim_core::config::Protocol::S7Ppi => "s7ppi",
        sim_core::config::Protocol::Eip => "eip",
        sim_core::config::Protocol::Melsec => "melsec",
        sim_core::config::Protocol::Fins => "fins",
        sim_core::config::Protocol::Dlms => "dlms",
        sim_core::config::Protocol::Dlt645 => "dlt645",
    }
}

/// Whether the driver's protocol face is compiled in.
///
/// Modbus TCP and Modbus RTU are separate faces (D56): the RTU face needs the
/// `modbus-rtu` feature on top of `modbus`, so an RTU instance is `Unsupported`
/// in a default build instead of silently opening no port.
pub(crate) fn face_compiled(protocol: sim_core::config::Protocol, transport: Transport) -> bool {
    use sim_core::config::Protocol;
    // Each arm names the features gating its driver module. Reserved faces
    // (pmu/s7/eip/melsec/fins/dlms, and rtu on a non-Modbus protocol) fall
    // through and report Unsupported.
    match protocol {
        Protocol::Modbus => {
            cfg!(feature = "modbus")
                && (transport == Transport::Tcp || cfg!(feature = "modbus-rtu"))
        }
        Protocol::Opcua => cfg!(feature = "opcua") && transport == Transport::Tcp,
        Protocol::Iec104 => cfg!(feature = "iec104") && transport == Transport::Tcp,
        Protocol::Iec101 => cfg!(feature = "iec101") && transport == Transport::Serial,
        Protocol::Pmu => cfg!(feature = "pmu") && transport == Transport::Tcp,
        Protocol::S7 => cfg!(feature = "s7") && transport == Transport::Tcp,
        Protocol::S7Ppi => cfg!(feature = "s7-ppi") && transport == Transport::Serial,
        Protocol::Eip => cfg!(feature = "eip") && transport == Transport::Tcp,
        Protocol::Melsec => cfg!(feature = "melsec") && transport == Transport::Tcp,
        Protocol::Fins => cfg!(feature = "fins") && transport == Transport::Tcp,
        Protocol::Dlms => cfg!(feature = "dlms") && transport == Transport::Tcp,
        Protocol::Dlt645 => cfg!(feature = "dlt645"),
    }
}

/// Stable, whitespace-free name for a protocol face.
///
/// The startup log line and the smoke parser both take the second
/// whitespace-delimited word as the protocol, so this never contains a space.
fn face_name(protocol: sim_core::config::Protocol, transport: Transport) -> &'static str {
    use sim_core::config::Protocol;
    match (protocol, transport) {
        (Protocol::Modbus, Transport::Serial) => "modbus-rtu",
        _ => protocol_name(protocol),
    }
}

fn trace_kind_for(protocol: sim_core::config::Protocol, transport: Transport) -> TraceKind {
    use sim_core::config::Protocol;
    match (protocol, transport) {
        (Protocol::Modbus, Transport::Tcp)
        | (Protocol::Iec104, _)
        | (Protocol::Pmu, _)
        | (Protocol::Dlt645, _) => TraceKind::Raw,
        _ => TraceKind::None,
    }
}

/// Transport face of a driver, defaulting to TCP when the options cannot be
/// parsed. `validate_all` reports a bad transport before any status is read, so
/// constructing a handle must not fail here.
fn transport_of(cfg: &DriverCfg) -> Transport {
    sim_core::transport::parse_transport(&cfg.options, "/drivers/x/options", cfg.protocol)
        .map(|(transport, _)| transport)
        .unwrap_or_else(|_| Transport::default_for(cfg.protocol))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::driver::DriverError;
    use sim_core::config::{DriverCfg, Protocol};

    fn cfg_with(protocol: Protocol, bind: Option<&str>) -> DriverCfg {
        DriverCfg {
            protocol,
            enabled: true,
            bind: bind.map(str::to_string),
            devices: Some(vec!["d1".to_string()]),
            filter: None,
            options: Default::default(),
            description: None,
        }
    }

    #[cfg(feature = "modbus")]
    fn cfg(bind: Option<&str>) -> DriverCfg {
        cfg_with(Protocol::Modbus, bind)
    }

    /// The feature gating each M5 face, so one list drives both the compiled and
    /// the trimmed expectation instead of hard-coding "always rejected".
    fn m5_faces() -> Vec<(Protocol, bool)> {
        vec![
            (Protocol::Iec101, cfg!(feature = "iec101")),
            (Protocol::Pmu, cfg!(feature = "pmu")),
            (Protocol::S7, cfg!(feature = "s7")),
            (Protocol::S7Ppi, cfg!(feature = "s7-ppi")),
            (Protocol::Eip, cfg!(feature = "eip")),
            (Protocol::Melsec, cfg!(feature = "melsec")),
            (Protocol::Fins, cfg!(feature = "fins")),
            (Protocol::Dlms, cfg!(feature = "dlms")),
            (Protocol::Dlt645, cfg!(feature = "dlt645")),
        ]
    }

    #[test]
    fn registry_rejects_protocols_that_are_not_compiled_in() {
        // A face is only usable once its feature is compiled in (D61 registered
        // the M5 drivers, so this is no longer "always rejected"): with the
        // feature off, validation must fail as Unsupported rather than pretend
        // to work at runtime; with it on, the same config must validate.
        for (protocol, compiled) in m5_faces() {
            let bind = if matches!(protocol, Protocol::Iec101 | Protocol::S7Ppi) {
                // Both are serial-only (D59 and the PPI face); a host:port bind
                // is refused before the feature question even arises.
                "/dev/ttyUSB-sim-v2"
            } else {
                "127.0.0.1:0"
            };
            let mut drivers = BTreeMap::new();
            drivers.insert("p".to_string(), cfg_with(protocol, Some(bind)));
            let registry = Registry::new(drivers);
            let result = registry.validate_all();
            if compiled {
                result.unwrap_or_else(|error| {
                    panic!("{protocol:?} is compiled in, so it must validate: {error}")
                });
            } else {
                let error = result.expect_err("{protocol:?} must be rejected when not compiled");
                assert!(
                    matches!(error, DriverError::Unsupported(ref id, _) if id == "p"),
                    "unexpected error for {protocol:?}: {error}"
                );
            }
        }
    }

    #[test]
    fn registry_rejects_enabled_driver_without_bind() {
        let mut drivers = BTreeMap::new();
        drivers.insert("a".to_string(), cfg_with(Protocol::S7, None));
        let registry = Registry::new(drivers);
        assert!(matches!(
            registry.validate_all(),
            Err(DriverError::Invalid(ref id, _)) if id == "a"
        ));
    }

    #[cfg(feature = "modbus")]
    #[test]
    fn registry_validates_and_lifecycle() {
        let mut drivers = BTreeMap::new();
        drivers.insert("a".to_string(), cfg(Some("127.0.0.1:0")));
        drivers.insert("b".to_string(), cfg(None));
        let registry = Registry::new(drivers);
        assert!(registry.validate_all().is_err());

        let mut drivers = BTreeMap::new();
        drivers.insert("a".to_string(), cfg(Some("127.0.0.1:0")));
        let mut registry = Registry::new(drivers);
        registry.validate_all().unwrap();
        assert_eq!(registry.enabled_driver_ids(), vec!["a".to_string()]);
        registry.mark_running("a");
        assert_eq!(registry.status()[0].state, DriverState::Running);
        registry.mark_stopped("a");
        assert_eq!(registry.status()[0].state, DriverState::Stopped);
        registry.mark_failed("a", "boom".to_string());
        assert_eq!(registry.status()[0].state, DriverState::Failed);
        assert_eq!(registry.status()[0].last_error.as_deref(), Some("boom"));
    }
}
