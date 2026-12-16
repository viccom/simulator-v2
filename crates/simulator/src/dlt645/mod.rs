//! DL/T 645-2007 electricity-meter slave (T3.2f).
//!
//! This face serves the 2007 edition only, as a pure projection of the model:
//! reads encode the current snapshot into the DI's standard format and writes
//! go through the unified `WriteSource::Protocol` ack. It mirrors the rs-iot
//! `dlt645Client` DI families so the two repos can be tested against each
//! other end to end.
//!
//! Layout:
//! - [`frame`] — `68 A0..A5 68 C L DATA CS 16` framing, `+0x33` data offset,
//!   checksum, wake-up prelude skipping and resynchronisation.
//! - [`di`] — data identifiers, appendix A formats and compressed-BCD codecs.
//! - [`config`] — station/password parsing and the validated `point -> DI` table.
//! - [`server`] — the `ProtocolDriver` face (TCP wrapper and serial line).
//!
//! Not implemented, by design: the 1997 edition, FF data blocks, multi-DI or
//! follow-up reads (0x12), broadcast time sync/freeze, and any control code
//! other than single-DI read (0x11) and write (0x14).

pub mod config;
pub mod di;
pub mod frame;
pub mod server;

pub use server::Dlt645Server;
