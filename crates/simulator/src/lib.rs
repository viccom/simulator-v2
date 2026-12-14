//! Simulator runtime, protocol drivers, and REST service.

pub mod driver;
#[cfg(feature = "modbus")]
pub mod driver_modbus;
#[cfg(feature = "opcua")]
pub mod driver_opcua;
#[cfg(feature = "iec104")]
pub mod iec104;
pub mod manager;
pub mod registry;
#[cfg(feature = "rest")]
pub mod rest;
pub mod runner;
pub mod simulation;

#[cfg(feature = "modbus")]
pub use driver_modbus::ModbusServer;
#[cfg(feature = "opcua")]
pub use driver_opcua::OpcuaServer;
#[cfg(feature = "iec104")]
pub use iec104::Iec104Server;
#[cfg(feature = "rest")]
pub use rest::RestServer;
pub use simulation::{SimulationHandle, SimulationState};
