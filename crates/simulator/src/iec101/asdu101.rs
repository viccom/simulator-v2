// Adapted from the simulator v1 project (MIT OR Apache-2.0) Copyright (c) 2026 viccom — /home/ncpe/iot-git/simulator

//! 101 ASDU application-layer codec: the 5-byte-header variant of the shared
//! IEC 60870-5 application layout used on the FT1.2 serial link
//! (IEC 60870-5-101).
//!
//! Clean-room protocol implementation: header layout and qualifier-bit
//! semantics follow GB/T IEC 60870-5-101 as protocol facts — no third-party
//! code is used or referenced (ruling recorded in docs/decisions.md, same as
//! `src/pmu`).
//!
//! Wire contract (plan "线级契约速查"): the 101 ASDU head is
//! `[TI, VSQ, COT, OA=0, CA]` — five bytes where 104 uses six
//! (`[TI, VSQ, COT, OA, CA_lo, CA_hi]`): the COT byte keeps the shared bit
//! layout (bit7 = T, bit6 = P/N, bit5..0 = cause), the origin address is an
//! independent byte, and the common address shrinks to one byte (Phase A
//! fixed widths, plan B3). The input of [`peel`] is the pure ASDU slice of an
//! FT1.2 variable frame ([`crate::iec101::ft12::Frame::Variable`]) — link
//! bytes are already stripped and checksummed, so unlike the 104 peeler
//! there is no start/length agreement to re-check. Element encoding and
//! command gating are deliberately not duplicated: they live in
//! [`crate::iec104::asdu`] and consume this module's output unchanged.

use crate::iec104::asdu::{pn, CmdPeel};

/// VSQ byte for Phase A frames: SQ packing is not implemented, every
/// exchange carries exactly one information object (same stance as
/// `iec104::asdu`).
const VSQ_SINGLE: u8 = 0x01;

/// Structural minimum of a single-object 101 ASDU: the 5-byte head plus the
/// fixed 3-byte little-endian IOA that every information object starts with.
const MIN_LEN: usize = 8;

/// Lay out a monitor-direction 101 ASDU: head `[ti, 0x01, cot, OA=0, ca]`,
/// 3-byte little-endian IOA, element bytes. Element rendering itself belongs
/// to [`crate::iec104::asdu::encode_element`] — pass its output as `elem`.
#[must_use]
pub fn assemble_monitored(ti: u8, cot: u8, ca: u8, ioa: u32, elem: &[u8]) -> Vec<u8> {
    let mut asdu = Vec::with_capacity(MIN_LEN + elem.len());
    asdu.extend_from_slice(&[ti, VSQ_SINGLE, cot, 0x00]); // OA always 0
    asdu.push(ca);
    asdu.extend_from_slice(&ioa.to_le_bytes()[..3]);
    asdu.extend_from_slice(elem);
    asdu
}

/// Peel a received 101 ASDU (the pure ASDU slice of an FT1.2 variable frame)
/// into the shared [`CmdPeel`]: the COT byte is masked and P/N / test split
/// exactly like the 104 peeler, the single-byte CA is zero-extended into
/// `CmdPeel`'s `u16`, and `body` holds everything past the head (IOA +
/// element) so `iec104::asdu`'s `check_gi` / `check_clock_sync` consume it
/// unchanged. The OA byte at index 3 is skipped — this slave is never its
/// own origin.
///
/// # Errors
/// [`Asdu101Error`] when the slice is shorter than the structural minimum.
pub fn peel(asdu: &[u8]) -> Result<CmdPeel, Asdu101Error> {
    if asdu.len() < MIN_LEN {
        return Err(Asdu101Error::TooShort);
    }
    Ok(CmdPeel {
        ti: asdu[0],
        vsq: asdu[1],
        cot: asdu[2] & 0x3F, // received causes are always compared masked
        neg: asdu[2] & pn::NEG != 0,
        test: asdu[2] & 0x80 != 0,
        ca: u16::from(asdu[4]), // 1-byte CA, zero-extended
        body: asdu[5..].to_vec(),
    })
}

/// Echo a received 101 ASDU back with a new cause: overwrites only the COT
/// byte. Of the received qualifier bits solely the **test** bit survives
/// (echoes of test frames stay test frames — same IEC 60870-5-101 §7.2.2.3
/// stance as the 104 echo); the P/N bit is never inherited, negative
/// confirms are spelled out explicitly by each branch's `cot_override`.
/// There is no sequence stamping here — 101 has no APCI; the caller wraps
/// the result in an FT1.2 envelope.
///
/// Returns `None` when the input cannot satisfy the module's structural
/// minimum.
#[must_use]
pub fn build_response_echo(recv_asdu: &[u8], cot_override: u8) -> Option<Vec<u8>> {
    if recv_asdu.len() < MIN_LEN {
        return None;
    }
    let test_bit = recv_asdu[2] & 0x80;
    let mut out = recv_asdu.to_vec();
    out[2] = cot_override | test_bit;
    Some(out)
}

/// 101 ASDU decode failures for [`peel`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Asdu101Error {
    /// Fewer than 8 bytes — not even a head plus one information-object IOA.
    TooShort,
}

impl std::fmt::Display for Asdu101Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Asdu101Error::TooShort => {
                write!(
                    f,
                    "101 ASDU shorter than the {MIN_LEN}-byte minimum (head + one IOA)"
                )
            }
        }
    }
}

impl std::error::Error for Asdu101Error {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::iec101::ft12;
    use crate::iec104::asdu::{
        check_clock_sync, check_gi, encode_element, CsVerdict, GiVerdict, COT_ACTCON,
        COT_ACTIVATION, COT_INTERROGATED, COT_SPONTANEOUS, TI_C_CS, TI_C_IC, TI_M_ME_NC,
        TI_M_SP_NA,
    };
    use crate::iec104::link;

    /// Golden ASDU from the plan's line-contract table: M_SP_NA_1, COT=3,
    /// CA=1, IOA=0x1234, SPI=1 — the payload of the golden FT1.2 variable
    /// frame `68 0B 0B 68 08 01 … 56 16`.
    const GOLDEN_ASDU: [u8; 9] = [0x01, 0x01, 0x03, 0x00, 0x01, 0x34, 0x12, 0x00, 0x01];
    /// The golden FT1.2 variable frame wrapping [`GOLDEN_ASDU`].
    const GOLDEN_WIRE: [u8; 17] = [
        0x68, 0x0B, 0x0B, 0x68, 0x08, 0x01, // link head, L = 2 + 9
        0x01, 0x01, 0x03, 0x00, 0x01, 0x34, 0x12, 0x00, 0x01, // ASDU
        0x56, 0x16, // CKS + end
    ];

    /// Hand-roll a 101 ASDU from header fields plus a raw body
    /// (IOA + element bytes appended verbatim).
    fn asdu101(ti: u8, vsq: u8, cot_byte: u8, ca: u8, body: &[u8]) -> Vec<u8> {
        let mut a = vec![ti, vsq, cot_byte, 0x00, ca]; // OA always 0 in tests
        a.extend_from_slice(body);
        a
    }

    /// Hand-roll the 104 equivalent (cf. iec104::asdu tests' `cmd_frame`):
    /// placeholder APCI + 6-byte head + the same body.
    fn frame104(ti: u8, vsq: u8, cot_byte: u8, ca: u16, body: &[u8]) -> Vec<u8> {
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

    // ------------------------------------------------------------------
    // Group 1 — assemble_monitored byte layout
    // ------------------------------------------------------------------

    /// The golden sample assembles byte-exact: head 5B with VSQ=0x01 and
    /// OA=0, IOA 3B little-endian, element appended; total = 8 + elem.len().
    #[test]
    fn assemble_layout_is_byte_exact_and_feeds_ft12_golden_frame() {
        let asdu = assemble_monitored(TI_M_SP_NA, COT_SPONTANEOUS, 1, 0x1234, &[0x01]);
        assert_eq!(
            asdu, GOLDEN_ASDU,
            "golden sample bytes must match the wire contract"
        );
        assert_eq!(asdu.len(), 8 + 1);
        assert_eq!(asdu[1], 0x01, "VSQ is single-object");
        assert_eq!(asdu[3], 0x00, "OA byte is always 0");

        // Wrapping it in the Task 1 codec reproduces the golden FT1.2 frame.
        assert_eq!(ft12::build_variable(0x08, 0x01, &asdu), GOLDEN_WIRE);

        // Length formula covers every Phase A element size.
        for elem_len in [1usize, 2, 3, 5] {
            let a = assemble_monitored(TI_M_SP_NA, COT_INTERROGATED, 7, 250, &vec![0u8; elem_len]);
            assert_eq!(a.len(), 8 + elem_len, "elem_len={elem_len}");
        }
    }

    /// Compose with the reused 104 element encoder: M_ME_NC_1 carries the
    /// f32 LE + QDS bytes verbatim behind the 101 head.
    #[test]
    fn assemble_composes_with_104_element_encoder() {
        let elem = encode_element(TI_M_ME_NC, 42.5);
        let asdu = assemble_monitored(TI_M_ME_NC, COT_INTERROGATED, 7, 0x123456, &elem);
        let mut expected = vec![TI_M_ME_NC, 0x01, COT_INTERROGATED, 0x00, 0x07];
        expected.extend_from_slice(&[0x56, 0x34, 0x12]); // IOA low 3 bytes, LE
        expected.extend_from_slice(&elem);
        assert_eq!(asdu, expected);
        assert_eq!(elem.len(), 5, "M_ME_NC element is f32(4) + QDS(1)");
    }

    // ------------------------------------------------------------------
    // Group 2 — peel: header mapping, reuse gates, rejections
    // ------------------------------------------------------------------

    /// Header fields land in the right slots: masked COT with split neg/test
    /// flags, single-byte CA zero-extended to u16, body = everything past
    /// the 5-byte head (IOA + element), OA byte skipped.
    #[test]
    fn peel_maps_header_fields_and_body_range() {
        let body = [0x0Au8, 0x0B, 0x0C, 0x0D];
        let asdu = asdu101(TI_C_CS, 0x01, COT_ACTIVATION | pn::NEG | 0x80, 0x02, &body);
        let p = peel(&asdu).expect("well-formed ASDU peels");
        assert_eq!(p.ti, TI_C_CS);
        assert_eq!(p.vsq, 0x01);
        assert_eq!(p.cot, COT_ACTIVATION, "P/N and T stripped from cot");
        assert!(p.neg);
        assert!(p.test);
        assert_eq!(p.ca, 0x02);
        assert_eq!(p.body, body.to_vec());

        // Zero-extension: the one-byte CA 0xFF must not sign-smear.
        let p = peel(&asdu101(45, 0x01, 6, 0xFF, &body)).unwrap();
        assert_eq!(p.ca, 0x00FF);
    }

    /// Reuse proof: a 101 GI ASDU peels into the shape the 104 checker
    /// already gates — IOA(3) + QOI(1) body, QOI read at body[3].
    #[test]
    fn peel_feeds_104_check_gi_accept() {
        let gi = asdu101(TI_C_IC, 0x01, COT_ACTIVATION, 1, &[0, 0, 0, 20]);
        let p = peel(&gi).expect("GI ASDU peels");
        assert_eq!(p.ca, 1);
        assert_eq!(check_gi(&p), GiVerdict::Accept);
    }

    /// Reuse proof: a 101 clock-sync ASDU passes the 104 checker with the
    /// CP56 timestamp lifted verbatim from body[3..10].
    #[test]
    fn peel_feeds_104_check_clock_sync_accept() {
        let ts = [0x11u8, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77];
        let mut body = vec![0u8; 3]; // IOA = 0
        body.extend_from_slice(&ts);
        let cs = asdu101(TI_C_CS, 0x01, COT_ACTIVATION, 1, &body);
        let p = peel(&cs).expect("CS ASDU peels");
        assert_eq!(check_clock_sync(&p), CsVerdict::Accept(ts));
    }

    /// Control-direction types pass through untouched — dispatch on TI
    /// belongs to the session, not the codec.
    #[test]
    fn peel_passes_control_types_through() {
        let csc = asdu101(45, 0x01, COT_ACTIVATION, 1, &[0x05, 0, 0, 0x01]); // C_SC_NA_1
        let p = peel(&csc).unwrap();
        assert_eq!(p.ti, 45);
        assert_eq!(p.body, vec![0x05, 0, 0, 0x01]);
    }

    /// Anything shorter than head(5) + one IOA(3) is rejected; exactly 8
    /// bytes peels with a 3-byte body and lets the command gates grade the
    /// missing element bytes themselves (layering identical to 104, where
    /// peel stops at structure and check_* own body-length semantics).
    #[test]
    fn peel_rejects_inputs_shorter_than_head_plus_ioa() {
        for len in 0..8 {
            assert_eq!(
                peel(&vec![0u8; len]),
                Err(Asdu101Error::TooShort),
                "len={len}"
            );
        }
        let eight = asdu101(TI_M_SP_NA, 0x01, COT_SPONTANEOUS, 1, &[0x09, 0, 0]); // head + IOA
        let p = peel(&eight).expect("head + bare IOA peels");
        assert_eq!(p.body.len(), 3);
    }

    // ------------------------------------------------------------------
    // Group 3 — build_response_echo
    // ------------------------------------------------------------------

    /// Echo mechanics: COT slot overwritten, inbound test bit preserved,
    /// inbound P/N never inherited, every other byte copied verbatim.
    #[test]
    fn echo_overwrites_cot_keeps_test_bit_drops_pn() {
        let gi = asdu101(TI_C_IC, 0x01, COT_ACTIVATION | 0x80, 1, &[0, 0, 0, 20]);
        let out = build_response_echo(&gi, COT_ACTCON).expect("command ASDU echoes");
        assert_eq!(out.len(), gi.len());
        assert_eq!(
            out[2],
            COT_ACTCON | 0x80,
            "override + kept inbound test bit"
        );
        for (idx, (a, b)) in gi.iter().zip(out.iter()).enumerate() {
            if idx != 2 {
                assert_eq!(a, b, "byte {idx} must be untouched");
            }
        }

        // Inbound P/N alone must NOT survive an affirmative override.
        let neg_in = asdu101(TI_C_IC, 0x01, COT_ACTIVATION | pn::NEG, 1, &[0, 0, 0, 20]);
        let out = build_response_echo(&neg_in, COT_ACTCON).unwrap();
        assert_eq!(out[2], COT_ACTCON, "P/N dropped, no test bit inbound");

        // A negative-confirm override spells its own P/N; test bit survives.
        let both = asdu101(
            TI_C_IC,
            0x01,
            COT_ACTIVATION | pn::NEG | 0x80,
            1,
            &[0, 0, 0, 20],
        );
        let out = build_response_echo(&both, COT_ACTCON | pn::NEG).unwrap();
        assert_eq!(out[2], COT_ACTCON | pn::NEG | 0x80);
    }

    /// Inputs below the structural minimum yield `None` instead of echoing
    /// garbage; the 8-byte floor itself still echoes.
    #[test]
    fn echo_rejects_short_input() {
        assert!(build_response_echo(&[], COT_ACTCON).is_none());
        assert!(build_response_echo(&[0x01, 0x01, 0x03], COT_ACTCON).is_none());
        let eight = asdu101(TI_M_SP_NA, 0x01, COT_SPONTANEOUS, 1, &[0x09, 0, 0]);
        assert!(build_response_echo(&eight, COT_ACTCON).is_some());
    }

    // ------------------------------------------------------------------
    // Group 4 — 104/101 peel parity (same body, both header shapes)
    // ------------------------------------------------------------------

    /// The two peelers agree field-for-field on the same information-object
    /// bytes: the 101 head is a strict re-layout of the 104 head, so the
    /// shared checkers cannot observe which link the command arrived on.
    #[test]
    fn peel_agrees_with_104_peel_on_same_body() {
        let body = [0x2Au8, 0x00, 0x00, 0x01]; // IOA 42 + QCS
        for cot_byte in [
            COT_ACTIVATION,
            COT_ACTIVATION | pn::NEG,
            COT_ACTIVATION | 0x80,
        ] {
            let p104 = crate::iec104::asdu::peel(&frame104(45, 0x01, cot_byte, 1, &body))
                .expect("104 frame peels");
            let p101 = peel(&asdu101(45, 0x01, cot_byte, 1, &body)).expect("101 ASDU peels");
            assert_eq!(p101.ca, 1, "1-byte CA zero-extension == 104's 2-byte CA=1");
            assert_eq!(
                p101, p104,
                "cot byte 0x{cot_byte:02X}: ti/vsq/cot/neg/test/ca/body all equal"
            );
        }
    }
}
