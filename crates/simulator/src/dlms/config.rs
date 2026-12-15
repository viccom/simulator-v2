// Adapted from the simulator v1 project (MIT OR Apache-2.0) Copyright (c) 2026 viccom — /home/ncpe/iot-git/simulator

//! DLMS/COSEM server configuration.
//!
//! The object list is a protocol-side table (the same shape as PMU's
//! channel list and the PLC vendor mappings): each COSEM object names a
//! shared point, or carries a static string. Point existence is
//! deliberately **not** checked at load time — the object table is protocol
//! config and outlives any single model revision, so the store resolves names
//! on every access and reads `Null` (with a one-time warning) when a point is
//! missing.
//!
//! Opt-in: an absent section or `bind: "off"` disables the server, so no
//! process ever binds the IANA DLMS port 4059 by accident.

use std::collections::HashSet;

use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};

use dlms_cosem_kit::obis::Obis;

/// Largest static VisibleString/OctetString value. Bounded by the
/// server's value buffer (`VALUE_CAP` in `server.rs`); 4096 leaves room
/// for the A-XDR tag/length overhead and the surrounding APDU.
pub const MAX_STATIC_VALUE: usize = 4096;

/// How a client proves who it is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DlmsAuth {
    /// Public client, no authentication.
    #[default]
    None,
    /// Low-level security: the password travels in the AARQ.
    Low,
    /// High-level security with GMAC (the mechanism in general use).
    HighGmac,
}

/// What protection the server applies and demands.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DlmsSecurity {
    /// No ciphering.
    #[default]
    None,
    /// Authenticated and encrypted, security suite 0 (AES-GCM-128).
    Encrypted,
}

/// Attribute 2 read/write permission for a point-backed object.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DlmsAccess {
    #[default]
    Read,
    ReadWrite,
}

/// One COSEM object exposed by the simulator.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DlmsObjectCfg {
    /// OBIS logical name, e.g. `"1-0:1.8.0*255"`.
    pub obis: String,
    /// COSEM interface class: 1 = Data, 3 = Register, 4 = Extended
    /// Register. Other classes are not implemented. Omitted: inferred as
    /// 1 for `text`/`octets` and 3 for a point-backed object.
    #[serde(default)]
    pub class_id: Option<u16>,
    /// Shared point backing attribute 2. Exactly one of `point`, `text`
    /// and `octets` must be set.
    #[serde(default)]
    pub point: Option<String>,
    /// Static VisibleString value (class 1 only), typically a serial
    /// number or device name.
    #[serde(default)]
    pub text: Option<String>,
    /// Static OctetString value as hex digits (class 1 only).
    #[serde(default)]
    pub octets: Option<String>,
    /// Attribute 2 permission. Static objects are always read-only.
    #[serde(default)]
    pub access: DlmsAccess,
    /// Register scaler (attribute 3), classes 3/4.
    #[serde(default)]
    pub scaler: i8,
    /// DLMS unit enum (attribute 3), classes 3/4. 0 = no unit.
    #[serde(default)]
    pub unit: u8,
}

impl DlmsObjectCfg {
    /// Explicit class, else Data for a static value and Register for a
    /// point (the overwhelmingly common mapping).
    fn effective_class_id(&self) -> u16 {
        self.class_id
            .unwrap_or(if self.text.is_some() || self.octets.is_some() {
                1
            } else {
                3
            })
    }
}

/// A validated COSEM object the store consults.
#[derive(Debug, Clone)]
pub struct DlmsObject {
    pub class_id: u16,
    pub obis: Obis,
    pub source: DlmsSource,
    pub writable: bool,
    pub scaler: i8,
    pub unit: u8,
}

#[derive(Debug, Clone)]
pub enum DlmsSource {
    Point(String),
    VisibleString(Vec<u8>),
    OctetString(Vec<u8>),
}

pub fn parse_system_title(s: &str) -> Result<[u8; 8]> {
    if s.len() == 16 && s.bytes().all(|b| b.is_ascii_hexdigit()) {
        let bytes = decode_hex(s)?;
        let arr: [u8; 8] = bytes
            .try_into()
            .map_err(|_| anyhow::anyhow!("dlms.system_title must be 8 bytes"))?;
        return Ok(arr);
    }
    if s.is_ascii() && s.len() == 8 {
        let mut arr = [0u8; 8];
        arr.copy_from_slice(s.as_bytes());
        return Ok(arr);
    }
    bail!("dlms.system_title must be 8 ASCII characters or 16 hex digits (got {s:?})")
}

pub fn parse_key16(what: &str, s: &str) -> Result<[u8; 16]> {
    if s.len() != 32 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        bail!("{what} must be exactly 32 hex digits (16 bytes)");
    }
    let bytes = decode_hex(s)?;
    bytes
        .try_into()
        .map_err(|_| anyhow::anyhow!("{what} must be exactly 16 bytes"))
}

pub fn decode_hex(s: &str) -> Result<Vec<u8>> {
    let s = s.trim();
    if s.len() % 2 != 0 {
        bail!("hex string has an odd number of digits");
    }
    let mut out = Vec::with_capacity(s.len() / 2);
    for pair in s.as_bytes().chunks(2) {
        let hi = hex_digit(pair[0])?;
        let lo = hex_digit(pair[1])?;
        out.push((hi << 4) | lo);
    }
    Ok(out)
}

fn hex_digit(b: u8) -> Result<u8> {
    match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        b'A'..=b'F' => Ok(b - b'A' + 10),
        _ => bail!("invalid hex digit {:?}", b as char),
    }
}

/// Parse a validated object table into the form the store uses.
pub fn build_objects(objects: &[DlmsObjectCfg]) -> Result<Vec<DlmsObject>> {
    let mut out = Vec::with_capacity(objects.len());
    for o in objects {
        let obis =
            Obis::parse(&o.obis).map_err(|_| anyhow::anyhow!("invalid OBIS {:?}", o.obis))?;
        let source = match (&o.point, &o.text, &o.octets) {
            (Some(point), None, None) => DlmsSource::Point(point.clone()),
            (None, Some(text), None) => DlmsSource::VisibleString(text.as_bytes().to_vec()),
            (None, None, Some(hex)) => DlmsSource::OctetString(
                decode_hex(hex).map_err(|e| anyhow::anyhow!("invalid octets for {obis}: {e}"))?,
            ),
            _ => bail!("dlms object {obis}: exactly one of point/text/octets is required"),
        };
        out.push(DlmsObject {
            class_id: o.effective_class_id(),
            obis,
            source,
            writable: o.access == DlmsAccess::ReadWrite && o.point.is_some(),
            scaler: o.scaler,
            unit: o.unit,
        });
    }
    Ok(out)
}

/// Validate a COSEM object table (the object part of the v1 `DlmsCfg::validate`).
pub fn validate_objects(objects: &[DlmsObjectCfg]) -> Result<()> {
    let mut seen_obis = HashSet::new();
    for (i, o) in objects.iter().enumerate() {
        let obis = Obis::parse(&o.obis).map_err(|_| {
            anyhow::anyhow!("dlms.objects[{i}].obis {:?} is not an OBIS name", o.obis)
        })?;
        if !seen_obis.insert(obis) {
            bail!("dlms.objects[{i}]: duplicate OBIS {}", o.obis);
        }
        let class_id = o.effective_class_id();
        if !matches!(class_id, 1 | 3 | 4) {
            bail!("dlms.objects[{i}] {obis}: unsupported class_id {class_id}");
        }
        let sources = usize::from(o.point.is_some())
            + usize::from(o.text.is_some())
            + usize::from(o.octets.is_some());
        if sources != 1 {
            bail!("dlms.objects[{i}] {obis}: set exactly one of point/text/octets");
        }
        if o.text.is_some() || o.octets.is_some() {
            if class_id != 1 {
                bail!("dlms.objects[{i}] {obis}: static text/octets require class_id 1");
            }
            if o.access != DlmsAccess::Read {
                bail!("dlms.objects[{i}] {obis}: static text/octets are read-only");
            }
        }
        if class_id != 1 && o.point.is_none() {
            bail!("dlms.objects[{i}] {obis}: class_id {class_id} requires a point mapping");
        }
        if let Some(text) = &o.text {
            if text.len() > MAX_STATIC_VALUE {
                bail!("dlms.objects[{i}] {obis}: text exceeds {MAX_STATIC_VALUE}");
            }
        }
        if let Some(hex) = &o.octets {
            let bytes = decode_hex(hex)
                .map_err(|e| anyhow::anyhow!("dlms.objects[{i}] {obis}: invalid octets: {e}"))?;
            if bytes.len() > MAX_STATIC_VALUE {
                bail!("dlms.objects[{i}] {obis}: octets exceed {MAX_STATIC_VALUE}");
            }
        }
        if o.point.as_deref().is_some_and(|p| p.trim().is_empty()) {
            bail!("dlms.objects[{i}] {obis}: point name must not be empty");
        }
    }
    Ok(())
}
