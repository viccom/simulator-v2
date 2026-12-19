// Adapted from the simulator v1 project (MIT OR Apache-2.0) Copyright (c) 2026 viccom — /home/ncpe/iot-git/simulator

//! Mitsubishi MELSEC MC 3E/4E binary server configuration.
//!
//! One protocol-side mapping table references shared points by name.
//! Word devices carry numeric values; bit devices carry bools. Device
//! extents are derived from the mappings and bound the sparse request
//! surface.

use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum MelsecFrame {
    #[default]
    Auto,
    #[serde(rename = "3e", alias = "3E")]
    ThreeE,
    #[serde(rename = "4e", alias = "4E")]
    FourE,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum MelsecWordOrder {
    /// First word is the low 16 bits (plc-comm-slmp / iQ-R default).
    #[default]
    LowHigh,
    /// First word is the high 16 bits.
    HighLow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize, Serialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum MelsecDevice {
    D,
    W,
    M,
    X,
    Y,
    B,
    F,
}

impl MelsecDevice {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::D => "D",
            Self::W => "W",
            Self::M => "M",
            Self::X => "X",
            Self::Y => "Y",
            Self::B => "B",
            Self::F => "F",
        }
    }

    pub fn from_code(code: u8) -> Option<Self> {
        Some(match code {
            0xA8 => Self::D,
            0xB4 => Self::W,
            0x90 => Self::M,
            0x9C => Self::X,
            0x9D => Self::Y,
            0xA0 => Self::B,
            0x93 => Self::F,
            _ => return None,
        })
    }

    pub fn is_bit(self) -> bool {
        matches!(self, Self::M | Self::X | Self::Y | Self::B | Self::F)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum MelsecType {
    Bool,
    U16,
    I16,
    U32,
    I32,
    F32,
}

impl MelsecType {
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

    pub fn width_words(self) -> usize {
        match self {
            Self::Bool => 0, // bit devices; no words
            Self::U16 | Self::I16 => 1,
            Self::U32 | Self::I32 | Self::F32 => 2,
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MelsecMap {
    pub point: String,
    pub device: MelsecDevice,
    pub address: u32,
    #[serde(rename = "type")]
    pub ty: MelsecType,
}

/// Validate a mapping set: unique points, bit⇔bool agreement, the 24-bit
/// device-space bound, and pairwise non-overlap. Returns the first error
/// with the offending mapping named.
///
/// Overlap detection is O(n log n): claims are bucketed per device, sorted by
/// address and compared only against their immediate neighbour. The former
/// all-pairs scan made a 100k-point mapping table take ~11 s to validate.
pub fn validate_maps(maps: &[MelsecMap]) -> Result<(), String> {
    let mut seen: HashSet<&str> = HashSet::new();
    let mut claims: BTreeMap<MelsecDevice, Vec<Claim<'_>>> = BTreeMap::new();
    for map in maps {
        if map.point.trim().is_empty() {
            return Err("melsec mapping point must not be empty".to_string());
        }
        if !seen.insert(map.point.as_str()) {
            return Err(format!(
                "melsec: point {:?} is mapped more than once",
                map.point
            ));
        }
        if map.device.is_bit() != map.ty.is_bool() {
            return Err(format!(
                "melsec: point {:?} device {} is {} but type {}",
                map.point,
                map.device.as_str(),
                if map.device.is_bit() { "bit" } else { "word" },
                map.ty.as_str()
            ));
        }
        let last = map
            .address
            .checked_add((map.ty.width_words() as u32).saturating_sub(1));
        if map.address > 0x00FF_FFFF || last.is_none_or(|a| a > 0x00FF_FFFF) {
            return Err(format!(
                "melsec: point {:?} address {} + {} word(s) exceeds the 24-bit device space",
                map.point,
                map.address,
                map.ty.width_words()
            ));
        }
        claims.entry(map.device).or_default().push(Claim::of(map));
    }
    for (device, bucket) in &mut claims {
        bucket.sort_by_key(|claim| claim.map.address);
        for pair in bucket.windows(2) {
            if pair[0].overlaps(&pair[1]) {
                return Err(format!(
                    "melsec: points {:?} and {:?} overlap on device {} address {}",
                    pair[0].map.point,
                    pair[1].map.point,
                    device.as_str(),
                    pair[1].map.address
                ));
            }
        }
    }
    Ok(())
}

struct Claim<'a> {
    map: &'a MelsecMap,
    len: u32,
}

impl<'a> Claim<'a> {
    fn of(map: &'a MelsecMap) -> Self {
        Self {
            map,
            len: map.ty.width_words().max(1) as u32,
        }
    }

    fn overlaps(&self, other: &Self) -> bool {
        if self.map.ty.is_bool() && other.map.ty.is_bool() {
            return self.map.address == other.map.address;
        }
        self.map.address < other.map.address.saturating_add(other.len)
            && other.map.address < self.map.address.saturating_add(self.len)
    }
}
