//! DL/T 645-2007 data identifiers (DI), their value formats and BCD codecs.
//!
//! A DI is written in canonical order `DI3 DI2 DI1 DI0` (e.g. `00010000`,
//! total positive active energy) and travels on the wire reversed as
//! `DI0..DI3`. Values use the standard's compressed BCD, low byte first; a
//! signed quantity carries its sign in the high bit of the most significant
//! byte. The supported DI table mirrors the rs-iot `dlt645Client` table so a
//! mapping accepted by the client can be served by this slave.

use std::fmt;

use sim_core::value::Value;

/// Data identifier, stored canonical as `[DI3, DI2, DI1, DI0]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DataId([u8; 4]);

impl DataId {
    /// Parse an 8-digit hexadecimal DI string.
    pub fn parse_hex(raw: &str) -> Result<Self, String> {
        let text = raw.trim();
        if text.len() != 8 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(format!(
                "DL/T 645 data identifier {raw:?} is invalid (expected 8 hex digits, e.g. 00010000)"
            ));
        }
        let mut bytes = [0u8; 4];
        for (index, slot) in bytes.iter_mut().enumerate() {
            *slot = u8::from_str_radix(&text[index * 2..index * 2 + 2], 16)
                .map_err(|_| format!("DL/T 645 data identifier {raw:?} has non-hex digits"))?;
        }
        Ok(Self(bytes))
    }

    /// Restore canonical order from wire order `[DI0, DI1, DI2, DI3]`.
    #[must_use]
    pub const fn from_wire(wire: [u8; 4]) -> Self {
        Self([wire[3], wire[2], wire[1], wire[0]])
    }

    /// Wire order `[DI0, DI1, DI2, DI3]`.
    #[must_use]
    pub const fn wire(self) -> [u8; 4] {
        [self.0[3], self.0[2], self.0[1], self.0[0]]
    }

    /// Canonical bytes `[DI3, DI2, DI1, DI0]`.
    #[must_use]
    pub const fn bytes(self) -> [u8; 4] {
        self.0
    }
}

impl fmt::Display for DataId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{:02X}{:02X}{:02X}{:02X}",
            self.0[0], self.0[1], self.0[2], self.0[3]
        )
    }
}

/// Value encoding of one DI (standard appendix A).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    /// Compressed BCD number: width in bytes, decimal places, signedness.
    Bcd {
        bytes: u8,
        decimals: u8,
        signed: bool,
    },
    /// Compressed BCD digit string (meter/asset number, dates); keeps leading
    /// zeros and is wider than a numeric BCD field when read as text.
    BcdDigits { bytes: u8 },
    /// Fixed-width ASCII string, zero-padded on the wire, trimmed on decode.
    Ascii { bytes: u8 },
    /// Maximum demand (3-byte signed BCD, 4 decimals) plus occurrence time
    /// (5-byte BCD digits).
    DemandTime,
}

impl Format {
    /// Wire width of the value bytes following the DI.
    #[must_use]
    pub const fn width(self) -> usize {
        match self {
            Self::Bcd { bytes, .. } | Self::BcdDigits { bytes } | Self::Ascii { bytes } => {
                bytes as usize
            }
            Self::DemandTime => 8,
        }
    }
}

/// One DI's format and whether the standard allows parameter writes to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiSpec {
    pub format: Format,
    pub writable: bool,
}

/// Look up a single data item in the 2007 appendix A table. FF data blocks and
/// unknown DI are `None`, mirroring the supported set of the rs-iot client.
#[must_use]
pub fn lookup(di: DataId) -> Option<DiSpec> {
    let [di3, di2, di1, di0] = di.bytes();
    match di3 {
        0x00 => energy_spec(di2, di1, di0),
        0x01 => demand_spec(di2, di1, di0),
        0x02 => variable_spec(di2, di1, di0),
        0x04 => parameter_spec(di2, di1, di0),
        _ => None,
    }
}

fn energy_spec(di2: u8, di1: u8, di0: u8) -> Option<DiSpec> {
    let common = di1 <= 0x3F && di0 <= 0x0C;
    let plain = matches!(di2, 0x00..=0x0A) && common;
    let cycle = matches!(di2, 0x0B | 0x0C) && di1 == 0 && di0 <= 0x0C;
    let phase = matches!(di2, 0x15 | 0x29 | 0x3D) && di1 == 0 && di0 <= 0x0C;
    let associated = di2 == 0x80 && di1 == 0 && di0 <= 0x0C;
    if plain || cycle || phase || associated {
        return Some(DiSpec {
            format: Format::Bcd {
                bytes: 4,
                decimals: 2,
                signed: false,
            },
            writable: false,
        });
    }
    if matches!(di2, 0x60 | 0x61) && di1 == 0 && di0 == 0 {
        return Some(DiSpec {
            format: Format::Bcd {
                bytes: 5,
                decimals: 4,
                signed: false,
            },
            writable: false,
        });
    }
    None
}

fn demand_spec(di2: u8, di1: u8, di0: u8) -> Option<DiSpec> {
    let total = matches!(di2, 0x01..=0x0A) && di1 <= 0x3F && di0 == 0;
    let phase = matches!(di2, 0x15..=0x1E | 0x29..=0x32 | 0x3D..=0x46) && di1 == 0 && di0 == 0;
    (total || phase).then_some(DiSpec {
        format: Format::DemandTime,
        writable: false,
    })
}

fn variable_spec(di2: u8, di1: u8, di0: u8) -> Option<DiSpec> {
    let spec = match di2 {
        0x01 if matches!(di1, 1..=3) && di0 == 0 => DiSpec {
            format: Format::Bcd {
                bytes: 2,
                decimals: 1,
                signed: false,
            },
            writable: false,
        },
        0x02 if matches!(di1, 1..=3) && di0 == 0 => DiSpec {
            format: Format::Bcd {
                bytes: 3,
                decimals: 3,
                signed: true,
            },
            writable: false,
        },
        0x03..=0x05 if di1 <= 3 && di0 == 0 => DiSpec {
            format: Format::Bcd {
                bytes: 3,
                decimals: 4,
                signed: true,
            },
            writable: false,
        },
        0x06 if di1 <= 3 && di0 == 0 => DiSpec {
            format: Format::Bcd {
                bytes: 2,
                decimals: 3,
                signed: true,
            },
            writable: false,
        },
        0x07 if matches!(di1, 1..=3) && di0 == 0 => DiSpec {
            format: Format::Bcd {
                bytes: 2,
                decimals: 1,
                signed: false,
            },
            writable: false,
        },
        0x08 | 0x09 if matches!(di1, 1..=3) && di0 == 0 => DiSpec {
            format: Format::Bcd {
                bytes: 2,
                decimals: 2,
                signed: false,
            },
            writable: false,
        },
        0x0A | 0x0B if matches!(di1, 1..=3) && (1..=0x15).contains(&di0) => DiSpec {
            format: Format::Bcd {
                bytes: 2,
                decimals: 2,
                signed: false,
            },
            writable: false,
        },
        0x80 if di1 == 0 => variable_extended_spec(di0)?,
        _ => return None,
    };
    Some(spec)
}

fn variable_extended_spec(di0: u8) -> Option<DiSpec> {
    let bcd = |bytes, decimals, signed| DiSpec {
        format: Format::Bcd {
            bytes,
            decimals,
            signed,
        },
        writable: false,
    };
    Some(match di0 {
        0x01 => bcd(3, 3, true),
        0x02 => bcd(2, 2, false),
        0x03 => bcd(3, 4, false),
        0x04..=0x06 => bcd(3, 4, true),
        0x07 => bcd(2, 1, true),
        0x08 | 0x09 => bcd(2, 2, false),
        0x0A => bcd(4, 0, false),
        0x0B => bcd(4, 4, false),
        0x0C => bcd(2, 3, true),
        0x0E => bcd(3, 3, true),
        0x0F => bcd(3, 4, true),
        0x10 => bcd(2, 3, true),
        0x20 | 0x21 => bcd(4, 4, false),
        0x22 => bcd(2, 0, false),
        0x23 => bcd(1, 0, false),
        0x24 => bcd(3, 0, false),
        _ => return None,
    })
}

fn parameter_spec(di2: u8, di1: u8, di0: u8) -> Option<DiSpec> {
    if di2 != 0x00 {
        return None;
    }
    let bcd = |bytes, decimals, signed, writable| DiSpec {
        format: Format::Bcd {
            bytes,
            decimals,
            signed,
        },
        writable,
    };
    let digits = |bytes| DiSpec {
        format: Format::BcdDigits { bytes },
        writable: false,
    };
    let ascii = |bytes| DiSpec {
        format: Format::Ascii { bytes },
        writable: false,
    };
    Some(match (di1, di0) {
        (0x01, 0x01) => digits(4),
        (0x01, 0x02) => digits(3),
        (0x01, 0x03 | 0x04) => bcd(1, 0, false, true),
        (0x01, 0x05) => bcd(2, 0, false, false),
        (0x01, 0x06..=0x09) => digits(5),
        (0x01, 0x0C) => digits(7),
        (0x02, 0x01..=0x04 | 0x06..=0x08) => bcd(1, 0, false, true),
        (0x02, 0x05) => bcd(2, 0, false, true),
        (0x03, 0x01..=0x05 | 0x08) => bcd(1, 0, false, true),
        (0x03, 0x06 | 0x07) => bcd(3, 0, false, true),
        (0x04, 0x01 | 0x02) => digits(6),
        (0x04, 0x03) => ascii(32),
        (0x04, 0x04..=0x06) => ascii(6),
        (0x04, 0x07 | 0x08) => ascii(4),
        (0x04, 0x09 | 0x0A) => bcd(3, 0, false, false),
        (0x04, 0x0B | 0x0C) => ascii(10),
        (0x04, 0x0D) => ascii(16),
        (0x04, 0x0E) => digits(6),
        _ => return None,
    })
}

/// Encode a model value into the wire bytes of `format` (offset not applied).
///
/// # Errors
/// A human-readable message when the model value cannot be represented by this
/// DI (non-numeric value, out-of-range number, wrong string shape).
pub fn encode_value(format: Format, value: &Value) -> Result<Vec<u8>, String> {
    match format {
        Format::Bcd {
            bytes,
            decimals,
            signed,
        } => {
            let number = numeric_value(value)?;
            encode_bcd(bytes, decimals, signed, number)
        }
        Format::BcdDigits { bytes } => encode_digits_value(value, bytes),
        Format::Ascii { bytes } => {
            let text = match value {
                Value::String(text) => text.clone(),
                other => return Err(format!("expected a string for an ASCII DI, got {other:?}")),
            };
            let raw = text.as_bytes();
            if raw.len() > usize::from(bytes) {
                return Err(format!(
                    "string of {} bytes is longer than the {bytes}-byte ASCII field",
                    raw.len()
                ));
            }
            let mut out = vec![0u8; usize::from(bytes)];
            out[..raw.len()].copy_from_slice(raw);
            Ok(out)
        }
        Format::DemandTime => encode_demand(value),
    }
}

/// Decode wire value bytes (offset already removed) into a model value.
///
/// # Errors
/// A human-readable message when the length is wrong or the BCD/ASCII payload
/// is malformed.
pub fn decode_value(format: Format, data: &[u8]) -> Result<Value, String> {
    if data.len() != format.width() {
        return Err(format!(
            "value is {} bytes, expected {} for this DI",
            data.len(),
            format.width()
        ));
    }
    match format {
        Format::Bcd {
            decimals, signed, ..
        } => {
            let (magnitude, negative) = decode_bcd(data, signed)?;
            if decimals > 0 {
                let scaled = magnitude as f64 / 10f64.powi(i32::from(decimals));
                Ok(Value::Float(if negative { -scaled } else { scaled }))
            } else if signed {
                let value =
                    i64::try_from(magnitude).map_err(|_| "BCD value overflows i64".to_string())?;
                Ok(Value::Int(if negative { -value } else { value }))
            } else {
                Ok(Value::UInt(magnitude))
            }
        }
        Format::BcdDigits { .. } => Ok(Value::String(decode_digits(data))),
        Format::Ascii { .. } => Ok(Value::String(decode_ascii(data)?)),
        Format::DemandTime => {
            let (magnitude, negative) = decode_bcd(&data[..3], true)?;
            let demand = magnitude as f64 / 10_000.0;
            let demand = if negative { -demand } else { demand };
            let time = decode_digits(&data[3..]);
            Ok(Value::String(format!("{demand:.4},{time}")))
        }
    }
}

fn numeric_value(value: &Value) -> Result<f64, String> {
    match value {
        Value::Int(number) => Ok(*number as f64),
        Value::UInt(number) => Ok(*number as f64),
        Value::Float(number) if number.is_finite() => Ok(*number),
        Value::Float(_) => Err("model value is not a finite number".to_string()),
        other => Err(format!("expected a numeric model value, got {other:?}")),
    }
}

fn encode_bcd(bytes: u8, decimals: u8, signed: bool, raw: f64) -> Result<Vec<u8>, String> {
    if !raw.is_finite() {
        return Err("value is not finite".to_string());
    }
    let width = usize::from(bytes);
    let digits = width * 2;
    let scaled = (raw * 10f64.powi(i32::from(decimals))).round();
    if !scaled.is_finite() {
        return Err(format!("value {raw} does not fit in {bytes}-byte BCD"));
    }
    let max_magnitude = if signed {
        8u64.saturating_mul(10u64.saturating_pow((digits - 1) as u32))
            .saturating_sub(1)
    } else {
        10u64.saturating_pow(digits as u32).saturating_sub(1)
    };
    if scaled < -(max_magnitude as f64) || scaled > max_magnitude as f64 {
        return Err(format!(
            "value {raw} is outside the {bytes}-byte {} BCD range",
            if signed { "signed" } else { "unsigned" }
        ));
    }
    if !signed && scaled < 0.0 {
        return Err(format!(
            "value {raw} cannot be stored in an unsigned BCD DI"
        ));
    }
    let mut magnitude = scaled.abs() as u64;
    let mut big_endian = vec![0u8; width];
    for slot in big_endian.iter_mut().rev() {
        let lo = (magnitude % 10) as u8;
        magnitude /= 10;
        let hi = (magnitude % 10) as u8;
        magnitude /= 10;
        *slot = (hi << 4) | lo;
    }
    if magnitude != 0 {
        return Err(format!("value {raw} overflows the {bytes}-byte BCD field"));
    }
    if signed && scaled < 0.0 {
        big_endian[0] |= 0x80;
    }
    big_endian.reverse();
    Ok(big_endian)
}

fn encode_digits_value(value: &Value, bytes: u8) -> Result<Vec<u8>, String> {
    let digits = match value {
        Value::String(text) => text.trim().to_string(),
        Value::UInt(number) => number.to_string(),
        Value::Int(number) if *number >= 0 => number.to_string(),
        other => {
            return Err(format!(
                "expected a decimal digit string for a BCD-digit DI, got {other:?}"
            ))
        }
    };
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("{digits:?} is not a decimal digit string"));
    }
    encode_digits_little_endian(&digits, usize::from(bytes))
}

fn encode_digits_little_endian(digits: &str, bytes: usize) -> Result<Vec<u8>, String> {
    let width = bytes * 2;
    if !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("{digits:?} is not a decimal digit string"));
    }
    if digits.len() > width {
        return Err(format!(
            "{digits:?} has {} digits, field holds {width}",
            digits.len()
        ));
    }
    let padded = format!("{digits:0>width$}", width = width);
    let raw = padded.as_bytes();
    let mut big_endian = vec![0u8; bytes];
    for (index, slot) in big_endian.iter_mut().enumerate() {
        let hi = raw[index * 2] - b'0';
        let lo = raw[index * 2 + 1] - b'0';
        *slot = (hi << 4) | lo;
    }
    big_endian.reverse();
    Ok(big_endian)
}

fn encode_demand(value: &Value) -> Result<Vec<u8>, String> {
    let (demand, time_digits) = match value {
        Value::String(text) => match text.split_once(',') {
            Some((demand, time)) => {
                let demand = demand
                    .trim()
                    .parse::<f64>()
                    .map_err(|_| format!("demand value {text:?} is not numeric"))?;
                (demand, time.trim().to_string())
            }
            None => {
                let demand = text
                    .trim()
                    .parse::<f64>()
                    .map_err(|_| format!("demand value {text:?} is not numeric"))?;
                (demand, "0".to_string())
            }
        },
        Value::Int(number) => (*number as f64, "0".to_string()),
        Value::UInt(number) => (*number as f64, "0".to_string()),
        Value::Float(number) => (*number, "0".to_string()),
        other => {
            return Err(format!(
                "expected numeric or \"demand,time\" string for a demand DI, got {other:?}"
            ))
        }
    };
    let mut out = encode_bcd(3, 4, true, demand)?;
    out.extend_from_slice(&encode_digits_little_endian(&time_digits, 5)?);
    Ok(out)
}

fn decode_bcd(data: &[u8], signed: bool) -> Result<(u64, bool), String> {
    if data.is_empty() {
        return Err("empty BCD value".to_string());
    }
    let mut big_endian = data.to_vec();
    big_endian.reverse();
    let mut negative = false;
    if signed && big_endian[0] & 0x80 != 0 {
        negative = true;
        big_endian[0] &= 0x7F;
    }
    let mut magnitude: u64 = 0;
    for byte in big_endian {
        let hi = byte >> 4;
        let lo = byte & 0x0F;
        if hi > 9 || lo > 9 {
            return Err(format!("invalid BCD byte {byte:#04x}"));
        }
        magnitude = magnitude
            .checked_mul(100)
            .and_then(|value| value.checked_add(u64::from(hi) * 10 + u64::from(lo)))
            .ok_or_else(|| "BCD value overflows u64".to_string())?;
    }
    Ok((magnitude, negative))
}

fn decode_digits(data: &[u8]) -> String {
    let mut big_endian = data.to_vec();
    big_endian.reverse();
    let mut out = String::with_capacity(data.len() * 2);
    for byte in big_endian {
        out.push_str(&format!("{byte:02X}"));
    }
    out
}

fn decode_ascii(data: &[u8]) -> Result<String, String> {
    if !data.is_ascii() {
        return Err("ASCII field contains non-ASCII bytes".to_string());
    }
    let text =
        std::str::from_utf8(data).map_err(|error| format!("ASCII decode failed: {error}"))?;
    Ok(text.trim_end_matches(['\0', ' ']).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn di(raw: &str) -> DataId {
        DataId::parse_hex(raw).expect("valid DI")
    }

    fn spec(raw: &str) -> DiSpec {
        lookup(di(raw)).expect("supported DI")
    }

    fn value_f64(value: &Value) -> f64 {
        value.as_f64().expect("numeric value")
    }

    #[test]
    fn di_round_trips_between_canonical_and_wire_order() {
        let energy = di("00010000");
        assert_eq!(energy.bytes(), [0x00, 0x01, 0x00, 0x00]);
        assert_eq!(energy.wire(), [0x00, 0x00, 0x01, 0x00]);
        assert_eq!(DataId::from_wire(energy.wire()), energy);
        assert_eq!(energy.to_string(), "00010000");
        let voltage = di("02010100");
        assert_eq!(voltage.wire(), [0x00, 0x01, 0x01, 0x02]);
        assert!(DataId::parse_hex("0001000").is_err());
        assert!(DataId::parse_hex("0001000G").is_err());
    }

    #[test]
    fn lookup_covers_the_supported_families() {
        assert_eq!(
            spec("00010000").format,
            Format::Bcd {
                bytes: 4,
                decimals: 2,
                signed: false
            }
        );
        assert!(!spec("00010000").writable);
        assert_eq!(
            spec("00600000").format,
            Format::Bcd {
                bytes: 5,
                decimals: 4,
                signed: false
            }
        );
        assert_eq!(spec("01010000").format, Format::DemandTime);
        assert!(!spec("01010000").writable);
        assert_eq!(
            spec("02010100").format,
            Format::Bcd {
                bytes: 2,
                decimals: 1,
                signed: false
            }
        );
        assert_eq!(
            spec("02020100").format,
            Format::Bcd {
                bytes: 3,
                decimals: 3,
                signed: true
            }
        );
        assert_eq!(spec("02030000").format.width(), 3);
        assert_eq!(spec("02060000").format.width(), 2);
        assert_eq!(spec("02800002").format.width(), 2);
        assert_eq!(spec("04000402").format, Format::BcdDigits { bytes: 6 });
        assert_eq!(spec("04000403").format, Format::Ascii { bytes: 32 });
        assert_eq!(
            spec("04000103").format,
            Format::Bcd {
                bytes: 1,
                decimals: 0,
                signed: false
            }
        );
        assert!(spec("04000103").writable);
        assert!(spec("04000205").writable);
        assert!(spec("04000306").writable);
        assert!(!spec("04000105").writable);
        assert!(!spec("04000402").writable);
    }

    #[test]
    fn rejects_unknown_and_block_dis() {
        assert!(
            lookup(di("000100FF")).is_none(),
            "FF data block unsupported"
        );
        assert!(lookup(di("99000000")).is_none(), "unknown DI3");
        assert!(lookup(di("0400010D")).is_none(), "not in parameter table");
    }

    #[test]
    fn encodes_the_standard_golden_vectors() {
        let energy = spec("00010000").format;
        assert_eq!(
            encode_value(energy, &Value::Float(123456.78)).unwrap(),
            vec![0x78, 0x56, 0x34, 0x12]
        );
        let voltage = spec("02010100").format;
        assert_eq!(
            encode_value(voltage, &Value::Float(220.5)).unwrap(),
            vec![0x05, 0x22]
        );
        let current = spec("02020100").format;
        assert_eq!(
            encode_value(current, &Value::Float(-12.345)).unwrap(),
            vec![0x45, 0x23, 0x81]
        );
        let power = spec("02030000").format;
        assert_eq!(
            encode_value(power, &Value::Float(1.2345)).unwrap(),
            vec![0x45, 0x23, 0x01]
        );
        let pf = spec("02060000").format;
        assert_eq!(
            encode_value(pf, &Value::Float(0.987)).unwrap(),
            vec![0x87, 0x09]
        );
        let freq = spec("02800002").format;
        assert_eq!(
            encode_value(freq, &Value::Float(50.0)).unwrap(),
            vec![0x00, 0x50]
        );
        let meter = spec("04000402").format;
        assert_eq!(
            encode_value(meter, &Value::String("123456789012".into())).unwrap(),
            vec![0x12, 0x90, 0x78, 0x56, 0x34, 0x12]
        );
        let demand = spec("01010000").format;
        assert_eq!(
            encode_value(demand, &Value::String("12.3456,2612161930".into())).unwrap(),
            vec![0x56, 0x34, 0x12, 0x30, 0x19, 0x16, 0x12, 0x26]
        );
        let period = spec("04000103").format;
        assert_eq!(encode_value(period, &Value::UInt(15)).unwrap(), vec![0x15]);
    }

    #[test]
    fn encodes_ascii_padded_and_trims_it_back() {
        let format = Format::Ascii { bytes: 32 };
        let bytes = encode_value(format, &Value::String("SIM-645".into())).unwrap();
        assert_eq!(bytes.len(), 32);
        assert_eq!(&bytes[..7], b"SIM-645");
        assert!(bytes[7..].iter().all(|byte| *byte == 0));
        assert_eq!(
            decode_value(format, &bytes).unwrap(),
            Value::String("SIM-645".into())
        );
    }

    #[test]
    fn decodes_bcd_wire_vectors() {
        let energy = spec("00010000").format;
        assert_eq!(
            value_f64(&decode_value(energy, &[0x78, 0x56, 0x34, 0x12]).unwrap()),
            123456.78
        );
        let voltage = spec("02010100").format;
        assert_eq!(
            value_f64(&decode_value(voltage, &[0x05, 0x22]).unwrap()),
            220.5
        );
        let current = spec("02020100").format;
        assert_eq!(
            value_f64(&decode_value(current, &[0x45, 0x23, 0x81]).unwrap()),
            -12.345
        );
        let meter = spec("04000402").format;
        assert_eq!(
            decode_value(meter, &[0x12, 0x90, 0x78, 0x56, 0x34, 0x12]).unwrap(),
            Value::String("123456789012".into())
        );
        let period = spec("04000103").format;
        assert_eq!(decode_value(period, &[0x15]).unwrap(), Value::UInt(15));
        let demand = spec("01010000").format;
        assert_eq!(
            decode_value(demand, &[0x56, 0x34, 0x12, 0x30, 0x19, 0x16, 0x12, 0x26]).unwrap(),
            Value::String("12.3456,2612161930".into())
        );
    }

    #[test]
    fn rejects_out_of_range_and_invalid_bcd() {
        let energy = spec("00010000").format;
        assert!(encode_value(energy, &Value::Float(-1.0)).is_err());
        assert!(encode_value(energy, &Value::Float(1_000_000.0)).is_err());
        assert!(encode_value(energy, &Value::String("x".into())).is_err());

        let period = spec("04000103").format;
        assert!(encode_value(period, &Value::Int(100)).is_err());
        assert!(decode_value(period, &[0x1A]).is_err(), "non-BCD nibble");
        assert!(decode_value(period, &[0x01, 0x02]).is_err(), "wrong width");

        // Signed 2-byte values cap at 7.999 (high nibble 0..=7).
        let pf = spec("02060000").format;
        assert!(encode_value(pf, &Value::Float(8.0)).is_err());
        assert!(encode_value(pf, &Value::Float(-8.0)).is_err());
    }
}
