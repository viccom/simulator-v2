// Adapted from the simulator v1 project (MIT OR Apache-2.0) Copyright (c) 2026 viccom — /home/ncpe/iot-git/simulator

//! CIP little-endian scalar codecs. EtherNet/IP is the little-endian
//! sibling of S7's big-endian image; keeping it local avoids changing the
//! S7 codec's semantics.

use super::config::EipTagType;

/// Encode one CIP atomic value. BOOL is a full byte (0xFF true, 0x00
/// false), matching the Logix wire representation.
pub fn encode(ty: EipTagType, value: f64) -> Vec<u8> {
    match ty {
        EipTagType::Bool => vec![if value != 0.0 { 0xFF } else { 0x00 }],
        EipTagType::Sint => vec![value.round().clamp(i8::MIN as f64, i8::MAX as f64) as i8 as u8],
        EipTagType::Usint => {
            vec![value.round().clamp(0.0, u8::MAX as f64) as u8]
        }
        EipTagType::Int => (value.round().clamp(i16::MIN as f64, i16::MAX as f64) as i16)
            .to_le_bytes()
            .to_vec(),
        EipTagType::Uint => (value.round().clamp(0.0, u16::MAX as f64) as u16)
            .to_le_bytes()
            .to_vec(),
        EipTagType::Dint => (value.round().clamp(i32::MIN as f64, i32::MAX as f64) as i32)
            .to_le_bytes()
            .to_vec(),
        EipTagType::Udint => (value.round().clamp(0.0, u32::MAX as f64) as u32)
            .to_le_bytes()
            .to_vec(),
        EipTagType::Lint => (value.round().clamp(i64::MIN as f64, i64::MAX as f64) as i64)
            .to_le_bytes()
            .to_vec(),
        EipTagType::Ulint => (value.round().clamp(0.0, u64::MAX as f64) as u64)
            .to_le_bytes()
            .to_vec(),
        EipTagType::Real => (value as f32).to_le_bytes().to_vec(),
        EipTagType::Lreal => value.to_le_bytes().to_vec(),
    }
}

/// Decode one CIP atomic value. The slice must be exactly the type width.
pub fn decode(ty: EipTagType, bytes: &[u8]) -> Option<f64> {
    if bytes.len() != ty.width() {
        return None;
    }
    Some(match ty {
        EipTagType::Bool => {
            if bytes[0] != 0 {
                1.0
            } else {
                0.0
            }
        }
        EipTagType::Sint => i8::from_le_bytes([bytes[0]]) as f64,
        EipTagType::Usint => bytes[0] as f64,
        EipTagType::Int => i16::from_le_bytes([bytes[0], bytes[1]]) as f64,
        EipTagType::Uint => u16::from_le_bytes([bytes[0], bytes[1]]) as f64,
        EipTagType::Dint => i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as f64,
        EipTagType::Udint => u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as f64,
        EipTagType::Lint => i64::from_le_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        ]) as f64,
        EipTagType::Ulint => u64::from_le_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        ]) as f64,
        EipTagType::Real => f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as f64,
        EipTagType::Lreal => f64::from_le_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        ]),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn widths() {
        assert_eq!(EipTagType::Bool.width(), 1);
        assert_eq!(EipTagType::Sint.width(), 1);
        assert_eq!(EipTagType::Int.width(), 2);
        assert_eq!(EipTagType::Dint.width(), 4);
        assert_eq!(EipTagType::Lint.width(), 8);
        assert_eq!(EipTagType::Real.width(), 4);
        assert_eq!(EipTagType::Lreal.width(), 8);
    }

    #[test]
    fn little_endian_golden_values() {
        assert_eq!(encode(EipTagType::Uint, 0x1234 as f64), [0x34, 0x12]);
        assert_eq!(encode(EipTagType::Dint, -2.0), (-2i32).to_le_bytes());
        assert_eq!(encode(EipTagType::Real, 1.5), 1.5f32.to_le_bytes());
        assert_eq!(encode(EipTagType::Bool, 1.0), [0xFF]);
        assert_eq!(encode(EipTagType::Bool, 0.0), [0x00]);

        assert_eq!(decode(EipTagType::Uint, &[0x34, 0x12]), Some(0x1234 as f64));
        assert_eq!(decode(EipTagType::Dint, &(-2i32).to_le_bytes()), Some(-2.0));
        assert_eq!(decode(EipTagType::Real, &1.5f32.to_le_bytes()), Some(1.5));
        assert_eq!(decode(EipTagType::Bool, &[0xFF]), Some(1.0));
        assert_eq!(decode(EipTagType::Bool, &[0]), Some(0.0));
    }

    #[test]
    fn wrong_width_is_rejected() {
        assert_eq!(decode(EipTagType::Dint, &[0, 0]), None);
        assert_eq!(decode(EipTagType::Lreal, &[0; 4]), None);
    }

    #[test]
    fn clamps_and_rounds() {
        assert_eq!(encode(EipTagType::Usint, -1.0), [0]);
        assert_eq!(encode(EipTagType::Usint, 999.0), [255]);
        assert_eq!(encode(EipTagType::Int, -99999.0), i16::MIN.to_le_bytes());
    }
}
