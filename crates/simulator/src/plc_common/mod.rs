//! Protocol-neutral building blocks for the vendor PLC servers.
//!
//! Only the pieces every shadow-image server needs: an S7-style big-endian
//! scalar codec. (The v1 byte image and name cache are replaced by the v2
//! model, which is a typed map rather than a name table.)

pub mod codec;

pub use codec::{decode_num, encode_num, get_bit, set_bit, NumType};
