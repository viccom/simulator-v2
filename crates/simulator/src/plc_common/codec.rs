// Adapted from the simulator v1 project (MIT OR Apache-2.0) Copyright (c) 2026 viccom — /home/ncpe/iot-git/simulator

//! Big-endian scalar codecs and bit helpers shared by the shadow-image
//! servers. S7 uses these directly; MELSEC and FINS have protocol-specific
//! word-order codecs (low/high word configuration), so they keep their own
//! encode/decode paths.

use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NumType {
    U8,
    I8,
    U16,
    I16,
    U32,
    I32,
    F32,
}

impl NumType {
    pub const fn width(self) -> usize {
        match self {
            Self::U8 | Self::I8 => 1,
            Self::U16 | Self::I16 => 2,
            Self::U32 | Self::I32 | Self::F32 => 4,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CodecError {
    BadWidth { expected: usize, got: usize },
    BadBit(u8),
}

impl fmt::Display for CodecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadWidth { expected, got } => {
                write!(f, "buffer width {got}, expected {expected}")
            }
            Self::BadBit(bit) => write!(f, "bit index {bit} out of range 0..=7"),
        }
    }
}

impl std::error::Error for CodecError {}

/// Encode `value` into `out` (exactly the type's width, big-endian).
/// Out-of-range numbers clamp, matching the practice used by the
/// existing Modbus adapter.
pub fn encode_num(ty: NumType, value: f64, out: &mut [u8]) -> Result<(), CodecError> {
    let width = ty.width();
    if out.len() != width {
        return Err(CodecError::BadWidth {
            expected: width,
            got: out.len(),
        });
    }
    match ty {
        NumType::U8 => out.copy_from_slice(&[value.round().clamp(0.0, u8::MAX as f64) as u8]),
        NumType::I8 => out
            .copy_from_slice(&[(value.round().clamp(i8::MIN as f64, i8::MAX as f64) as i8) as u8]),
        NumType::U16 => {
            out.copy_from_slice(&(value.round().clamp(0.0, u16::MAX as f64) as u16).to_be_bytes())
        }
        NumType::I16 => out.copy_from_slice(
            &(value.round().clamp(i16::MIN as f64, i16::MAX as f64) as i16).to_be_bytes(),
        ),
        NumType::U32 => {
            out.copy_from_slice(&(value.round().clamp(0.0, u32::MAX as f64) as u32).to_be_bytes())
        }
        NumType::I32 => out.copy_from_slice(
            &(value.round().clamp(i32::MIN as f64, i32::MAX as f64) as i32).to_be_bytes(),
        ),
        NumType::F32 => out.copy_from_slice(&(value as f32).to_be_bytes()),
    }
    Ok(())
}

/// Decode a big-endian scalar. The slice must be exactly the type width.
pub fn decode_num(ty: NumType, bytes: &[u8]) -> Result<f64, CodecError> {
    let width = ty.width();
    if bytes.len() != width {
        return Err(CodecError::BadWidth {
            expected: width,
            got: bytes.len(),
        });
    }
    Ok(match ty {
        NumType::U8 => bytes[0] as f64,
        NumType::I8 => (bytes[0] as i8) as f64,
        NumType::U16 => u16::from_be_bytes([bytes[0], bytes[1]]) as f64,
        NumType::I16 => i16::from_be_bytes([bytes[0], bytes[1]]) as f64,
        NumType::U32 => u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as f64,
        NumType::I32 => i32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as f64,
        NumType::F32 => f32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as f64,
    })
}

pub fn get_bit(byte: u8, bit: u8) -> Result<bool, CodecError> {
    if bit > 7 {
        return Err(CodecError::BadBit(bit));
    }
    Ok(byte & (1 << bit) != 0)
}

/// Set/clear one bit, leaving the other seven untouched.
pub fn set_bit(byte: u8, bit: u8, on: bool) -> Result<u8, CodecError> {
    if bit > 7 {
        return Err(CodecError::BadBit(bit));
    }
    let mask = 1u8 << bit;
    Ok(if on { byte | mask } else { byte & !mask })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn widths_are_the_wire_widths() {
        assert_eq!(NumType::U8.width(), 1);
        assert_eq!(NumType::I8.width(), 1);
        assert_eq!(NumType::U16.width(), 2);
        assert_eq!(NumType::I16.width(), 2);
        assert_eq!(NumType::U32.width(), 4);
        assert_eq!(NumType::I32.width(), 4);
        assert_eq!(NumType::F32.width(), 4);
    }

    #[test]
    fn encodes_big_endian_scalars() {
        let mut b = [0u8; 2];
        encode_num(NumType::U16, 0x1234 as f64, &mut b).unwrap();
        assert_eq!(b, [0x12, 0x34]);

        let mut b = [0u8; 2];
        encode_num(NumType::I16, -1.0, &mut b).unwrap();
        assert_eq!(b, [0xFF, 0xFF]);

        let mut b = [0u8; 4];
        encode_num(NumType::F32, 1.5, &mut b).unwrap();
        assert_eq!(b, 1.5f32.to_be_bytes());

        let mut b = [0u8; 4];
        encode_num(NumType::U32, 0x0102_0304 as f64, &mut b).unwrap();
        assert_eq!(b, [0x01, 0x02, 0x03, 0x04]);
    }

    #[test]
    fn decodes_big_endian_scalars() {
        assert_eq!(
            decode_num(NumType::U16, &[0x12, 0x34]).unwrap(),
            0x1234 as f64
        );
        assert_eq!(decode_num(NumType::I16, &[0xFF, 0xFF]).unwrap(), -1.0);
        assert_eq!(
            decode_num(NumType::U32, &[0x01, 0x02, 0x03, 0x04]).unwrap(),
            0x0102_0304 as f64
        );
        assert_eq!(decode_num(NumType::I8, &[0xFF]).unwrap(), -1.0);
        assert_eq!(decode_num(NumType::U8, &[0xFF]).unwrap(), 255.0);
        assert_eq!(
            decode_num(NumType::F32, &1.5f32.to_be_bytes()).unwrap(),
            1.5
        );
    }

    #[test]
    fn clamps_out_of_range_integers() {
        let mut b = [0u8; 1];
        encode_num(NumType::U8, -5.0, &mut b).unwrap();
        assert_eq!(b, [0]);
        encode_num(NumType::U8, 999.0, &mut b).unwrap();
        assert_eq!(b, [255]);

        let mut b = [0u8; 2];
        encode_num(NumType::I16, -99999.0, &mut b).unwrap();
        assert_eq!(i16::from_be_bytes(b), i16::MIN);
    }

    #[test]
    fn rejects_wrong_buffer_width_and_bit_index() {
        let mut b = [0u8; 3];
        assert!(matches!(
            encode_num(NumType::U16, 1.0, &mut b),
            Err(CodecError::BadWidth {
                expected: 2,
                got: 3
            })
        ));
        assert!(matches!(
            decode_num(NumType::U32, &[0, 0]),
            Err(CodecError::BadWidth {
                expected: 4,
                got: 2
            })
        ));
        assert!(matches!(get_bit(0, 8), Err(CodecError::BadBit(8))));
        assert!(matches!(set_bit(0, 8, true), Err(CodecError::BadBit(8))));
    }

    #[test]
    fn bit_set_preserves_neighbours() {
        let byte = 0b0000_0101;
        assert_eq!(set_bit(byte, 1, true).unwrap(), 0b0000_0111);
        assert_eq!(set_bit(byte, 0, false).unwrap(), 0b0000_0100);
        assert_eq!(set_bit(byte, 7, true).unwrap(), 0b1000_0101);
        assert!(get_bit(byte, 0).unwrap());
        assert!(!get_bit(byte, 1).unwrap());
    }
}
