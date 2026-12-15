// Adapted from the simulator v1 project (MIT OR Apache-2.0) Copyright (c) 2026 viccom — /home/ncpe/iot-git/simulator

//! Omron FINS frame codec.
//!
//! Frame = 10-byte header + MRC + SRC + data. The response header swaps
//! source/destination and sets the response bit; MRC/SRC echo, followed
//! by MRES/SRES and response data.

use std::fmt;

use super::config::FinsArea;

pub const HEADER_LEN: usize = 10;
pub const MRC_MEMORY_READ: u8 = 0x01;
pub const SRC_MEMORY_READ: u8 = 0x01;
pub const SRC_MULTIPLE_READ: u8 = 0x04;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodecError(pub &'static str);

impl fmt::Display for CodecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for CodecError {}

#[derive(Debug, Clone)]
pub struct Request {
    pub icf: u8,
    pub gct: u8,
    pub dna: u8,
    pub da1: u8,
    pub da2: u8,
    pub sna: u8,
    pub sa1: u8,
    pub sa2: u8,
    pub sid: u8,
    pub mrc: u8,
    pub src: u8,
    pub payload: Vec<u8>,
}

pub fn parse_request(frame: &[u8]) -> Result<Request, CodecError> {
    if frame.len() < HEADER_LEN + 2 {
        return Err(CodecError("FINS frame too short"));
    }
    if frame[0] & 0x40 != 0 {
        return Err(CodecError("FINS frame is a response"));
    }
    Ok(Request {
        icf: frame[0],
        gct: frame[2],
        dna: frame[3],
        da1: frame[4],
        da2: frame[5],
        sna: frame[6],
        sa1: frame[7],
        sa2: frame[8],
        sid: frame[9],
        mrc: frame[10],
        src: frame[11],
        payload: frame[12..].to_vec(),
    })
}

/// Build a response with the request's routing header reversed and the
/// service ID echoed.
pub fn build_response(req: &Request, main_code: u8, sub_code: u8, data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEADER_LEN + 4 + data.len());
    out.push(req.icf | 0x40);
    out.push(0x00);
    out.push(req.gct);
    out.push(req.sna);
    out.push(req.sa1);
    out.push(req.sa2);
    out.push(req.dna);
    out.push(req.da1);
    out.push(req.da2);
    out.push(req.sid);
    out.push(req.mrc);
    out.push(req.src);
    out.push(main_code);
    out.push(sub_code);
    out.extend_from_slice(data);
    out
}

/// Decode one 4-byte multiple-read spec.
pub fn decode_multi_spec(bytes: &[u8]) -> Result<(FinsArea, u16, Option<u8>), CodecError> {
    if bytes.len() < 4 {
        return Err(CodecError("short FINS multiple-read spec"));
    }
    let code = bytes[0];
    let word = u16::from_be_bytes([bytes[1], bytes[2]]);
    let bit = bytes[3];
    if let Some(area) = FinsArea::from_word_code(code) {
        if bit != 0 {
            return Err(CodecError("word spec has a nonzero bit field"));
        }
        return Ok((area, word, None));
    }
    if bit > 15 {
        return Err(CodecError("FINS bit index > 15"));
    }
    let area = FinsArea::from_bit_code(code).ok_or(CodecError("unsupported FINS area"))?;
    Ok((area, word, Some(bit)))
}

pub fn decode_words(bytes: &[u8]) -> Option<Vec<u16>> {
    if bytes.len() % 2 != 0 {
        return None;
    }
    Some(
        bytes
            .chunks(2)
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect(),
    )
}

pub fn encode_words(words: &[u16]) -> Vec<u8> {
    let mut out = Vec::with_capacity(words.len() * 2);
    for word in words {
        out.extend_from_slice(&word.to_be_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(mrc: u8, src: u8, payload: &[u8]) -> Vec<u8> {
        let mut f = vec![
            0x80, 0x00, 0x02, 0x00, 0x01, 0x00, 0x00, 0x0A, 0x00, 0x42, mrc, src,
        ];
        f.extend_from_slice(payload);
        f
    }

    #[test]
    fn parses_header_and_payload() {
        let f = request(
            MRC_MEMORY_READ,
            SRC_MEMORY_READ,
            &[0x82, 0x00, 0x64, 0x00, 0x00, 0x02],
        );
        let req = parse_request(&f).unwrap();
        assert_eq!(req.da1, 1);
        assert_eq!(req.sa1, 10);
        assert_eq!(req.sid, 0x42);
        assert_eq!(req.mrc, 1);
        assert_eq!(req.src, 1);
        assert_eq!(req.payload.len(), 6);
    }

    #[test]
    fn response_swaps_routing_and_echoes_sid() {
        let f = request(MRC_MEMORY_READ, SRC_MEMORY_READ, &[0x82, 0, 100, 0, 0, 2]);
        let req = parse_request(&f).unwrap();
        let r = build_response(&req, 0, 0, &[0x12, 0x34]);
        assert_eq!(r[0], 0xC0);
        assert_eq!(r[3..6], [0x00, 0x0A, 0x00]);
        assert_eq!(r[6..9], [0x00, 0x01, 0x00]);
        assert_eq!(r[9], 0x42);
        assert_eq!(&r[10..12], &[1, 1]);
        assert_eq!(&r[12..14], &[0, 0]);
        assert_eq!(&r[14..], &[0x12, 0x34]);
    }

    #[test]
    fn multi_specs_decode_word_and_bit() {
        assert_eq!(
            decode_multi_spec(&[0x82, 0x00, 0x64, 0x00]).unwrap(),
            (FinsArea::DM, 100, None)
        );
        assert_eq!(
            decode_multi_spec(&[0x30, 0x00, 0x00, 0x05]).unwrap(),
            (FinsArea::CIO, 0, Some(5))
        );
        assert!(decode_multi_spec(&[0x82, 0, 0, 5]).is_err());
        assert!(decode_multi_spec(&[0x99, 0, 0, 0]).is_err());
    }

    #[test]
    fn words_are_big_endian() {
        assert_eq!(encode_words(&[0x1234, 0xABCD]), [0x12, 0x34, 0xAB, 0xCD]);
        assert_eq!(decode_words(&[0x12, 0x34]), Some(vec![0x1234]));
        assert_eq!(decode_words(&[0x12]), None);
    }
}
