// Adapted in part from iec104sim-core (MIT) Copyright (c) 2026 Karl-Dai — https://github.com/Karl-Dai/IEC60870-5-104-Simulator

//! IEC 60870-5-104 link layer: APDU framing, sequence-number flow control
//! and TCP byte-stream reassembly.
//!
//! Wire contract (see plan "线级契约速查"): an APDU is
//! `[0x68, L, C1, C2, C3, C4, ASDU?]` where `L` counts every byte after the
//! start byte itself (`L == apdu_len - 2`) and must stay ≤ 253 (APDU ≤ 255).
//!
//! Sequence numbers are stored in *shifted* form (`<< 1`, as they appear on
//! the wire) inside [`SeqState`] and arithmetically wrap at 2^16, matching a
//! 15-bit protocol counter stepped by 2. Public parse results carry the
//! unshifted values instead.

/// Start byte of every IEC 60870-5-104 APDU.
pub const START: u8 = 0x68;

/// Maximum legal value of the APDU length byte (`L`). The standard caps an
/// APDU at 255 bytes on the wire, i.e. `L <= 255 - 2`.
const MAX_LEN_BYTE: u8 = 253;

/// One parsed APCI frame. Only the leading six control bytes are decoded;
/// ASDU payloads are left to the upper layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameType {
    /// Information transfer: own send and receive counters, unshifted.
    I { send_seq: u16, recv_seq: u16 },
    /// Supervisory (acknowledgement) frame with the peer's N(R), unshifted.
    S { recv_seq: u16 },
    /// Unnumbered control function.
    U(UKind),
}

/// The six defined U-frame control functions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UKind {
    StartDtAct,
    StartDtCon,
    StopDtAct,
    StopDtCon,
    TestFrAct,
    TestFrCon,
}

impl UKind {
    /// Control-field byte 1 carried by this U-frame variant.
    const fn ctrl(self) -> u8 {
        match self {
            UKind::StartDtAct => 0x07,
            UKind::StartDtCon => 0x0B,
            UKind::StopDtAct => 0x13,
            UKind::StopDtCon => 0x23,
            UKind::TestFrAct => 0x43,
            UKind::TestFrCon => 0x83,
        }
    }
}

/// Link-layer parse failures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkError {
    /// Fewer than the six bytes of start + L + control field.
    TooShort,
    /// First byte was not [`START`] (offending byte attached).
    BadStart(u8),
    /// Length byte exceeds [`MAX_LEN_BYTE`] — no such APDU can ever arrive complete.
    BadLen(u8),
    /// U-format control byte that maps to no defined control function.
    UnknownU(u8),
}

impl std::fmt::Display for LinkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LinkError::TooShort => write!(f, "frame too short (need at least 6 bytes)"),
            LinkError::BadStart(b) => {
                write!(f, "invalid start byte: 0x{b:02X} (expected 0x{START:02X})")
            }
            LinkError::BadLen(l) => {
                write!(f, "APDU length byte out of range: {l} (max {MAX_LEN_BYTE})")
            }
            LinkError::UnknownU(c) => write!(f, "unknown U-frame type: 0x{c:02X}"),
        }
    }
}

impl std::error::Error for LinkError {}

/// Decode the unshifted N(S)/N(R) value hidden in two shifted little-endian
/// wire bytes (`(n << 1)` split over low byte / high byte).
fn read_shifted_seq(lo: u8, hi: u8) -> u16 {
    (u16::from(lo) >> 1) | (u16::from(hi) << 7)
}

/// Parse the APCI header of a buffer holding one APDU (possibly with ASDU).
///
/// Only the first six bytes are inspected; surplus bytes beyond them are
/// ignored so callers can probe reassembly buffers safely.
pub fn parse_apci(data: &[u8]) -> Result<FrameType, LinkError> {
    if data.len() < 6 {
        return Err(LinkError::TooShort);
    }
    if data[0] != START {
        return Err(LinkError::BadStart(data[0]));
    }
    if data[1] > MAX_LEN_BYTE {
        return Err(LinkError::BadLen(data[1]));
    }

    let (c1, c2, c3, c4) = (data[2], data[3], data[4], data[5]);
    // Format selection looks at control byte 1 only. For I-frames the shift
    // makes its even/odd parity meaningless: bit 0 is always zero, while bit
    // 1 already carries sequence data — so `c1 & 0x03` alone cannot decide.
    if c1 & 0x01 == 0 {
        return Ok(FrameType::I {
            send_seq: read_shifted_seq(c1, c2),
            recv_seq: read_shifted_seq(c3, c4),
        });
    }
    match c1 & 0x03 {
        // bits0-1 == 01 → S-frame: one shifted LE16 counter in C3/C4.
        0b01 => Ok(FrameType::S {
            recv_seq: read_shifted_seq(c3, c4),
        }),
        // bits0-1 == 11 → U-frame; the remaining bits name the control function.
        _ => match c1 {
            0x07 => Ok(FrameType::U(UKind::StartDtAct)),
            0x0B => Ok(FrameType::U(UKind::StartDtCon)),
            0x13 => Ok(FrameType::U(UKind::StopDtAct)),
            0x23 => Ok(FrameType::U(UKind::StopDtCon)),
            0x43 => Ok(FrameType::U(UKind::TestFrAct)),
            0x83 => Ok(FrameType::U(UKind::TestFrCon)),
            other => Err(LinkError::UnknownU(other)),
        },
    }
}

/// Total on-wire length of the APDU starting at `prefix`, once at least its
/// first two bytes are buffered: `Some(prefix[1] + 2)` when `prefix[0]` is
/// [`START`], otherwise `None`.
// Not reachable from the bin today: the server reassembles frames through
// take_next_apdu, and the integration tests read raw APDUs with their own
// helper. Kept so the framing length check stays available to codec tests.
#[allow(dead_code)]
pub fn apdu_len(prefix: &[u8]) -> Option<usize> {
    if prefix.len() >= 2 && prefix[0] == START {
        Some(usize::from(prefix[1]) + 2)
    } else {
        None
    }
}

/// Build the six-byte U-frame APDU header for `kind_con` (e.g. the CON answer
/// to a received ACT). No sequence state is involved.
pub fn build_u(kind_con: UKind) -> [u8; 6] {
    [START, 4, kind_con.ctrl(), 0, 0, 0]
}

/// Build a supervisory frame acknowledging up to `rsn_shifted`
/// (our N(R), already in `<< 1` wire form).
pub fn build_s(rsn_shifted: u16) -> [u8; 6] {
    let [lo, hi] = rsn_shifted.to_le_bytes();
    [START, 4, 0x01, 0x00, lo, hi]
}

/// Per-connection IEC 60870-5-104 sequence state. All fields hold values in
/// their shifted (wire) representation; arithmetic wraps at 2^16 like the
/// 15-bit protocol counters do.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SeqState {
    /// Our next outgoing I-frame's N(S), advanced by 2 per sent frame.
    pub ssn: u16,
    /// Our next outgoing N(R): next N(S) we expect from the peer.
    pub rsn: u16,
    /// Most recent N(R) seen from the peer: everything below it is acked.
    pub ack_ssn: u16,
    /// Peer I-frames received since our last S-frame, counted by 2 per frame;
    /// reaching 2*w triggers an immediate acknowledgement.
    pub unacked_recv: u16,
}

impl SeqState {
    /// Feed a received I-frame into the flow-control state. Returns
    /// `false` — without touching any counter — when the frame's N(S) does
    /// not equal the next expected receive counter (`rsn`); the caller must
    /// treat that as a fatal sequence error and cut the link (IEC 60870-5-104:
    /// sequence errors are unrecoverable on a connection). On acceptance our
    /// N(R) follows the peer's N(S), their N(R) advances our ack watermark,
    /// and the outstanding-ack debt grows by one frame (shifted: by 2).
    ///
    /// N(S) equality is checked on the raw shifted counters, which makes it
    /// wrapping-equal by construction (both sides step by 2 through the same
    /// 2^16 ring). The N(R) an accepted I-frame carries is taken at face
    /// value (legacy behaviour — only S-frames get the dedicated
    /// `[ack_ssn, ssn]` range check below); a structurally short buffer is
    /// likewise a no-op accepted (`true`) — framing, not sequence, territory.
    pub fn observe_recv_iframe(&mut self, frame: &[u8]) -> bool {
        if frame.len() < 6 {
            return true;
        }
        let peer_ns_shifted = u16::from_le_bytes([frame[2], frame[3]]);
        let peer_nr_shifted = u16::from_le_bytes([frame[4], frame[5]]);
        if peer_ns_shifted != self.rsn {
            return false; // N(S) ahead of (gap) or behind (duplicate) the expectation
        }
        self.rsn = peer_ns_shifted.wrapping_add(2);
        self.ack_ssn = peer_nr_shifted;
        self.unacked_recv = self.unacked_recv.wrapping_add(2);
        true
    }

    /// Feed a received S-frame into the state: it only carries the peer's
    /// N(R), and that N(R) must land inside the wrapping window
    /// `[ack_ssn, ssn]` — acknowledging no less than already acknowledged
    /// (no stale re-acks) and no more than everything sent (no phantom
    /// frames) — before the ack watermark moves. Returns `false` on a
    /// violation, leaving the watermark untouched.
    pub fn observe_recv_sframe(&mut self, frame: &[u8]) -> bool {
        if frame.len() < 6 {
            return true;
        }
        let peer_nr_shifted = u16::from_le_bytes([frame[4], frame[5]]);
        // Wrapping containment on the shifted ring: `span` is the sent-but-
        // unacked arc (2 frames per in-flight APDU); the peer's N(R) may
        // advance the watermark anywhere across it, but not beyond either
        // end. Unambiguous because span = 2*k < 2^16 always holds.
        let span = self.ssn.wrapping_sub(self.ack_ssn);
        if peer_nr_shifted.wrapping_sub(self.ack_ssn) > span {
            return false;
        }
        self.ack_ssn = peer_nr_shifted;
        true
    }

    /// Frames sent but not yet acknowledged by the peer — the k-window gauge.
    pub fn in_flight(&self) -> u16 {
        self.ssn.wrapping_sub(self.ack_ssn) / 2
    }

    /// Produce the pending supervisory acknowledgement as an S-frame APDU and
    /// reset the outstanding-debt counter.
    pub fn take_s_ack(&mut self) -> [u8; 6] {
        let ack = build_s(self.rsn);
        self.unacked_recv = 0;
        ack
    }
}

/// Stamp a caller-built APDU (everything laid out except the four control
/// bytes at positions 2..6, which act as placeholders) with the current
/// send/receive counters and advance `ssn` by one frame (shifted: by 2).
///
/// Buffers shorter than six bytes are returned untouched, mirroring the
/// defensive guards of the reference implementation.
pub fn stamp_and_finish(seq: &mut SeqState, mut frame: Vec<u8>) -> Vec<u8> {
    if frame.len() < 6 {
        return frame;
    }
    let [ssn_lo, ssn_hi] = seq.ssn.to_le_bytes();
    let [rsn_lo, rsn_hi] = seq.rsn.to_le_bytes();
    frame[2] = ssn_lo;
    frame[3] = ssn_hi;
    frame[4] = rsn_lo;
    frame[5] = rsn_hi;
    seq.ssn = seq.ssn.wrapping_add(2);
    frame
}

/// Pop the next complete APDU off a TCP/TLS byte stream buffer.
///
/// Neither transport preserves message boundaries: one APDU may be split
/// across reads and several may coalesce into one read. Skips junk preceding
/// the next [`START`] byte; returns `None` (buffer kept or trimmed, never
/// emptied while a plausible prefix remains) until a whole frame is present.
pub fn take_next_apdu(buf: &mut Vec<u8>) -> Option<Vec<u8>> {
    loop {
        if buf.len() < 2 {
            return None;
        }

        if buf[0] != START {
            match buf.iter().position(|&byte| byte == START) {
                Some(start) => {
                    buf.drain(..start);
                }
                None => {
                    buf.clear();
                    return None;
                }
            }
            continue;
        }

        let frame_len = usize::from(buf[1]) + 2;
        if buf.len() < frame_len {
            return None;
        }
        return Some(buf.drain(..frame_len).collect());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u_frame(ctrl1: u8) -> [u8; 6] {
        [START, 0x04, ctrl1, 0x00, 0x00, 0x00]
    }

    // ------------------------------------------------------------------
    // Group 1 — U-frame parse / CON build
    // ------------------------------------------------------------------

    /// STARTDT/STOPDT/TESTFR ACT decode and their CON answers come out
    /// bit-exact against the wire contract.
    #[test]
    fn u_act_frames_parse_and_con_answers_are_exact_bytes() {
        for (kind, ctrl) in [
            (UKind::StartDtAct, 0x07),
            (UKind::StopDtAct, 0x13),
            (UKind::TestFrAct, 0x43),
        ] {
            assert_eq!(parse_apci(&u_frame(ctrl)), Ok(FrameType::U(kind)));
            assert_eq!(build_u(kind), u_frame(ctrl), "ACT re-encodes identically");
        }
        assert_eq!(build_u(UKind::StartDtCon), u_frame(0x0B));
        assert_eq!(build_u(UKind::StopDtCon), u_frame(0x23));
        assert_eq!(build_u(UKind::TestFrCon), u_frame(0x83));
        assert_eq!(
            parse_apci(&u_frame(0x0B)),
            Ok(FrameType::U(UKind::StartDtCon))
        );
    }

    /// A U-format control byte naming no defined control function is rejected.
    #[test]
    fn unknown_u_control_function_is_rejected() {
        assert_eq!(parse_apci(&u_frame(0x0F)), Err(LinkError::UnknownU(0x0F)));
    }

    // ------------------------------------------------------------------
    // Group 5 — length / shape errors (BadLen family)
    // ------------------------------------------------------------------

    /// Oversized `L`, wrong start byte and truncated input each report their
    /// own error; the L boundary itself (253) stays structurally legal.
    #[test]
    fn oversized_length_and_shape_errors_are_reported_precisely() {
        assert_eq!(parse_apci(&[]), Err(LinkError::TooShort));
        assert_eq!(parse_apci(&[0x68, 0x04]), Err(LinkError::TooShort));
        assert_eq!(
            parse_apci(&[0x00, 6, 7, 0, 0, 0]),
            Err(LinkError::BadStart(0x00))
        );
        // L > 253 can never correspond to a legal APDU → reject before framing.
        assert_eq!(
            parse_apci(&[0x68, 254, 0x43, 0, 0, 0]),
            Err(LinkError::BadLen(254))
        );
        assert_eq!(
            parse_apci(&[0x68, 255, 0x83, 0, 0, 0]),
            Err(LinkError::BadLen(255))
        );
        assert_eq!(
            parse_apci(&[0x68, 253, 0x83, 0, 0, 0]),
            Ok(FrameType::U(UKind::TestFrCon)),
            "L == 253 is the inclusive maximum"
        );

        // Total-size lookup only trusts a genuine start byte.
        assert_eq!(apdu_len(&[START, 10]), Some(12));
        assert_eq!(apdu_len(&[START]), None);
        assert_eq!(apdu_len(&[0x67, 10]), None);
    }

    // ------------------------------------------------------------------
    // Group 2 — I-frame round trip (shift on write, unshift on parse)
    // ------------------------------------------------------------------

    /// Wire bytes carry `N << 1`; parsing hands back the unshifted counters.
    #[test]
    fn iframe_parse_unshifts_sequence_numbers() {
        let frame = [0x68, 0x04, 0x06, 0x00, 0x04, 0x00]; // shifted 6 / 4 on the wire
        assert_eq!(
            parse_apci(&frame),
            Ok(FrameType::I {
                send_seq: 3,
                recv_seq: 2
            })
        );
    }

    /// stamp_and_finish lays shifted ssn/rsn over the placeholder control
    /// bytes and advances ssn by one frame; parsing recovers the same pair.
    #[test]
    fn stamp_writes_shifted_counters_and_advances_ssn() {
        let mut seq = SeqState {
            ssn: 6,
            rsn: 4,
            ..SeqState::default()
        };
        let body = [13u8, 0x01, 0x03, 0x00, 0x01, 0x00]; // plausible ASDU head
        let frame = stamp_and_finish(
            &mut seq,
            [vec![START, 0x0A, 0, 0, 0, 0].as_slice(), body.as_slice()].concat(),
        );
        assert_eq!(&frame[..6], &[START, 0x0A, 0x06, 0x00, 0x04, 0x00]);
        assert_eq!(&frame[6..], &body);
        assert_eq!(seq.ssn, 8, "one frame was sent");
        assert_eq!(seq.rsn, 4, "stamping must not touch our N(R)");
        assert_eq!(
            parse_apci(&frame),
            Ok(FrameType::I {
                send_seq: 3,
                recv_seq: 2
            })
        );
    }

    // ------------------------------------------------------------------
    // Group 3 — SeqState behaviour including wrapping
    // ------------------------------------------------------------------

    /// Two peer I-frames rack up unacked_recv=4 while moving rsn/ack_ssn;
    /// take_s_ack emits `[68 04 01 00 <rsn LE16>]` and clears the debt;
    /// a peer S-frame only advances the ack watermark. Frames use the
    /// sequence-legal chain N(S)=0 then N(S)=1 (the receive-side N(S)
    /// validation added with them would reject the previously-used
    /// N(S)=1-first fixture — acceptance semantics are unchanged: rsn
    /// still follows peer_ns+2).
    #[test]
    fn seq_state_counts_peer_frames_and_s_ack_resets_debt() {
        let mut seq = SeqState::default();
        seq.observe_recv_iframe(&[0x68, 0x04, 0x00, 0x00, 0x00, 0x00]); // N(S)=0
        assert_eq!(seq.rsn, 2);
        assert_eq!(seq.unacked_recv, 2);
        seq.observe_recv_iframe(&[0x68, 0x04, 0x02, 0x00, 0x06, 0x00]); // N(S)=1, N(R)=3
        assert_eq!(seq.rsn, 4);
        assert_eq!(seq.ack_ssn, 6);
        assert_eq!(seq.unacked_recv, 4);

        seq.ssn = 12; // as if six frames had gone out
        assert_eq!(seq.in_flight(), 3);

        let ack = seq.take_s_ack();
        assert_eq!(ack, [0x68, 0x04, 0x01, 0x00, 0x04, 0x00]);
        assert_eq!(seq.unacked_recv, 0);
        assert_eq!(parse_apci(&ack), Ok(FrameType::S { recv_seq: 2 }));

        seq.observe_recv_sframe(&[0x68, 0x04, 0x01, 0x00, 0x08, 0x00]); // peer N(R)=4
        assert_eq!(seq.ack_ssn, 8);
        assert_eq!(seq.in_flight(), 2);
        assert_eq!(seq.unacked_recv, 0);
    }

    /// Counters wrap mod 2^16 by construction: 65534 + 2 lands on 0 without
    /// panicking and the k-window arithmetic stays coherent across the seam.
    /// `rsn` starts at the seam-expecting 65534 so the inbound frame is
    /// sequence-legal under the N(S) equality validation.
    #[test]
    fn seq_state_arithmetic_wraps_at_65536_without_panicking() {
        let mut seq = SeqState {
            ssn: 65534,
            rsn: 65534,
            ack_ssn: 65532,
            unacked_recv: 65534,
        };
        // Peer's last pre-wrap frame: N(S)=32767, N(R)=32766 (shifted
        // 65534/65532 — exactly the counters the seam-expecting state wants).
        seq.observe_recv_iframe(&[0x68, 0x04, 0xFE, 0xFF, 0xFC, 0xFF]);
        assert_eq!(seq.rsn, 0, "65534 + 2 wraps to 0");
        assert_eq!(seq.ack_ssn, 65532);
        assert_eq!(seq.unacked_recv, 0, "65534 + 2 wraps to 0");
        assert_eq!(seq.in_flight(), 1);

        // Our own send counter crosses the seam on the next stamped frame.
        let out = stamp_and_finish(&mut seq, vec![START, 0x04, 0, 0, 0, 0]);
        assert_eq!(seq.ssn, 0);
        assert_eq!(&out[2..4], &[0xFE, 0xFF], "pre-wrap ssn hit the wire first");
    }

    // ------------------------------------------------------------------
    // Group 3b — receive-direction sequence validation (M1 amplifier)
    // ------------------------------------------------------------------

    fn i_frame(ns_shifted: u16, nr_shifted: u16) -> [u8; 6] {
        let [ns_lo, ns_hi] = ns_shifted.to_le_bytes();
        let [nr_lo, nr_hi] = nr_shifted.to_le_bytes();
        [START, 0x04, ns_lo, ns_hi, nr_lo, nr_hi]
    }

    fn s_frame(nr_shifted: u16) -> [u8; 6] {
        let [lo, hi] = nr_shifted.to_le_bytes();
        [START, 0x04, 0x01, 0x00, lo, hi]
    }

    /// The in-order chain N(S)=0,1,2 is accepted and rsn tracks peer_ns+2.
    #[test]
    fn iframe_with_expected_ns_is_accepted_and_advances() {
        let mut seq = SeqState::default();
        assert!(seq.observe_recv_iframe(&i_frame(0, 0)));
        assert_eq!(seq.rsn, 2);
        assert!(seq.observe_recv_iframe(&i_frame(2, 0)));
        assert_eq!(seq.rsn, 4);
        assert!(seq.observe_recv_iframe(&i_frame(4, 2)));
        assert_eq!(seq.rsn, 6, "acceptance keeps the rsn=peer_ns+2 semantics");
    }

    /// N(S) ahead of the expectation (a skipped slot) and behind it (a
    /// duplicate/replay) are both rejected without moving any counter.
    #[test]
    fn iframe_ahead_or_behind_ns_is_rejected_without_state_change() {
        let mut seq = SeqState::default();
        assert!(seq.observe_recv_iframe(&i_frame(0, 0)));
        let before = seq;

        assert!(
            !seq.observe_recv_iframe(&i_frame(6, 0)),
            "N(S)=3 when N(S)=1 expected"
        );
        assert!(!seq.observe_recv_iframe(&i_frame(0, 0)), "duplicate N(S)=0");
        assert_eq!(seq, before, "rejections must not touch the state");
    }

    /// Expected-value equality is wrapping: the frame closing the 2^16 seam
    /// is accepted and rsn wraps to 0.
    #[test]
    fn iframe_ns_equality_survives_the_wraparound() {
        let mut seq = SeqState {
            rsn: 65534,
            ..SeqState::default()
        };
        assert!(seq.observe_recv_iframe(&i_frame(65534, 0)));
        assert_eq!(seq.rsn, 0);
        // And the epoch restart (post-STARTDT reset) accepts N(S)=0 again.
        seq.rsn = 0;
        assert!(seq.observe_recv_iframe(&i_frame(0, 0)));
    }

    /// N(R) anywhere in `[ack_ssn, ssn]` (both ends included: re-acking the
    /// watermark and acking everything sent) updates the watermark.
    #[test]
    fn sframe_nr_inside_ack_window_updates_the_watermark() {
        let mut seq = SeqState {
            ssn: 12,
            ack_ssn: 4,
            ..SeqState::default()
        };
        assert!(
            seq.observe_recv_sframe(&s_frame(4)),
            "N(R)==ack_ssn is a harmless duplicate ack"
        );
        assert_eq!(seq.ack_ssn, 4);
        assert!(
            seq.observe_recv_sframe(&s_frame(8)),
            "partial ack inside the window"
        );
        assert_eq!(seq.ack_ssn, 8);
        assert!(
            seq.observe_recv_sframe(&s_frame(12)),
            "N(R)==ssn acks everything sent"
        );
        assert_eq!(seq.ack_ssn, 12);
        assert_eq!(seq.in_flight(), 0);
    }

    /// N(R) beyond ssn (phantom frames) and below ack_ssn (stale re-ack)
    /// are rejected; the watermark — and with it the k-window gauge — stays.
    #[test]
    fn sframe_nr_outside_ack_window_is_rejected() {
        let mut seq = SeqState {
            ssn: 12,
            ack_ssn: 4,
            ..SeqState::default()
        };
        assert!(
            !seq.observe_recv_sframe(&s_frame(14)),
            "N(R) past ssn acknowledges the never-sent"
        );
        assert!(
            !seq.observe_recv_sframe(&s_frame(2)),
            "N(R) below ack_ssn re-acknowledges the acked"
        );
        assert_eq!(seq.ack_ssn, 4, "rejections must not move the watermark");
        assert_eq!(seq.in_flight(), 4, "window gauge untouched");
    }

    /// The `[ack_ssn, ssn]` containment wraps: with four frames in flight
    /// across the 2^16 seam, acking-all and acking-none are legal while
    /// both one-past-ssn and the ancient slot are not.
    #[test]
    fn sframe_window_check_wraps_correctly() {
        let mut seq = SeqState {
            ssn: 2,
            ack_ssn: 65530,
            ..SeqState::default()
        };
        assert!(
            seq.observe_recv_sframe(&s_frame(65530)),
            "ack nothing new (== ack_ssn)"
        );
        assert!(
            seq.observe_recv_sframe(&s_frame(2)),
            "ack everything (== ssn, past the seam)"
        );
        assert_eq!(seq.ack_ssn, 2);
        assert!(!seq.observe_recv_sframe(&s_frame(4)), "one past ssn");
        assert!(
            !seq.observe_recv_sframe(&s_frame(65528)),
            "below the wrapped ack_ssn"
        );
        assert_eq!(seq.ack_ssn, 2);
    }

    // ------------------------------------------------------------------
    // Group 4 — take_next_apdu stream reassembly
    // ------------------------------------------------------------------

    /// A frame shorter than its declared length stays fully buffered.
    #[test]
    fn partial_apdu_is_not_taken_and_buffer_is_preserved() {
        let mut buf = vec![START, 0x0A, 0x02, 0x00, 0x03];
        assert_eq!(take_next_apdu(&mut buf), None);
        assert_eq!(buf.len(), 5);
    }

    /// Two coalesced APDUs are handed out one call at a time.
    #[test]
    fn coalesced_frames_are_split_one_per_call() {
        let f1 = [START, 0x04, 0x07, 0, 0, 0];
        let f2 = [START, 0x04, 0x43, 0, 0, 0];
        let mut buf = [f1.as_slice(), f2.as_slice()].concat();
        assert_eq!(take_next_apdu(&mut buf).as_deref(), Some(&f1[..]));
        assert_eq!(buf, f2);
        assert_eq!(take_next_apdu(&mut buf).as_deref(), Some(&f2[..]));
        assert!(buf.is_empty());
        assert_eq!(take_next_apdu(&mut buf), None);
    }

    /// Junk ahead of the next start byte is dropped until framing realigns;
    /// a lone trailing byte is kept for the next chunk to complete.
    #[test]
    fn garbage_prefix_resyncs_to_the_next_start_byte() {
        let good = [START, 0x04, 0x07, 0, 0, 0];
        let mut buf = [0x11u8, 0x22, 0x33]
            .into_iter()
            .chain(good)
            .chain([9])
            .collect::<Vec<_>>();
        assert_eq!(take_next_apdu(&mut buf).as_deref(), Some(&good[..]));
        assert_eq!(buf, vec![9], "short residue waits for the next read");
        assert_eq!(take_next_apdu(&mut buf), None);
        assert_eq!(buf.len(), 1);
    }

    /// A buffer containing no start byte at all is flushed entirely.
    #[test]
    fn buffer_without_start_byte_is_cleared() {
        let mut buf = vec![7u8, 8, 9, 10];
        assert_eq!(take_next_apdu(&mut buf), None);
        assert!(buf.is_empty());
    }
}
