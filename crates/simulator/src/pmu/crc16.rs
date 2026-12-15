// Adapted from the simulator v1 project (MIT OR Apache-2.0) Copyright (c) 2026 viccom — /home/ncpe/iot-git/simulator

//! CRC-16/CCITT-XMODEM — the frame check of GB/T 26865.2-2011 (see the
//! plan's wire-fact sheet): polynomial 0x1021, initial value 0x0000,
//! MSB-first, no reflection, no final XOR. Covers `data[0..SIZE-2]` of
//! every frame; the result is appended big-endian.

/// Compute the CRC-16/CCITT-XMODEM of `data`.
///
/// Classic bitwise MSB-first evaluation: each byte is XORed into the high
/// byte of the register, then eight shift/xor steps apply the 0x1021
/// polynomial. No table — frame payloads here are tens of bytes.
pub fn crc16(data: &[u8]) -> u16 {
    let mut crc: u16 = 0x0000;
    for &byte in data {
        crc ^= u16::from(byte) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 {
                (crc << 1) ^ 0x1021
            } else {
                crc << 1
            };
        }
    }
    crc
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unhex(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).expect("test hex literal"))
            .collect()
    }

    // ------------------------------------------------------------------
    // Golden vectors from the plan's wire-fact sheet plus the public
    // CRC-16/XMODEM check constant — independent cross-checks of the
    // same algorithm.
    // ------------------------------------------------------------------

    /// V2 CMD frame body (18 B, everything except the trailing CRC) hashes
    /// to 0xA5CB — plan fact-sheet golden sample 1.
    #[test]
    fn golden_v2_cmd_body_hashes_to_a5cb() {
        let body = unhex("aa4200146757dd1d30475830304750310004");
        assert_eq!(crc16(&body), 0xA5CB);
    }

    /// V3 CMD frame body (22 B, everything except the trailing CRC) hashes
    /// to 0xAC08 — plan fact-sheet golden sample 2 (aa43 0018 "0GX00GP1"
    /// 67b2c719 00000000 0004).
    #[test]
    fn golden_v3_cmd_body_hashes_to_ac08() {
        let body = unhex("aa430018304758303047503167b2c719000000000004");
        assert_eq!(crc16(&body), 0xAC08);
    }

    /// Zero initial value means an empty input passes through untouched.
    #[test]
    fn empty_input_hashes_to_zero() {
        assert_eq!(crc16(&[]), 0x0000);
    }

    /// The public check value of CRC-16/XMODEM ("123456789" ASCII →
    /// 0x31C3) pins the parameter set; if this fails the implementation
    /// deviates from the named algorithm, not just from local samples.
    #[test]
    fn ascii_check_value_matches_public_xmodem_constant() {
        assert_eq!(crc16(b"123456789"), 0x31C3);
    }
}
