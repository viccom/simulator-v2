//! PPI (Point-to-Point Interface) frame codec for the S7-200 RS-485 link.
//!
//! Clean-room protocol implementation, same ruling as `src/pmu` and
//! `src/iec101/ft12`: the frame layouts, delimiter bytes and checksum rule are
//! protocol facts, and no third-party code is copied or referenced.
//!
//! Three shapes matter on a PPI line:
//! - `SC`  `E5` — single-character acknowledge. Every addressed frame the
//!   slave accepts is confirmed with this *before* the reply is produced.
//! - `SD1` `10 DA SA FCTL CS 16` — 6 bytes, no payload. The master polls with
//!   it to collect the reply it has been told exists.
//! - `SD2` `68 L L 68 DA SA FCTL [payload…] CS 16` — variable. `L` is written
//!   twice, both copies must agree, and it counts `DA + SA + FCTL + payload`,
//!   so `L = 3 + payload.len()` and the frame is `L + 6` bytes long.
//!
//! The checksum of both addressed shapes is the **mod-256 arithmetic sum of DA
//! through the last payload byte** — delimiters and length bytes are not
//! covered, and it is a sum, not an XOR.
//!
//! `SD3` (the `A2` degree-bus/service frame) is decoded so a stray one can be
//! consumed whole — a fixed 14-byte `A2` + `DA SA` + 8 service octets + `CS` +
//! `16`, with the doubled length field that the PROFIBUS SD3 description has
//! *absent*, which is what both independent open-source PPI implementations
//! this project cross-checks against do on the wire — but it is never produced
//! and never answered, because token/DL-MA services belong to a multimaster
//! bus this single-master slave does not model.
//!
//! Also out of scope, and the reason this is its own protocol face rather than
//! a transport of `s7`: multimaster token passing, and PPI tunnelled over TCP.

/// Start delimiter of the 6-byte poll frame (SD1).
pub const SD1: u8 = 0x10;
/// Start delimiter of the variable-length frame (SD2).
pub const SD2: u8 = 0x68;
/// Start delimiter of the 14-byte service frame (SD3). Decode-only, see the
/// module docs.
pub const SD3: u8 = 0xA2;
/// SD3's addressed run is fixed: `DA + SA + FCTL` plus 8 service octets.
pub const SD3_ADDRESSED: usize = 11;
/// Total on-wire size of an SD3 frame.
pub const SD3_LEN: usize = SD3_ADDRESSED + 3;
/// Single-character acknowledge (SC).
pub const SC: u8 = 0xE5;
/// Last byte of every addressed frame.
pub const END: u8 = 0x16;
/// `L` counts `DA + SA + FCTL` plus the payload, so the smallest SD2 is 3.
pub const SD2_OVERHEAD: usize = 3;
/// Largest `L` the one-byte SD2 length field can carry.
pub const MAX_L: usize = 252;
/// Biggest payload an SD2 frame can carry.
pub const MAX_SD2_PAYLOAD: usize = MAX_L - SD2_OVERHEAD;
/// Highest legal station address; 127 is the reserved/broadcast value.
pub const MAX_STATION: u8 = 126;

/// Control byte the master puts on an SD2 request.
pub const CTL_REQUEST: u8 = 0x6C;
/// Control byte of the first SD1 request-data poll (FCB clear).
pub const CTL_POLL: u8 = 0x5C;
/// Control byte of a repeated SD1 poll (FCB set).
pub const CTL_POLL_ALT: u8 = 0x7C;
/// Control byte the slave answers an SD1 poll with.
pub const CTL_REPLY: u8 = 0x08;

/// A decoded PPI frame, or the single-character acknowledge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Frame {
    /// The bare `E5` acknowledge: no addresses, no payload.
    Ack,
    /// An addressed `SD1` or `SD2` frame; `payload` is empty for SD1.
    Data {
        /// Start delimiter, [`SD1`], [`SD2`] or [`SD3`].
        delimiter: u8,
        /// Destination station (DA).
        destination: u8,
        /// Source station (SA).
        source: u8,
        /// Frame control byte (FCTL).
        control: u8,
        /// Addressed payload; empty for SD1.
        payload: Vec<u8>,
    },
}

/// PPI codec failures. Each is a wire-level defect, so the session layer can
/// resynchronise the line instead of inventing a protocol error code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PpiError {
    /// Fewer bytes than the frame shape demands.
    TooShort,
    /// First byte is not SD1/SD2/SC.
    BadStart(u8),
    /// SD2 wrote its length byte twice and the copies disagree.
    LengthMismatch(u8, u8),
    /// Length byte outside what the frame shape allows.
    BadLen(u8),
    /// The repeated second delimiter is not `68`.
    BadSecondStart(u8),
    /// Terminator byte is not `16`.
    BadEnd(u8),
    /// Arithmetic-sum checksum mismatch.
    Checksum { computed: u8, found: u8 },
    /// DA or SA above [`MAX_STATION`].
    BadStation(u8),
    /// Payload too long for the frame shape.
    TooLong(usize),
}

impl std::fmt::Display for PpiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TooShort => write!(f, "frame shorter than its delimiter requires"),
            Self::BadStart(b) => write!(f, "unknown start delimiter {b:#04x}"),
            Self::LengthMismatch(a, b) => write!(f, "length bytes disagree ({a} != {b})"),
            Self::BadLen(l) => write!(f, "length {l} outside the legal range"),
            Self::BadSecondStart(b) => write!(f, "second start byte is {b:#04x}"),
            Self::BadEnd(b) => write!(f, "end delimiter is {b:#04x}, expected 0x16"),
            Self::Checksum { computed, found } => {
                write!(f, "checksum on wire {found:#04x}, computed {computed:#04x}")
            }
            Self::BadStation(s) => write!(f, "station {s} exceeds {MAX_STATION}"),
            Self::TooLong(n) => write!(f, "payload of {n} bytes does not fit the frame"),
        }
    }
}

impl std::error::Error for PpiError {}

/// Mod-256 arithmetic sum over the addressed bytes (DA through end of payload).
#[must_use]
pub fn checksum(addressed: &[u8]) -> u8 {
    addressed
        .iter()
        .fold(0u8, |sum, byte| sum.wrapping_add(*byte))
}

/// Build one addressed frame: `destination`, `source`, `control`, `payload`,
/// then the checksum over those and the terminator.
///
/// # Errors
/// [`PpiError::BadStation`] for an out-of-range station,
/// [`PpiError::TooLong`] when an SD2 payload exceeds [`MAX_SD2_PAYLOAD`] or SD1
/// carries a payload at all, [`PpiError::BadStart`] for an unknown delimiter.
pub fn encode(
    delimiter: u8,
    destination: u8,
    source: u8,
    control: u8,
    payload: &[u8],
) -> Result<Vec<u8>, PpiError> {
    for station in [destination, source] {
        if station > MAX_STATION {
            return Err(PpiError::BadStation(station));
        }
    }
    let mut addressed = vec![destination, source, control];
    addressed.extend_from_slice(payload);
    let mut out = match delimiter {
        SD1 => {
            if !payload.is_empty() {
                return Err(PpiError::TooLong(payload.len()));
            }
            vec![SD1]
        }
        SD2 => {
            if addressed.len() > MAX_L {
                return Err(PpiError::TooLong(payload.len()));
            }
            let len =
                u8::try_from(addressed.len()).map_err(|_| PpiError::TooLong(payload.len()))?;
            vec![SD2, len, len, SD2]
        }
        SD3 => {
            if payload.len() != SD3_ADDRESSED - 3 {
                return Err(PpiError::TooLong(payload.len()));
            }
            vec![SD3]
        }
        other => return Err(PpiError::BadStart(other)),
    };
    let cs = checksum(&addressed);
    out.extend_from_slice(&addressed);
    out.push(cs);
    out.push(END);
    Ok(out)
}

/// Build an `SD1` poll. SD1 has no payload field, so this cannot be mis-called
/// into a 7-byte frame that the receiver would then mis-length.
///
/// # Errors
/// [`PpiError::BadStation`] for an out-of-range station.
pub fn encode_sd1(destination: u8, source: u8, control: u8) -> Result<Vec<u8>, PpiError> {
    encode(SD1, destination, source, control, &[])
}

/// The full on-wire length of the frame starting at `buffer[0]`, once enough
/// bytes have arrived to know it. [`None`] means either "keep reading" or "this
/// cannot start a frame" — [`take_next_frame`] is what distinguishes the two.
#[must_use]
pub fn frame_len(buffer: &[u8]) -> Option<usize> {
    match *buffer.first()? {
        SC => Some(1),
        SD1 => (buffer.len() >= 6).then_some(6),
        SD3 => (buffer.len() >= SD3_LEN).then_some(SD3_LEN),
        SD2 => {
            if buffer.len() < 4 {
                return None;
            }
            let len = usize::from(buffer[1]);
            // An out-of-range `L` can never yield a legal frame, so reporting a
            // length would let a corrupt run swallow bytes of the next frame.
            if !(SD2_OVERHEAD..=MAX_L).contains(&len) {
                return None;
            }
            Some(len + 6)
        }
        _ => None,
    }
}

/// Decode exactly one whole frame.
///
/// # Errors
/// See [`PpiError`]; each failure names the offending byte where the wire
/// carries enough information to say so.
pub fn decode(bytes: &[u8]) -> Result<Frame, PpiError> {
    let Some(&start) = bytes.first() else {
        return Err(PpiError::TooShort);
    };
    if start == SC {
        return Ok(Frame::Ack);
    }
    let offset = match start {
        SD1 | SD3 => 1usize,
        SD2 => {
            if bytes.len() < 4 {
                return Err(PpiError::TooShort);
            }
            if bytes[1] != bytes[2] {
                return Err(PpiError::LengthMismatch(bytes[1], bytes[2]));
            }
            if bytes[3] != SD2 {
                return Err(PpiError::BadSecondStart(bytes[3]));
            }
            if !(SD2_OVERHEAD as u8..=MAX_L as u8).contains(&bytes[1]) {
                return Err(PpiError::BadLen(bytes[1]));
            }
            4
        }
        other => return Err(PpiError::BadStart(other)),
    };
    // `L` counts the addressed run for SD2; SD1's run is the fixed three bytes.
    let addressed_len = match start {
        SD1 => 3,
        SD3 => SD3_ADDRESSED,
        _ => usize::from(bytes[1]),
    };
    let end = offset + addressed_len;
    if bytes.len() < end + 2 {
        return Err(PpiError::TooShort);
    }
    let addressed = &bytes[offset..end];
    let found = bytes[end];
    let computed = checksum(addressed);
    if found != computed {
        return Err(PpiError::Checksum { computed, found });
    }
    if bytes[end + 1] != END {
        return Err(PpiError::BadEnd(bytes[end + 1]));
    }
    for station in [addressed[0], addressed[1]] {
        if station > MAX_STATION {
            return Err(PpiError::BadStation(station));
        }
    }
    Ok(Frame::Data {
        delimiter: start,
        destination: addressed[0],
        source: addressed[1],
        control: addressed[2],
        payload: addressed[3..].to_vec(),
    })
}

/// Outcome of pulling one frame off the front of a growing receive buffer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Take {
    /// A complete frame was consumed.
    Frame(Frame),
    /// A byte that cannot start (or continue) a frame was dropped; try again
    /// with what remains.
    Resync,
    /// The buffer may still grow into a frame.
    Incomplete,
}

/// Consume the next frame from the front of `buffer`.
///
/// A leading byte that cannot start a frame, or a byte run whose checksum
/// fails, is skipped one byte at a time rather than being fatal: RS-485 drops
/// characters on bus collisions, and a slave that resynchronises survives
/// where one that quits leaves the master hanging until its own timeout.
pub fn take_next_frame(buffer: &mut Vec<u8>) -> Take {
    let Some(&start) = buffer.first() else {
        return Take::Incomplete;
    };
    if !matches!(start, SC | SD1 | SD2 | SD3) {
        buffer.remove(0);
        return Take::Resync;
    }
    let Some(len) = frame_len(buffer) else {
        // SD1/SD3 have a fixed size, so `frame_len` only declines them while the
        // buffer is still short — nothing to resync past. An SD2 is different:
        // once its 4-byte prefix is present, an impossible `L` is a permanent
        // defect in *this* run, so drop a byte and let the next delimiter be
        // found rather than waiting forever for a frame that cannot exist.
        return if start == SD2 && buffer.len() >= 4 {
            buffer.remove(0);
            Take::Resync
        } else {
            Take::Incomplete
        };
    };
    if buffer.len() < len {
        return Take::Incomplete;
    }
    match decode(&buffer[..len]) {
        Ok(frame) => {
            buffer.drain(..len);
            Take::Frame(frame)
        }
        Err(_) => {
            buffer.remove(0);
            Take::Resync
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pinned_vectors_for_every_shape() {
        // Hand-computed from the layout, and cross-checked against two
        // independent implementations (docs/verification.md):
        //   SD1: 10 02 00 5C | CS = 02+00+5C = 5E | 16
        assert_eq!(
            encode_sd1(2, 0, CTL_POLL).unwrap(),
            vec![0x10, 0x02, 0x00, 0x5C, 0x5E, 0x16]
        );
        //   SD2: 68 05 05 68 | 02 00 6C 32 01 | CS = 02+00+6C+32+01 = A1 | 16
        assert_eq!(
            encode(SD2, 2, 0, CTL_REQUEST, &[0x32, 0x01]).unwrap(),
            vec![0x68, 0x05, 0x05, 0x68, 0x02, 0x00, 0x6C, 0x32, 0x01, 0xA1, 0x16]
        );
        assert_eq!(decode(&[SC]).unwrap(), Frame::Ack);
        // SD3 is the one shape with no doubled length field.
        let sd3 = encode(SD3, 2, 0, 0x3B, &[0u8; 8]).unwrap();
        assert_eq!(sd3.len(), SD3_LEN);
        assert_eq!(sd3[0], SD3);
        assert_eq!(
            decode(&sd3).unwrap(),
            Frame::Data {
                delimiter: SD3,
                destination: 2,
                source: 0,
                control: 0x3B,
                payload: vec![0; 8]
            }
        );
    }

    #[test]
    fn encode_decodes_back_to_the_same_frame() {
        for len in [0usize, 1, 200, MAX_SD2_PAYLOAD] {
            let payload = vec![0xA5u8; len];
            let raw = encode(SD2, 3, 1, CTL_REQUEST, &payload).unwrap();
            let decoded = decode(&raw).unwrap();
            let Frame::Data {
                delimiter,
                destination,
                source,
                control,
                payload: out,
            } = decoded
            else {
                panic!("SD2 must decode as an addressed frame");
            };
            assert_eq!(delimiter, SD2);
            assert_eq!((destination, source, control), (3, 1, CTL_REQUEST));
            assert_eq!(out, payload);
            assert_eq!(raw.len(), usize::from(raw[1]) + 6);
        }
    }

    #[test]
    fn encode_rejects_impossible_frames() {
        assert_eq!(
            encode(SD2, 127, 0, CTL_REQUEST, &[]).unwrap_err(),
            PpiError::BadStation(127)
        );
        assert_eq!(
            encode(SD2, 2, 0, CTL_REQUEST, &[0; MAX_SD2_PAYLOAD + 1]).unwrap_err(),
            PpiError::TooLong(MAX_SD2_PAYLOAD + 1)
        );
        assert_eq!(
            encode(SD1, 2, 0, CTL_POLL, &[1]).unwrap_err(),
            PpiError::TooLong(1)
        );
        assert_eq!(
            encode(SD3, 2, 0, 0x3B, &[0; 7]).unwrap_err(),
            PpiError::TooLong(7)
        );
        assert_eq!(
            encode(0x99, 2, 0, 0, &[]).unwrap_err(),
            PpiError::BadStart(0x99)
        );
    }

    #[test]
    fn decode_rejects_corrupt_frames() {
        let good = encode(SD2, 2, 0, CTL_REQUEST, b"payload").unwrap();
        for n in 0..good.len() - 1 {
            assert!(decode(&good[..n]).is_err(), "truncation at {n} must fail");
        }
        let mut bad = good.clone();
        let cs = bad.len() - 2;
        bad[cs] ^= 0x01;
        assert!(matches!(decode(&bad), Err(PpiError::Checksum { .. })));
        let mut bad = good.clone();
        let last = bad.len() - 1;
        bad[last] = 0x00;
        assert_eq!(decode(&bad), Err(PpiError::BadEnd(0x00)));
        assert_eq!(
            decode(&[0x68, 0x05, 0x06, 0x68, 0x02, 0x00, 0x6C, 0x00, 0x16]),
            Err(PpiError::LengthMismatch(5, 6))
        );
        assert_eq!(
            decode(&[0x68, 0x05, 0x05, 0x10, 0x02, 0x00, 0x6C, 0x00, 0x16]),
            Err(PpiError::BadSecondStart(SD1))
        );
        assert_eq!(
            decode(&[0x68, 0x02, 0x02, 0x68, 0x02, 0x00, 0x6C, 0x00, 0x16]),
            Err(PpiError::BadLen(2))
        );
        assert_eq!(decode(&[]), Err(PpiError::TooShort));
        assert_eq!(decode(&[0x99]), Err(PpiError::BadStart(0x99)));
        // A station above 126 is refused even with a correct checksum.
        let mut wide = encode_sd1(5, 0, CTL_POLL).unwrap();
        wide[1] = 127;
        wide[4] = checksum(&wide[1..4]);
        assert_eq!(decode(&wide), Err(PpiError::BadStation(127)));
    }

    #[test]
    fn taker_reads_a_stream_and_resynchronises_past_junk() {
        let good = encode(SD2, 2, 0, CTL_REQUEST, b"req").unwrap();
        let mut corrupt = encode_sd1(2, 0, CTL_POLL).unwrap();
        corrupt[3] ^= 0xFF;
        let tail = encode_sd1(2, 0, CTL_POLL_ALT).unwrap();
        let mut buffer: Vec<u8> = vec![0x00];
        buffer.extend_from_slice(&good);
        buffer.push(SC);
        buffer.extend_from_slice(&corrupt);
        buffer.extend_from_slice(&tail);

        let mut frames = Vec::new();
        for _ in 0..64 {
            match take_next_frame(&mut buffer) {
                Take::Frame(frame) => frames.push(frame),
                Take::Incomplete => break,
                Take::Resync => {}
            }
        }
        assert_eq!(frames.len(), 3, "SD2, SC, SD1 — got {frames:?}");
        assert!(buffer.is_empty(), "the whole stream should be consumed");

        // A partial frame reports Incomplete and keeps its bytes buffered.
        let mut partial = good.clone();
        partial.pop();
        let mut buffer = partial.clone();
        assert_eq!(take_next_frame(&mut buffer), Take::Incomplete);
        assert_eq!(buffer, partial, "incomplete bytes must stay buffered");

        // An impossible length byte is dropped, not swallowed as a huge frame.
        let mut buffer = vec![0x68, 0xFE, 0xFE, 0x68, 0x02, 0x00, 0x6C, 0x00, 0x16];
        assert_eq!(take_next_frame(&mut buffer), Take::Resync);
    }

    #[test]
    fn checksum_wraps_mod_256() {
        assert_eq!(checksum(&[0xFF, 0x02]), 0x01);
        assert_eq!(checksum(&[]), 0);
    }
}
