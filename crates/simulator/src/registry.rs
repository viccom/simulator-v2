use std::collections::BTreeMap;
use std::fmt;

use sim_core::config::DriverCfg;

use crate::driver::{DriverResult, DriverState, DriverStatus};

pub struct DriverHandle {
    pub id: String,
    pub cfg: DriverCfg,
    pub state: DriverState,
    pub last_error: Option<String>,
    pub bind: Option<String>,
    pub devices: usize,
    pub points: usize,
    pub model_version: u64,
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
                    (
                        id.clone(),
                        DriverHandle {
                            id,
                            cfg,
                            state: DriverState::Stopped,
                            last_error: None,
                            bind: None,
                            devices: 0,
                            points: 0,
                            model_version: 0,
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
            if !protocol_compiled(handle.cfg.protocol) {
                return Err(crate::driver::DriverError::Unsupported(
                    handle.id.clone(),
                    protocol_name(handle.cfg.protocol).to_string(),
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

    pub fn set_status(&mut self, status: DriverStatus) {
        if let Some(handle) = self.drivers.get_mut(&status.id) {
            handle.state = status.state;
            handle.bind = status.bind;
            handle.devices = status.devices;
            handle.points = status.points;
            handle.model_version = status.model_version;
            handle.last_error = status.last_error;
        }
    }

    pub fn status(&self) -> Vec<DriverStatus> {
        self.drivers
            .values()
            .map(|handle| DriverStatus {
                id: handle.id.clone(),
                protocol: protocol_name(handle.cfg.protocol),
                enabled: handle.cfg.enabled,
                state: handle.state,
                bind: handle.bind.clone().or_else(|| handle.cfg.bind.clone()),
                devices: handle.devices,
                points: handle.points,
                model_version: handle.model_version,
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
        sim_core::config::Protocol::Eip => "eip",
        sim_core::config::Protocol::Melsec => "melsec",
        sim_core::config::Protocol::Fins => "fins",
        sim_core::config::Protocol::Dlms => "dlms",
    }
}

fn protocol_compiled(protocol: sim_core::config::Protocol) -> bool {
    match protocol {
        sim_core::config::Protocol::Modbus => cfg!(feature = "modbus"),
        sim_core::config::Protocol::Opcua => cfg!(feature = "opcua"),
        sim_core::config::Protocol::Iec104 => cfg!(feature = "iec104"),
        sim_core::config::Protocol::Iec101
        | sim_core::config::Protocol::Pmu
        | sim_core::config::Protocol::S7
        | sim_core::config::Protocol::Eip
        | sim_core::config::Protocol::Melsec
        | sim_core::config::Protocol::Fins
        | sim_core::config::Protocol::Dlms => false,
    }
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

    #[test]
    fn registry_rejects_protocols_that_are_not_compiled_in() {
        // M4 reserves the iec101/pmu/s7/eip/melsec/fins/dlms feature names without
        // registering a driver, so an enabled driver on those protocols must fail
        // validation instead of pretending to work at runtime.
        for protocol in [
            Protocol::Iec101,
            Protocol::Pmu,
            Protocol::S7,
            Protocol::Eip,
            Protocol::Melsec,
            Protocol::Fins,
            Protocol::Dlms,
        ] {
            let mut drivers = BTreeMap::new();
            drivers.insert("p".to_string(), cfg_with(protocol, Some("127.0.0.1:0")));
            let registry = Registry::new(drivers);
            let error = registry
                .validate_all()
                .expect_err("unimplemented protocol must be rejected");
            assert!(
                matches!(error, DriverError::Unsupported(ref id, _) if id == "p"),
                "unexpected error for {protocol:?}: {error}"
            );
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
