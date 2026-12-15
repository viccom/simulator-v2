// Adapted from the simulator v1 project (MIT OR Apache-2.0) Copyright (c) 2026 viccom — /home/ncpe/iot-git/simulator

//! V3 frame header + CMD-frame codec (GB/T 26865.2-2011, wire facts from
//! the plan's fact sheet).
//!
//! All fields are big-endian. The 20-byte header is
//! `SYNC(2) SIZE(2) IDCODE(8, ASCII NUL-padded) SOC(4) FRACSEC(4)`;
//! `SIZE` counts the whole frame including the trailing 2-byte CRC. The
//! CMD frame is exactly the header plus `CMD(2) CRC(2)` = 24 bytes.
//!
//! `SYNC = 0xAA << 8 | frame_type << 4 | version`; with version 3 (V3)
//! the four words are DATA=0xAA03, CFG-1=0xAA23, CFG-2=0xAA33, CMD=0xAA43.

use super::crc16::crc16;

/// Fixed on-wire length of the IDCODE field (ASCII, NUL-padded).
pub const IDCODE_LEN: usize = 8;

/// Fixed on-wire length of the V3 frame header.
pub const HEADER_SIZE: usize = 20;

/// Fixed on-wire length of a V3 CMD frame: header + CMD(2) + CRC(2).
/// Equals the wire SIZE every CMD frame must declare and occupy.
pub const CMD_FRAME_SIZE: usize = 24;

/// The four V3 frame types distinguished by the SYNC word.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameKind {
    Data,
    Cfg1,
    Cfg2,
    Cmd,
}

/// SYNC word a V3 frame of this kind starts with
/// (`0xAA << 8 | type << 4 | version`, version nibble fixed at 3).
pub fn sync_word(kind: FrameKind) -> u16 {
    match kind {
        FrameKind::Data => 0xAA03,
        FrameKind::Cfg1 => 0xAA23,
        FrameKind::Cfg2 => 0xAA33,
        FrameKind::Cmd => 0xAA43,
    }
}

/// Inverse of [`sync_word`] for the four V3 words; anything else (other
/// frame types, other versions, garbage) yields `None`.
// Bin-dead: the two inbound paths each match their ONE expected word via
// `sync_word(kind)` comparisons (`parse_cmd` the CMD word, `parse_cfg2`
// the CFG-2 word), so no runtime caller needs the four-way inverse; the
// codec unit tests exercise it as the SYNC table's round-trip proof.
#[allow(dead_code)]
pub fn parse_sync(sync: u16) -> Option<FrameKind> {
    match sync {
        0xAA03 => Some(FrameKind::Data),
        0xAA23 => Some(FrameKind::Cfg1),
        0xAA33 => Some(FrameKind::Cfg2),
        0xAA43 => Some(FrameKind::Cmd),
        _ => None,
    }
}

/// Append the 20-byte V3 header to `buf` for a frame that will occupy
/// `size` bytes in total (SIZE counts header + body + CRC).
///
/// `idcode` is copied into the fixed 8-byte field, truncated after 8
/// bytes and NUL-padded; callers own the ≤8-ASCII validation (the config
/// layer enforces it before any frame is built).
pub fn push_header(
    buf: &mut Vec<u8>,
    kind: FrameKind,
    idcode: &str,
    soc: u32,
    fracsec: u32,
    size: u16,
) {
    buf.reserve(HEADER_SIZE);
    buf.extend_from_slice(&sync_word(kind).to_be_bytes());
    buf.extend_from_slice(&size.to_be_bytes());
    let id = idcode.as_bytes();
    for i in 0..IDCODE_LEN {
        buf.push(id.get(i).copied().unwrap_or(0));
    }
    buf.extend_from_slice(&soc.to_be_bytes());
    buf.extend_from_slice(&fracsec.to_be_bytes());
}

/// Append the CRC of everything currently in `buf`, big-endian, in place.
pub fn append_crc(buf: &mut Vec<u8>) {
    let crc = crc16(buf);
    buf.extend_from_slice(&crc.to_be_bytes());
}

/// Read the frame's declared total length (the SIZE field) if the buffer
/// is long enough to carry one.
// Bin-dead: only caller is the (also bin-dead) [`verify_crc`]; kept with
// it for the test-side whole-frame checker.
#[allow(dead_code)]
fn declared_size(bytes: &[u8]) -> Option<usize> {
    if bytes.len() < 4 {
        return None;
    }
    Some(u16::from_be_bytes([bytes[2], bytes[3]]) as usize)
}

/// Check a whole received frame: the SIZE field must be self-consistent
/// with the actual length, and the trailing CRC must cover `bytes[0..SIZE-2]`.
/// The SYNC word is deliberately not inspected — DATA/CFG/CMD all share
/// this shape.
// Bin-dead: runtime decoding goes through the strict `parse_cmd` (which
// reports rejection reasons) and outbound frames get their CRC appended;
// this boolean whole-frame checker is the test-side companion used by the
// pmu unit-test modules (the task-5 e2e suite re-implements its own).
#[allow(dead_code)]
pub fn verify_crc(bytes: &[u8]) -> bool {
    let Some(size) = declared_size(bytes) else {
        return false;
    };
    // A frame must at least hold SYNC + SIZE + CRC; anything smaller is
    // malformed regardless of the field contents.
    if size < 6 || size != bytes.len() {
        return false;
    }
    let received = u16::from_be_bytes([bytes[size - 2], bytes[size - 1]]);
    crc16(&bytes[..size - 2]) == received
}

/// A V3 CMD frame decoded off the wire.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CmdFrame {
    pub idcode: String,
    pub soc: u32,
    pub cmd: u16,
}

/// Codec-level rejection reasons. Hand-written `Display` (the crate does
/// not depend on thiserror).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PmuError {
    /// Fewer bytes than even the SYNC+SIZE prefix needs.
    TooShort { have: usize },
    /// SYNC word is not a CMD word (other frame type, other version, junk).
    BadSync { got: u16 },
    /// Declared SIZE and/or actual length disagree with the fixed CMD size.
    BadSize { declared: u16, have: usize },
    /// Trailing CRC does not match the recomputed value.
    BadCrc { computed: u16, received: u16 },
    /// IDCODE field is not 8 NUL-padded ASCII bytes.
    BadIdcode,
}

impl std::fmt::Display for PmuError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PmuError::TooShort { have } => write!(f, "frame too short: {have} bytes"),
            PmuError::BadSync { got } => write!(f, "bad SYNC word: 0x{got:04X}"),
            PmuError::BadSize { declared, have } => {
                write!(f, "bad SIZE: declares {declared}, frame is {have} bytes")
            }
            PmuError::BadCrc { computed, received } => write!(
                f,
                "CRC mismatch: computed 0x{computed:04X}, received 0x{received:04X}"
            ),
            PmuError::BadIdcode => write!(f, "IDCODE field is not NUL-padded ASCII"),
        }
    }
}

impl std::error::Error for PmuError {}

/// Build a complete 24-byte V3 CMD frame (header + CMD + CRC).
pub fn build_cmd(idcode: &str, soc: u32, cmd: u16) -> Vec<u8> {
    let mut buf = Vec::with_capacity(CMD_FRAME_SIZE);
    push_header(
        &mut buf,
        FrameKind::Cmd,
        idcode,
        soc,
        0,
        CMD_FRAME_SIZE as u16,
    );
    buf.extend_from_slice(&cmd.to_be_bytes());
    append_crc(&mut buf);
    debug_assert_eq!(buf.len(), CMD_FRAME_SIZE);
    buf
}

/// Strictly parse a 24-byte V3 CMD frame: exact length and declared SIZE,
/// CMD SYNC word, CRC re-verification, ASCII IDCODE.
///
/// Check order is diagnostic-first: a buffer too short to carry SYNC+SIZE
/// reports [`PmuError::TooShort`]; a readable but foreign SYNC word
/// (e.g. a V2 `0xAA42` master) reports [`PmuError::BadSync`] before size
/// and CRC are even looked at, so the caller can distinguish "wrong
/// protocol version" from "corrupt frame".
pub fn parse_cmd(bytes: &[u8]) -> Result<CmdFrame, PmuError> {
    if bytes.len() < 4 {
        return Err(PmuError::TooShort { have: bytes.len() });
    }
    let sync = u16::from_be_bytes([bytes[0], bytes[1]]);
    if sync != sync_word(FrameKind::Cmd) {
        return Err(PmuError::BadSync { got: sync });
    }
    let declared = u16::from_be_bytes([bytes[2], bytes[3]]);
    if declared != CMD_FRAME_SIZE as u16 || bytes.len() != CMD_FRAME_SIZE {
        return Err(PmuError::BadSize {
            declared,
            have: bytes.len(),
        });
    }
    let received = u16::from_be_bytes([bytes[CMD_FRAME_SIZE - 2], bytes[CMD_FRAME_SIZE - 1]]);
    let computed = crc16(&bytes[..CMD_FRAME_SIZE - 2]);
    if computed != received {
        return Err(PmuError::BadCrc { computed, received });
    }
    let idcode = decode_idcode(&bytes[4..4 + IDCODE_LEN])?;
    let soc = u32::from_be_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]);
    let cmd = u16::from_be_bytes([bytes[20], bytes[21]]);
    Ok(CmdFrame { idcode, soc, cmd })
}

/// Decode the fixed 8-byte IDCODE field: ASCII up to the first NUL, NUL
/// from there on. A high-bit byte, or garbage after the padding started,
/// is [`PmuError::BadIdcode`].
fn decode_idcode(field: &[u8]) -> Result<String, PmuError> {
    let mut out = String::with_capacity(field.len());
    let mut padded = false;
    for &b in field {
        if b == 0 {
            padded = true;
        } else if padded || !b.is_ascii() {
            return Err(PmuError::BadIdcode);
        } else {
            out.push(char::from(b));
        }
    }
    Ok(out)
}

/// A master-pushed V3 CFG-2 download frame decoded off the wire — the
/// frame a master sends after the `0x8000` announcement command, normally
/// a clone of this substation's own CFG-1 with the PERIOD overwritten.
///
/// Only the rate-relevant fields are extracted: the channel layout is
/// owned by the local yaml config and never taken from a download. For
/// the single-PMU frames this substation deals with, block 0's PERIOD
/// sits at `len-4` (tail layout `… FNOM(2) PERIOD(2) CRC(2)`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InboundCfg2 {
    pub idcode: String,
    pub soc: u32,
    pub time_base: u32,
    pub num_pmu: u16,
    pub period: u16,
}

/// Smallest structurally valid CFG-2 frame: header(20) + TIME_BASE(4) +
/// NUM_PMU(2) + an empty PMU block's tail (FNOM 2 + PERIOD 2) + CRC(2).
const MIN_CFG2_SIZE: usize = HEADER_SIZE + 4 + 2 + 2 + 2 + 2;

/// Strictly parse a master-pushed CFG-2 frame: CFG-2 SYNC word, SIZE
/// self-consistency, CRC re-verification, ASCII IDCODE, then the fixed
/// CFG prefix fields and the single block's tail PERIOD. Whether the
/// extracted rate is *legal* (period ≠ 0, resulting fps in range,
/// NUM_PMU == 1) is the server's call — the codec only reports structure.
pub fn parse_cfg2(bytes: &[u8]) -> Result<InboundCfg2, PmuError> {
    if bytes.len() < 4 {
        return Err(PmuError::TooShort { have: bytes.len() });
    }
    let sync = u16::from_be_bytes([bytes[0], bytes[1]]);
    if sync != sync_word(FrameKind::Cfg2) {
        return Err(PmuError::BadSync { got: sync });
    }
    let declared = u16::from_be_bytes([bytes[2], bytes[3]]) as usize;
    if declared != bytes.len() || bytes.len() < MIN_CFG2_SIZE {
        return Err(PmuError::BadSize {
            declared: declared as u16,
            have: bytes.len(),
        });
    }
    let received = u16::from_be_bytes([bytes[bytes.len() - 2], bytes[bytes.len() - 1]]);
    let computed = crc16(&bytes[..bytes.len() - 2]);
    if computed != received {
        return Err(PmuError::BadCrc { computed, received });
    }
    let idcode = decode_idcode(&bytes[4..4 + IDCODE_LEN])?;
    let soc = u32::from_be_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]);
    let time_base = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    let num_pmu = u16::from_be_bytes([bytes[24], bytes[25]]);
    let n = bytes.len();
    let period = u16::from_be_bytes([bytes[n - 4], bytes[n - 3]]);
    Ok(InboundCfg2 {
        idcode,
        soc,
        time_base,
        num_pmu,
        period,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // ------------------------------------------------------------------
    // SYNC word table
    // ------------------------------------------------------------------

    /// The four V3 kinds map to their fact-sheet SYNC words and back;
    /// V2 words and other near-misses are not recognized.
    #[test]
    fn sync_words_roundtrip_and_reject_foreign_values() {
        let table = [
            (FrameKind::Data, 0xAA03u16),
            (FrameKind::Cfg1, 0xAA23),
            (FrameKind::Cfg2, 0xAA33),
            (FrameKind::Cmd, 0xAA43),
        ];
        for (kind, word) in table {
            assert_eq!(sync_word(kind), word);
            assert_eq!(parse_sync(word), Some(kind));
        }
        // V2 words (version nibble = 2), a DATA word with junk version,
        // and outright garbage all fail.
        assert_eq!(parse_sync(0xAA42), None);
        assert_eq!(parse_sync(0xAA02), None);
        assert_eq!(parse_sync(0xAA22), None);
        assert_eq!(parse_sync(0xAB43), None);
        assert_eq!(parse_sync(0x0000), None);
    }

    // ------------------------------------------------------------------
    // build_cmd golden frame
    // ------------------------------------------------------------------

    /// The fact-sheet golden sample reproduces byte for byte:
    /// aa43 0018 "0GX00GP1" 67b2c719 00000000 0004 AC08.
    ///
    /// (SOC is 0x67b2C719 as in the fact sheet's V3 sample; the V2 sample
    /// in the same table carries 0x6757DD1D — do not mix them, the CRCs
    /// differ.)
    #[test]
    fn build_cmd_reproduces_golden_v3_frame_byte_for_byte() {
        let frame = build_cmd("0GX00GP1", 0x67B2_C719, 0x0004);
        let expected: [u8; CMD_FRAME_SIZE] = [
            0xAA, 0x43, // SYNC: type CMD, version 3
            0x00, 0x18, // SIZE = 24
            b'0', b'G', b'X', b'0', b'0', b'G', b'P', b'1', // IDCODE
            0x67, 0xB2, 0xC7, 0x19, // SOC
            0x00, 0x00, 0x00, 0x00, // FRACSEC
            0x00, 0x04, // CMD
            0xAC, 0x08, // CRC
        ];
        assert_eq!(frame, expected);
    }

    // ------------------------------------------------------------------
    // parse_cmd roundtrip and rejections
    // ------------------------------------------------------------------

    /// build → parse recovers idcode/soc/cmd for both a full-width and a
    /// short NUL-padded idcode, and the frame passes verify_crc.
    #[test]
    fn cmd_roundtrip_recovers_fields_and_passes_verify() {
        for idcode in ["0GX00GP1", "SIMPMU1"] {
            let frame = build_cmd(idcode, 0x1122_3344, 0x0005);
            assert_eq!(frame.len(), CMD_FRAME_SIZE);
            assert!(verify_crc(&frame));
            let parsed = parse_cmd(&frame).expect("own frame parses");
            assert_eq!(
                parsed,
                CmdFrame {
                    idcode: idcode.to_string(),
                    soc: 0x1122_3344,
                    cmd: 0x0005
                }
            );
        }
    }

    /// One flipped payload bit breaks the CRC → BadCrc with both values.
    #[test]
    fn flipped_bit_is_rejected_by_crc() {
        let mut frame = build_cmd("0GX00GP1", 0x67B2_C719, 0x0004);
        frame[16] ^= 0x01; // inside FRACSEC
        assert!(!verify_crc(&frame));
        assert_eq!(
            parse_cmd(&frame),
            Err(PmuError::BadCrc {
                computed: crc16(&frame[..CMD_FRAME_SIZE - 2]),
                received: 0xAC08
            })
        );
    }

    /// A prefix of a valid frame is rejected: empty/short → TooShort,
    /// a SYNC-bearing prefix with the CMD word already readable but the
    /// body missing → BadSize (declared 24, have less).
    #[test]
    fn truncated_frames_are_rejected() {
        let frame = build_cmd("0GX00GP1", 0x67B2_C719, 0x0004);
        assert_eq!(parse_cmd(&[]), Err(PmuError::TooShort { have: 0 }));
        assert_eq!(parse_cmd(&frame[..3]), Err(PmuError::TooShort { have: 3 }));
        assert_eq!(
            parse_cmd(&frame[..22]),
            Err(PmuError::BadSize {
                declared: CMD_FRAME_SIZE as u16,
                have: 22
            })
        );
        // Oversized input is equally wrong.
        let mut long = frame.clone();
        long.push(0);
        assert_eq!(
            parse_cmd(&long),
            Err(PmuError::BadSize {
                declared: CMD_FRAME_SIZE as u16,
                have: 25
            })
        );
    }

    /// A V2 SYNC word (0xAA42) with a correct CRC over the mutated frame
    /// is rejected as BadSync, isolating the SYNC check from the CRC path.
    #[test]
    fn v2_sync_word_is_rejected_as_bad_sync() {
        let mut frame = build_cmd("0GX00GP1", 0x67B2_C719, 0x0004);
        frame[0] = 0xAA;
        frame[1] = 0x42;
        // Recompute so only the SYNC differs from a legal V3 CMD frame.
        frame.truncate(CMD_FRAME_SIZE - 2);
        append_crc(&mut frame);
        assert_eq!(parse_cmd(&frame), Err(PmuError::BadSync { got: 0xAA42 }));
    }

    /// Non-ASCII bytes inside the IDCODE field, or garbage after the NUL
    /// padding has started, are rejected. (A fully-filled 8-ASCII field
    /// with no NUL at all stays legal — padding only exists to fill
    /// shorter codes, which is why the second case must start from a
    /// 6-char code whose field carries two NULs.)
    #[test]
    fn non_ascii_or_dirty_idcode_padding_is_rejected() {
        let mut frame = build_cmd("SIMPMU1", 1, 0x0004);
        frame[6] = 0xFF; // high-bit byte inside the IDCODE field
        frame.truncate(CMD_FRAME_SIZE - 2);
        append_crc(&mut frame);
        assert_eq!(parse_cmd(&frame), Err(PmuError::BadIdcode));

        let mut frame = build_cmd("SIMPMU", 1, 0x0004); // field: "SIMPMU\0\0"
        frame[11] = b'X'; // byte after the first padding NUL
        frame.truncate(CMD_FRAME_SIZE - 2);
        append_crc(&mut frame);
        assert_eq!(parse_cmd(&frame), Err(PmuError::BadIdcode));
    }

    // ------------------------------------------------------------------
    // push_header / SIZE self-consistency
    // ------------------------------------------------------------------

    /// push_header lays out exactly 20 big-endian bytes: the kind's SYNC
    /// word, the caller's SIZE verbatim, NUL-padded IDCODE, SOC, FRACSEC.
    #[test]
    fn push_header_lays_out_twenty_bytes_verbatim() {
        let mut buf = Vec::new();
        push_header(
            &mut buf,
            FrameKind::Data,
            "SIMPMU1",
            0x0102_0304,
            0x0A0B_0C0D,
            0x0046,
        );
        assert_eq!(buf.len(), HEADER_SIZE);
        assert_eq!(&buf[0..2], &sync_word(FrameKind::Data).to_be_bytes());
        assert_eq!(&buf[2..4], &0x0046u16.to_be_bytes(), "SIZE passes through");
        assert_eq!(&buf[4..12], b"SIMPMU1\0", "IDCODE is NUL-padded");
        assert_eq!(&buf[12..16], &0x0102_0304u32.to_be_bytes());
        assert_eq!(&buf[16..20], &0x0A0B_0C0Du32.to_be_bytes());
        // The emitted SYNC parses back to the same kind.
        assert_eq!(
            parse_sync(u16::from_be_bytes([buf[0], buf[1]])),
            Some(FrameKind::Data)
        );
    }

    /// append_crc leaves a buffer that verify_crc accepts, and verify_crc
    /// refuses shapes whose SIZE field disagrees with the actual length.
    #[test]
    fn append_crc_and_verify_crc_agree_on_size_selfconsistent_frames() {
        let mut buf = Vec::new();
        // header(20) + CMD(2) + CRC(2) = 24 bytes in total.
        push_header(&mut buf, FrameKind::Cfg2, "SIMPMU1", 7, 0, 0x0018);
        buf.extend_from_slice(&0x0005u16.to_be_bytes());
        append_crc(&mut buf);
        assert!(verify_crc(&buf));
        // A flipped CRC byte fails the check.
        let last = buf.len() - 1;
        buf[last] ^= 0x80;
        assert!(!verify_crc(&buf));
        buf[last] ^= 0x80;
        // SIZE says more than what arrived → not self-consistent.
        buf[3] = 0x99;
        assert!(
            !verify_crc(&buf),
            "declared SIZE != actual length must fail"
        );
        // Too short to even carry a SIZE field.
        assert!(!verify_crc(&[0xAA, 0x33]));
        assert!(!verify_crc(&[]));
    }

    // ------------------------------------------------------------------
    // parse_cfg2: master-pushed CFG-2 downloads
    // ------------------------------------------------------------------

    /// NUL-pad a fixed-width ASCII name field (test-side twin of the
    /// config module's private helpers).
    fn push_field(buf: &mut Vec<u8>, text: &str, width: usize) {
        let b = text.as_bytes();
        for i in 0..width {
            buf.push(b.get(i).copied().unwrap_or(0));
        }
    }

    /// A minimal single-PMU CFG-2 download frame (1 phasor, no analogs,
    /// no digitals — 84 bytes, the same layout `build_cfg` emits): the
    /// shape a master pushes after the 0x8000 announcement, cloning the
    /// substation's own CFG-1 with the PERIOD overwritten.
    fn minimal_cfg2(period: u16) -> Vec<u8> {
        let mut buf = Vec::new();
        push_header(&mut buf, FrameKind::Cfg2, "SIMPMU1", 0x0102_0304, 0, 0);
        buf.extend_from_slice(&1_000_000u32.to_be_bytes()); // TIME_BASE
        buf.extend_from_slice(&1u16.to_be_bytes()); // NUM_PMU
        push_field(&mut buf, "SIM-STN", 16);
        push_field(&mut buf, "SIMPMU1", IDCODE_LEN);
        buf.extend_from_slice(&0u16.to_be_bytes()); // FORMAT
        buf.extend_from_slice(&1u16.to_be_bytes()); // PHNMR
        buf.extend_from_slice(&0u16.to_be_bytes()); // ANNMR
        buf.extend_from_slice(&0u16.to_be_bytes()); // DGNMR
        push_field(&mut buf, "Ua", 16); // CHNAM
        buf.extend_from_slice(&1u32.to_be_bytes()); // PHUNIT
        buf.extend_from_slice(&1u16.to_be_bytes()); // FNOM
        buf.extend_from_slice(&period.to_be_bytes()); // PERIOD
        let size = u16::try_from(buf.len() + 2).unwrap();
        buf[2..4].copy_from_slice(&size.to_be_bytes());
        append_crc(&mut buf);
        buf
    }

    /// The download frame parses: idcode/SOC from the header, TIME_BASE
    /// and NUM_PMU from the fixed CFG prefix, PERIOD from the single
    /// block's tail (`… FNOM(2) PERIOD(2) CRC(2)`).
    #[test]
    fn cfg2_roundtrip_extracts_rate_fields() {
        let frame = minimal_cfg2(50);
        assert_eq!(frame.len(), 84);
        assert_eq!(
            parse_cfg2(&frame),
            Ok(InboundCfg2 {
                idcode: "SIMPMU1".into(),
                soc: 0x0102_0304,
                time_base: 1_000_000,
                num_pmu: 1,
                period: 50,
            })
        );
    }

    /// PERIOD=0 parses fine at the codec layer — whether it is legal is
    /// the server's call (it NACKs; the codec only reports structure).
    #[test]
    fn cfg2_period_zero_parses_structurally() {
        let frame = minimal_cfg2(0);
        assert_eq!(parse_cfg2(&frame).unwrap().period, 0);
    }

    /// A flipped body bit breaks the CRC → BadCrc; a CMD SYNC word (as
    /// carried by every command frame) is BadSync — the two inbound frame
    /// kinds stay distinguishable by their SYNC word.
    #[test]
    fn cfg2_rejects_bad_crc_and_cmd_sync() {
        let mut frame = minimal_cfg2(50);
        frame[40] ^= 0x01; // inside the PMU block
        assert!(matches!(parse_cfg2(&frame), Err(PmuError::BadCrc { .. })));

        let cmd = build_cmd("SIMPMU1", 1, 0x8000);
        assert_eq!(parse_cfg2(&cmd), Err(PmuError::BadSync { got: 0xAA43 }));
        // Foreign version nibble (a V2 CFG word) equally rejected.
        let mut v2 = minimal_cfg2(50);
        v2[1] = 0x32;
        v2.truncate(v2.len() - 2);
        append_crc(&mut v2);
        assert_eq!(parse_cfg2(&v2), Err(PmuError::BadSync { got: 0xAA32 }));
    }

    /// Truncation and SIZE lies: empty/prefix → TooShort then BadSize; a
    /// frame whose declared SIZE disagrees with its length → BadSize
    /// before the CRC is even consulted.
    #[test]
    fn cfg2_truncated_or_misdeclared_frames_are_rejected() {
        let frame = minimal_cfg2(50);
        assert_eq!(parse_cfg2(&[]), Err(PmuError::TooShort { have: 0 }));
        assert_eq!(parse_cfg2(&frame[..3]), Err(PmuError::TooShort { have: 3 }));
        assert_eq!(
            parse_cfg2(&frame[..40]),
            Err(PmuError::BadSize {
                declared: 84,
                have: 40
            })
        );
        let mut lying = frame.clone();
        lying.truncate(lying.len() - 2);
        lying[2..4].copy_from_slice(&85u16.to_be_bytes());
        append_crc(&mut lying);
        assert_eq!(
            parse_cfg2(&lying),
            Err(PmuError::BadSize {
                declared: 85,
                have: 84
            })
        );
    }
}
