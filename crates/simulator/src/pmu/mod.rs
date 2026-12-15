// Adapted from the simulator v1 project (MIT OR Apache-2.0) Copyright (c) 2026 viccom — /home/ncpe/iot-git/simulator

//! PMU (synchrophasor) substation adapter — GB/T 26865.2-2011, V3
//! (dual-pipe: management port carries CMD/CFG, data port streams DATA).
//!
//! This module is a from-the-standard self-implementation: frame layout,
//! constants, command words and the CRC are public protocol facts of
//! GB/T 26865.2-2011 (see docs/plans/2026-08-27-pmu-substation.md
//! "规约事实速查" for the vetted wire facts); no third-party source is
//! reproduced here.
//!
//! Submodules landed task-by-task of that plan: `crc16` + `codec` (frame
//! header / CMD bytes), then channel config + CFG projection, then the
//! session server wired into `main`.

pub mod codec;
pub mod config;
pub mod crc16;
pub mod server;
pub mod types;

pub use server::PmuServer;
