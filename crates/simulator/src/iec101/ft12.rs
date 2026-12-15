// Adapted from the simulator v1 project (MIT OR Apache-2.0) Copyright (c) 2026 viccom — /home/ncpe/iot-git/simulator

//! FT1.2 frame codec for the IEC 60870-5-101 serial link (IEC 60870-5-2).
//!
//! Clean-room protocol implementation: frame layouts, checksum rules and
//! start/terminator bytes follow GB/T IEC 60870-5-101 (FT1.2 per
//! IEC 60870-5-2) as protocol facts — no third-party code is used or
//! referenced (ruling recorded in docs/decisions.md, same as `src/pmu`).
//!
//! Wire formats (plan "线级契约速查"):
//! - fixed-length: `10 C A CS 16` where CS = (C + A) mod 256 — an
//!   *arithmetic sum*, not the XOR many other fieldbus formats use
//! - variable-length: `68 L L 68 C A ASDU… CKS 16` where L is written
//!   twice and both copies must agree, `L = 1(C) + 1(A) + ASDU length`
//!   (capped at 249), and CKS = (C + A + every ASDU byte) mod 256
//! - single character 0xE5: decodable standalone, but the reassembler
//!   drops it as junk — this slave never sends it (plan B6) and an
//!   unbalanced master never does either.

/// Start byte of every fixed-length FT1.2 frame.
pub const FIXED_START: u8 = 0x10;

/// Start byte of every variable-length FT1.2 frame (written twice).
pub const VAR_START: u8 = 0x68;

/// Terminator byte of every FT1.2 frame.
pub const END: u8 = 0x16;

/// The acknowledge single character (receive direction only in theory;
/// treated as junk by the reassembler, see module docs).
pub const SINGLE_CHAR: u8 = 0xE5;

/// Conservative upper bound for the variable-frame length byte. A frame
/// carries at least C and A, so the legal range is `2..=249`.
pub const MAX_LEN: u8 = 249;

/// One decoded FT1.2 frame. The control byte stays raw — PRM/FCB/ACD/FC
/// interpretation belongs to the slave session, not the codec.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Frame {
    /// Fixed-length frame `10 C A CS 16`.
    Fixed { c: u8, addr: u8 },
    /// Variable-length frame `68 L L 68 C A ASDU… CKS 16`.
    Variable { c: u8, addr: u8, asdu: Vec<u8> },
    /// The 0xE5 single character — receive-direction curiosity only.
    SingleChar,
}

/// FT1.2 decode failures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ft12Error {
    /// Fewer bytes than the frame format (or its length byte) demands.
    TooShort,
    /// First byte is none of 0x10 / 0x68 / 0xE5 (offending byte attached).
    BadStart(u8),
    /// Variable frame's second start byte is not 0x68.
    BadSecondStart(u8),
    /// Terminator byte is not 0x16.
    BadEnd(u8),
    /// The two length bytes of a variable frame disagree.
    LengthMismatch(u8, u8),
    /// Variable-frame length byte outside `2..=MAX_LEN`.
    BadLen(u8),
    /// CS/CKS arithmetic-sum mismatch (`computed` vs on-wire `found`).
    Checksum { computed: u8, found: u8 },
}

impl std::fmt::Display for Ft12Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Ft12Error::TooShort => write!(f, "frame shorter than its format demands"),
            Ft12Error::BadStart(b) => write!(
                f,
                "invalid start byte: 0x{b:02X} (expected 0x{FIXED_START:02X}/0x{VAR_START:02X}/0x{SINGLE_CHAR:02X})"
            ),
            Ft12Error::BadSecondStart(b) => write!(
                f,
                "variable frame's second start byte must be 0x{VAR_START:02X}, found 0x{b:02X}"
            ),
            Ft12Error::BadEnd(b) => write!(f, "invalid frame terminator: 0x{b:02X} (expected 0x{END:02X})"),
            Ft12Error::LengthMismatch(a, b) => {
                write!(f, "variable frame length bytes disagree: 0x{a:02X} vs 0x{b:02X}")
            }
            Ft12Error::BadLen(l) => write!(f, "variable frame length out of range: {l} (legal 2..={MAX_LEN})"),
            Ft12Error::Checksum { computed, found } => write!(
                f,
                "checksum mismatch: computed 0x{computed:02X}, found 0x{found:02X}"
            ),
        }
    }
}

impl std::error::Error for Ft12Error {}

/// Mod-256 arithmetic sum of every byte — the FT1.2 checksum primitive.
///
/// Deliberately **not** XOR: e.g. CS of `7B 01` is 0x7C (sum) where an XOR
/// would produce 0x7A and corrupt every frame carrying it.
pub fn checksum(bytes: &[u8]) -> u8 {
    bytes.iter().copied().fold(0u8, u8::wrapping_add)
}

/// Build a fixed-length frame `10 C A CS 16`.
pub fn build_fixed(c: u8, addr: u8) -> Vec<u8> {
    vec![FIXED_START, c, addr, checksum(&[c, addr]), END]
}

/// Build a variable-length frame `68 L L 68 C A ASDU… CKS 16`.
///
/// Panics when `2 + asdu.len()` (the length byte L) would exceed
/// [`MAX_LEN`] — segmenting oversized ASDUs is the caller's contract,
/// enforced here as a programming-error assertion.
pub fn build_variable(c: u8, addr: u8, asdu: &[u8]) -> Vec<u8> {
    let user_len = 2 + asdu.len(); // C + A + ASDU
    assert!(
        user_len <= usize::from(MAX_LEN),
        "ASDU of {} bytes exceeds FT1.2 length cap (L = {user_len} > {MAX_LEN})",
        asdu.len()
    );
    let l = user_len as u8;
    let mut frame = Vec::with_capacity(user_len + 6);
    frame.extend_from_slice(&[VAR_START, l, l, VAR_START, c, addr]);
    frame.extend_from_slice(asdu);
    frame.push(c.wrapping_add(addr).wrapping_add(checksum(asdu)));
    frame.push(END);
    frame
}

/// Decode one frame from the front of `buf`.
///
/// Surplus bytes behind the frame are ignored; the second tuple element
/// reports how many bytes the frame occupied (5 for fixed,
/// `L + 6` for variable, 1 for the single character) so callers can
/// advance their own cursors.
pub fn parse(buf: &[u8]) -> Result<(Frame, usize), Ft12Error> {
    match buf.first() {
        None => Err(Ft12Error::TooShort),
        Some(&FIXED_START) => parse_fixed(buf),
        Some(&VAR_START) => parse_variable(buf),
        Some(&SINGLE_CHAR) => Ok((Frame::SingleChar, 1)),
        Some(&other) => Err(Ft12Error::BadStart(other)),
    }
}

/// Decode the fixed frame `10 C A CS 16` (at least 5 bytes required).
fn parse_fixed(buf: &[u8]) -> Result<(Frame, usize), Ft12Error> {
    if buf.len() < 5 {
        return Err(Ft12Error::TooShort);
    }
    let (c, addr, cs, end) = (buf[1], buf[2], buf[3], buf[4]);
    if end != END {
        return Err(Ft12Error::BadEnd(end));
    }
    let computed = checksum(&[c, addr]);
    if cs != computed {
        return Err(Ft12Error::Checksum {
            computed,
            found: cs,
        });
    }
    Ok((Frame::Fixed { c, addr }, 5))
}

/// Decode the variable frame `68 L L 68 C A ASDU… CKS 16`. Structural
/// checks (length agreement, range, second start byte) run before the
/// total-size check so an impossible frame is rejected instead of
/// stalling reassembly forever.
fn parse_variable(buf: &[u8]) -> Result<(Frame, usize), Ft12Error> {
    if buf.len() < 4 {
        return Err(Ft12Error::TooShort);
    }
    let (l1, l2) = (buf[1], buf[2]);
    if l1 != l2 {
        return Err(Ft12Error::LengthMismatch(l1, l2));
    }
    // A variable frame always carries C and A (L >= 2); anything beyond
    // the conservative cap can never arrive complete.
    if !(2..=MAX_LEN).contains(&l1) {
        return Err(Ft12Error::BadLen(l1));
    }
    if buf[3] != VAR_START {
        return Err(Ft12Error::BadSecondStart(buf[3]));
    }
    let total = usize::from(l1) + 6;
    if buf.len() < total {
        return Err(Ft12Error::TooShort);
    }
    let end = buf[total - 1];
    if end != END {
        return Err(Ft12Error::BadEnd(end));
    }
    let computed = checksum(&buf[4..total - 2]); // C + A + ASDU
    let found = buf[total - 2];
    if found != computed {
        return Err(Ft12Error::Checksum { computed, found });
    }
    Ok((
        Frame::Variable {
            c: buf[4],
            addr: buf[5],
            asdu: buf[6..total - 2].to_vec(),
        },
        total,
    ))
}

/// Pop the next complete frame off a serial read buffer.
///
/// Resync policy: bytes ahead of the next 0x10/0x68 start (junk and lone
/// 0xE5 alike) are dropped; an incomplete candidate stays buffered
/// (`None`, waiting for the next read); a structurally complete but
/// invalid candidate (checksum / length / terminator) loses only its
/// start byte and the scan restarts — never dropping past a byte that
/// could itself begin a valid frame.
pub fn take_next_frame(buf: &mut Vec<u8>) -> Option<Frame> {
    loop {
        // Resync to the next frame start; junk before it (including a
        // lone 0xE5 single character) is discarded.
        match buf.iter().position(|&b| b == FIXED_START || b == VAR_START) {
            None => {
                buf.clear();
                return None;
            }
            Some(0) => {}
            Some(skip) => {
                buf.drain(..skip);
            }
        }
        match parse(buf) {
            // Incomplete candidate: keep the buffer for the next read.
            Err(Ft12Error::TooShort) => return None,
            // Complete but invalid: drop just the start byte and rescan.
            // Each failed round removes at least one byte, so this
            // always terminates.
            Err(_) => {
                buf.remove(0);
            }
            Ok((frame, consumed)) => {
                buf.drain(..consumed);
                return Some(frame);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Golden fixed-frame wire samples from the plan's line-contract
    /// table (link address 1 everywhere).
    const FIXED_GOLDEN: [(u8, u8, [u8; 5]); 6] = [
        (0x40, 0x01, [0x10, 0x40, 0x01, 0x41, 0x16]), // master: RESET remote link
        (0x00, 0x01, [0x10, 0x00, 0x01, 0x01, 0x16]), // slave: ACK, ACD=0
        (0x20, 0x01, [0x10, 0x20, 0x01, 0x21, 0x16]), // slave: ACK, ACD=1
        (0x49, 0x01, [0x10, 0x49, 0x01, 0x4A, 0x16]), // master: request link status
        (0x2B, 0x01, [0x10, 0x2B, 0x01, 0x2C, 0x16]), // slave: link status, ACD=1
        (0x7B, 0x01, [0x10, 0x7B, 0x01, 0x7C, 0x16]), // master: request class 2, FCB=1 FCV=1
    ];

    /// Golden variable frame: M_SP_NA_1, COT=3, CA=1, IOA=0x1234, SPI=1.
    const VAR_GOLDEN_C: u8 = 0x08;
    const VAR_GOLDEN_ADDR: u8 = 0x01;
    const VAR_GOLDEN_ASDU: [u8; 9] = [0x01, 0x01, 0x03, 0x00, 0x01, 0x34, 0x12, 0x00, 0x01];
    const VAR_GOLDEN: [u8; 17] = [
        0x68,
        0x0B,
        0x0B,
        0x68,
        VAR_GOLDEN_C,
        VAR_GOLDEN_ADDR, //
        0x01,
        0x01,
        0x03,
        0x00,
        0x01,
        0x34,
        0x12,
        0x00,
        0x01, //
        0x56,
        0x16,
    ];

    // ------------------------------------------------------------------
    // Group 1 — golden samples (build byte-exact + parse roundtrip)
    // ------------------------------------------------------------------

    /// Every golden fixed frame builds to the exact plan bytes and
    /// roundtrips through parse with consumed == 5.
    #[test]
    fn fixed_golden_samples_build_byte_exact_and_roundtrip() {
        for (c, addr, wire) in FIXED_GOLDEN {
            assert_eq!(
                build_fixed(c, addr),
                wire,
                "build_fixed(0x{c:02X}, 0x{addr:02X})"
            );
            assert_eq!(
                parse(&wire),
                Ok((Frame::Fixed { c, addr }, 5)),
                "parse(0x{c:02X} frame) roundtrip, consumed = frame length"
            );
        }
    }

    /// `10 7B 01 7C 16` is the sum-vs-XOR discriminator: CS must be the
    /// mod-256 ARITHMETIC SUM (0x7B + 0x01 = 0x7C). An XOR implementation
    /// would compute 0x7B ^ 0x01 = 0x7A and reject this golden frame.
    #[test]
    fn checksum_is_arithmetic_sum_not_xor() {
        assert_eq!(checksum(&[0x7B, 0x01]), 0x7C);
        assert_ne!(
            0x7B ^ 0x01,
            0x7C,
            "XOR would compute 0x7A — wrong algorithm"
        );
        assert_eq!(checksum(&[0xFF, 0x02]), 0x01, "sum wraps mod 256");
        assert_eq!(checksum(&[]), 0x00);
        // The golden request-class-2 frame only parses under the sum rule.
        assert_eq!(
            parse(&FIXED_GOLDEN[5].2),
            Ok((
                Frame::Fixed {
                    c: 0x7B,
                    addr: 0x01
                },
                5
            ))
        );
    }

    /// The golden variable frame builds to the exact plan bytes (L written
    /// twice as 1+1+ASDU, CKS over C+A+ASDU) and roundtrips with
    /// consumed == L + 6 == 17.
    #[test]
    fn variable_golden_sample_builds_and_roundtrips() {
        let built = build_variable(VAR_GOLDEN_C, VAR_GOLDEN_ADDR, &VAR_GOLDEN_ASDU);
        assert_eq!(built, VAR_GOLDEN);
        // L = 1(C) + 1(A) + ASDU length — 0x0B for the 9-byte golden ASDU.
        assert_eq!(built[1], 2 + VAR_GOLDEN_ASDU.len() as u8);
        assert_eq!(
            parse(&VAR_GOLDEN),
            Ok((
                Frame::Variable {
                    c: VAR_GOLDEN_C,
                    addr: VAR_GOLDEN_ADDR,
                    asdu: VAR_GOLDEN_ASDU.to_vec()
                },
                VAR_GOLDEN.len()
            ))
        );
    }

    // ------------------------------------------------------------------
    // Group 2 — rejection paths
    // ------------------------------------------------------------------

    /// Empty/truncated input, a junk lead byte, a wrong second start and
    /// the (receive-only) single character each map to their own error
    /// or frame kind.
    #[test]
    fn shape_errors_are_reported_precisely() {
        assert_eq!(parse(&[]), Err(Ft12Error::TooShort));
        assert_eq!(parse(&[FIXED_START, 0x40, 0x01]), Err(Ft12Error::TooShort));
        assert_eq!(parse(&[VAR_START, 0x0B]), Err(Ft12Error::TooShort));
        assert_eq!(parse(&[0x99]), Err(Ft12Error::BadStart(0x99)));
        // Single character decodes standalone (receive-direction variant).
        assert_eq!(parse(&[0xE5]), Ok((Frame::SingleChar, 1)));
        // The variable frame's second start byte must repeat 0x68.
        assert_eq!(
            parse(&[VAR_START, 0x02, 0x02, 0x10, 0x00, 0x01, 0x01, 0x16]),
            Err(Ft12Error::BadSecondStart(0x10))
        );
    }

    /// A corrupted fixed-frame CS and a wrong terminator are both
    /// rejected, each with its own error variant.
    #[test]
    fn bad_fixed_checksum_and_end_byte_are_rejected() {
        // CS corrupted: computed stays 0x41 (0x40 + 0x01), wire says 0x42.
        assert_eq!(
            parse(&[0x10, 0x40, 0x01, 0x42, 0x16]),
            Err(Ft12Error::Checksum {
                computed: 0x41,
                found: 0x42
            })
        );
        // CS accidentally right but the terminator is not 0x16.
        assert_eq!(
            parse(&[0x10, 0x40, 0x01, 0x41, 0x99]),
            Err(Ft12Error::BadEnd(0x99))
        );
    }

    /// A corrupted variable-frame CKS and a wrong terminator are both
    /// rejected.
    #[test]
    fn bad_variable_checksum_and_end_byte_are_rejected() {
        let mut wire = VAR_GOLDEN;
        wire[15] ^= 0x01; // CKS: 0x56 -> 0x57
        assert_eq!(
            parse(&wire),
            Err(Ft12Error::Checksum {
                computed: 0x56,
                found: 0x57
            })
        );
        let mut wire = VAR_GOLDEN;
        wire[16] = 0x00; // terminator
        assert_eq!(parse(&wire), Err(Ft12Error::BadEnd(0x00)));
    }

    /// The two length bytes of a variable frame must be equal.
    #[test]
    fn variable_length_bytes_must_agree() {
        let mut wire = VAR_GOLDEN;
        wire[2] = 0x0C; // L1 = 0x0B, L2 = 0x0C
        assert_eq!(parse(&wire), Err(Ft12Error::LengthMismatch(0x0B, 0x0C)));
    }

    /// Length-byte bounds: L > 249 and L < 2 are rejected (a frame must
    /// carry at least C and A); L == 249 is the inclusive maximum and
    /// roundtrips.
    #[test]
    fn variable_length_bounds_are_enforced() {
        // L = 250 twice, buffer long enough to complete the claimed frame.
        let oversized = [vec![0x68, 250, 250, 0x68], vec![0x00; 252]].concat();
        assert_eq!(parse(&oversized), Err(Ft12Error::BadLen(250)));
        // L = 1 can never delimit C + A.
        assert_eq!(
            parse(&[0x68, 0x01, 0x01, 0x68, 0x08, 0x01, 0x09, 0x16]),
            Err(Ft12Error::BadLen(1))
        );
        // L = 249 (ASDU of 247 bytes) is legal and roundtrips.
        let asdu = vec![0x00u8; 247];
        let built = build_variable(0x08, 0x01, &asdu);
        assert_eq!(built.len(), 249 + 6);
        assert_eq!(built[1], 249);
        assert!(parse(&built).is_ok());
    }

    /// Building a frame whose L would exceed the cap panics — segmenting
    /// oversized ASDUs is the caller's contract.
    #[test]
    #[should_panic(expected = "exceeds FT1.2 length cap")]
    fn build_variable_panics_on_oversized_asdu() {
        let asdu = vec![0x00u8; 248]; // L = 2 + 248 = 250 > 249
        build_variable(0x08, 0x01, &asdu);
    }

    // ------------------------------------------------------------------
    // Group 3 — stream reassembly
    // ------------------------------------------------------------------

    /// A candidate shorter than its declared length stays fully buffered
    /// (both frame kinds) — the caller waits for the next serial read.
    #[test]
    fn incomplete_frames_wait_without_consuming() {
        // Variable frame declares 17 bytes, only 7 buffered.
        let mut buf = vec![0x68, 0x0B, 0x0B, 0x68, 0x08, 0x01, 0x01];
        assert_eq!(take_next_frame(&mut buf), None);
        assert_eq!(buf.len(), 7, "half frame stays buffered");
        // Fixed frame needs 5 bytes, only 3 buffered.
        let mut buf = vec![0x10, 0x40, 0x01];
        assert_eq!(take_next_frame(&mut buf), None);
        assert_eq!(buf.len(), 3);
    }

    /// Two coalesced frames are handed out one call at a time; the buffer
    /// keeps the untouched residue after the first take.
    #[test]
    fn coalesced_frames_are_taken_one_per_call_and_residue_kept() {
        let mut buf = [FIXED_GOLDEN[0].2.as_slice(), VAR_GOLDEN.as_slice()].concat();
        assert_eq!(
            take_next_frame(&mut buf),
            Some(Frame::Fixed {
                c: 0x40,
                addr: 0x01
            })
        );
        assert_eq!(buf, VAR_GOLDEN, "second frame fully preserved");
        assert_eq!(
            take_next_frame(&mut buf),
            Some(Frame::Variable {
                c: VAR_GOLDEN_C,
                addr: VAR_GOLDEN_ADDR,
                asdu: VAR_GOLDEN_ASDU.to_vec()
            })
        );
        assert!(buf.is_empty());
        assert_eq!(take_next_frame(&mut buf), None);
    }

    /// Junk ahead of the next start byte — including an isolated 0xE5
    /// single character — is dropped until framing realigns.
    #[test]
    fn garbage_prefix_including_lone_e5_resyncs_to_next_start() {
        let good = FIXED_GOLDEN[3].2; // 10 49 01 4A 16
        let mut buf = [0xE5, 0x00, 0x37, 0xE5]
            .into_iter()
            .chain(good)
            .collect::<Vec<_>>();
        assert_eq!(
            take_next_frame(&mut buf),
            Some(Frame::Fixed {
                c: 0x49,
                addr: 0x01
            })
        );
        assert!(buf.is_empty());
    }

    /// A buffer containing no start byte at all is flushed entirely.
    #[test]
    fn buffer_without_any_start_byte_is_cleared() {
        let mut buf = vec![0x01, 0x02, 0xE5, 0x99];
        assert_eq!(take_next_frame(&mut buf), None);
        assert!(buf.is_empty());
    }

    /// A structurally complete but corrupt frame (bad fixed CS, bad
    /// variable CKS, oversized L) is dropped and the stream resyncs onto
    /// the next good frame.
    #[test]
    fn corrupted_frames_are_dropped_and_stream_resyncs() {
        // Bad fixed CS, then a good frame.
        let mut buf = [
            [0x10, 0x40, 0x01, 0x42, 0x16].as_slice(),
            FIXED_GOLDEN[3].2.as_slice(),
        ]
        .concat();
        assert_eq!(
            take_next_frame(&mut buf),
            Some(Frame::Fixed {
                c: 0x49,
                addr: 0x01
            })
        );
        assert!(buf.is_empty());

        // Bad variable CKS (0x56 -> 0xA9), then a good frame.
        let mut bad_var = VAR_GOLDEN;
        bad_var[15] ^= 0xFF;
        let mut buf = [bad_var.as_slice(), FIXED_GOLDEN[3].2.as_slice()].concat();
        assert_eq!(
            take_next_frame(&mut buf),
            Some(Frame::Fixed {
                c: 0x49,
                addr: 0x01
            })
        );
        assert!(buf.is_empty());

        // Oversized L (250), then a good frame.
        let mut buf = [
            vec![0x68, 250, 250, 0x68, 0x00, 0x01, 0x02, 0x03],
            FIXED_GOLDEN[3].2.to_vec(),
        ]
        .concat();
        assert_eq!(
            take_next_frame(&mut buf),
            Some(Frame::Fixed {
                c: 0x49,
                addr: 0x01
            })
        );
        assert!(buf.is_empty());
    }
}
