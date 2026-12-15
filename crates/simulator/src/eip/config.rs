// Adapted from the simulator v1 project (MIT OR Apache-2.0) Copyright (c) 2026 viccom — /home/ncpe/iot-git/simulator

//! EtherNet/IP server configuration.
//!
//! Two independent faces share one point table:
//!   * explicit messaging via a Logix `TagServer` (`explicit_bind`);
//!   * Class 1 implicit I/O via an adapter (`io_tcp_bind` + `io_udp_bind`).
//!
//! The library's two server types each own a TCP listener, so the faces
//! are deliberately separate ports (a real PLC multiplexes them on
//! 44818). Both are opt-in; an absent/`"off"` bind disables that face.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct EipTagMap {
    pub point: String,
    pub tag: String,
    #[serde(rename = "type")]
    pub ty: EipTagType,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum EipTagType {
    Bool,
    Sint,
    Int,
    Dint,
    Lint,
    Usint,
    Uint,
    Udint,
    Ulint,
    Real,
    Lreal,
}

impl EipTagType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Bool => "bool",
            Self::Sint => "sint",
            Self::Int => "int",
            Self::Dint => "dint",
            Self::Lint => "lint",
            Self::Usint => "usint",
            Self::Uint => "uint",
            Self::Udint => "udint",
            Self::Ulint => "ulint",
            Self::Real => "real",
            Self::Lreal => "lreal",
        }
    }

    pub fn is_bool(self) -> bool {
        self == Self::Bool
    }

    pub fn width(self) -> usize {
        match self {
            Self::Bool | Self::Sint | Self::Usint => 1,
            Self::Int | Self::Uint => 2,
            Self::Dint | Self::Udint | Self::Real => 4,
            Self::Lint | Self::Ulint | Self::Lreal => 8,
        }
    }

    pub fn cip_type(self) -> ethernetip_logix::CipType {
        use ethernetip_logix::CipType;
        match self {
            Self::Bool => CipType::Bool,
            Self::Sint => CipType::Sint,
            Self::Int => CipType::Int,
            Self::Dint => CipType::Dint,
            Self::Lint => CipType::Lint,
            Self::Usint => CipType::Usint,
            Self::Uint => CipType::Uint,
            Self::Udint => CipType::Udint,
            Self::Ulint => CipType::Ulint,
            Self::Real => CipType::Real,
            Self::Lreal => CipType::Lreal,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum EipAssemblyKind {
    /// Target → originator data (adapter produces from SharedPoints).
    Input,
    /// Originator → target data (adapter consumes into SharedPoints).
    Output,
    Config,
}

impl EipAssemblyKind {
    pub fn assembly_kind(self) -> ethernetip_connections::AssemblyKind {
        use ethernetip_connections::AssemblyKind;
        match self {
            Self::Input => AssemblyKind::Input,
            Self::Output => AssemblyKind::Output,
            Self::Config => AssemblyKind::Config,
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct EipAssemblyCfg {
    pub instance: u16,
    pub kind: EipAssemblyKind,
    pub size: usize,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct EipAssemblyPointMap {
    pub point: String,
    pub assembly: u16,
    pub offset: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bit: Option<u8>,
    #[serde(rename = "type")]
    pub ty: EipTagType,
}

/// Validate the tag + assembly-point mapping set: unique tags, unique
/// points within tags, assembly references resolvable, bool⇔bit pairing,
/// offsets within the assembly size, and pairwise non-overlap inside an
/// assembly. Returns the first error with the offending mapping named.
pub fn validate_mappings(
    tags: &[EipTagMap],
    assemblies: &[EipAssemblyCfg],
    assembly_points: &[EipAssemblyPointMap],
) -> Result<(), String> {
    let mut seen_tags: std::collections::HashSet<&str> = std::collections::HashSet::new();
    let mut seen_points: std::collections::HashSet<&str> = std::collections::HashSet::new();
    for tag in tags {
        if tag.tag.is_empty() {
            return Err("eip tag name must not be empty".to_string());
        }
        if !seen_tags.insert(tag.tag.as_str()) {
            return Err(format!("eip: tag {:?} is mapped more than once", tag.tag));
        }
        if !seen_points.insert(tag.point.as_str()) {
            return Err(format!(
                "eip: point {:?} is mapped more than once",
                tag.point
            ));
        }
    }
    for map in assembly_points {
        let Some(asm) = assemblies.iter().find(|a| a.instance == map.assembly) else {
            return Err(format!("eip: assembly {} is not declared", map.assembly));
        };
        if map.ty.is_bool() != map.bit.is_some() {
            return Err(format!(
                "eip: point {:?} bool/bit mismatch (type {}, bit {:?})",
                map.point,
                map.ty.as_str(),
                map.bit
            ));
        }
        let width = map.ty.width();
        if map.offset + width > asm.size {
            return Err(format!(
                "eip: point {:?} offset {} + {width} exceeds assembly {} size {}",
                map.point, map.offset, map.assembly, asm.size
            ));
        }
        if asm.kind == EipAssemblyKind::Config {
            return Err(format!(
                "eip: point {:?} maps to a config assembly {}",
                map.point, map.assembly
            ));
        }
    }
    let claims: Vec<AssemblyClaim<'_>> = assembly_points.iter().map(AssemblyClaim::of).collect();
    for i in 0..claims.len() {
        for j in (i + 1)..claims.len() {
            if claims[i].overlaps(&claims[j]) {
                return Err(format!(
                    "eip: points {:?} and {:?} overlap in assembly {}",
                    claims[i].map.point, claims[j].map.point, claims[i].map.assembly
                ));
            }
        }
    }
    Ok(())
}

struct AssemblyClaim<'a> {
    map: &'a EipAssemblyPointMap,
    len: usize,
}

impl<'a> AssemblyClaim<'a> {
    fn of(map: &'a EipAssemblyPointMap) -> Self {
        Self {
            map,
            len: map.ty.width(),
        }
    }

    fn overlaps(&self, other: &Self) -> bool {
        if self.map.assembly != other.map.assembly {
            return false;
        }
        match (self.map.bit, other.map.bit) {
            (Some(a), Some(b)) => self.map.offset == other.map.offset && a == b,
            (Some(_), None) => {
                other.map.offset <= self.map.offset
                    && self.map.offset < other.map.offset.saturating_add(other.len)
            }
            (None, Some(_)) => {
                self.map.offset <= other.map.offset
                    && other.map.offset < self.map.offset.saturating_add(self.len)
            }
            (None, None) => {
                self.map.offset < other.map.offset.saturating_add(other.len)
                    && other.map.offset < self.map.offset.saturating_add(self.len)
            }
        }
    }
}
