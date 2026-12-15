// Adapted from the simulator v1 project (MIT OR Apache-2.0) Copyright (c) 2026 viccom — /home/ncpe/iot-git/simulator

//! MC 3E/4E binary frame codec.
//!
//! Frame facts used here (SH-080008 / SH-080956):
//! * 3E request header 15 B: `50 00`, route 5, data-len LE (6 + payload),
//!   monitor timer, command, subcommand, then payload.
//! * 3E response header 9 B: `D0 00`, route 5, data-len LE (2 + data),
//!   end code, then data.
//! * 4E adds a 2-byte serial and 2 reserved bytes: request header 19 B,
//!   response header 13 B.

use std::fmt;

use super::config::{MelsecDevice, MelsecFrame};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodecError(pub &'static str);

impl fmt::Display for CodecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for CodecError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WireFrame {
    ThreeE,
    FourE,
}

impl WireFrame {
    fn response_subheader(self) -> [u8; 2] {
        match self {
            Self::ThreeE => [0xD0, 0x00],
            Self::FourE => [0xD4, 0x00],
        }
    }

    fn request_header_len(self) -> usize {
        match self {
            Self::ThreeE => 15,
            Self::FourE => 19,
        }
    }

    fn response_header_len(self) -> usize {
        match self {
            Self::ThreeE => 9,
            Self::FourE => 13,
        }
    }
}

impl MelsecFrame {
    pub fn allows(self, wire: WireFrame) -> bool {
        match self {
            Self::Auto => true,
            Self::ThreeE => wire == WireFrame::ThreeE,
            Self::FourE => wire == WireFrame::FourE,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Request {
    pub frame: WireFrame,
    pub route: [u8; 5],
    pub command: u16,
    pub subcommand: u16,
    pub payload: Vec<u8>,
    pub serial: u16,
}

/// Parse one complete request frame. `Ok(None)` means the buffer is
/// still incomplete; malformed headers return `Err`.
pub fn parse_request(buf: &[u8]) -> Result<Option<(usize, Request)>, CodecError> {
    if buf.len() < 2 {
        return Ok(None);
    }
    let frame = match (buf[0], buf[1]) {
        (0x50, 0x00) => WireFrame::ThreeE,
        (0x54, 0x00) => WireFrame::FourE,
        _ => return Err(CodecError("invalid MC subheader")),
    };
    let header_len = frame.request_header_len();
    if buf.len() < header_len {
        return Ok(None);
    }
    let (len_index, cmd_index, sub_index) = match frame {
        WireFrame::ThreeE => (7usize, 11usize, 13usize),
        WireFrame::FourE => (11usize, 15usize, 17usize),
    };
    let data_len = u16::from_le_bytes([buf[len_index], buf[len_index + 1]]) as usize;
    if data_len < 6 {
        return Err(CodecError("MC data length < 6"));
    }
    // data_len = monitor timer + command + subcommand + payload.
    let frame_len = header_len - 6 + data_len;
    if frame_len > 65_535 {
        return Err(CodecError("MC frame too large"));
    }
    if buf.len() < frame_len {
        return Ok(None);
    }
    let route = match frame {
        WireFrame::ThreeE => [buf[2], buf[3], buf[4], buf[5], buf[6]],
        WireFrame::FourE => [buf[6], buf[7], buf[8], buf[9], buf[10]],
    };
    let command = u16::from_le_bytes([buf[cmd_index], buf[cmd_index + 1]]);
    let subcommand = u16::from_le_bytes([buf[sub_index], buf[sub_index + 1]]);
    let serial = if frame == WireFrame::FourE {
        u16::from_le_bytes([buf[2], buf[3]])
    } else {
        0
    };
    Ok(Some((
        frame_len,
        Request {
            frame,
            route,
            command,
            subcommand,
            payload: buf[header_len..frame_len].to_vec(),
            serial,
        },
    )))
}

/// Build a response for `req` with the given end code and data bytes.
pub fn build_response(req: &Request, end_code: u16, data: &[u8]) -> Vec<u8> {
    let header_len = req.frame.response_header_len();
    let data_len = 2 + data.len();
    let mut out = Vec::with_capacity(header_len + data_len);
    out.extend_from_slice(&req.frame.response_subheader());
    if req.frame == WireFrame::FourE {
        out.extend_from_slice(&req.serial.to_le_bytes());
        out.extend_from_slice(&[0x00, 0x00]);
    }
    out.extend_from_slice(&req.route);
    out.extend_from_slice(&(data_len as u16).to_le_bytes());
    out.extend_from_slice(&end_code.to_le_bytes());
    out.extend_from_slice(data);
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BatchSpec {
    pub device: MelsecDevice,
    pub address: u32,
    pub points: u16,
    pub bit_unit: bool,
    pub iqr: bool,
}

/// Decode the 0401/1401 device specification. Returns the spec and its
/// byte length (6 legacy, 8 iQ-R).
pub fn parse_batch_spec(subcommand: u16, payload: &[u8]) -> Result<(BatchSpec, usize), CodecError> {
    let (bit_unit, iqr) = match subcommand {
        0x0000 => (false, false),
        0x0001 => (true, false),
        0x0002 => (false, true),
        0x0003 => (true, true),
        _ => return Err(CodecError("unsupported MC subcommand")),
    };
    let spec_len = if iqr { 8 } else { 6 };
    if payload.len() < spec_len {
        return Err(CodecError("short MC batch specification"));
    }
    let (address, code, points) = if iqr {
        (
            u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]),
            u16::from_le_bytes([payload[4], payload[5]]),
            u16::from_le_bytes([payload[6], payload[7]]),
        )
    } else {
        (
            u32::from_le_bytes([payload[0], payload[1], payload[2], 0]),
            u16::from(payload[3]),
            u16::from_le_bytes([payload[4], payload[5]]),
        )
    };
    if code > 0xFF {
        return Err(CodecError("unsupported MC device code width"));
    }
    let device =
        MelsecDevice::from_code(code as u8).ok_or(CodecError("unsupported MC device code"))?;
    if points == 0 {
        return Err(CodecError("MC point count is zero"));
    }
    Ok((
        BatchSpec {
            device,
            address,
            points,
            bit_unit,
            iqr,
        },
        spec_len,
    ))
}

pub fn encode_words(words: &[u16]) -> Vec<u8> {
    let mut out = Vec::with_capacity(words.len() * 2);
    for word in words {
        out.extend_from_slice(&word.to_le_bytes());
    }
    out
}

pub fn decode_words(bytes: &[u8]) -> Option<Vec<u16>> {
    if bytes.len() % 2 != 0 {
        return None;
    }
    Some(
        bytes
            .chunks(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect(),
    )
}

/// MC bit payload: high nibble first, then low nibble.
pub fn encode_bits(bits: &[bool]) -> Vec<u8> {
    let mut out = vec![0u8; bits.len().div_ceil(2)];
    for (i, bit) in bits.iter().enumerate() {
        let nibble = if *bit { 0x1 } else { 0x0 };
        if i % 2 == 0 {
            out[i / 2] |= nibble << 4;
        } else {
            out[i / 2] |= nibble;
        }
    }
    out
}

pub fn decode_bits(bytes: &[u8], points: usize) -> Option<Vec<bool>> {
    if bytes.len() != points.div_ceil(2) {
        return None;
    }
    let mut out = Vec::with_capacity(points);
    for byte in bytes {
        if out.len() < points {
            let high = (byte >> 4) & 0x0F;
            if high > 1 {
                return None;
            }
            out.push(high == 1);
        }
        if out.len() < points {
            let low = byte & 0x0F;
            if low > 1 {
                return None;
            }
            out.push(low == 1);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request_3e(command: u16, subcommand: u16, payload: &[u8]) -> Vec<u8> {
        let data_len = 6 + payload.len();
        let mut f = vec![0x50, 0x00, 0x00, 0xFF, 0xFF, 0x03, 0x00];
        f.extend_from_slice(&(data_len as u16).to_le_bytes());
        f.extend_from_slice(&0x0010u16.to_le_bytes());
        f.extend_from_slice(&command.to_le_bytes());
        f.extend_from_slice(&subcommand.to_le_bytes());
        f.extend_from_slice(payload);
        f
    }

    fn request_4e(command: u16, subcommand: u16, payload: &[u8]) -> Vec<u8> {
        let data_len = 6 + payload.len();
        let mut f = vec![
            0x54, 0x00, 0x34, 0x12, 0x00, 0x00, 0x00, 0xFF, 0xFF, 0x03, 0x00,
        ];
        f.extend_from_slice(&(data_len as u16).to_le_bytes());
        f.extend_from_slice(&0x0010u16.to_le_bytes());
        f.extend_from_slice(&command.to_le_bytes());
        f.extend_from_slice(&subcommand.to_le_bytes());
        f.extend_from_slice(payload);
        f
    }

    #[test]
    fn parses_3e_batch_read() {
        let payload = vec![0x64, 0x00, 0x00, 0xA8, 0x01, 0x00];
        let f = request_3e(0x0401, 0x0000, &payload);
        let (len, req) = parse_request(&f).unwrap().unwrap();
        assert_eq!(len, f.len());
        assert_eq!(req.frame, WireFrame::ThreeE);
        assert_eq!(req.route, [0x00, 0xFF, 0xFF, 0x03, 0x00]);
        assert_eq!(req.command, 0x0401);
        let (spec, n) = parse_batch_spec(req.subcommand, &req.payload).unwrap();
        assert_eq!(n, 6);
        assert_eq!(spec.device, MelsecDevice::D);
        assert_eq!(spec.address, 100);
        assert_eq!(spec.points, 1);
        assert!(!spec.bit_unit);
        assert!(!spec.iqr);
    }

    #[test]
    fn parses_4e_iqr_spec() {
        // iQ-R device spec: address u32, device code u16, points u16.
        let payload = vec![0x64, 0x00, 0x00, 0x00, 0xA8, 0x00, 0x02, 0x00];
        let f = request_4e(0x0401, 0x0002, &payload);
        let (_len, req) = parse_request(&f).unwrap().unwrap();
        assert_eq!(req.frame, WireFrame::FourE);
        assert_eq!(req.serial, 0x1234);
        let (spec, n) = parse_batch_spec(req.subcommand, &req.payload).unwrap();
        assert_eq!(n, 8);
        assert!(spec.iqr);
        assert_eq!(spec.address, 100);
        assert_eq!(spec.points, 2);
    }

    #[test]
    fn bit_packing_is_high_nibble_first() {
        assert_eq!(encode_bits(&[true, false, true]), [0x10, 0x10]);
        assert_eq!(decode_bits(&[0x10, 0x10], 3), Some(vec![true, false, true]));
        assert_eq!(decode_bits(&[0x12], 2), None);
    }

    #[test]
    fn incomplete_and_malformed_frames() {
        let f = request_3e(0x0401, 0x0000, &[0; 6]);
        assert!(parse_request(&f[..10]).unwrap().is_none());
        let mut bad = f.clone();
        bad[0] = 0x99;
        assert!(parse_request(&bad).is_err());
        let mut short = f;
        short[7] = 0;
        short[8] = 0;
        assert!(parse_request(&short).is_err());
    }

    #[test]
    fn response_headers_roundtrip() {
        let f = request_3e(0x0401, 0x0000, &[0; 6]);
        let (_, req) = parse_request(&f).unwrap().unwrap();
        let r = build_response(&req, 0, &[0x34, 0x12]);
        assert_eq!(&r[..2], &[0xD0, 0x00]);
        assert_eq!(u16::from_le_bytes([r[7], r[8]]), 4);
        assert_eq!(&r[9..11], &[0, 0]);

        let f = request_4e(0x0401, 0x0002, &[0; 8]);
        let (_, req) = parse_request(&f).unwrap().unwrap();
        let r = build_response(&req, 0, &[]);
        assert_eq!(&r[..2], &[0xD4, 0x00]);
        assert_eq!(&r[2..4], &[0x34, 0x12]);
        assert_eq!(u16::from_le_bytes([r[11], r[12]]), 2);
    }
}
