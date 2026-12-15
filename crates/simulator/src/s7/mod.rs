//! Siemens S7comm server (S7-300/400-style ReadVar/WriteVar over
//! ISO-on-TCP). Not S7CommPlus: block upload and the plus protocol are
//! intentionally out of scope.
//!
//! `snap7-server` supplies the TPKT/COTP handshake, SZL/clock/PLC
//! control dispatch and the data store. A local vendor patch fixes the
//! upstream byte-only ReadVar/WriteVar handling (bit offsets, WORD/DWORD
//! element widths); see `vendor/snap7-server/PATCH.md`.

pub mod config;
pub mod image;
pub mod server;

pub use server::S7Server;
