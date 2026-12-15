// Adapted from the simulator v1 project (MIT OR Apache-2.0) Copyright (c) 2026 viccom — /home/ncpe/iot-git/simulator

//! EtherNet/IP adapter faces.
//!
//! Two independent servers share one point table:
//!   * explicit Logix tag messaging (`ethernetip-logix::TagServer`);
//!   * Class 1 implicit I/O (`ethernetip-connections::adapter`).
//!
//! The crates bind separate TCP listeners, so this module exposes
//! `explicit_bind` and `io_tcp_bind`/`io_udp_bind` rather than pretending
//! to be a single 44818 endpoint. S7CommPlus-style safety, EDS
//! generation and multi-connection Class 1 sessions are out of scope.

pub mod codec;
pub mod config;
pub mod image;
pub mod server;

pub use server::EipServer;
