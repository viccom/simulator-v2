// Adapted from the simulator v1 project (MIT OR Apache-2.0) Copyright (c) 2026 viccom — /home/ncpe/iot-git/simulator

//! Mitsubishi MELSEC MC 3E/4E binary server (word/bit devices over TCP).

pub mod codec;
pub mod config;
pub mod image;
pub mod server;

pub use server::MelsecServer;
