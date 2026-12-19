// Adapted from the simulator v1 project (MIT OR Apache-2.0) Copyright (c) 2026 viccom — /home/ncpe/iot-git/simulator

//! S7comm server configuration.
//!
//! The mapping is a protocol-side table (like PMU's channel list), not
//! an extension of `PointCfg`: S7 addresses are `(area, db, byte, bit)`
//! and do not fit the Modbus-shaped fields. Addresses are validated for
//! overlap at load time; point existence is deliberately *not* checked
//! because REST CRUD can add/remove points while the server runs.

use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::plc_common::NumType;

/// Highest byte address that still fits S7's 24-bit bit address when
/// multiplied by 8 (0xFFFFFF bits => 0x1F_FFFF bytes).
pub(crate) const MAX_BYTE_ADDRESS: u32 = 0x1F_FFFF;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum S7CpuState {
    #[default]
    Run,
    Stop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum S7Area {
    Db,
    #[serde(alias = "marker", alias = "merker")]
    Mk,
    #[serde(alias = "input")]
    Pe,
    #[serde(alias = "output")]
    Pa,
}

impl S7Area {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Db => "db",
            Self::Mk => "mk",
            Self::Pe => "pe",
            Self::Pa => "pa",
        }
    }

    /// S7 area code used by ReadVar/WriteVar (0x84, 0x83, 0x81, 0x82).
    pub(crate) fn code(self) -> u8 {
        match self {
            Self::Db => 0x84,
            Self::Mk => 0x83,
            Self::Pe => 0x81,
            Self::Pa => 0x82,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum S7Type {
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

impl S7Type {
    pub(crate) fn as_str(self) -> &'static str {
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

    pub(crate) fn is_bool(self) -> bool {
        self == Self::Bool
    }

    /// Byte width used for overlap checks (bool occupies its containing
    /// byte, so other fields may not claim that byte).
    pub(crate) fn width(self) -> usize {
        self.num_type().map_or(1, NumType::width)
    }

    pub(crate) fn num_type(self) -> Option<NumType> {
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

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct S7Map {
    /// Model point as `device.variable`. Missing at runtime is a warning
    /// + reads 0, not a load error.
    pub point: String,
    pub area: S7Area,
    /// DB number; must be 0 for non-DB areas.
    #[serde(default, skip_serializing_if = "is_zero_u16")]
    pub db: u16,
    /// Byte offset inside the area (DB/MK/PE/PA).
    pub byte: u32,
    /// Bit offset 0..=7; required for `type: bool`, forbidden otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bit: Option<u8>,
    #[serde(rename = "type")]
    pub ty: S7Type,
}

fn is_zero_u16(v: &u16) -> bool {
    *v == 0
}

struct Claim<'a> {
    map: &'a S7Map,
    start: u32,
    len: u32,
    bit: Option<u8>,
}

impl<'a> Claim<'a> {
    fn new(map: &'a S7Map) -> Self {
        Self {
            map,
            start: map.byte,
            len: map.ty.width() as u32,
            bit: map.bit,
        }
    }
}

/// One mapping's byte/bit footprint, keyed by its area and DB.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct AreaKey(S7Area, u16);

/// Validate a mapping set: unique points, db only on area db, bool⇔bit
/// pairing, address space bound, and pairwise non-overlap. Returns the
/// first error with the offending point named, so the driver-level config
/// error can point at `options.mappings`.
///
/// Overlap detection is O(n log n): claims are bucketed per `(area, db)`
/// and compared only against their immediate neighbours after a sort,
/// instead of the former all-pairs scan that made a 100k-point mapping
/// table take ~12 s to validate (T8.2).
pub fn validate_maps(maps: &[S7Map]) -> Result<(), String> {
    let mut seen: HashSet<&str> = HashSet::new();
    let mut claims: BTreeMap<AreaKey, Vec<Claim<'_>>> = BTreeMap::new();
    for map in maps {
        if map.point.trim().is_empty() {
            return Err("s7 mapping point must not be empty".to_string());
        }
        if !seen.insert(map.point.as_str()) {
            return Err(format!(
                "s7: point {:?} is mapped more than once",
                map.point
            ));
        }
        if map.area != S7Area::Db && map.db != 0 {
            return Err(format!(
                "s7: point {:?} sets db={} on area {} (db is only valid for area db)",
                map.point,
                map.db,
                map.area.as_str()
            ));
        }
        match (map.ty.is_bool(), map.bit) {
            (true, None) => {
                return Err(format!(
                    "s7: point {:?} has type bool but no bit (use bit: 0..=7)",
                    map.point
                ))
            }
            (true, Some(bit)) if bit > 7 => {
                return Err(format!(
                    "s7: point {:?} has bit {bit}, expected 0..=7",
                    map.point
                ))
            }
            (false, Some(_)) => {
                return Err(format!(
                    "s7: point {:?} has bit set but type {} is not bool",
                    map.point,
                    map.ty.as_str()
                ))
            }
            _ => {}
        }
        // The whole field must fit, not just its first byte: a u32 at
        // 0x1F_FFFF would otherwise run past the 24-bit bit address space.
        let last_byte = map
            .byte
            .checked_add((map.ty.width() as u32).saturating_sub(1));
        if last_byte.is_none_or(|b| b > MAX_BYTE_ADDRESS) {
            return Err(format!(
                "s7: point {:?} byte {} + {} bytes exceeds the 24-bit address space (max {})",
                map.point,
                map.byte,
                map.ty.width(),
                MAX_BYTE_ADDRESS
            ));
        }
        claims
            .entry(AreaKey(map.area, map.db))
            .or_default()
            .push(Claim::new(map));
    }
    for (key, bucket) in &mut claims {
        bucket.sort_by_key(|claim| (claim.start, claim.bit));
        for pair in bucket.windows(2) {
            if pair[0].overlaps(&pair[1]) {
                return Err(format!(
                    "s7: points {:?} and {:?} overlap at area {} db {} byte {}",
                    pair[0].map.point,
                    pair[1].map.point,
                    key.0.as_str(),
                    key.1,
                    pair[1].map.byte
                ));
            }
        }
    }
    Ok(())
}

impl Claim<'_> {
    fn overlaps(&self, other: &Self) -> bool {
        match (self.bit, other.bit) {
            (Some(a), Some(b)) => self.start == other.start && a == b,
            (Some(_), None) => {
                other.start <= self.start && self.start < other.start.saturating_add(other.len)
            }
            (None, Some(_)) => {
                self.start <= other.start && other.start < self.start.saturating_add(self.len)
            }
            (None, None) => {
                self.start < other.start.saturating_add(other.len)
                    && other.start < self.start.saturating_add(self.len)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(yaml: &str) -> S7Map {
        serde_yaml::from_str(yaml).expect("mapping fixture")
    }

    #[test]
    fn overlapping_and_misplaced_claims_are_rejected() {
        assert!(validate_maps(&[map("{point: a, area: db, db: 1, byte: 0, type: f32}")]).is_ok());

        // f32 at byte 0 and u16 at byte 2 overlap.
        let error = validate_maps(&[
            map("{point: a, area: db, db: 1, byte: 0, type: f32}"),
            map("{point: b, area: db, db: 1, byte: 2, type: u16}"),
        ])
        .expect_err("overlap");
        assert!(error.contains("overlap"), "{error}");

        // db number on a non-db area.
        let error = validate_maps(&[map("{point: a, area: mk, db: 2, byte: 0, type: u16}")])
            .expect_err("db on mk");
        assert!(error.contains("only valid for area db"), "{error}");

        // bool without bit, bit without bool, out-of-range bit.
        assert!(validate_maps(&[map("{point: a, area: mk, byte: 0, type: bool}")]).is_err());
        assert!(validate_maps(&[map("{point: a, area: mk, byte: 0, bit: 1, type: u16}")]).is_err());
        assert!(
            validate_maps(&[map("{point: a, area: mk, byte: 0, bit: 9, type: bool}")]).is_err()
        );

        // Duplicate point name.
        let error = validate_maps(&[
            map("{point: a, area: mk, byte: 0, type: u16}"),
            map("{point: a, area: mk, byte: 10, type: u16}"),
        ])
        .expect_err("duplicate");
        assert!(error.contains("more than once"), "{error}");

        // The 24-bit boundary: a u32 at 0x1F_FFFF must be refused.
        assert!(
            validate_maps(&[map("{point: a, area: db, db: 1, byte: 2097151, type: u32}")]).is_err()
        );
    }
}
