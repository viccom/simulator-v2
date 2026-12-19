// Adapted from the simulator v1 project (MIT OR Apache-2.0) Copyright (c) 2026 viccom — /home/ncpe/iot-git/simulator

//! Omron FINS server configuration.
//!
//! FINS memory addresses are `(area, word, bit)`; DM has no bit access.
//! The same point table is exposed over FINS/UDP and FINS/TCP.

use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum FinsWordOrder {
    #[default]
    LowHigh,
    HighLow,
}

#[allow(clippy::upper_case_acronyms)] // protocol spelling: CIO/WR/HR/DM/AR
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize, Serialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum FinsArea {
    CIO,
    WR,
    HR,
    DM,
    AR,
}

impl FinsArea {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::CIO => "CIO",
            Self::WR => "WR",
            Self::HR => "HR",
            Self::DM => "DM",
            Self::AR => "AR",
        }
    }

    pub fn max_words(self) -> u16 {
        // W342 (CS/CJ/CP/NSJ) I/O memory address designations.
        match self {
            Self::CIO => 6144,
            Self::WR | Self::HR => 512,
            Self::DM => 32768,
            Self::AR => 960,
        }
    }

    pub fn from_word_code(code: u8) -> Option<Self> {
        Some(match code {
            0xB0 => Self::CIO,
            0xB1 => Self::WR,
            0xB2 => Self::HR,
            0x82 => Self::DM,
            0xB3 => Self::AR,
            _ => return None,
        })
    }

    pub fn from_bit_code(code: u8) -> Option<Self> {
        Some(match code {
            0x30 => Self::CIO,
            0x31 => Self::WR,
            0x32 => Self::HR,
            0x33 => Self::AR,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum FinsType {
    Bool,
    U16,
    I16,
    U32,
    I32,
    F32,
}

impl FinsType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Bool => "bool",
            Self::U16 => "u16",
            Self::I16 => "i16",
            Self::U32 => "u32",
            Self::I32 => "i32",
            Self::F32 => "f32",
        }
    }

    pub fn is_bool(self) -> bool {
        self == Self::Bool
    }

    pub fn width_words(self) -> u8 {
        match self {
            Self::Bool => 1, // one word containing the bit
            Self::U16 | Self::I16 => 1,
            Self::U32 | Self::I32 | Self::F32 => 2,
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FinsMap {
    pub point: String,
    pub area: FinsArea,
    pub address: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bit: Option<u8>,
    #[serde(rename = "type")]
    pub ty: FinsType,
}

/// Validate a mapping set: unique points, DM-has-no-bit, bool⇔bit pairing,
/// area capacity, and pairwise overlap. Returns the first error with the
/// offending mapping named.
///
/// Overlap detection is O(n log n): claims are bucketed per area, sorted by
/// `(address, bit)` and compared only against their immediate neighbour. The
/// former all-pairs scan made a 100k-point mapping table take seconds to
/// validate (T8.2).
pub fn validate_maps(maps: &[FinsMap]) -> Result<(), String> {
    let mut seen: HashSet<&str> = HashSet::new();
    let mut claims: BTreeMap<FinsArea, Vec<Claim<'_>>> = BTreeMap::new();
    for map in maps {
        if map.point.trim().is_empty() {
            return Err("fins mapping point must not be empty".to_string());
        }
        if !seen.insert(map.point.as_str()) {
            return Err(format!(
                "fins: point {:?} is mapped more than once",
                map.point
            ));
        }
        if map.ty.is_bool() {
            if map.area == FinsArea::DM {
                return Err(format!(
                    "fins: point {:?} maps bool into DM (DM has no bit access)",
                    map.point
                ));
            }
            if map.bit.is_none_or(|b| b > 15) {
                return Err(format!(
                    "fins: point {:?} bool requires bit 0..=15",
                    map.point
                ));
            }
        } else if map.bit.is_some() {
            return Err(format!(
                "fins: point {:?} type {} forbids a bit",
                map.point,
                map.ty.as_str()
            ));
        }
        let width = map.ty.width_words();
        let last = map.address.checked_add(width.saturating_sub(1) as u16);
        if map.address >= map.area.max_words() || last.is_none_or(|a| a >= map.area.max_words()) {
            return Err(format!(
                "fins: point {:?} address {} + {} word(s) exceeds {} capacity {}",
                map.point,
                map.address,
                width,
                map.area.as_str(),
                map.area.max_words()
            ));
        }
        claims.entry(map.area).or_default().push(Claim::of(map));
    }
    for (area, bucket) in &mut claims {
        bucket.sort_by_key(|claim| (claim.map.address, claim.map.bit));
        for pair in bucket.windows(2) {
            if pair[0].overlaps(&pair[1]) {
                return Err(format!(
                    "fins: points {:?} and {:?} overlap in {}",
                    pair[0].map.point,
                    pair[1].map.point,
                    area.as_str()
                ));
            }
        }
    }
    Ok(())
}

struct Claim<'a> {
    map: &'a FinsMap,
    len: u16,
}

impl<'a> Claim<'a> {
    fn of(map: &'a FinsMap) -> Self {
        Self {
            map,
            len: map.ty.width_words() as u16,
        }
    }

    fn overlaps(&self, other: &Self) -> bool {
        match (self.map.bit, other.map.bit) {
            (Some(a), Some(b)) => self.map.address == other.map.address && a == b,
            (Some(_), None) => {
                other.map.address <= self.map.address
                    && self.map.address < other.map.address.saturating_add(other.len)
            }
            (None, Some(_)) => {
                self.map.address <= other.map.address
                    && other.map.address < self.map.address.saturating_add(self.len)
            }
            (None, None) => {
                self.map.address < other.map.address.saturating_add(other.len)
                    && other.map.address < self.map.address.saturating_add(self.len)
            }
        }
    }
}
