// Adapted from the simulator v1 project (MIT OR Apache-2.0) Copyright (c) 2026 viccom — /home/ncpe/iot-git/simulator

//! Omron FINS server (UDP and TCP) over CIO/WR/HR/DM/AR memory.

pub mod codec;
pub mod config;
pub mod image;
pub mod server;

pub use server::FinsServer;
