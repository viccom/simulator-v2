//! Simulator runtime, protocol drivers, and REST service.

pub mod capability;
#[cfg(feature = "rest")]
pub mod config_api;
#[cfg(feature = "rest")]
pub mod config_service;
#[cfg(feature = "dlms")]
pub mod dlms;
#[cfg(feature = "dlt645")]
pub mod dlt645;
pub mod driver;
#[cfg(feature = "modbus")]
pub mod driver_modbus;
#[cfg(feature = "opcua")]
pub mod driver_opcua;
#[cfg(all(feature = "modbus", feature = "modbus-rtu"))]
pub mod driver_rtu;
/// Faces whose stop path must wait for a socket to be released (D95). Only the
/// async faces use it, so a `rest`-only build does not compile it.
#[cfg(any(
    feature = "opcua",
    feature = "iec104",
    feature = "s7",
    feature = "pmu",
    feature = "melsec",
    feature = "fins",
    feature = "dlms"
))]
pub(crate) mod driver_shutdown;
#[cfg(feature = "eip")]
pub mod eip;
#[cfg(feature = "fins")]
pub mod fins;
#[cfg(feature = "rest")]
pub(crate) mod hmi_adapter;
#[cfg(feature = "iec101")]
pub mod iec101;
#[cfg(feature = "iec104")]
pub mod iec104;
mod logging;
pub mod manager;
#[cfg(feature = "melsec")]
pub mod melsec;
pub mod migrate;
pub mod observability;
#[cfg(any(feature = "s7", feature = "eip", feature = "s7-ppi"))]
pub mod plc_common;
#[cfg(feature = "pmu")]
pub mod pmu;
pub mod projection;
pub mod registry;
#[cfg(feature = "rest")]
pub mod rest;
pub mod runner;
#[cfg(feature = "s7")]
pub mod s7;
#[cfg(feature = "s7-ppi")]
pub mod s7ppi;
pub mod script_txn;
#[cfg(any(
    feature = "iec101",
    feature = "s7-ppi",
    feature = "dlt645",
    all(feature = "modbus", feature = "modbus-rtu")
))]
pub mod serial;
pub mod simulation;
pub mod validation;

#[cfg(feature = "dlt645")]
pub use dlt645::Dlt645Server;
#[cfg(feature = "modbus")]
pub use driver_modbus::ModbusServer;
#[cfg(feature = "opcua")]
pub use driver_opcua::OpcuaServer;
#[cfg(all(feature = "modbus", feature = "modbus-rtu"))]
pub use driver_rtu::ModbusRtuServer;
#[cfg(feature = "iec101")]
pub use iec101::Iec101Server;
#[cfg(feature = "iec104")]
pub use iec104::Iec104Server;
#[cfg(feature = "rest")]
pub use rest::RestServer;
#[cfg(feature = "s7-ppi")]
pub use s7ppi::S7PpiServer;
pub use simulation::{SimulationHandle, SimulationState};
