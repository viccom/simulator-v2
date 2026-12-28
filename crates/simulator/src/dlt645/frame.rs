//! DL/T 645-2007 wire framing: `68 A0..A5 68 C L DATA CS 16`.
//!
//! Address bytes are 12-digit BCD, little-endian on the wire; every data byte
//! carries the `+0x33` offset; the checksum is the mod-256 sum from the first
//! `68` through the last data byte. A frame may be preceded by four wake-up
//! `FE` bytes; the decoder skips them (and any other noise) and resynchronises
//! after a bad candidate instead of dropping the stream.

use std::fmt;

/// Frame start byte.
pub const START: u8 = 0x68;
/// Frame end byte.
pub const END: u8 = 0x16;
/// Wake-up prelude byte (sent by a master, ignored by the decoder).
pub const PRELUDE: u8 = 0xFE;
/// Data-field offset applied to every byte on the wire.
pub const DATA_OFFSET: u8 = 0x33;
/// Maximum data-field length (2007 standard 5.2.4: `L <= 200`).
pub const MAX_DATA_LEN: usize = 200;

/// Read-data request control code.
pub const CTL_READ: u8 = 0x11;
/// Write-data request control code.
pub const CTL_WRITE: u8 = 0x14;
/// Slave normal-response flag (`request | 0x80`).
pub const RESPONSE_NORMAL: u8 = 0x80;
/// Slave exception-response flag (`request | 0xC0`).
pub const RESPONSE_EXCEPTION: u8 = 0xC0;

/// Error information word bits (appendix C). Only the subset this face emits
/// is named; the remaining bits are reserved for protocol features we do not
/// implement (rate changes, time/rate limits).
pub const ERR_OTHER: u8 = 0x01;
/// "No requested data" — unknown/unmapped DI, malformed length.
pub const ERR_NO_DATA: u8 = 0x02;
/// "Wrong password / not authorised" — password mismatch or write refusal.
pub const ERR_PASSWORD: u8 = 0x04;

/// A 12-digit BCD meter address in wire order (`A0..A5`, low byte first).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MeterAddr([u8; 6]);

impl MeterAddr {
    /// Parse 1..=12 decimal digits, left-padded with zeros to 12 digits and
    /// stored little-endian as six BCD bytes.
    pub fn parse(raw: &str) -> Result<Self, String> {
        let text = raw.trim();
        if text.is_empty() {
            return Err("dlt645 station must not be empty".to_string());
        }
        if text.len() > 12 || !text.bytes().all(|b| b.is_ascii_digit()) {
            return Err(format!(
                "dlt645 station {raw:?} is invalid (expected 1..=12 decimal digits)"
            ));
        }
        let padded = format!("{text:0>12}");
        let bytes = padded.as_bytes();
        let mut wire = [0u8; 6];
        for (index, slot) in wire.iter_mut().enumerate() {
            let hi = bytes[index * 2] - b'0';
            let lo = bytes[index * 2 + 1] - b'0';
            *slot = (hi << 4) | lo;
        }
        wire.reverse();
        Ok(Self(wire))
    }

    /// Wire-order bytes `A0..A5`.
    #[must_use]
    pub const fn wire(self) -> [u8; 6] {
        self.0
    }
}

impl fmt::Display for MeterAddr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut bytes = self.0;
        bytes.reverse();
        for byte in bytes {
            write!(f, "{byte:02X}")?;
        }
        Ok(())
    }
}

/// A decoded frame; `data` has already had the `+0x33` offset removed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    /// Address field (wire order `A0..A5`).
    pub addr: MeterAddr,
    /// Control code.
    pub control: u8,
    /// Plain data field (offset already removed).
    pub data: Vec<u8>,
}

/// Encode one frame. Slaves do not send the `FE` wake-up prelude, so the
/// returned bytes start at `68`.
pub fn encode(addr: MeterAddr, control: u8, data: &[u8]) -> Result<Vec<u8>, String> {
    if data.len() > MAX_DATA_LEN {
        return Err(format!(
            "DL/T 645 data field is {} bytes, limit is {MAX_DATA_LEN}",
            data.len()
        ));
    }
    let mut out = Vec::with_capacity(12 + data.len());
    out.push(START);
    out.extend_from_slice(&addr.wire());
    out.push(START);
    out.push(control);
    out.push(data.len() as u8);
    for &byte in data {
        out.push(byte.wrapping_add(DATA_OFFSET));
    }
    let checksum = out.iter().fold(0u8, |sum, byte| sum.wrapping_add(*byte));
    out.push(checksum);
    out.push(END);
    Ok(out)
}

/// Expected normal response control code for `request`.
#[must_use]
pub const fn normal_control(request: u8) -> u8 {
    request | RESPONSE_NORMAL
}

/// Expected exception response control code for `request`.
#[must_use]
pub const fn exception_control(request: u8) -> u8 {
    request | RESPONSE_EXCEPTION
}

/// Incremental frame decoder that ignores preludes/noise and resynchronises by
/// dropping one byte whenever a candidate fails a structural or checksum check.
#[derive(Debug, Default)]
pub struct FrameDecoder {
    buf: Vec<u8>,
}

impl FrameDecoder {
    /// Append received bytes.
    pub fn feed(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
        if self.buf.len() > 4096 {
            let keep = 512;
            let drop = self.buf.len() - keep;
            self.buf.drain(..drop);
        }
    }

    /// Drain the next complete, valid frame with its exact wire bytes.
    pub fn next_frame_raw(&mut self) -> Option<(Frame, Vec<u8>)> {
        loop {
            let Some(pos) = self.buf.iter().position(|&byte| byte == START) else {
                self.buf.clear();
                return None;
            };
            if pos > 0 {
                self.buf.drain(..pos);
            }
            if self.buf.len() < 10 {
                return None;
            }
            if self.buf[7] != START {
                self.buf.drain(..1);
                continue;
            }
            let len = usize::from(self.buf[9]);
            if len > MAX_DATA_LEN {
                self.buf.drain(..1);
                continue;
            }
            let total = 10 + len + 2;
            if self.buf.len() < total {
                return None;
            }
            let payload_end = 10 + len;
            if self.buf[total - 1] != END {
                self.buf.drain(..1);
                continue;
            }
            let expected = self.buf[..payload_end]
                .iter()
                .fold(0u8, |sum, byte| sum.wrapping_add(*byte));
            if self.buf[payload_end] != expected {
                self.buf.drain(..1);
                continue;
            }
            let mut addr = [0u8; 6];
            addr.copy_from_slice(&self.buf[1..7]);
            let control = self.buf[8];
            let data = self.buf[10..payload_end]
                .iter()
                .map(|byte| byte.wrapping_sub(DATA_OFFSET))
                .collect();
            let raw = self.buf[..total].to_vec();
            self.buf.drain(..total);
            return Some((
                Frame {
                    addr: MeterAddr(addr),
                    control,
                    data,
                },
                raw,
            ));
        }
    }

    /// Drain the next complete, valid decoded frame.
    pub fn next_frame(&mut self) -> Option<Frame> {
        self.next_frame_raw().map(|(frame, _)| frame)
    }
}

/// Trace-only redaction: zero the password and operator code bytes in a
/// complete write request. The returned copy is never sent on the wire; the
/// real frame keeps its credentials and checksum.
#[must_use]
pub fn redact_write_frame(raw: &[u8]) -> Vec<u8> {
    let mut out = raw.to_vec();
    if out.len() >= 22 && out.get(8) == Some(&CTL_WRITE) {
        // Header 10 + DI 4 = password at 14..18, operator at 18..22.
        out[14..22].fill(0);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn addr_111() -> MeterAddr {
        MeterAddr::parse("111111111111").unwrap()
    }

    fn hex(bytes: &[u8]) -> String {
        bytes
            .iter()
            .map(|byte| format!("{byte:02X}"))
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[test]
    fn station_is_little_endian_bcd() {
        let parsed = MeterAddr::parse("123456789012").unwrap();
        assert_eq!(parsed.wire(), [0x12, 0x90, 0x78, 0x56, 0x34, 0x12]);
        assert_eq!(parsed.to_string(), "123456789012");
        let short = MeterAddr::parse("1").unwrap();
        assert_eq!(short.wire(), [0x01, 0x00, 0x00, 0x00, 0x00, 0x00]);
        assert_eq!(short.to_string(), "000000000001");
        assert!(MeterAddr::parse("").is_err());
        assert!(MeterAddr::parse("12A").is_err());
        assert!(MeterAddr::parse("1234567890123").is_err());
    }

    #[test]
    fn golden_read_response_matches_the_standard_layout() {
        // Address 111111111111, normal read response (0x91), data = DI 02010100
        // in wire order (00 01 01 02) + voltage 220.5 (05 22), offset +0x33,
        // checksum 0x2A (hand-summed).
        let frame = encode(
            addr_111(),
            normal_control(CTL_READ),
            &[0x00, 0x01, 0x01, 0x02, 0x05, 0x22],
        )
        .unwrap();
        assert_eq!(
            hex(&frame),
            "68 11 11 11 11 11 11 68 91 06 33 34 34 35 38 55 2A 16"
        );
    }

    #[test]
    fn decoder_skips_preludes_and_recovers_from_bad_frames() {
        let good = encode(addr_111(), CTL_READ, &[0x00, 0x00, 0x01, 0x00]).unwrap();
        let mut bad = good.clone();
        let cs = bad.len() - 2;
        bad[cs] ^= 0xFF;

        let mut decoder = FrameDecoder::default();
        // Noise, prelude, then a corrupted frame followed immediately by a
        // valid frame: the decoder must drop the first and still yield the
        // second intact.
        decoder.feed(&[0x00, 0xAA, PRELUDE, PRELUDE, PRELUDE, PRELUDE]);
        decoder.feed(&bad);
        decoder.feed(&good);
        let frame = decoder
            .next_frame()
            .expect("valid frame after a corrupted one must resync");
        assert_eq!(frame.addr, addr_111());
        assert_eq!(frame.control, CTL_READ);
        assert_eq!(frame.data, vec![0x00, 0x00, 0x01, 0x00]);
        assert!(decoder.next_frame().is_none());
    }

    #[test]
    fn decoder_wait_for_remaining_bytes() {
        let good = encode(addr_111(), CTL_WRITE, &[1, 2, 3, 4]).unwrap();
        let mut decoder = FrameDecoder::default();
        decoder.feed(&good[..5]);
        assert!(decoder.next_frame().is_none());
        decoder.feed(&good[5..]);
        let frame = decoder.next_frame().expect("frame after second half");
        assert_eq!(frame.control, CTL_WRITE);
        assert_eq!(frame.data, vec![1, 2, 3, 4]);
    }
}
