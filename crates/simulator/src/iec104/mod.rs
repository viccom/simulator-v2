//! IEC 60870-5-104 codec and slave projection.
//!
//! The link/ASDU codecs are reused from the v1 simulator (MIT; see the
//! individual file headers); this module owns only the v2 model projection,
//! shared-snapshot reads, and unified write acknowledgements.

pub mod asdu;
pub mod link;
pub mod server;

pub use server::Iec104Server;
