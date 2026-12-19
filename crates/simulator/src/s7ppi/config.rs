//! S7-200 PPI area table, point mapping and its load-time validation.
//!
//! The S7-200 memory model is *not* the S7-300/1200 model the [`crate::s7`]
//! face speaks: analog inputs and outputs are their own areas (`AI`/`AQ`, wire
//! codes 0x06/0x07) addressed as 16-bit items, `V` is variable memory that
//! travels on the wire as DB1, and `SM`/`S`/`C`/`T` have no S7comm equivalent at
//! all. Codes below are the PPI wire values.
//!
//! Unlike a S7-300, an S7-200 refuses an out-of-range analog address rather
//! than returning stale bytes, so the legal `AI`/`AQ` window is validated at
//! load time (see [`validate_maps`]) — a mapping the simulator would reject is
//! a configuration error, and catching it here is what makes the face usable as
//! a conformance oracle for a real client.

use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::plc_common::NumType;

/// S7-200 PPI memory area, with its wire area code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PpiArea {
    /// Sequence-state memory (0x03). Bytes.
    S,
    /// Special memory, e.g. `SM0.0` (0x05). Bytes/bits.
    Sm,
    /// Analog inputs (0x06). 16-bit items.
    Ai,
    /// Analog outputs (0x07). 16-bit items.
    Aq,
    /// Counters (0x1E). 16-bit items.
    C,
    /// Timers (0x1F). 16-bit items.
    T,
    /// Process inputs (0x81). Bytes/bits.
    #[serde(alias = "input")]
    I,
    /// Process outputs (0x82). Bytes/bits.
    #[serde(alias = "output")]
    Q,
    /// Markers (0x83). Bytes/bits.
    #[serde(alias = "marker", alias = "merker")]
    M,
    /// Variable memory (0x84), addressed on the wire as DB1. Bytes/bits.
    V,
}

impl PpiArea {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::S => "s",
            Self::Sm => "sm",
            Self::Ai => "ai",
            Self::Aq => "aq",
            Self::C => "c",
            Self::T => "t",
            Self::I => "i",
            Self::Q => "q",
            Self::M => "m",
            Self::V => "v",
        }
    }

    /// Area code as it appears in the S7-ANY specification of a Read/Write item.
    #[must_use]
    pub const fn code(self) -> u8 {
        match self {
            Self::S => 0x03,
            Self::Sm => 0x05,
            Self::Ai => 0x06,
            Self::Aq => 0x07,
            Self::C => 0x1E,
            Self::T => 0x1F,
            Self::I => 0x81,
            Self::Q => 0x82,
            Self::M => 0x83,
            Self::V => 0x84,
        }
    }

    /// Whether `byte` indexes 16-bit items (so item *n* lives at byte `2n`)
    /// rather than a byte offset.
    #[must_use]
    pub const fn is_item_indexed(self) -> bool {
        matches!(self, Self::C | Self::T)
    }

    /// Whether the area only ever carries 16-bit words: analog areas, plus the
    /// indexed counter/timer areas.
    #[must_use]
    pub const fn is_word_only(self) -> bool {
        matches!(self, Self::Ai | Self::Aq | Self::C | Self::T)
    }

    /// Widest byte extent the area can reach, used to bound the backing image
    /// and to reject a mapping no real S7-200 would answer.
    ///
    /// These are the *family* maxima (the widest S7-200 CPU), not per-CPU ones:
    /// `AI` runs to `AIW62` and `AQ` to `AQW30` as 16-bit channels, `SM` covers
    /// `SM0.0`–`SM549.7`, `M` is the 256-bit marker area, and `V` is the
    /// S7-200 SMART ceiling. A smaller CPU rejects the same address on the wire;
    /// a mapping inside these bounds is at least addressable by some S7-200.
    #[must_use]
    pub const fn max_byte(self) -> u32 {
        match self {
            // 32 input channels x 2 bytes, 16 output channels x 2 bytes.
            Self::Ai => 64,
            Self::Aq => 32,
            // Item-indexed: 256 counters / timers, two wire bytes each.
            Self::C | Self::T => 512,
            Self::S => 8,
            Self::Sm => 550,
            Self::I | Self::Q => 32,
            Self::M => 32,
            Self::V => 65_536,
        }
    }

    /// Wire-side DB number: `V` is DB1, everything else travels with 0.
    #[must_use]
    pub const fn wire_db(self) -> u16 {
        match self {
            Self::V => 1,
            _ => 0,
        }
    }
}

/// Value type a mapping carries. `Bool` needs a `bit`, the numbers do not.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PpiType {
    Bool,
    #[serde(alias = "byte")]
    U8,
    I8,
    #[serde(alias = "word")]
    U16,
    #[serde(alias = "int")]
    I16,
    #[serde(alias = "dword")]
    U32,
    #[serde(alias = "dint")]
    I32,
    #[serde(alias = "real")]
    F32,
}

impl PpiType {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Bool => "bool",
            Self::U8 => "u8",
            Self::I8 => "i8",
            Self::U16 => "u16",
            Self::I16 => "i16",
            Self::U32 => "u32",
            Self::I32 => "i32",
            Self::F32 => "f32",
        }
    }

    #[must_use]
    pub const fn is_bool(self) -> bool {
        matches!(self, Self::Bool)
    }

    #[must_use]
    pub(crate) const fn width(self) -> usize {
        match self.num_type() {
            Some(ty) => ty.width(),
            None => 1,
        }
    }

    #[must_use]
    pub(crate) const fn num_type(self) -> Option<NumType> {
        match self {
            Self::Bool => None,
            Self::U8 => Some(NumType::U8),
            Self::I8 => Some(NumType::I8),
            Self::U16 => Some(NumType::U16),
            Self::I16 => Some(NumType::I16),
            Self::U32 => Some(NumType::U32),
            Self::I32 => Some(NumType::I32),
            Self::F32 => Some(NumType::F32),
        }
    }
}

/// One `point → S7-200 address` entry.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PpiMap {
    /// Model point as `device.variable`. Missing at runtime reads 0 and warns
    /// once, matching the other PLC faces.
    pub point: String,
    pub area: PpiArea,
    /// Byte offset for the byte areas; **item index** for `C`/`T` (so item 3 of
    /// `T` is `byte: 3` and occupies wire bytes `6..8`).
    pub byte: u32,
    /// Bit offset `0..=7`; required for `type: bool`, forbidden otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bit: Option<u8>,
    #[serde(rename = "type")]
    pub ty: PpiType,
}

/// Byte extent a mapping occupies on the wire, accounting for the item-indexed
/// counter/timer areas.
#[must_use]
pub(crate) fn wire_span(map: &PpiMap) -> (u32, usize) {
    if map.area.is_item_indexed() {
        (map.byte.saturating_mul(2), 2)
    } else {
        (map.byte, map.ty.width())
    }
}

/// Validate a mapping set: unique points, shape/bit agreement, per-area address
/// window, and pairwise non-overlap. Returns the first error with the offending
/// point named so the driver can report it against `options.mappings`.
///
/// # Errors
/// A human-readable message naming the point and the rule it broke.
pub fn validate_maps(maps: &[PpiMap]) -> Result<(), String> {
    let mut seen: HashSet<&str> = HashSet::new();
    let mut spans: BTreeMap<PpiArea, Vec<(u32, usize, &str)>> = BTreeMap::new();
    for map in maps {
        if map.point.trim().is_empty() {
            return Err("s7ppi mapping point must not be empty".to_string());
        }
        if !seen.insert(map.point.as_str()) {
            return Err(format!(
                "s7ppi: point {:?} is mapped more than once",
                map.point
            ));
        }
        match (map.ty.is_bool(), map.bit) {
            (true, None) => {
                return Err(format!(
                    "s7ppi: point {:?} has type bool but no bit (use bit: 0..=7)",
                    map.point
                ))
            }
            (true, Some(bit)) if bit > 7 => {
                return Err(format!(
                    "s7ppi: point {:?} has bit {bit}, expected 0..=7",
                    map.point
                ))
            }
            (false, Some(_)) => {
                return Err(format!(
                    "s7ppi: point {:?} has bit set but type {} is not bool",
                    map.point,
                    map.ty.as_str()
                ))
            }
            _ => {}
        }
        if map.area.is_word_only() && !matches!(map.ty, PpiType::U16 | PpiType::I16) {
            return Err(format!(
                "s7ppi: point {:?} maps a {} to area {}, which only holds 16-bit words (use u16 or i16)",
                map.point,
                map.ty.as_str(),
                map.area.as_str()
            ));
        }
        // A bool is one bit of one byte; everything else spans its width.
        let (start, len) = wire_span(map);
        let last = start.saturating_add(len as u32).saturating_sub(1);
        if last >= map.area.max_byte() {
            return Err(format!(
                "s7ppi: point {:?} at {} {start} ({len} byte(s)) exceeds the S7-200 {} window (max byte {})",
                map.point,
                map.area.as_str(),
                map.area.as_str(),
                map.area.max_byte() - 1
            ));
        }
        spans
            .entry(map.area)
            .or_default()
            .push((start, len, map.point.as_str()));
    }
    for (area, bucket) in &mut spans {
        bucket.sort();
        for pair in bucket.windows(2) {
            let (start_a, len_a, point_a) = pair[0];
            let (start_b, len_b, point_b) = pair[1];
            if start_a < start_b.saturating_add(len_b as u32)
                && start_b < start_a.saturating_add(len_a as u32)
            {
                return Err(format!(
                    "s7ppi: points {point_a:?} and {point_b:?} overlap in area {} at byte {}",
                    area.as_str(),
                    start_a.max(start_b)
                ));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(yaml: &str) -> PpiMap {
        serde_yaml::from_str(yaml).expect("mapping fixture")
    }

    #[test]
    fn wire_codes_match_the_ppi_table() {
        assert_eq!(PpiArea::Ai.code(), 0x06);
        assert_eq!(PpiArea::Aq.code(), 0x07);
        assert_eq!(PpiArea::Sm.code(), 0x05);
        assert_eq!(PpiArea::C.code(), 0x1E);
        assert_eq!(PpiArea::T.code(), 0x1F);
        assert_eq!(PpiArea::V.code(), 0x84);
        // V is the only area that travels as a DB.
        assert_eq!(PpiArea::V.wire_db(), 1);
        assert_eq!(PpiArea::M.wire_db(), 0);
    }

    #[test]
    fn sane_mappings_are_accepted() {
        assert!(validate_maps(&[map("{point: a, area: v, byte: 0, type: f32}")]).is_ok());
        assert!(validate_maps(&[map("{point: a, area: ai, byte: 0, type: i16}")]).is_ok());
        assert!(validate_maps(&[
            map("{point: a, area: sm, byte: 0, bit: 0, type: bool}"),
            map("{point: b, area: t, byte: 3, type: u16}"),
        ])
        .is_ok());
    }

    #[test]
    fn analog_windows_are_enforced() {
        // AIW64 is past the family ceiling of AIW62.
        let error = validate_maps(&[map("{point: a, area: ai, byte: 64, type: u16}")])
            .expect_err("beyond the analog-input window");
        assert!(error.contains("max byte 63"), "{error}");
        assert!(error.contains("ai"), "{error}");
        // The last legal input channel fits; the first illegal output does not,
        // because AQ is half as wide as AI.
        assert!(validate_maps(&[map("{point: a, area: ai, byte: 62, type: u16}")]).is_ok());
        assert!(validate_maps(&[map("{point: a, area: aq, byte: 30, type: u16}")]).is_ok());
        let error = validate_maps(&[map("{point: a, area: aq, byte: 32, type: u16}")])
            .expect_err("beyond the analog-output window");
        assert!(error.contains("aq"), "{error}");
        // A multi-byte type cannot straddle the boundary unnoticed: the SM
        // window covers bytes 0..=549, so a u16 has to start at 548 or earlier.
        assert!(validate_maps(&[map("{point: a, area: sm, byte: 548, type: u16}")]).is_ok());
        let error = validate_maps(&[map("{point: a, area: sm, byte: 549, type: u16}")])
            .expect_err("u16 straddling the window edge");
        assert!(error.contains("max byte 549"), "{error}");
    }

    #[test]
    fn word_only_areas_refuse_narrow_types() {
        let error = validate_maps(&[map("{point: a, area: ai, byte: 0, type: u8}")])
            .expect_err("byte into a word area");
        assert!(error.contains("16-bit words"), "{error}");
    }

    #[test]
    fn overlapping_and_malformed_claims_are_rejected() {
        let error = validate_maps(&[
            map("{point: a, area: v, byte: 0, type: f32}"),
            map("{point: b, area: v, byte: 2, type: u16}"),
        ])
        .expect_err("overlap");
        assert!(error.contains("overlap"), "{error}");

        // item-indexed areas must not be double-scaled twice over: T3 and T4 do
        // not overlap, T3 and a 2-byte claim at wire byte 6 do.
        assert!(validate_maps(&[
            map("{point: a, area: t, byte: 3, type: u16}"),
            map("{point: b, area: t, byte: 4, type: u16}"),
        ])
        .is_ok());

        assert!(validate_maps(&[map("{point: a, area: sm, byte: 0, type: bool}")]).is_err());
        assert!(
            validate_maps(&[map("{point: a, area: sm, byte: 0, bit: 9, type: bool}")]).is_err()
        );
        assert!(validate_maps(&[map("{point: a, area: v, byte: 0, bit: 1, type: u16}")]).is_err());
        let error = validate_maps(&[
            map("{point: a, area: v, byte: 0, type: u16}"),
            map("{point: a, area: v, byte: 10, type: u16}"),
        ])
        .expect_err("duplicate");
        assert!(error.contains("more than once"), "{error}");
    }

    #[test]
    fn wire_span_scales_item_indexed_areas() {
        let t3 = map("{point: a, area: t, byte: 3, type: u16}");
        assert_eq!(wire_span(&t3), (6, 2));
        let v0 = map("{point: a, area: v, byte: 4, type: f32}");
        assert_eq!(wire_span(&v0), (4, 4));
    }
}
