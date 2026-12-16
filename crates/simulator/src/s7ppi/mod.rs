//! Siemens S7-200 PPI slave (single-master RS-485 link).
//!
//! The S7-200 family talks PPI over its programming port, not S7comm over
//! ISO-on-TCP, so this is a separate protocol face from [`crate::s7`]: a
//! different link layer (SD1/SD2/SC frames with an arithmetic-sum checksum
//! instead of TPKT/COTP), a different memory model (AI/AQ/SM/V/C/T instead of
//! DB/MK/PE/PA), and a request/response cadence the master drives with polls.
//!
//! Layout:
//! - [`ppi`] — the link-layer frame codec.
//! - [`pdu`] — the S7 PDU subset PPI carries inside an SD2 payload
//!   (`SetupCommunication`, `Read`, `Write`), hand-rolled because the vendor
//!   `snap7-server` crate owns its TCP socket and cannot be reused here.
//! - [`config`] — the S7-200 area table, the `point → (area, byte[, bit])`
//!   mapping and its load-time validation.
//! - [`store`] — the byte image the mapping projects the model into.
//! - [`session`] — the slave state machine: accept a request, ack with `E5`,
//!   answer the master's SD1 poll with the buffered reply.
//! - [`server`] — the driver face: open the line, run the worker, report status.
//!
//! Not implemented, by design: multimaster token passing, PPI over TCP, and any
//! SD3 service. See [`ppi`] module docs.

pub mod config;
pub mod pdu;
pub mod ppi;
pub mod server;
pub mod session;
pub mod store;

pub use server::S7PpiServer;
