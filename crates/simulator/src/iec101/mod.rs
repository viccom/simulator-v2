//! IEC 60870-5-101 unbalanced slave over a serial FT1.2 link.
//!
//! `ft12` (frame codec) and `asdu101` (the five-byte 101 ASDU head) are ported
//! from the v1 simulator, where they were written clean-room against the
//! standard; `server` is new in v2 and owns only the model projection, the
//! shared-snapshot reads and the unified write acknowledgements. The element
//! encoders, command decoders and GI / clock-sync gates are the ones the 104
//! driver already uses, so both companions grade identical wire bytes the same
//! way.

pub mod asdu101;
pub mod ft12;
pub mod server;
pub mod session;

pub use server::Iec101Server;
