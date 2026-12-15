// Adapted from the simulator v1 project (MIT OR Apache-2.0) Copyright (c) 2026 viccom — /home/ncpe/iot-git/simulator

//! DLMS/COSEM (IEC 62056) server over the TCP wrapper.
//!
//! The protocol engine is `dlms-cosem-kit` (MIT OR Apache-2.0); this
//! module owns the tokio listener, the COSEM object mapping onto
//! the model variables, and the security configuration. See
//! `docs/protocol-coverage.md` for the supported service/class matrix.
//!
//! Deliberately out of scope in this POC: HDLC/P1 transports, short-name
//! referencing, profiles/clock classes, ACTION methods, and utility
//! classes. The supported object classes are Data, Register and
//! Extended Register.

pub mod config;
pub mod server;
pub mod store;

pub use server::DlmsDriver;
