// Adapted in part from iec104sim-core (MIT) Copyright (c) 2026 Karl-Dai — https://github.com/Karl-Dai/IEC60870-5-104-Simulator

//! IEC 60870-5-104 ASDU application layer: monitor-direction element encoding,
//! receive-direction command peeling, and CP56Time2a timestamps.
//!
//! Wire contract (plan "线级契约速查"): the ASDU header is
//! `[TI, VSQ, COT, OA, CA_lo, CA_hi]` where the COT byte carries
//! bit6 = P/N (negative confirm) and bit7 = T (test); received causes are
//! always compared through a `& 0x3F` mask. Information objects start with a
//! fixed 3-byte little-endian IOA followed by the type-specific element.
//!
//! Encoding builds on [`crate::iec104::link`] — sequence stamping stays in the
//! link layer; nothing here re-implements it.

use crate::iec104::link::{self, SeqState};

/// M_SP_NA_1 — single-point information.
pub const TI_M_SP_NA: u8 = 1;
/// M_DP_NA_1 — double-point information.
pub const TI_M_DP_NA: u8 = 3;
/// M_ST_NA_1 — step position information.
pub const TI_M_ST_NA: u8 = 5;
/// M_BO_NA_1 — bitstring of 32 bits.
pub const TI_M_BO_NA: u8 = 7;
/// M_ME_NA_1 — measured value, normalized.
pub const TI_M_ME_NA: u8 = 9;
/// M_ME_NB_1 — measured value, scaled.
pub const TI_M_ME_NB: u8 = 11;
/// M_ME_NC_1 — measured value, short floating point.
pub const TI_M_ME_NC: u8 = 13;
/// C_SC_NA_1 — single command.
pub const TI_C_SC: u8 = 45;
/// C_DC_NA_1 — double command.
pub const TI_C_DC: u8 = 46;
/// C_RC_NA_1 — regulating step command (a **direction**, not a value).
pub const TI_C_RC: u8 = 47;
/// C_SE_NA_1 — setpoint command, normalized value.
pub const TI_C_SE_NA: u8 = 48;
/// C_SE_NB_1 — setpoint command, scaled value.
pub const TI_C_SE_NB: u8 = 49;
/// C_SE_NC_1 — setpoint command, short floating point.
pub const TI_C_SE_NC: u8 = 50;
/// C_BO_NA_1 — bitstring command (**no S/E bit** in this type).
pub const TI_C_BO: u8 = 51;
/// C_IC_NA_1 — interrogation command.
pub const TI_C_IC: u8 = 100;
/// C_CS_NA_1 — clock synchronization command.
pub const TI_C_CS: u8 = 103;

/// Cause of transmission: periodic / cyclic.
// Unused by the current push path, which always reports value changes as
// COT_SPONTANEOUS. Kept so the COT table stays complete for any future
// periodic reporting and for codec test vectors.
#[allow(dead_code)]
pub const COT_PERIODIC: u8 = 1;
/// Cause of transmission: spontaneous (value change burst).
pub const COT_SPONTANEOUS: u8 = 3;
/// Cause of transmission: activation.
pub const COT_ACTIVATION: u8 = 6;
/// Cause of transmission: activation confirmation.
pub const COT_ACTCON: u8 = 7;
/// Cause of transmission: deactivation.
pub const COT_DEACT: u8 = 8;
/// Cause of transmission: deactivation confirmation.
pub const COT_DEACTCON: u8 = 9;
/// Cause of transmission: activation termination.
pub const COT_ACTTERM: u8 = 10;
/// Cause of transmission: interrogated by station interrogation.
pub const COT_INTERROGATED: u8 = 20;

/// P/N bit — negative confirm (bit 6 of the COT byte). The test bit (bit 7)
/// is never synthesized locally; it only ever passes through echoed frames.
pub mod pn {
    pub const NEG: u8 = 0x40;
}

/// VSQ byte for a single-object frame (SQ=0, one information object). Multi-
/// object monitor frames set SQ=1 and use [`assemble_monitored_sequence`].
const VSQ_SINGLE: u8 = 0x01;

/// SQ bit in the VSQ byte: when set, only the first information object carries
/// a 3-byte IOA and the rest are implicit (`IOA + 1`, `IOA + 2`, ...).
pub const VSQ_SEQUENCE: u8 = 0x80;

/// Quality descriptor byte meaning "everything good" (OV=0, BL/SB/NT/IV clear).
///
/// Default for the plain encode_element entry point. The v2 projection path
/// uses encode_element_quality instead, which maps the DataValue quality
/// (Good / Uncertain / Bad) onto the QDS bits.
#[must_use]
pub const fn qds_good() -> u8 {
    0x00
}

/// Encode one information-element body for `ti` from the shared truth value
/// `v`. The TI itself is decided during point mapping; this only renders bytes:
///
/// - `1`  SIQ:  bit0 SPI (`v.is_finite() && v != 0.0`), quality nibble merged in high bits
/// - `3`  DIQ:  bit0..1 DPI value (`v as u8 & 3`)
/// - `5`  VTI:  int7 (-64..=63) rounded + clamped, bit7 transient (always 0)
/// - `9`  NVA:  `round(v * 32767) as i16` LE + QDS
/// - `11` SVA:  `clamp(round(v), i16)` LE + QDS
/// - `13` f32:  `v as f32` LE (non-finite → 0.0) + QDS
/// - `7`  BSI:  `clamp(round(v), 0..=u32::MAX)` LE + QDS (32-bit bitstring)
///
/// Unknown TIs yield an empty vector (point mapping never produces them).
#[must_use]
pub fn encode_element(ti: u8, v: f64) -> Vec<u8> {
    encode_element_quality(ti, v, qds_good())
}

pub fn encode_element_quality(ti: u8, v: f64, qds: u8) -> Vec<u8> {
    match ti {
        // NaN/inf compare unequal to everything (NaN != 0.0 is TRUE), so the
        // naive truthiness test would light SPI for garbage data — require
        // finiteness first, matching M_ME_NC's collapse-to-zero contract.
        TI_M_SP_NA => vec![u8::from(v.is_finite() && v != 0.0) | (qds & 0xF0)],
        // Float→int casts saturate: negatives land on DPI 0 ("indeterminate"
        // stays out of the low bits), huge values clamp at 3.
        TI_M_DP_NA => vec![((v as u8) & 0x03) | (qds & 0xF0)],
        TI_M_ST_NA => {
            // VTI is a signed 7-bit value whose sign lives in bit6; masking off
            // bit7 keeps e.g. -64 (=0xC0 as u8) from masquerading as "transient".
            let vti = v.round().clamp(-64.0, 63.0) as i8 as u8 & 0x7F;
            vec![vti | (qds & 0xF0), qds & 0xF0]
        }
        TI_M_BO_NA => {
            // A bitstring is an unsigned 32-bit pattern; the truth source holds a
            // float, so round + clamp into range (every u32 is exactly
            // representable in f64, so a value written by a command reads back
            // bit-for-bit). Non-finite clamps to 0 like the other numeric types.
            let bsi = v.round().clamp(0.0, f64::from(u32::MAX)) as u32;
            let mut elem = Vec::with_capacity(5);
            elem.extend_from_slice(&bsi.to_le_bytes());
            elem.push(qds);
            elem
        }
        TI_M_ME_NA => {
            // round (not truncate) mirrors the master-side decode nva / 32767,
            // so integer inputs round-trip exactly — blueprint off-by-one fix.
            // Out-of-range v saturates via the float→int cast.
            let nva = (v * f64::from(32_767)).round() as i16;
            let [lo, hi] = nva.to_le_bytes();
            vec![lo, hi, qds]
        }
        TI_M_ME_NB => {
            let sva = v.round().clamp(f64::from(i16::MIN), f64::from(i16::MAX)) as i16;
            let [lo, hi] = sva.to_le_bytes();
            vec![lo, hi, qds]
        }
        TI_M_ME_NC => {
            // NaN/infinity would make the whole frame meaningless to a master:
            // collapse to 0.0 instead of leaking them onto the wire.
            let float = if v.is_finite() { v as f32 } else { 0.0 };
            let mut elem = Vec::with_capacity(5);
            elem.extend_from_slice(&float.to_le_bytes());
            elem.push(qds);
            elem
        }
        _ => Vec::new(),
    }
}

/// Lay out a monitor-direction APDU **without** sequence stamping: APCI
/// placeholder control bytes, ASDU head `[ti, 0x01, cot, OA=0, ca]`, 3-byte
/// IOA, element bytes; the length byte is final. The session engine uses
/// this to template frames once per changed point and stamp them
/// per-connection later via [`link::stamp_and_finish`].
#[must_use]
pub fn assemble_monitored(ti: u8, cot: u8, ca: u16, ioa: u32, elem: &[u8]) -> Vec<u8> {
    let mut frame = Vec::with_capacity(15 + elem.len());
    // Control bytes 2..6 are placeholders; stamp_and_finish overwrites them.
    frame.extend_from_slice(&[link::START, 0x00, 0x00, 0x00, 0x00, 0x00]);
    frame.extend_from_slice(&[ti, VSQ_SINGLE, cot, 0x00]); // OA always 0
    frame.extend_from_slice(&ca.to_le_bytes());
    frame.extend_from_slice(&ioa.to_le_bytes()[..3]);
    frame.extend_from_slice(elem);
    frame[1] = (frame.len() - 2) as u8; // L counts everything past itself
    frame
}

/// How many elements of `elem_len` bytes fit in one sequence frame.
///
/// The APDU is `15 + N * elem_len` bytes on the wire (`L <= 253`), and the VSQ
/// count is 7 bits wide; the smaller limit wins.
#[must_use]
pub const fn sequence_capacity(elem_len: usize) -> usize {
    if elem_len == 0 {
        return 127;
    }
    let by_apdu = 240 / elem_len;
    if by_apdu < 127 {
        by_apdu
    } else {
        127
    }
}

/// Lay out a monitor APDU carrying `count` objects of one type under a single
/// first IOA (`SQ=1`). `elements` is the concatenation of the per-object
/// element bodies in ascending IOA order; callers chunk by
/// [`sequence_capacity`].
#[must_use]
pub fn assemble_monitored_sequence(
    ti: u8,
    cot: u8,
    ca: u16,
    first_ioa: u32,
    count: u8,
    elements: &[u8],
) -> Vec<u8> {
    debug_assert!((2..=127).contains(&count), "SQ needs 2..=127 objects");
    debug_assert!(
        15 + elements.len() <= 255,
        "sequence frame exceeds the 255-byte APDU"
    );
    let mut frame = Vec::with_capacity(15 + elements.len());
    frame.extend_from_slice(&[link::START, 0x00, 0x00, 0x00, 0x00, 0x00]);
    frame.extend_from_slice(&[ti, VSQ_SEQUENCE | count, cot, 0x00]);
    frame.extend_from_slice(&ca.to_le_bytes());
    frame.extend_from_slice(&first_ioa.to_le_bytes()[..3]);
    frame.extend_from_slice(elements);
    frame[1] = (frame.len() - 2) as u8;
    frame
}

/// Receive-direction parse failures for [`peel`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AsduError {
    /// Shorter than the 12-byte minimum (APCI + ASDU head without object).
    TooShort,
    /// First byte was not the APDU start byte (offending byte attached).
    BadStart(u8),
    /// Declared APDU length disagrees with the buffer actually handed over.
    LenMismatch { declared: usize },
}

impl std::fmt::Display for AsduError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AsduError::TooShort => write!(f, "ASDU too short (need at least 12 bytes)"),
            AsduError::BadStart(b) => {
                write!(
                    f,
                    "invalid start byte: 0x{b:02X} (expected 0x{:02X})",
                    link::START
                )
            }
            AsduError::LenMismatch { declared } => write!(
                f,
                "declared APDU length {declared} does not match buffered frame"
            ),
        }
    }
}

impl std::error::Error for AsduError {}

/// A peeled receive-direction ASDU: everything the session engine needs to
/// dispatch a command, with the COT already masked (`& 0x3F`) and P/N / test
/// split into their own flags. `body` owns the information-object region
/// following the 12-byte prefix (commands carry at most ~10 bytes there).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CmdPeel {
    /// Type identifier byte as received.
    pub ti: u8,
    /// Raw VSQ byte (SQ bit included; number of objects = low 7 bits).
    pub vsq: u8,
    /// Cause of transmission with P/N and test bits masked off.
    pub cot: u8,
    /// P/N bit was set (negative confirm from the peer).
    pub neg: bool,
    /// Test bit was set.
    pub test: bool,
    /// Common address (little-endian 16-bit).
    pub ca: u16,
    /// Information-object bytes (IOA + elements) copied from the frame.
    pub body: Vec<u8>,
}

/// Peel a received I-frame into a [`CmdPeel`]. Structural checks: start byte,
/// minimum 12-byte length, declared-vs-actual APDU length agreement. Field
/// semantics (VSQ / QOI / IOA legality) belong to the per-command checkers.
///
/// # Errors
/// [`AsduError`] describing why the frame could not be peeled.
pub fn peel(frame: &[u8]) -> Result<CmdPeel, AsduError> {
    if frame.len() < 12 {
        return Err(AsduError::TooShort);
    }
    if frame[0] != link::START {
        return Err(AsduError::BadStart(frame[0]));
    }
    let declared = usize::from(frame[1]) + 2;
    if declared != frame.len() {
        return Err(AsduError::LenMismatch { declared });
    }
    Ok(CmdPeel {
        ti: frame[6],
        vsq: frame[7],
        cot: frame[8] & 0x3F, // received causes are always compared masked
        neg: frame[8] & pn::NEG != 0,
        test: frame[8] & 0x80 != 0,
        ca: u16::from_le_bytes([frame[10], frame[11]]),
        body: frame[12..].to_vec(),
    })
}

/// Verdict of the strict E10 station-interrogation gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GiVerdict {
    /// VSQ == 0x01 and QOI == 20 — answer ActCon, then stream interrogated data.
    Accept,
    /// Frame is not actually a C_IC — drop rather than fake a confirmation.
    RejectNotIc,
    /// VSQ != 0x01 — respond with a negative activation confirmation (7|0x40).
    RejectBadVsq,
    /// QOI missing or != 20 — respond with a negative activation confirmation.
    RejectBadQoi,
}

impl GiVerdict {
    /// Response COT this verdict maps to; `None` means "no reply".
    #[must_use]
    pub const fn response_cot(self) -> Option<u8> {
        match self {
            // A genuine activation attempt is always honoured with an
            // (affirmative or negative) activation confirmation; the
            // blueprint's pseudo-codes are reserved for frames that are not
            // plausible activations at all.
            GiVerdict::Accept => Some(COT_ACTCON),
            GiVerdict::RejectNotIc => None,
            GiVerdict::RejectBadVsq | GiVerdict::RejectBadQoi => Some(COT_ACTCON | pn::NEG),
        }
    }
}

/// Pseudo reply codes inherited from the blueprint decision matrix: control-
/// direction type identifiers (45 = C_SC_NA_1, 47 = C_RC_NA_1) reused as cause
/// bytes for "unknown COT" / "unknown IOA" clock-sync rejects.
const PSEUDO_COT_UNKNOWN_COT: u8 = 45;
const PSEUDO_COT_UNKNOWN_IOA: u8 = 47;

/// QOI value meaning "interrogate the whole station".
const QOI_STATION_TOTAL: u8 = 20;

/// Verdict of the C_CS clock-synchronization gate — decision matrix aligned
/// with the blueprint `decide_clock_sync`, in its priority order
/// (structure → VSQ → COT → IOA):
/// reply COTs 7 / 7|0x40 / 45|0x40 / 47|0x40 respectively, malformed drops.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CsVerdict {
    /// Activation accepted; carries the received CP56 timestamp verbatim.
    Accept([u8; 7]),
    /// Structure is not a single-object clock sync — drop silently (None).
    RejectMalformed,
    /// VSQ != 0x01 — negative activation confirmation (7|0x40).
    RejectBadVsq,
    /// COT != 6 — pseudo-code reply per the blueprint matrix (45|0x40).
    RejectCot(u8),
    /// Clock sync IOA != 0 — pseudo-code reply per the blueprint matrix (47|0x40).
    RejectIoaNot0(u32),
}

impl CsVerdict {
    /// Response COT this verdict maps to; `None` means "no reply".
    #[must_use]
    pub const fn response_cot(self) -> Option<u8> {
        match self {
            CsVerdict::Accept(_) => Some(COT_ACTCON),
            CsVerdict::RejectMalformed => None,
            CsVerdict::RejectBadVsq => Some(COT_ACTCON | pn::NEG),
            CsVerdict::RejectCot(_) => Some(PSEUDO_COT_UNKNOWN_COT | pn::NEG),
            CsVerdict::RejectIoaNot0(_) => Some(PSEUDO_COT_UNKNOWN_IOA | pn::NEG),
        }
    }
}

/// Decode the fixed 3-byte little-endian IOA at `body[0..3]`.
fn ioa_at(body: &[u8]) -> u32 {
    u32::from(body[0]) | u32::from(body[1]) << 8 | u32::from(body[2]) << 16
}

/// Gate an interrogation: strict E10 form requires VSQ == 0x01 (exactly one
/// object) and QOI == 20 (station total); anything else reports its own reason.
/// The C_IC activation carries exactly one information object — the fixed
/// 3-byte IOA (0) followed by the 1-byte QOI — so the QOI lives at `body[3]`
/// (standard master frame shape, exercised by tests/iec104_e2e.rs).
#[must_use]
pub fn check_gi(p: &CmdPeel) -> GiVerdict {
    if p.ti != TI_C_IC {
        return GiVerdict::RejectNotIc;
    }
    if p.vsq != VSQ_SINGLE {
        return GiVerdict::RejectBadVsq;
    }
    if p.body.len() != 1 + 3 {
        return GiVerdict::RejectBadQoi;
    }
    match p.body[3] {
        QOI_STATION_TOTAL => GiVerdict::Accept,
        _ => GiVerdict::RejectBadQoi,
    }
}

/// Gate a clock sync against the blueprint decision matrix (see [`CsVerdict`]).
///
/// Priority mirrors the blueprint exactly: structure first, then VSQ, then
/// COT, then IOA. One deliberate divergence: the blueprint answers a bad VSQ
/// by dropping the frame; here that case answers `7|0x40` (negative activation
/// confirmation) like any other rejected but plausible activation — E9/E10.
#[must_use]
pub fn check_clock_sync(p: &CmdPeel) -> CsVerdict {
    // Complete single-object clock sync: APCI(6) + head(6) + IOA(3) + CP56(7).
    // Blueprint priority: type/structure gates precede VSQ, COT, IOA.
    if p.ti != TI_C_CS || p.body.len() != 10 {
        return CsVerdict::RejectMalformed;
    }
    if p.vsq != VSQ_SINGLE {
        return CsVerdict::RejectBadVsq;
    }
    let cot = p.cot; // peel already masked P/N and test bits away
    if cot != COT_ACTIVATION {
        return CsVerdict::RejectCot(cot);
    }
    let ioa = ioa_at(&p.body);
    if ioa != 0 {
        return CsVerdict::RejectIoaNot0(ioa);
    }
    let mut cp56 = [0u8; 7];
    cp56.copy_from_slice(&p.body[3..10]);
    CsVerdict::Accept(cp56)
}

/// Encode a UTC instant as CP56Time2a (7 bytes):
///
/// ```text
/// b0..b1 : ms low/high, ms = sec*1000 + millis (0..59999, LE)
/// b2     : minute (low 6 bits) | IV<<7
/// b3     : hour (low 5 bits), SU (summer time) always 0
/// b4     : ISO day-of-week << 5 (Mon=1..Sun=7) | day-of-month & 0x1F
/// b5     : month (1..12)
/// b6     : (year - 2000) mod 128
/// ```
///
/// Calendar fields come from a dependency-free Howard Hinnant
/// `civil_from_days` conversion (valid for negative epochs too, thanks to
/// Euclidean division) instead of chrono.
// The server replays a received clock-sync frame verbatim instead of
// re-encoding it, so the bin never calls this today. Unit and integration
// tests use it to build clock vectors and will need it for time-stamped
// variations later.
#[allow(dead_code)]
#[must_use]
pub fn encode_cp56(unix_ms: i64, iv: bool) -> [u8; 7] {
    const MS_PER_DAY: i64 = 86_400_000;

    // Euclidean division keeps pre-epoch instants on the right side of midnight.
    let days = unix_ms.div_euclid(MS_PER_DAY);
    let ms_of_day = unix_ms.rem_euclid(MS_PER_DAY) as u32;
    let ms_field = (ms_of_day % 60_000) as u16; // sec*1000 + millis within the minute
    let minutes_of_day = ms_of_day / 60_000;
    let hour = (minutes_of_day / 60) as u8; // ≤ 23 by construction
    let minute = (minutes_of_day % 60) as u8;

    let (year, month, day) = civil_from_days(days);

    [
        (ms_field & 0xFF) as u8,
        (ms_field >> 8) as u8,
        minute | u8::from(iv) << 7,
        hour & 0x1F,
        iso_weekday(days) << 5 | (day as u8) & 0x1F,
        month as u8,
        (year - 2000).rem_euclid(128) as u8,
    ]
}

/// ISO 8601 weekday from days since the epoch (Mon=1 .. Sun=7): Hinnant's
/// `weekday_from_days` gives `(z + 4) mod 7` indexed Sunday=0..Saturday=6,
/// and the Sunday seam alone is renumbered to 7.
// Helper of [`encode_cp56`]; reached only through that encoder, so the bin
// does not use it directly today.
#[allow(dead_code)]
fn iso_weekday(days: i64) -> u8 {
    match (days + 4).rem_euclid(7) {
        0 => 7,
        other => other as u8,
    }
}

/// Calendar conversion for [`encode_cp56`] without chrono: Howard Hinnant's
/// civil-from-days (<http://howardhinnant.github.io/date_algorithms.html>)
/// computes the proleptic Gregorian date for a count of days since
/// 1970-01-01. All divisions here run on non-negative values, so truncating
/// `/` agrees with floor division; negative epochs stay correct thanks to the
/// Euclidean splits done by the caller.
///
/// Year-of-era derivation walks down from a one-step upper bound instead of
/// the classic smoothed division — the latter off-by-ones exactly on leap-day
/// boundaries (verified by a 600k-day exhaustive sweep against the platform
/// calendar).
// Helper of [`encode_cp56`]; reached only through that encoder, so the bin
// does not use it directly today.
#[allow(dead_code)]
fn civil_from_days(days_since_epoch: i64) -> (i64, u32, u32) {
    let z = days_since_epoch + 719_468; // shift epoch to 0000-03-01
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097; // [0, 146096]

    let year_starts_at = |yoe: i64| 365 * yoe + yoe / 4 - yoe / 100;
    let mut yoe = (doe / 365).min(399); // upper bound, ≤2 steps back from truth
    while doe < year_starts_at(yoe) {
        yoe -= 1;
    }

    let doy = doe - year_starts_at(yoe); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11] March-shifted month index
    let d = doy - (153 * mp + 2) / 5 + 1; // [1, 31]
    let m = if mp < 10 { mp + 3 } else { mp - 9 }; // [1, 12]
    ((yoe + era * 400) + i64::from(m <= 2), m as u32, d as u32)
}

/// Echo a received command frame back as our own I-frame: re-stamps the four
/// APCI control bytes via [`link::stamp_and_finish`] and overwrites only the
/// COT byte. Of the received qualifier bits solely the **test** bit survives
/// (IEC 60870-5-101 §7.2.2.3 semantics: echoes of test frames stay test
/// frames); the P/N bit is never inherited — negative confirms are spelled out
/// explicitly by each branch's `cot_override`.
///
/// Returns `None` when the frame cannot possibly be a command echo: shorter
/// than a full APCI+ASDU head (12 bytes — anything less has no object slot a
/// master could parse back), misaligned start, or a length byte that
/// disagrees with the buffer actually handed over (L must satisfy
/// `L + 2 == len`, the same contract [`link::take_next_apdu`] cuts by — a
/// mismatch means the caller reassembled the frame itself and got it wrong,
/// and echoing bytes the peer never sent corrupts its stream).
#[must_use]
pub fn build_response_echo(recv: &[u8], cot_override: u8, seq: &mut SeqState) -> Option<Vec<u8>> {
    if recv.len() < 12
        || recv.first() != Some(&link::START)
        || usize::from(recv[1]) + 2 != recv.len()
    {
        return None;
    }
    let test_bit = recv[8] & 0x80;
    let mut out = recv.to_vec();
    out[8] = cot_override | test_bit;
    Some(link::stamp_and_finish(seq, out))
}

/// A decoded control-direction command the slave knows how to execute.
///
/// Only the seven TIs the simulator implements appear here; every other
/// control type id stays negatively confirmed upstream. `select` is the S/E
/// bit (SCO/DCO/RCO/QOS bit 7) — `false` means *execute*. `C_BO_NA_1` has no
/// such bit on the wire (its element is a bare BSI), hence the variant without
/// a `select` field.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Control {
    /// `C_SC_NA_1`: single command (SIQ/SCO bit 0 = state).
    Single { ioa: u32, select: bool, on: bool },
    /// `C_DC_NA_1`: double command, decoded to its definite state
    /// (`None` = the illegal DCS values 0/3, which the caller refuses).
    Double {
        ioa: u32,
        select: bool,
        on: Option<bool>,
    },
    /// `C_RC_NA_1`: regulating step — a **direction**, not a value
    /// (`None` = the illegal RCS values 0/3, which the caller refuses).
    /// `up == true` is increment(2), `false` is decrement(1).
    Step {
        ioa: u32,
        select: bool,
        up: Option<bool>,
    },
    /// `C_SE_NA_1`: normalized setpoint, carried as the raw NVA (i16).
    SetpointNormalized { ioa: u32, select: bool, nva: i16 },
    /// `C_SE_NB_1`: scaled setpoint, carried as the raw SVA (i16).
    SetpointScaled { ioa: u32, select: bool, sva: i16 },
    /// `C_SE_NC_1`: short-float setpoint.
    Setpoint { ioa: u32, select: bool, value: f32 },
    /// `C_BO_NA_1`: 32-bit bitstring command (no S/E bit ⇒ always execute).
    Bitstring { ioa: u32, value: u32 },
}

impl Control {
    /// Information object address the command targets.
    #[must_use]
    pub const fn ioa(self) -> u32 {
        match self {
            Self::Single { ioa, .. }
            | Self::Double { ioa, .. }
            | Self::Step { ioa, .. }
            | Self::SetpointNormalized { ioa, .. }
            | Self::SetpointScaled { ioa, .. }
            | Self::Setpoint { ioa, .. }
            | Self::Bitstring { ioa, .. } => ioa,
        }
    }

    /// Type id this command belongs to (echoes and the pending-selection key).
    #[must_use]
    pub const fn ti(self) -> u8 {
        match self {
            Self::Single { .. } => TI_C_SC,
            Self::Double { .. } => TI_C_DC,
            Self::Step { .. } => TI_C_RC,
            Self::SetpointNormalized { .. } => TI_C_SE_NA,
            Self::SetpointScaled { .. } => TI_C_SE_NB,
            Self::Setpoint { .. } => TI_C_SE_NC,
            Self::Bitstring { .. } => TI_C_BO,
        }
    }

    /// S/E bit: `true` = select (no effect yet), `false` = execute.
    ///
    /// `C_BO_NA_1` carries no S/E bit, so it reports `false` (execute-only):
    /// treating its spare bits as a select flag would silently swallow writes.
    #[must_use]
    pub const fn select(self) -> bool {
        match self {
            Self::Single { select, .. }
            | Self::Double { select, .. }
            | Self::Step { select, .. }
            | Self::SetpointNormalized { select, .. }
            | Self::SetpointScaled { select, .. }
            | Self::Setpoint { select, .. } => select,
            Self::Bitstring { .. } => false,
        }
    }

    /// The monitored ASDU type this command shape drives
    /// (IEC 60870-5-101 §7.2.6): `C_SC`→`M_SP`(1), `C_DC`→`M_DP`(3),
    /// `C_RC`→`M_ST`(5), `C_SE_NA`→`M_ME_NA`(9), `C_SE_NB`→`M_ME_NB`(11),
    /// `C_SE_NC`→`M_ME_NC`(13), `C_BO`→`M_BO`(7).
    ///
    /// One command shape owns exactly one monitored type. Both companions gate
    /// on this pairing so a command can never write a nonsense truth value
    /// through a differently shaped point — a double command aimed at a
    /// single-point IOA has four DPI states to carry, not two.
    #[must_use]
    pub const fn monitor_ti(self) -> u8 {
        match self {
            Self::Single { .. } => TI_M_SP_NA,
            Self::Double { .. } => TI_M_DP_NA,
            Self::Step { .. } => TI_M_ST_NA,
            Self::SetpointNormalized { .. } => TI_M_ME_NA,
            Self::SetpointScaled { .. } => TI_M_ME_NB,
            Self::Setpoint { .. } => TI_M_ME_NC,
            Self::Bitstring { .. } => TI_M_BO_NA,
        }
    }
}

/// Apply one regulating step to a step-position truth value.
///
/// `C_RC_NA_1` carries a direction (RCS), not an absolute position, so the
/// slave moves the current VTI by one and clamps to the on-wire range
/// (−64..=63, the signed 7 bits the encoder emits). A non-finite current value
/// has no sensible neighbour and starts from 0.
#[must_use]
pub fn stepped_value(current: f64, up: bool) -> f64 {
    let base = if current.is_finite() { current } else { 0.0 };
    (base + if up { 1.0 } else { -1.0 }).clamp(-64.0, 63.0)
}

/// Outcome of applying an executed command to the truth source.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CommandOutcome {
    /// Write this value to the point.
    Write(f64),
    /// The element carries a state the standard leaves undefined
    /// (DCS 0/3 on `C_DC`, RCS 0/3 on `C_RC`).
    UndefinedState,
    /// A short-float setpoint that is NaN or infinite.
    NonFiniteSetpoint,
}

/// Apply one executed command to the truth source (the shared 104/101 gate).
///
/// `current` is the point's present value, needed only by `C_RC` — the
/// regulating step is relative. A refusal names its own reason rather than a
/// plain pass/fail flag, so each companion keeps its log text and its
/// confirm posture.
///
/// Each numeric shape stores the value in the form its **monitored** type
/// reports, so a command's effect reads back through the monitor direction
/// unchanged:
///
/// - `M_DP` holds its **DPI** (1 = off, 2 = on), not a 0/1 truth bit —
///   `encode_element` masks into two DPI bits, so writing 0/1 would report
///   DCS=2 as "indeterminate".
/// - `M_ST` is a **regulating step**: `C_RC` carries a *direction* (RCS), so
///   the value moves by ±1 from where it is (hence `current`), clamped to the
///   VTI range. Treating RCS as an absolute would make "increment" a 1-or-2.
/// - `M_ME_NA` holds a normalized value; the wire NVA maps through the same
///   /32767 scale the encoder uses, so it round-trips.
/// - `M_BO` holds a u32 bitstring; every u32 is exact in f64.
#[must_use]
pub fn apply_control(c: Control, current: f64) -> CommandOutcome {
    match c {
        Control::Single { on, .. } => CommandOutcome::Write(f64::from(u8::from(on))),
        Control::Double { on: Some(on), .. } => {
            CommandOutcome::Write(f64::from(if on { 2 } else { 1 }))
        }
        Control::Double { on: None, .. } => CommandOutcome::UndefinedState,
        Control::Step { up: None, .. } => CommandOutcome::UndefinedState,
        Control::Step { up: Some(up), .. } => CommandOutcome::Write(stepped_value(current, up)),
        Control::SetpointNormalized { nva, .. } => {
            CommandOutcome::Write(f64::from(nva) / f64::from(32_767))
        }
        Control::SetpointScaled { sva, .. } => CommandOutcome::Write(f64::from(sva)),
        Control::Setpoint { value, .. } if value.is_finite() => {
            CommandOutcome::Write(f64::from(value))
        }
        Control::Setpoint { .. } => CommandOutcome::NonFiniteSetpoint,
        Control::Bitstring { value, .. } => CommandOutcome::Write(f64::from(value)),
    }
}

/// Decode a control-direction ASDU body into a [`Control`].
///
/// The receive gate has already peeled the 12-byte APCI + ASDU head; `body`
/// is `IOA(3)` plus the type-specific element. Structural rejections (wrong
/// VSQ, short body) return `None` so the caller keeps its "malformed ⇒ drop"
/// posture; a syntactically fine but semantically illegal double-command
/// qualifier is surfaced as `on: None` instead of being silently mapped onto
/// a state, because the caller must answer negatively rather than write.
///
/// Element sizes per IEC 60870-5-101 §7.2.6 (single information object, no
/// SQ packing): 45/46/47 → IOA(3)+qualifier(1); 48/49/50 → IOA(3)+value+QOS(1)
/// where the value is i16 / i16 / f32; 51 → IOA(3)+BSI(4) with **no** QOS.
/// Lengths are compared exactly, so a truncated or over-long body is refused
/// rather than read past its end.
#[must_use]
pub fn decode_control(p: &CmdPeel) -> Option<Control> {
    // Every executed command shape here carries exactly one information
    // object and no SQ packing (SQ = bit 7 of VSQ). The IOA is 3 bytes and
    // `ioa_at` indexes them unconditionally, so the length gate precedes it.
    if p.vsq != VSQ_SINGLE || p.body.len() < 3 {
        return None;
    }
    let ioa = ioa_at(&p.body);
    match p.ti {
        // Three shapes carry a single qualifier byte after the IOA; the length
        // is checked exactly so an over-long body (a miscounted VSQ, or a
        // different type wearing this TI) is refused instead of misread.
        TI_C_SC | TI_C_DC | TI_C_RC if p.body.len() == 4 => {
            let q = p.body[3];
            let select = q & 0b1000_0000 != 0;
            Some(match p.ti {
                TI_C_SC => Control::Single {
                    ioa,
                    select,
                    on: q & 0b0000_0001 != 0,
                },
                // DCS: 1 = "on" is not selected -> off, 2 = on; 0/3 = undefined.
                TI_C_DC => Control::Double {
                    ioa,
                    select,
                    on: match q & 0b0000_0011 {
                        1 => Some(false),
                        2 => Some(true),
                        _ => None,
                    },
                },
                // RCS: 1 = decrease, 2 = increase; 0 = "not allowed",
                // 3 = invalid — both refused by the caller.
                _ => Control::Step {
                    ioa,
                    select,
                    up: match q & 0b0000_0011 {
                        1 => Some(false),
                        2 => Some(true),
                        _ => None,
                    },
                },
            })
        }
        TI_C_SC | TI_C_DC | TI_C_RC => None,
        TI_C_SE_NA => {
            // IOA(3) + NVA(2) + QOS(1) = 6 body bytes.
            if p.body.len() != 6 {
                return None;
            }
            Some(Control::SetpointNormalized {
                ioa,
                select: p.body[5] & 0b1000_0000 != 0,
                nva: i16::from_le_bytes(p.body[3..5].try_into().ok()?),
            })
        }
        TI_C_SE_NB => {
            if p.body.len() != 6 {
                return None;
            }
            Some(Control::SetpointScaled {
                ioa,
                select: p.body[5] & 0b1000_0000 != 0,
                sva: i16::from_le_bytes(p.body[3..5].try_into().ok()?),
            })
        }
        TI_C_SE_NC => {
            // IOA(3) + short float(4) + QOS(1) = 8 body bytes.
            if p.body.len() != 8 {
                return None;
            }
            let value = f32::from_le_bytes(p.body[3..7].try_into().ok()?);
            Some(Control::Setpoint {
                ioa,
                select: p.body[7] & 0b1000_0000 != 0,
                value,
            })
        }
        TI_C_BO => {
            // IOA(3) + BSI(4) = 7 body bytes. No qualifier byte exists at all.
            if p.body.len() != 7 {
                return None;
            }
            Some(Control::Bitstring {
                ioa,
                value: u32::from_le_bytes(p.body[3..7].try_into().ok()?),
            })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::iec104::link::{parse_apci, FrameType};

    // ------------------------------------------------------------------
    // Group 1 — golden monitored frame (single point @ ioa=1, ca=1, cot=3)
    // ------------------------------------------------------------------

    /// Wire-exact assembly derived from the blueprint packed-frame layout
    /// (APCI 6 + ASDU head 6 + IOA 3 + SIQ 1 = 16 bytes, L=0x0E):
    /// `68 0E [ss ss] [rr rr] 01 01 03 00 01 00 01 00 00 01`.
    #[test]
    fn monitored_golden_frame_single_point() {
        let mut seq = SeqState {
            ssn: 6,
            rsn: 4,
            ..SeqState::default()
        };
        let frame = link::stamp_and_finish(
            &mut seq,
            assemble_monitored(TI_M_SP_NA, COT_SPONTANEOUS, 1, 1, &[0x01]),
        );

        assert_eq!(
            frame,
            vec![
                0x68, 0x0E, 0x06, 0x00, 0x04, 0x00, 0x01, 0x01, 0x03, 0x00, 0x01, 0x00, 0x01, 0x00,
                0x00, 0x01
            ],
            "golden sample bytes must match the wire contract"
        );
        // Control bytes were stamped, not left as placeholders.
        assert_eq!(seq.ssn, 8, "sending one frame advances ssn by 2");
        assert_eq!(seq.rsn, 4, "stamping must not touch our N(R)");
        assert_eq!(
            parse_apci(&frame),
            Ok(FrameType::I {
                send_seq: 3,
                recv_seq: 2
            }),
            "the produced frame parses back to unshifted 3/2"
        );
    }

    /// Element length must equal 16 - 6 - 6 - 3 for each known type so callers
    /// can trust the L byte; spot-checked across the six monitored types.
    #[test]
    fn monitored_frame_length_covers_every_element_size() {
        let mut seq = SeqState::default();
        for (ti, elem_len) in [
            (TI_M_SP_NA, 1usize),
            (TI_M_DP_NA, 1),
            (TI_M_ST_NA, 2),
            (TI_M_ME_NA, 3),
            (TI_M_ME_NB, 3),
            (TI_M_ME_NC, 5),
        ] {
            let frame = link::stamp_and_finish(
                &mut seq,
                assemble_monitored(ti, COT_INTERROGATED, 1, 250, &vec![0u8; elem_len]),
            );
            assert_eq!(frame.len(), 6 + 6 + 3 + elem_len, "ti={ti}");
            assert_eq!(
                usize::from(frame[1]),
                frame.len() - 2,
                "L byte consistency, ti={ti}"
            );
        }
    }

    // ------------------------------------------------------------------
    // Group 2 — element encodings, boundary behaviour
    // ------------------------------------------------------------------

    #[test]
    fn qds_is_constant_good_quality() {
        assert_eq!(qds_good(), 0x00);
    }

    /// Non-finite truth values must encode as SPI=0 (OFF): `NaN != 0.0` is
    /// true, so the naive truthiness test would light the bit for garbage
    /// data. M_ME_NC already collapses non-finite to 0.0 — M_SP must agree.
    #[test]
    fn m_sp_non_finite_values_encode_spi_clear() {
        assert_eq!(
            encode_element(TI_M_SP_NA, f64::NAN),
            vec![0x00],
            "NaN must not encode as SPI=1"
        );
        assert_eq!(encode_element(TI_M_SP_NA, f64::INFINITY), vec![0x00]);
        assert_eq!(encode_element(TI_M_SP_NA, f64::NEG_INFINITY), vec![0x00]);
        // Finite semantics unchanged: any non-zero is ON, zero is OFF.
        assert_eq!(encode_element(TI_M_SP_NA, 42.5), vec![0x01]);
        assert_eq!(encode_element(TI_M_SP_NA, 0.0), vec![0x00]);
    }

    /// Boundary table per plan test list: NVA rounding/saturation, VTI clamp +
    /// sign masking, SVA clamp, exact f32 pass-through, bool/double thresholds.
    #[test]
    fn element_encoding_boundaries_by_type() {
        // M_SP_NA: SPI bit from truthiness.
        assert_eq!(encode_element(TI_M_SP_NA, 42.5), vec![0x01]);
        assert_eq!(encode_element(TI_M_SP_NA, 0.0), vec![0x00]);

        // M_DP_NA: DPI = value & 3 (negative saturates to indeterminate-free 0).
        assert_eq!(encode_element(TI_M_DP_NA, 2.7), vec![0x02]);
        assert_eq!(encode_element(TI_M_DP_NA, 3.9), vec![0x03]);
        assert_eq!(encode_element(TI_M_DP_NA, -5.0), vec![0x00]);

        // M_ST_NA: rounded, clamped to int7 range, transient bit left clear.
        assert_eq!(encode_element(TI_M_ST_NA, 65.0), vec![63, qds_good()]);
        assert_eq!(encode_element(TI_M_ST_NA, 12.6), vec![13, qds_good()]);
        assert_eq!(
            encode_element(TI_M_ST_NA, -70.0),
            vec![64, qds_good()],
            "-64 masked into 7 bits"
        );

        // M_ME_NA: round-half-away-from-zero normalization [-1,1]*32767.
        assert_eq!(
            encode_element(TI_M_ME_NA, 1.0),
            vec![0xFF, 0x7F, qds_good()]
        );
        assert_eq!(
            encode_element(TI_M_ME_NA, 0.5),
            vec![0x00, 0x40, qds_good()],
            "16383.5 rounds up"
        );
        assert_eq!(
            encode_element(TI_M_ME_NA, -1.0),
            vec![0x01, 0x80, qds_good()]
        );
        assert_eq!(
            encode_element(TI_M_ME_NA, 0.0),
            vec![0x00, 0x00, qds_good()]
        );

        // M_ME_NB: integer scaling with i16 clamping.
        assert_eq!(
            encode_element(TI_M_ME_NB, 123.4),
            vec![0x7B, 0x00, qds_good()]
        );
        assert_eq!(
            encode_element(TI_M_ME_NB, 40_000.0),
            vec![0xFF, 0x7F, qds_good()],
            "clamped to 32767"
        );
        assert_eq!(
            encode_element(TI_M_ME_NB, -40_000.0),
            vec![0x00, 0x80, qds_good()],
            "clamped to -32768"
        );

        // M_ME_NC: exact f32 pass-through, non-finite collapses to 0.0.
        let mut exact = 42.5f32.to_le_bytes().to_vec();
        exact.push(qds_good());
        assert_eq!(encode_element(TI_M_ME_NC, 42.5), exact);

        let mut nan_wire = 0.0f32.to_le_bytes().to_vec();
        nan_wire.push(qds_good());
        assert_eq!(
            encode_element(TI_M_ME_NC, f64::NAN),
            nan_wire,
            "NaN must not leak onto the wire"
        );

        // Unknown TI: mapping layer guarantees the six legal values; anything
        // else encodes to nothing rather than a malformed frame.
        assert!(encode_element(99, 1.0).is_empty());
    }

    // ------------------------------------------------------------------
    // Group 3 — CP56Time2a known instants
    // ------------------------------------------------------------------

    /// 2026-08-27T12:34:56.789Z (Thursday): ms field = 56*1000+789 = 56789,
    /// min=34, hour=12, dow=4, day=27, month=8, year=26.
    #[test]
    fn cp56_known_instant_matches_vector() {
        // 20692 days * 86400e3 + (12*3600+34*60+56)*1000 + 789.
        let t = 1_787_834_096_789_i64;
        let ms = 56_789_u16;
        assert_eq!(
            encode_cp56(t, false),
            [
                (ms & 0xFF) as u8,
                (ms >> 8) as u8,
                34,
                12,
                (4 << 5) | 27,
                8,
                26,
            ]
        );
    }

    /// IV may only stain the minute byte's MSB — every other byte identical.
    #[test]
    fn cp56_iv_flag_taints_only_minute_msb() {
        let clean = encode_cp56(1_787_834_096_789, false);
        let invalid = encode_cp56(1_787_834_096_789, true);
        assert_eq!(invalid[2], 34 | 0x80);
        for (idx, (a, b)) in clean.iter().zip(invalid.iter()).enumerate() {
            if idx != 2 {
                assert_eq!(a, b, "byte {idx} must be untouched by IV");
            }
        }
    }

    /// Leap-day sanity for the hand-written civil-from-days: 2024-02-29T00Z
    /// (Thursday) encodes as dow=4, day=29, month=2, year=24, zeros elsewhere.
    #[test]
    fn cp56_handles_leap_day_without_chrono() {
        assert_eq!(
            encode_cp56(1_709_164_800_000, false),
            [0, 0, 0, 0, (4 << 5) | 29, 2, 24]
        );
    }

    /// The ISO weekday covers every day of the week, not just the lucky
    /// Thursday(s): the seven days starting at the Unix epoch are
    /// Thu..Wed → ISO numbers 4,5,6,7,1,2,3 (epoch-day seam included).
    #[test]
    fn cp56_weekday_matrix_across_the_whole_week() {
        // 1970-01-01 (Thu) .. 1970-01-07 (Wed).
        let iso_numbers = [4u8, 5, 6, 7, 1, 2, 3];
        for (k, iso) in iso_numbers.iter().enumerate() {
            let wire = encode_cp56(i64::try_from(k).unwrap() * 86_400_000, false);
            assert_eq!(wire[4], (*iso << 5) | (k as u8 + 1), "epoch day {k}");
            assert_eq!(wire[5], 1, "January");
            // The 7-bit year field wraps modulo 128 around 2000 (blueprint
            // parity), so pre-millennium years read back as 256k offsets:
            // 1970 → (-30) mod 128 = 98.
            assert_eq!(wire[6], 98, "year 1970 == -30 mod 128");
        }
    }

    // ------------------------------------------------------------------
    // Group 4 — peel / check gates / response echo
    // ------------------------------------------------------------------

    /// Build a command-direction frame with plausible (placeholder) APCI.
    fn cmd_frame(ti: u8, vsq: u8, cot_byte: u8, ca: u16, body: &[u8]) -> Vec<u8> {
        let mut f = vec![
            link::START,
            0,
            0xAA,
            0xBB,
            0x10,
            0x00,
            ti,
            vsq,
            cot_byte,
            0x00,
        ];
        f.extend_from_slice(&ca.to_le_bytes());
        f.extend_from_slice(body);
        f[1] = (f.len() - 2) as u8;
        f
    }

    fn gi_frame(vsq: u8, qoi: Option<u8>) -> Vec<u8> {
        // C_IC_NA_1 object = 3-byte IOA (fixed 0) + 1-byte QOI.
        let mut body = vec![0u8, 0, 0];
        body.extend(qoi.map(|q| vec![q]).unwrap_or_default());
        cmd_frame(TI_C_IC, vsq, COT_ACTIVATION, 1, &body)
    }

    fn cs_frame(vsq: u8, cot_byte: u8, ioa: u32, cp56: &[u8; 7]) -> Vec<u8> {
        let ioa_bytes = ioa.to_le_bytes();
        let mut body = ioa_bytes[..3].to_vec();
        body.extend_from_slice(cp56);
        cmd_frame(TI_C_CS, vsq, cot_byte, 1, &body)
    }

    /// Header fields land in the right slots: masked COT plus split neg/test
    /// flags, LE CA, and the exact body slice starting after the 12-byte head.
    /// Control decode: the seven executed shapes, byte-exact.
    #[test]
    fn decode_control_covers_the_executed_types() {
        // C_SC_NA_1: IOA=11 + SCO (bit7 S/E, bit0 SCS).
        let sc = cmd_frame(TI_C_SC, 0x01, COT_ACTIVATION, 1, &[11, 0, 0, 0x01]);
        assert_eq!(
            decode_control(&peel(&sc).unwrap()),
            Some(Control::Single {
                ioa: 11,
                select: false,
                on: true,
            })
        );
        let sc_sel = cmd_frame(TI_C_SC, 0x01, COT_ACTIVATION, 1, &[11, 0, 0, 0x80]);
        assert_eq!(
            decode_control(&peel(&sc_sel).unwrap()),
            Some(Control::Single {
                ioa: 11,
                select: true,
                on: false,
            })
        );

        // C_DC_NA_1: DCS 2 = on, 1 = off, 0/3 undefined (surfaced as None).
        let dc_on = cmd_frame(TI_C_DC, 0x01, COT_ACTIVATION, 1, &[15, 0, 0, 0x02]);
        assert_eq!(
            decode_control(&peel(&dc_on).unwrap()),
            Some(Control::Double {
                ioa: 15,
                select: false,
                on: Some(true),
            })
        );
        let dc_bad = cmd_frame(TI_C_DC, 0x01, COT_ACTIVATION, 1, &[15, 0, 0, 0x03]);
        assert_eq!(
            decode_control(&peel(&dc_bad).unwrap()),
            Some(Control::Double {
                ioa: 15,
                select: false,
                on: None,
            })
        );

        // C_RC_NA_1: a regulating step is a *direction*. RCO bit7 = S/E,
        // bits0-1 = RCS (1 = decrease, 2 = increase, 0/3 undefined).
        let rc_up = cmd_frame(TI_C_RC, 0x01, COT_ACTIVATION, 1, &[17, 0, 0, 0x02]);
        assert_eq!(
            decode_control(&peel(&rc_up).unwrap()),
            Some(Control::Step {
                ioa: 17,
                select: false,
                up: Some(true),
            })
        );
        let rc_down = cmd_frame(TI_C_RC, 0x01, COT_ACTIVATION, 1, &[17, 0, 0, 0x01]);
        assert_eq!(
            decode_control(&peel(&rc_down).unwrap()),
            Some(Control::Step {
                ioa: 17,
                select: false,
                up: Some(false),
            })
        );
        // RCS 0 ("not allowed") and 3 ("invalid") surface as None, like DCS.
        for bad in [0x00u8, 0x03] {
            let f = cmd_frame(TI_C_RC, 0x01, COT_ACTIVATION, 1, &[17, 0, 0, bad]);
            assert_eq!(
                decode_control(&peel(&f).unwrap()),
                Some(Control::Step {
                    ioa: 17,
                    select: false,
                    up: None
                }),
                "RCS {bad} must reach the caller as undefined, not as a direction"
            );
        }

        // C_SE_NA_1 / C_SE_NB_1: IOA(3) + i16 LE + QOS(1).
        let na = cmd_frame(
            TI_C_SE_NA,
            0x01,
            COT_ACTIVATION,
            1,
            &[18, 0, 0, 0x2E, 0xFB, 0x00],
        );
        assert_eq!(
            decode_control(&peel(&na).unwrap()),
            Some(Control::SetpointNormalized {
                ioa: 18,
                select: false,
                nva: -1234,
            }),
            "0xFB2E LE = -1234"
        );
        let na_sel = cmd_frame(
            TI_C_SE_NA,
            0x01,
            COT_ACTIVATION,
            1,
            &[18, 0, 0, 0x00, 0x40, 0x80],
        );
        assert_eq!(
            decode_control(&peel(&na_sel).unwrap()),
            Some(Control::SetpointNormalized {
                ioa: 18,
                select: true,
                nva: 16384,
            }),
            "QOS bit7 is the select flag; QL lives in bits0-6"
        );
        let nb = cmd_frame(
            TI_C_SE_NB,
            0x01,
            COT_ACTIVATION,
            1,
            &[19, 0, 0, 0x64, 0x00, 0x00],
        );
        assert_eq!(
            decode_control(&peel(&nb).unwrap()),
            Some(Control::SetpointScaled {
                ioa: 19,
                select: false,
                sva: 100,
            })
        );

        // C_BO_NA_1: IOA(3) + BSI(4), **no** qualifier byte ⇒ never a select.
        let bo = cmd_frame(
            TI_C_BO,
            0x01,
            COT_ACTIVATION,
            1,
            &[20, 0, 0, 0x78, 0x56, 0x34, 0x12],
        );
        assert_eq!(
            decode_control(&peel(&bo).unwrap()),
            Some(Control::Bitstring {
                ioa: 20,
                value: 0x1234_5678,
            })
        );
        let bo = peel(&cmd_frame(
            TI_C_BO,
            0x01,
            COT_ACTIVATION,
            1,
            &[20, 0, 0, 1, 0, 0, 0],
        ))
        .unwrap();
        assert!(
            !decode_control(&bo).unwrap().select(),
            "C_BO_NA_1 has no S/E bit — reading spare bits as one would swallow writes"
        );

        // C_SE_NC_1: IOA=12 + f32 LE + QOS.
        let mut body = vec![12, 0, 0];
        body.extend_from_slice(&12.5f32.to_le_bytes());
        body.push(0x00);
        let se = cmd_frame(TI_C_SE_NC, 0x01, COT_ACTIVATION, 1, &body);
        assert_eq!(
            decode_control(&peel(&se).unwrap()),
            Some(Control::Setpoint {
                ioa: 12,
                select: false,
                value: 12.5,
            })
        );
    }

    /// Anything the executor does not implement — or a malformed variant of
    /// something it does — decodes to `None` so the caller keeps its
    /// negative-confirm posture instead of writing.
    #[test]
    fn decode_control_rejects_unsupported_and_malformed() {
        // Unsupported control TI — a time-tagged variant (C_SC_TA_1, 58).
        let bo = cmd_frame(58, 0x01, COT_ACTIVATION, 1, &[1, 0, 0, 0, 0, 0, 0]);
        assert_eq!(decode_control(&peel(&bo).unwrap()), None);
        // SQ packing is not implemented.
        let sq = cmd_frame(TI_C_SC, 0x81, COT_ACTIVATION, 1, &[11, 0, 0, 0x01]);
        assert_eq!(decode_control(&peel(&sq).unwrap()), None);
        // VSQ claiming two objects.
        let two = cmd_frame(TI_C_SC, 0x02, COT_ACTIVATION, 1, &[11, 0, 0, 0x01]);
        assert_eq!(decode_control(&peel(&two).unwrap()), None);
        // Single command without its SCO byte.
        let thin = cmd_frame(TI_C_SC, 0x01, COT_ACTIVATION, 1, &[11, 0, 0]);
        assert_eq!(decode_control(&peel(&thin).unwrap()), None);
        // Over-long qualifier body: the length is checked exactly (IOA+1 byte),
        // so a frame that miscounts its element is refused rather than read as
        // a valid command with trailing garbage.
        let fat_sc = cmd_frame(TI_C_SC, 0x01, COT_ACTIVATION, 1, &[11, 0, 0, 0x01, 0x00]);
        assert_eq!(
            decode_control(&peel(&fat_sc).unwrap()),
            None,
            "C_SC with a 5-byte body must be refused"
        );
        let fat_rc = cmd_frame(TI_C_RC, 0x01, COT_ACTIVATION, 1, &[17, 0, 0, 0x02, 0x00]);
        assert_eq!(
            decode_control(&peel(&fat_rc).unwrap()),
            None,
            "C_RC body must be 4 bytes"
        );
        // Setpoint with a truncated float / missing QOS.
        let short_sp = cmd_frame(TI_C_SE_NC, 0x01, COT_ACTIVATION, 1, &[12, 0, 0, 0x00, 0x00]);
        assert_eq!(decode_control(&peel(&short_sp).unwrap()), None);
        // Normalized/scaled setpoint: exactly IOA(3)+i16(2)+QOS(1).
        for ti in [TI_C_SE_NA, TI_C_SE_NB] {
            assert_eq!(
                decode_control(
                    &peel(&cmd_frame(
                        ti,
                        0x01,
                        COT_ACTIVATION,
                        1,
                        &[18, 0, 0, 0x00, 0x40]
                    ))
                    .unwrap()
                ),
                None,
                "TI {ti} without its QOS byte must be refused"
            );
            assert_eq!(
                decode_control(
                    &peel(&cmd_frame(
                        ti,
                        0x01,
                        COT_ACTIVATION,
                        1,
                        &[18, 0, 0, 0x00, 0x40, 0x00, 0x00]
                    ))
                    .unwrap()
                ),
                None,
                "TI {ti} with a trailing extra byte must be refused"
            );
        }
        // Bitstring: IOA(3)+BSI(4), and it has no QOS to absorb an extra byte.
        assert_eq!(
            decode_control(
                &peel(&cmd_frame(
                    TI_C_BO,
                    0x01,
                    COT_ACTIVATION,
                    1,
                    &[20, 0, 0, 1, 2, 3]
                ))
                .unwrap()
            ),
            None,
            "C_BO with a 3-byte BSI must be refused"
        );
        assert_eq!(
            decode_control(
                &peel(&cmd_frame(
                    TI_C_BO,
                    0x01,
                    COT_ACTIVATION,
                    1,
                    &[20, 0, 0, 1, 2, 3, 4, 5]
                ))
                .unwrap()
            ),
            None,
            "C_BO with a trailing byte must be refused"
        );
        // Body shorter than the 3-byte IOA itself.
        let stub = cmd_frame(TI_C_SC, 0x01, COT_ACTIVATION, 1, &[11, 0]);
        assert_eq!(decode_control(&peel(&stub).unwrap()), None);
    }

    /// Regulating steps move the position by one and clamp to the VTI range.
    /// A non-finite position restarts from 0 rather than producing NaN.
    #[test]
    fn stepped_value_moves_one_and_clamps_to_vti_range() {
        assert_eq!(stepped_value(0.0, true), 1.0, "increment");
        assert_eq!(stepped_value(0.0, false), -1.0, "decrement");
        assert_eq!(stepped_value(63.0, true), 63.0, "top clamp");
        assert_eq!(stepped_value(-64.0, false), -64.0, "bottom clamp");
        assert_eq!(stepped_value(62.5, true), 63.0, "clamp after +1");
        assert_eq!(stepped_value(f64::NAN, true), 1.0, "NaN restarts at 0");
        assert_eq!(stepped_value(f64::INFINITY, false), -1.0);
    }

    #[test]
    fn peel_maps_header_fields_and_body_range() {
        let frame = cmd_frame(TI_C_CS, 0x01, COT_ACTIVATION | pn::NEG, 0x0102, &[0x07]);
        let p = peel(&frame).expect("well-formed frame peels");
        assert_eq!(p.ti, TI_C_CS);
        assert_eq!(p.vsq, 0x01);
        assert_eq!(p.cot, COT_ACTIVATION, "P/N stripped from cot");
        assert!(p.neg);
        assert!(!p.test);
        assert_eq!(p.ca, 0x0102);
        assert_eq!(p.body, vec![0x07]);
    }

    /// Structural rejections: truncated input, foreign start byte, lying L.
    #[test]
    fn peel_reports_structural_errors() {
        assert_eq!(
            peel(&[link::START, 0x04, 0, 0, 0, 0]),
            Err(AsduError::TooShort)
        );
        assert_eq!(
            peel(&[0x67; 12]),
            Err(AsduError::BadStart(0x67)),
            "wrong start byte is reported with the offender"
        );
        let lying = cmd_frame(TI_C_IC, 0x01, 6, 1, &[20]);
        let mut inconsistent = lying.clone();
        inconsistent[1] = 99; // claims a 101-byte APDU…
        assert_eq!(
            peel(&inconsistent),
            Err(AsduError::LenMismatch { declared: 101 }),
            "declared length = L byte + 2 must match the buffer handed over"
        );
        assert_eq!(peel(&lying).map(|p| p.body), Ok(vec![20]));
    }

    /// E10 strict gate: only station-total GI passes; bad VSQ / alien QOI /
    /// missing QOI report their specific reason and all map onto either an
    /// activation-con answer or the sanctioned pseudo-code.
    #[test]
    fn gi_verdict_is_strict_station_total() {
        assert_eq!(
            check_gi(&peel(&gi_frame(0x01, Some(20))).unwrap()),
            GiVerdict::Accept
        );
        assert_eq!(GiVerdict::Accept.response_cot(), Some(COT_ACTCON));

        assert_eq!(
            check_gi(&peel(&gi_frame(0x02, Some(20))).unwrap()),
            GiVerdict::RejectBadVsq,
            "VSQ != 0x01 rejected even with correct QOI"
        );
        assert_eq!(
            GiVerdict::RejectBadVsq.response_cot(),
            Some(COT_ACTCON | pn::NEG)
        );

        assert_eq!(
            check_gi(&peel(&gi_frame(0x01, Some(21))).unwrap()),
            GiVerdict::RejectBadQoi
        );
        assert_eq!(
            check_gi(&peel(&gi_frame(0x01, None)).unwrap()),
            GiVerdict::RejectBadQoi,
            "missing QOI byte is a QOI violation too"
        );
        assert_eq!(
            GiVerdict::RejectBadQoi.response_cot(),
            Some(COT_ACTCON | pn::NEG)
        );

        assert_eq!(
            check_gi(&peel(&gi_frame(0x85, Some(20))).unwrap()),
            GiVerdict::RejectBadVsq
        );
    }

    /// Clock-sync matrix: acceptance returns the 7 timestamp bytes; VSQ, COT
    /// and IOA violations fire in the blueprint's priority order; malformed
    /// structure (and non-C_SC frames reaching here) answer nothing.
    #[test]
    fn clock_sync_matrix_follows_blueprint_order() {
        let ts = [1u8, 34, 34 | 0x80, 12, 155, 8, 26];

        // Happy path.
        assert_eq!(
            check_clock_sync(&peel(&cs_frame(0x01, COT_ACTIVATION, 0, &ts)).unwrap()),
            CsVerdict::Accept(ts)
        );
        assert_eq!(CsVerdict::Accept(ts).response_cot(), Some(COT_ACTCON));

        // VSQ beats everything downstream.
        assert_eq!(
            check_clock_sync(&peel(&cs_frame(0x02, COT_ACTIVATION, 0, &ts)).unwrap()),
            CsVerdict::RejectBadVsq
        );
        assert_eq!(
            check_clock_sync(&peel(&cs_frame(0x02, COT_ACTIVATION, 99_999, &ts)).unwrap()),
            CsVerdict::RejectBadVsq,
            "priority: VSQ failure is reported even when IOA is wrong too"
        );
        assert_eq!(
            CsVerdict::RejectBadVsq.response_cot(),
            Some(COT_ACTCON | pn::NEG)
        );

        // Non-activation causes get the pseudo-code treatment…
        assert_eq!(
            check_clock_sync(&peel(&cs_frame(0x01, COT_SPONTANEOUS, 0, &ts)).unwrap()),
            CsVerdict::RejectCot(COT_SPONTANEOUS)
        );
        assert_eq!(
            CsVerdict::RejectCot(COT_SPONTANEOUS).response_cot(),
            Some(45 | pn::NEG),
            "COT!=6 answers 45|0x40 like the blueprint UnknownCot arm"
        );

        // …and so does a stray IOA.
        assert_eq!(
            check_clock_sync(&peel(&cs_frame(0x01, COT_ACTIVATION, 5, &ts)).unwrap()),
            CsVerdict::RejectIoaNot0(5)
        );
        assert_eq!(
            CsVerdict::RejectIoaNot0(5).response_cot(),
            Some(47 | pn::NEG),
            "IOA!=0 answers 47|0x40 like the blueprint UnknownIoa arm"
        );

        // Structurally impossible for a clock sync: body shorter than IOA+CP56.
        let stub = cmd_frame(TI_C_CS, 0x01, COT_ACTIVATION, 1, &[0x05]);
        assert_eq!(
            check_clock_sync(&peel(&stub).unwrap()),
            CsVerdict::RejectMalformed,
            "missing CP56 payload drops silently"
        );
        assert_eq!(CsVerdict::RejectMalformed.response_cot(), None);

        // Defense-in-depth when dispatched on the wrong TI.
        let wrong_ti = cmd_frame(45, 0x01, COT_ACTIVATION, 1, &[0u8; 10]);
        assert_eq!(
            check_clock_sync(&peel(&wrong_ti).unwrap()),
            CsVerdict::RejectMalformed,
            "only genuine C_SC frames can be gated as clock sync"
        );
    }

    /// Echo mechanics: stamped control bytes, replaced COT, surviving test bit,
    /// dropped P/N bit, untouched ASDU tail, single ssn advance per call.
    #[test]
    fn response_echo_preserves_test_bit_and_advances_ssn() {
        let recv = cmd_frame(TI_C_CS, 0x01, COT_ACTIVATION, 1, &[0u8; 10]);
        let mut test_recv = recv.clone();
        test_recv[8] = COT_ACTIVATION | pn::NEG | 0x80; // neg AND test set inbound
        test_recv[1] = (test_recv.len() - 2) as u8;

        let mut seq = SeqState {
            ssn: 6,
            rsn: 4,
            ..SeqState::default()
        };
        let out =
            build_response_echo(&test_recv, COT_ACTCON, &mut seq).expect("command frame echoes");

        assert_eq!(&out[..2], &[link::START, test_recv[1]], "start/L untouched");
        assert_eq!(
            &out[2..6],
            &[0x06, 0x00, 0x04, 0x00],
            "stamped with seeded seq"
        );
        assert_eq!(seq.ssn, 8, "one frame sent, ssn advanced exactly once");
        assert_eq!(out[8], COT_ACTCON | 0x80, "override + kept test bit");
        assert_eq!(out[8] & pn::NEG, 0, "inbound P/N bit must NOT leak through");
        assert_eq!(&out[9..], &recv[9..], "rest of the ASDU copies verbatim");
        assert_eq!(
            parse_apci(&out),
            Ok(FrameType::I {
                send_seq: 3,
                recv_seq: 2
            })
        );
    }

    /// Frames that cannot host a COT byte yield `None` instead of panicking;
    /// negative-confirm overrides never inherit from inbound P/N alone.
    #[test]
    fn response_echo_rejects_unusable_frames() {
        let mut seq = SeqState::default();
        assert!(build_response_echo(&[], COT_ACTCON, &mut seq).is_none());
        assert!(
            build_response_echo(&[link::START, 0x04, 0x0B, 0, 0, 0], COT_ACTCON, &mut seq)
                .is_none(),
            "U-frames have no ASDU to echo"
        );
        assert!(build_response_echo(&[0x67; 14], COT_ACTCON, &mut seq).is_none());

        // Below the 12-byte floor: APCI plus a truncated ASDU head has no
        // object slot a master could parse back — echoing it would corrupt
        // the peer's stream instead of answering it. L stays consistent in
        // both fixtures (L+2 == len) so the floor is the only failing
        // condition under test.
        let short10 = [
            link::START,
            0x08,
            0x00,
            0x00,
            0x00,
            0x00,
            TI_C_CS,
            0x01,
            0x06,
            0x00,
        ];
        assert!(
            build_response_echo(&short10, COT_ACTCON, &mut seq).is_none(),
            "10 bytes is shorter than APCI+ASDU head"
        );
        let short11 = [
            link::START,
            0x09,
            0x00,
            0x00,
            0x00,
            0x00,
            TI_C_CS,
            0x01,
            0x06,
            0x00,
            0x01,
        ];
        assert!(
            build_response_echo(&short11, COT_ACTCON, &mut seq).is_none(),
            "11 bytes is shorter than APCI+ASDU head"
        );

        // L self-consistency: the length byte must count the whole frame
        // (L + 2 == len). Over- and under-declaring both poison reassembly
        // on the master side, so both are refused instead of echoed.
        let mut fat = cmd_frame(TI_C_CS, 0x01, COT_ACTIVATION, 1, &[0u8; 10]);
        fat[1] += 1; // declares one byte more than present
        assert!(
            build_response_echo(&fat, COT_ACTCON, &mut seq).is_none(),
            "oversized L must not echo"
        );
        let mut thin = cmd_frame(TI_C_CS, 0x01, COT_ACTIVATION, 1, &[0u8; 10]);
        thin[1] -= 1; // declares one byte less than present
        assert!(
            build_response_echo(&thin, COT_ACTCON, &mut seq).is_none(),
            "undersized L must not echo"
        );

        // Gating round-trip: a valid GI echoes back as ActCon with intact body;
        // only the COT slot differs from the inbound frame (6 → 7).
        let gi = gi_frame(0x01, Some(20));
        let echoed = build_response_echo(&gi, COT_ACTCON, &mut seq).expect("GI echoes");
        assert_eq!(&echoed[6..8], &gi[6..8], "TI/VSQ copied verbatim");
        assert_eq!(echoed[8], COT_ACTCON);
        assert_eq!(&echoed[9..], &gi[9..], "rest of the ASDU copies verbatim");
    }

    // ------------------------------------------------------------------
    // Group — apply_control / monitor_ti (the gate shared by 104 and 101)
    //
    // Both companions route their command arms through these two, so the
    // value mapping and the type pairing are tested once, directly, rather
    // than relying on each protocol's e2e to cover the same table.
    // ------------------------------------------------------------------

    /// The seven command shapes each own exactly one monitored type; a
    /// mismatch is what lets a double command land on a single-point IOA.
    #[test]
    fn monitor_ti_pairs_each_command_with_one_monitored_type() {
        let cases = [
            (
                Control::Single {
                    ioa: 1,
                    select: false,
                    on: true,
                },
                TI_M_SP_NA,
            ),
            (
                Control::Double {
                    ioa: 1,
                    select: false,
                    on: Some(true),
                },
                TI_M_DP_NA,
            ),
            (
                Control::Step {
                    ioa: 1,
                    select: false,
                    up: Some(true),
                },
                TI_M_ST_NA,
            ),
            (
                Control::SetpointNormalized {
                    ioa: 1,
                    select: false,
                    nva: 0,
                },
                TI_M_ME_NA,
            ),
            (
                Control::SetpointScaled {
                    ioa: 1,
                    select: false,
                    sva: 0,
                },
                TI_M_ME_NB,
            ),
            (
                Control::Setpoint {
                    ioa: 1,
                    select: false,
                    value: 0.0,
                },
                TI_M_ME_NC,
            ),
            (Control::Bitstring { ioa: 1, value: 0 }, TI_M_BO_NA),
        ];
        for (c, want) in cases {
            assert_eq!(c.monitor_ti(), want, "cmd ti {}", c.ti());
        }
    }

    /// Single and double commands land in the form their monitored type
    /// reports: SIQ as 0/1, DPI as 1/2 (never a 0/1 truth bit).
    #[test]
    fn discrete_commands_write_the_monitored_encoding() {
        let on = Control::Single {
            ioa: 1,
            select: false,
            on: true,
        };
        let off = Control::Single {
            ioa: 1,
            select: false,
            on: false,
        };
        assert_eq!(apply_control(on, 0.0), CommandOutcome::Write(1.0));
        assert_eq!(apply_control(off, 9.0), CommandOutcome::Write(0.0));
        let d_on = Control::Double {
            ioa: 1,
            select: false,
            on: Some(true),
        };
        let d_off = Control::Double {
            ioa: 1,
            select: false,
            on: Some(false),
        };
        assert_eq!(
            apply_control(d_on, 0.0),
            CommandOutcome::Write(2.0),
            "DPI on"
        );
        assert_eq!(
            apply_control(d_off, 0.0),
            CommandOutcome::Write(1.0),
            "DPI off"
        );
        // DCS 0/3 stay undefined instead of being coerced to a state.
        let bad = Control::Double {
            ioa: 1,
            select: false,
            on: None,
        };
        assert_eq!(apply_control(bad, 0.0), CommandOutcome::UndefinedState);
    }

    /// A regulating step is relative and clamps to the on-wire VTI range;
    /// RCS 0/3 is refused.
    #[test]
    fn regulating_step_is_relative_and_clamped() {
        let up = Control::Step {
            ioa: 1,
            select: false,
            up: Some(true),
        };
        let down = Control::Step {
            ioa: 1,
            select: false,
            up: Some(false),
        };
        assert_eq!(apply_control(up, 10.0), CommandOutcome::Write(11.0));
        assert_eq!(apply_control(down, 10.0), CommandOutcome::Write(9.0));
        assert_eq!(
            apply_control(up, 63.0),
            CommandOutcome::Write(63.0),
            "clamps high"
        );
        assert_eq!(
            apply_control(down, -64.0),
            CommandOutcome::Write(-64.0),
            "clamps low"
        );
        // A non-finite present value has no sensible neighbour: start at 0.
        assert_eq!(apply_control(up, f64::NAN), CommandOutcome::Write(1.0));
        let bad = Control::Step {
            ioa: 1,
            select: false,
            up: None,
        };
        assert_eq!(apply_control(bad, 0.0), CommandOutcome::UndefinedState);
    }

    /// The three setpoint shapes write what the monitor direction reads back;
    /// a non-finite short float is refused rather than leaking onto the wire.
    #[test]
    fn setpoints_round_trip_and_non_finite_is_refused() {
        let na = Control::SetpointNormalized {
            ioa: 1,
            select: false,
            nva: 16_384,
        };
        assert_eq!(
            apply_control(na, 0.0),
            CommandOutcome::Write(16_384.0 / 32_767.0)
        );
        let nb = Control::SetpointScaled {
            ioa: 1,
            select: false,
            sva: -7,
        };
        assert_eq!(apply_control(nb, 0.0), CommandOutcome::Write(-7.0));
        let nc = Control::Setpoint {
            ioa: 1,
            select: false,
            value: 12.5,
        };
        assert_eq!(apply_control(nc, 0.0), CommandOutcome::Write(12.5));
        for bad_val in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let c = Control::Setpoint {
                ioa: 1,
                select: false,
                value: bad_val,
            };
            assert_eq!(
                apply_control(c, 0.0),
                CommandOutcome::NonFiniteSetpoint,
                "{bad_val}"
            );
        }
    }

    /// Every u32 pattern is exact in f64, so a bitstring command round-trips
    /// bit-for-bit. `C_BO_NA_1` carries no S/E bit, so it never reports select.
    #[test]
    fn bitstring_writes_exactly_and_is_execute_only() {
        for bits in [0u32, 1, 0x9234_56F8, u32::MAX] {
            let c = Control::Bitstring {
                ioa: 1,
                value: bits,
            };
            assert_eq!(
                apply_control(c, 99.0),
                CommandOutcome::Write(f64::from(bits))
            );
            assert!(!c.select(), "C_BO has no S/E bit");
        }
    }

    /// A select carries the same element as its execute, so the mapped value
    /// is identical: `apply_control` ignores the S/E flag on purpose, leaving
    /// the select bookkeeping to each protocol gate.
    #[test]
    fn apply_control_ignores_the_select_flag() {
        let sel = Control::Single {
            ioa: 1,
            select: true,
            on: true,
        };
        let exe = Control::Single {
            ioa: 1,
            select: false,
            on: true,
        };
        assert_eq!(apply_control(sel, 0.0), apply_control(exe, 0.0));
        assert!(sel.select() && !exe.select());
    }

    #[test]
    fn sequence_frame_packs_elements_under_one_ioa() {
        let mut elements = Vec::new();
        for value in [1.0f32, 2.0, 3.0] {
            elements.extend_from_slice(&value.to_le_bytes());
            elements.push(qds_good());
        }
        let frame = assemble_monitored_sequence(TI_M_ME_NC, COT_SPONTANEOUS, 1, 10, 3, &elements);

        // [start, L, control*4, TI, VSQ, COT, OA, CA*2, IOA*3, elements*3]
        assert_eq!(frame[0], link::START);
        assert_eq!(usize::from(frame[1]) + 2, 15 + elements.len());
        assert_eq!(frame[6], TI_M_ME_NC);
        assert_eq!(frame[7], 0x80 | 3, "SQ bit plus the object count");
        assert_eq!(frame[8], COT_SPONTANEOUS);
        assert_eq!(
            &frame[12..15],
            &[10, 0, 0],
            "only the first IOA is on the wire"
        );
        assert_eq!(&frame[15..], elements.as_slice());

        let mut seq = SeqState::default();
        let stamped = link::stamp_and_finish(&mut seq, frame);
        let peeled = peel(&stamped).expect("sequence frame parses");
        assert_eq!(peeled.vsq, 0x80 | 3);
        assert_eq!(peeled.body.len(), 3 + elements.len());
    }

    #[test]
    fn sequence_capacity_is_bounded_by_the_apdu_length() {
        assert_eq!(
            sequence_capacity(1),
            127,
            "VSQ caps the count before APDU does"
        );
        assert_eq!(sequence_capacity(5), 48, "(255 - 15) / 5 = 48 elements");
        assert_eq!(sequence_capacity(4), 60);
    }
}
