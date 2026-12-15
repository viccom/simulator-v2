// Adapted from the simulator v1 project (MIT OR Apache-2.0) Copyright (c) 2026 viccom — /home/ncpe/iot-git/simulator

//! CFG-1/CFG-2 frame projection: [`PmuCfg`] (the serde schema in
//! `config.rs`) → the wire CFG layout of GB/T 26865.2-2011 (facts from
//! the plan's wire-fact sheet). Pure function — no I/O, no clock,
//! deterministic bytes; the session server (plan task 3) calls it to
//! answer the 0x0004/0x0005 CFG requests.
//!
//! Per plan P6 CFG-1 and CFG-2 carry the same body and differ only in
//! the SYNC frame-type nibble. Per plan P4: FORMAT=0 (rectangular,
//! int16), FNOM=0x0001 (50 Hz), TIME_BASE=1_000_000 (µs).

use super::codec::{append_crc, push_header, FrameKind, IDCODE_LEN};
use super::types::PmuCfg;

/// TIME_BASE: fractional-second ticks per second — microseconds.
const TIME_BASE_US: u32 = 1_000_000;

/// PHUNIT word for every phasor channel (fact sheet): 0x00000001.
const PHUNIT_WORD: u32 = 0x0000_0001;

/// ANUNIT word for every analog channel: high byte 0 = single-point
/// source tag, low 24 bits the ×0.00001 scale coefficient. 100000
/// decodes to a scale of exactly 1.0 — raw i16 counts pass through
/// unscaled, matching how the data path samples points into i16.
const ANUNIT_WORD: u32 = 100_000;

/// DIGUNIT word for every digital word: 0 — an all-normal status mask.
const DIGUNIT_WORD: u32 = 0x0000_0000;

/// FNOM = 0x0001: 50 Hz nominal system frequency (plan P4).
const FNOM_50HZ: u16 = 0x0001;

/// Fixed on-wire width of the STN field and every CHNAM entry.
const NAME_LEN: usize = 16;

/// PERIOD in 50 Hz units: round((1000 / fps) × 5), i.e. one unit is
/// 0.2 ms (fps=50 → 100, fps=25 → 200, fps=100 → 50).
fn period_units(fps: u16) -> u16 {
    let fps = u32::from(fps);
    ((5_000 + fps / 2) / fps) as u16
}

/// Digital words needed for `n` digital channels (16 bits per word,
/// partially-filled final word allowed).
fn digital_words(n: usize) -> u16 {
    n.div_ceil(16) as u16
}

/// Append one NUL-padded 16-byte name field. Callers only pass names
/// that passed `PmuCfg::validate` (≤16 ASCII), truncating defensively
/// beyond that.
fn push_name16(buf: &mut Vec<u8>, name: &str) {
    let b = name.as_bytes();
    debug_assert!(b.len() <= NAME_LEN && b.is_ascii(), "validated upstream");
    for i in 0..NAME_LEN {
        buf.push(b.get(i).copied().unwrap_or(0));
    }
}

/// Append the fixed 8-byte NUL-padded PMU IDCODE field (same layout
/// `push_header` writes for the frame-level IDCODE).
fn push_idcode8(buf: &mut Vec<u8>, idcode: &str) {
    let b = idcode.as_bytes();
    for i in 0..IDCODE_LEN {
        buf.push(b.get(i).copied().unwrap_or(0));
    }
}

/// Project a validated PMU channel config into one complete CFG-1 or
/// CFG-2 frame: 20-byte header (SOC/FRACSEC zero — the CFG reply carries
/// no timestamps), TIME_BASE, NUM_PMU=1, the single PMU block, and the
/// trailing CRC. The SIZE field is backfilled to the final length.
///
/// Contract: `cfg` has passed `PmuCfg::validate` for a configured
/// section (non-empty phasors, ASCII names within width); `fps` is the
/// **currently effective** data rate (1..=100) — the startup value from
/// `cfg.data_rate_fps` until a master download retunes it, so post-
/// download CFG answers reflect the applied rate. `kind` selects the
/// SYNC word — per plan P6 the two CFG kinds share this body.
pub fn build_cfg(kind: FrameKind, cfg: &PmuCfg, fps: u16) -> Vec<u8> {
    debug_assert!((1..=100).contains(&fps), "fps must be validated");
    let phnmr = cfg.phasors.len() as u16;
    let annmr = cfg.analogs.len() as u16;
    let dgnmr = digital_words(cfg.digitals.len());

    let mut buf = Vec::with_capacity(
        20 + 4
            + 2
            + NAME_LEN
            + IDCODE_LEN
            + 6
            + NAME_LEN * (cfg.phasors.len() + cfg.analogs.len() + 16 * dgnmr as usize)
            + 4 * (phnmr + annmr + dgnmr) as usize
            + 2
            + 2
            + 2,
    );

    // Header with a SIZE placeholder — backfilled below, BEFORE the CRC
    // append (the CRC covers the SIZE field).
    push_header(&mut buf, kind, &cfg.idcode, 0, 0, 0);
    buf.extend_from_slice(&TIME_BASE_US.to_be_bytes());
    buf.extend_from_slice(&1u16.to_be_bytes()); // NUM_PMU: one PMU per section

    // PMU block: station, id, format, channel counts.
    push_name16(&mut buf, &cfg.stn);
    push_idcode8(&mut buf, &cfg.idcode);
    buf.extend_from_slice(&0u16.to_be_bytes()); // FORMAT = 0: rectangular int16 (P4)
    buf.extend_from_slice(&phnmr.to_be_bytes());
    buf.extend_from_slice(&annmr.to_be_bytes());
    buf.extend_from_slice(&dgnmr.to_be_bytes());

    // CHNAM: all phasor names, all analog names, then the digital-word
    // name slots (16 per word; unused slots carry empty names).
    for p in &cfg.phasors {
        push_name16(&mut buf, &p.name);
    }
    for a in &cfg.analogs {
        push_name16(&mut buf, &a.name);
    }
    for d in &cfg.digitals {
        push_name16(&mut buf, &d.name);
    }
    for _ in cfg.digitals.len()..16 * dgnmr as usize {
        push_name16(&mut buf, "");
    }

    // Unit words: one per channel (per digital word).
    for _ in 0..phnmr {
        buf.extend_from_slice(&PHUNIT_WORD.to_be_bytes());
    }
    for _ in 0..annmr {
        buf.extend_from_slice(&ANUNIT_WORD.to_be_bytes());
    }
    for _ in 0..dgnmr {
        buf.extend_from_slice(&DIGUNIT_WORD.to_be_bytes());
    }

    buf.extend_from_slice(&FNOM_50HZ.to_be_bytes());
    buf.extend_from_slice(&period_units(fps).to_be_bytes());

    // SIZE counts header + body + the CRC still to be appended, and the
    // CRC itself covers the SIZE field — so backfill SIZE *before*
    // appending the CRC, not after (a placeholder-zero SIZE would
    // otherwise silently corrupt the check).
    let size = u16::try_from(buf.len() + 2).expect("CFG frame must fit the u16 SIZE field");
    buf[2..4].copy_from_slice(&size.to_be_bytes());
    append_crc(&mut buf);
    debug_assert_eq!(u16::from_be_bytes([buf[2], buf[3]]) as usize, buf.len());
    buf
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pmu::types::{PmuNamed, PmuPhasor};

    use crate::pmu::codec::{sync_word, verify_crc};

    /// The e2e-shaped sample: 1 phasor, 1 analog, 4 digitals (one full
    /// digital word), fps 25.
    fn sample_cfg() -> PmuCfg {
        PmuCfg {
            idcode: "SIMPMU1".into(),
            stn: "SIM-STN".into(),
            phasors: vec![PmuPhasor {
                name: "Ua".into(),
                re: "ua_re".into(),
                im: "ua_im".into(),
            }],
            freq: Some("freq".into()),
            dfreq: Some("rocof".into()),
            analogs: vec![PmuNamed {
                name: "Ua_an".into(),
                point: "an0".into(),
            }],
            digitals: (0..4)
                .map(|i| PmuNamed {
                    name: format!("dg{i}"),
                    point: format!("dg{i}"),
                })
                .collect(),
        }
    }

    fn u16_at(b: &[u8], i: usize) -> u16 {
        u16::from_be_bytes([b[i], b[i + 1]])
    }

    fn u32_at(b: &[u8], i: usize) -> u32 {
        u32::from_be_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]])
    }

    /// A fixed-width NUL-padded field equals `want` followed by NULs.
    fn assert_field(b: &[u8], i: usize, width: usize, want: &str) {
        let field = &b[i..i + width];
        let w = want.as_bytes();
        assert!(
            field.starts_with(w),
            "at {i}: {:?}",
            String::from_utf8_lossy(field)
        );
        assert!(
            field[w.len()..].iter().all(|&x| x == 0),
            "at {i}: padding must be NUL, got {:?}",
            String::from_utf8_lossy(field)
        );
    }

    /// A 16-byte CHNAM/STN name field.
    fn assert_name_field(b: &[u8], i: usize, want: &str) {
        assert_field(b, i, 16, want);
    }

    /// Offset map for the sample (1 phasor, 1 analog, 4 digitals ⇒
    /// DGNMR 1 ⇒ CHNAM holds 1+1+16 = 18 names), derived by hand from
    /// the fact sheet:
    ///
    /// ```text
    ///   header    0..20     TIME_BASE 20..24    NUM_PMU 24..26
    ///   STN       26..42    IDCODE    42..50    FORMAT  50..52
    ///   PHNMR     52..54    ANNMR     54..56    DGNMR    56..58
    ///   CHNAM     58..346   PHUNIT    346..350  ANUNIT   350..354
    ///   DIGUNIT   354..358  FNOM      358..360  PERIOD   360..362
    ///   CRC       362..364  (total SIZE = 364)
    /// ```
    #[test]
    fn cfg_frame_offsets_size_and_crc_at_25fps() {
        let f = build_cfg(FrameKind::Cfg1, &sample_cfg(), 25);
        assert_eq!(f.len(), 364, "total frame length");
        assert_eq!(u16_at(&f, 2), 364, "SIZE must equal actual length");
        assert!(verify_crc(&f), "trailing CRC must cover the frame");
        assert_eq!(u16_at(&f, 0), 0xAA23, "SYNC: CFG-1, V3");
        assert_eq!(u32_at(&f, 20), 1_000_000, "TIME_BASE = µs");
        assert_eq!(u16_at(&f, 24), 1, "NUM_PMU");
        assert_name_field(&f, 26, "SIM-STN");
        assert_field(&f, 42, 8, "SIMPMU1");
        assert_eq!(u16_at(&f, 50), 0, "FORMAT = 0 (rectangular int16, P4)");
        assert_eq!(u16_at(&f, 52), 1, "PHNMR");
        assert_eq!(u16_at(&f, 54), 1, "ANNMR");
        assert_eq!(u16_at(&f, 56), 1, "DGNMR (4 digitals → one word)");
        // CHNAM: phasor names, analog names, then the 16 digital slots
        // (4 used, 12 empty-NUL padding).
        assert_name_field(&f, 58, "Ua");
        assert_name_field(&f, 74, "Ua_an");
        assert_name_field(&f, 90, "dg0");
        assert_name_field(&f, 138, "dg3");
        for slot in 6..18 {
            assert_name_field(&f, 58 + 16 * slot, "");
        }
        assert_eq!(u32_at(&f, 346), 0x0000_0001, "PHUNIT");
        assert_eq!(u32_at(&f, 350), 100_000, "ANUNIT: tag 0, coefficient 1.0");
        assert_eq!(u32_at(&f, 354), 0, "DIGUNIT: all-normal mask");
        assert_eq!(u16_at(&f, 358), 0x0001, "FNOM = 50 Hz");
        assert_eq!(u16_at(&f, 360), 200, "PERIOD = round((1000/25)×5)");
        // SOC/FRACSEC are zero in CFG replies.
        assert_eq!(&f[12..20], &[0u8; 8]);
    }

    /// Plan P6: CFG-1 and CFG-2 share the whole body — same length, same
    /// bytes after SYNC, only the frame-type nibble (and hence the CRC)
    /// differs.
    #[test]
    fn cfg1_and_cfg2_share_body_differ_only_in_sync() {
        let f1 = build_cfg(FrameKind::Cfg1, &sample_cfg(), 25);
        let f2 = build_cfg(FrameKind::Cfg2, &sample_cfg(), 25);
        assert_eq!(f1.len(), f2.len());
        assert_eq!(u16_at(&f1, 0), sync_word(FrameKind::Cfg1));
        assert_eq!(u16_at(&f2, 0), sync_word(FrameKind::Cfg2));
        assert_eq!(u16_at(&f1, 0), 0xAA23);
        assert_eq!(u16_at(&f2, 0), 0xAA33);
        assert_eq!(
            f1[2..f1.len() - 2],
            f2[2..f2.len() - 2],
            "body must be identical"
        );
        assert!(verify_crc(&f1) && verify_crc(&f2));
    }

    /// PERIOD = round((1000/fps)×5) at the fact sheet's calibration
    /// points (fps=50 → 100, fps=100 → 50, fps=1 → 5000).
    #[test]
    fn period_tracks_fps() {
        for (fps, want) in [(50u16, 100u16), (100, 50), (1, 5000)] {
            let cfg = sample_cfg();
            let f = build_cfg(FrameKind::Cfg2, &cfg, fps);
            assert_eq!(u16_at(&f, f.len() - 4), want, "fps={fps}");
        }
    }

    /// 20 digital channels span two words: DGNMR=2, CHNAM grows to
    /// PH+AN+32 names, a second DIGUNIT appears, SIZE stays
    /// self-consistent.
    #[test]
    fn twenty_digitals_fill_two_words() {
        let mut cfg = sample_cfg();
        cfg.digitals = (0..20)
            .map(|i| PmuNamed {
                name: format!("d{i}"),
                point: format!("d{i}"),
            })
            .collect();
        let f = build_cfg(FrameKind::Cfg1, &cfg, 25);
        // 20+4+2 +16+8+2 +6 + (1+1+32)×16 + 4+4+2×4 + 2+2 + 2(CRC)
        assert_eq!(f.len(), 624);
        assert_eq!(u16_at(&f, 2), 624);
        assert_eq!(u16_at(&f, 56), 2, "DGNMR");
        assert_name_field(&f, 58 + 16 * 21, "d19"); // ph(1) + an(1) + 19th digital
        for slot in 24..34 {
            assert_name_field(&f, 58 + 16 * slot, "");
        }
        assert_eq!(u32_at(&f, 602), 1, "PHUNIT");
        assert_eq!(u32_at(&f, 606), 100_000, "ANUNIT");
        assert_eq!(&f[610..618], &[0u8; 8], "two all-normal DIGUNIT words");
        assert_eq!(u16_at(&f, 618), 1, "FNOM");
        assert_eq!(u16_at(&f, 620), 200, "PERIOD unchanged at fps 25");
        assert!(verify_crc(&f));
    }

    /// Phasor-only section: ANNMR=DGNMR=0, CHNAM holds exactly one name
    /// and the units blocks shrink accordingly (no ANUNIT/DIGUNIT at
    /// all). SIZE math: 20+4+2+16+8+2+6 +16 +4 +2+2 +2 = 84.
    #[test]
    fn minimal_section_without_analogs_or_digitals() {
        let cfg = PmuCfg {
            idcode: "SIMPMU1".into(),
            stn: "SIM-STN".into(),
            phasors: vec![PmuPhasor {
                name: "Ua".into(),
                re: "r".into(),
                im: "i".into(),
            }],
            freq: None,
            dfreq: None,
            analogs: Vec::new(),
            digitals: Vec::new(),
        };
        let f = build_cfg(FrameKind::Cfg1, &cfg, 25);
        assert_eq!(f.len(), 84);
        assert_eq!(u16_at(&f, 2), 84);
        assert_eq!(u16_at(&f, 54), 0, "ANNMR");
        assert_eq!(u16_at(&f, 56), 0, "DGNMR");
        assert_name_field(&f, 58, "Ua");
        assert_eq!(u32_at(&f, 74), 1, "PHUNIT directly after CHNAM");
        assert_eq!(u16_at(&f, 78), 1, "FNOM");
        assert_eq!(u16_at(&f, 80), 200, "PERIOD");
        assert!(verify_crc(&f));
    }
}
