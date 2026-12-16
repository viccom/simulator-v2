//! DL/T 645 driver options: station, password, and the `point -> DI` table.
//!
//! The mapping table is validated at `bind` (and therefore at `simulator
//! check` time): every DI must be one the 2007 table knows and appear at most
//! once. A mapping to a missing model point is not a load error — it answers
//! the "no requested data" exception at runtime and warns once, matching the
//! other projection faces.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::di::{lookup, DataId, Format};
use super::frame::MeterAddr;

/// Station used when `options.station` is omitted.
pub const DEFAULT_STATION: &str = "000000000001";
/// Password used when `options.password` is omitted.
pub const DEFAULT_PASSWORD: &str = "00000000";

/// One `point -> DI` entry as written in `options.mappings`.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Dlt645Map {
    /// Model point as `device.variable`.
    pub point: String,
    /// 8-digit hexadecimal data identifier in canonical `DI3 DI2 DI1 DI0` order.
    pub di: String,
}

/// A validated mapping with its model point split out and DI decoded.
#[derive(Debug, Clone)]
pub struct ResolvedMap {
    pub point: String,
    pub device: String,
    pub variable: String,
    pub di: DataId,
    pub format: Format,
    pub writable: bool,
}

/// Resolve and validate a mapping table.
///
/// # Errors
/// A human-readable message naming the offending mapping when a point is empty
/// or malformed, a DI is unknown/duplicated, or the table cannot be served.
pub fn resolve_maps(maps: &[Dlt645Map]) -> Result<BTreeMap<DataId, ResolvedMap>, String> {
    let mut resolved = BTreeMap::new();
    for map in maps {
        let point = map.point.trim();
        if point.is_empty() {
            return Err("dlt645 mapping point must not be empty".to_string());
        }
        let (device, variable) = point
            .split_once('.')
            .ok_or_else(|| format!("dlt645 mapping point {point:?} must be device.variable"))?;
        if device.is_empty() || variable.is_empty() {
            return Err(format!(
                "dlt645 mapping point {point:?} must be device.variable"
            ));
        }
        let di = DataId::parse_hex(&map.di)
            .map_err(|error| format!("dlt645 mapping point {point:?}: {error}"))?;
        let spec = lookup(di)
            .ok_or_else(|| format!("dlt645 mapping point {point:?} uses unsupported DI {di}"))?;
        let entry = ResolvedMap {
            point: point.to_string(),
            device: device.to_string(),
            variable: variable.to_string(),
            di,
            format: spec.format,
            writable: spec.writable,
        };
        if resolved.insert(di, entry).is_some() {
            return Err(format!("dlt645: DI {di} is mapped more than once"));
        }
    }
    Ok(resolved)
}

/// Parse `options.station`: 1..=12 decimal digits as a string or integer.
pub fn parse_station(value: Option<&serde_yaml::Value>) -> Result<MeterAddr, String> {
    match value {
        None | Some(serde_yaml::Value::Null) => MeterAddr::parse(DEFAULT_STATION),
        Some(serde_yaml::Value::String(text)) => MeterAddr::parse(text),
        Some(serde_yaml::Value::Number(number)) => MeterAddr::parse(&number.to_string()),
        Some(other) => Err(format!(
            "station must be 1..=12 decimal digits (quoted string), got {other:?}"
        )),
    }
}

/// Parse a 4-byte DL/T 645 password/operator code (`PA P0 P1 P2`) written as
/// 8 hexadecimal digits, with an optional `0x` prefix.
pub fn parse_code4(value: Option<&serde_yaml::Value>, key: &str) -> Result<[u8; 4], String> {
    let raw = match value {
        None | Some(serde_yaml::Value::Null) => return Ok([0; 4]),
        Some(serde_yaml::Value::String(text)) => text.trim(),
        Some(other) => {
            return Err(format!(
                "{key} must be an 8-digit hexadecimal string, got {other:?}"
            ))
        }
    };
    let hex = raw
        .strip_prefix("0x")
        .or_else(|| raw.strip_prefix("0X"))
        .unwrap_or(raw);
    if hex.len() != 8 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(format!(
            "{key} {raw:?} is invalid (expected 8 hex digits, e.g. 00000000 or 04000000)"
        ));
    }
    let mut out = [0u8; 4];
    for (index, slot) in out.iter_mut().enumerate() {
        *slot = u8::from_str_radix(&hex[index * 2..index * 2 + 2], 16)
            .map_err(|_| format!("{key} {raw:?} contains non-hex digits"))?;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_yaml::Value;

    fn map(point: &str, di: &str) -> Dlt645Map {
        Dlt645Map {
            point: point.to_string(),
            di: di.to_string(),
        }
    }

    #[test]
    fn resolves_a_valid_mapping_table() {
        let resolved = resolve_maps(&[
            map("devM.energy", "00010000"),
            map("devM.period", "04000103"),
        ])
        .expect("valid table");
        assert_eq!(resolved.len(), 2);
        let energy = DataId::parse_hex("00010000").unwrap();
        assert_eq!(resolved[&energy].device, "devM");
        assert_eq!(resolved[&energy].variable, "energy");
        assert!(!resolved[&energy].writable);
        let period = DataId::parse_hex("04000103").unwrap();
        assert!(resolved[&period].writable);
    }

    #[test]
    fn rejects_duplicate_unknown_and_malformed_mappings() {
        let duplicate = resolve_maps(&[map("devM.a", "00010000"), map("devM.b", "00010000")])
            .expect_err("duplicate DI must be rejected");
        assert!(duplicate.contains("more than once"), "{duplicate}");

        let unknown =
            resolve_maps(&[map("devM.a", "000100FF")]).expect_err("FF block must be rejected");
        assert!(unknown.contains("unsupported DI"), "{unknown}");

        let bad_point =
            resolve_maps(&[map("energy", "00010000")]).expect_err("point must be device.variable");
        assert!(bad_point.contains("device.variable"), "{bad_point}");

        let bad_di =
            resolve_maps(&[map("devM.a", "0001000")]).expect_err("short DI must be rejected");
        assert!(bad_di.contains("0001000"), "{bad_di}");
    }

    #[test]
    fn station_and_password_parse_with_defaults() {
        assert_eq!(parse_station(None).unwrap().to_string(), DEFAULT_STATION);
        assert_eq!(
            parse_station(Some(&Value::String("111111111111".into())))
                .unwrap()
                .to_string(),
            "111111111111"
        );
        assert_eq!(
            parse_station(Some(&Value::Number(1.into())))
                .unwrap()
                .to_string(),
            "000000000001"
        );
        assert!(parse_station(Some(&Value::String("12A".into()))).is_err());
        assert!(parse_station(Some(&Value::Bool(true))).is_err());

        assert_eq!(parse_code4(None, "password").unwrap(), [0; 4]);
        assert_eq!(
            parse_code4(Some(&Value::String("04000000".into())), "password").unwrap(),
            [0x04, 0, 0, 0]
        );
        assert_eq!(
            parse_code4(Some(&Value::String("0x04000000".into())), "password").unwrap(),
            [0x04, 0, 0, 0]
        );
        assert!(parse_code4(Some(&Value::String("04".into())), "password").is_err());
        assert!(parse_code4(Some(&Value::Number(4.into())), "password").is_err());
    }
}
