//! Simulator runtime, protocol drivers, and REST service.

#[cfg(feature = "dlms")]
pub mod dlms;
pub mod driver;
#[cfg(feature = "modbus")]
pub mod driver_modbus;
#[cfg(feature = "opcua")]
pub mod driver_opcua;
#[cfg(all(feature = "modbus", feature = "modbus-rtu"))]
pub mod driver_rtu;
#[cfg(feature = "eip")]
pub mod eip;
#[cfg(feature = "fins")]
pub mod fins;
#[cfg(feature = "iec101")]
pub mod iec101;
#[cfg(feature = "iec104")]
pub mod iec104;
pub mod manager;
#[cfg(feature = "melsec")]
pub mod melsec;
pub mod migrate;
#[cfg(any(feature = "s7", feature = "eip"))]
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
#[cfg(any(feature = "iec101", all(feature = "modbus", feature = "modbus-rtu")))]
pub mod serial;
pub mod simulation;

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
pub use simulation::{SimulationHandle, SimulationState};
