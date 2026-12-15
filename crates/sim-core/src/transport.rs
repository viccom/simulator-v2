//! Transport selection and serial-link parameters for protocol drivers.
//!
//! A protocol can be exposed over more than one transport (Modbus TCP and
//! Modbus RTU are two faces of one point table, per D56), so driver overlap is
//! scoped by `(protocol, transport)` rather than by protocol alone.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result, ValidationError};

/// How a driver instance reaches its clients.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "lowercase")]
pub enum Transport {
    /// TCP socket; `bind` is `host:port`.
    #[default]
    Tcp,
    /// Serial line; `bind` is a device path (`/dev/ttyUSB0`, `COM4`).
    Rtu,
}

impl Transport {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Tcp => "tcp",
            Self::Rtu => "rtu",
        }
    }
}

/// Serial parity, as spelled in a plant file.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SerialParity {
    #[default]
    None,
    Even,
    Odd,
}

impl SerialParity {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Even => "even",
            Self::Odd => "odd",
        }
    }
}

/// Resolved serial link settings: baud rate plus the data frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SerialLink {
    pub baud: u32,
    pub data_bits: u8,
    pub stop_bits: u8,
    pub parity: SerialParity,
}

impl Default for SerialLink {
    fn default() -> Self {
        Self {
            baud: 9600,
            data_bits: 8,
            stop_bits: 1,
            parity: SerialParity::None,
        }
    }
}

impl SerialLink {
    /// Human-readable frame, e.g. `9600 8N1`, for startup logs.
    pub fn describe(&self) -> String {
        let parity = match self.parity {
            SerialParity::None => 'N',
            SerialParity::Even => 'E',
            SerialParity::Odd => 'O',
        };
        format!(
            "{} {}{}{}",
            self.baud, self.data_bits, parity, self.stop_bits
        )
    }
}

/// Baud rates the simulator accepts. Anything else is refused rather than
/// passed through, so a typo such as `100000` fails loudly at `check` time.
pub const BAUD_RATES: [u32; 12] = [
    1200, 2400, 4800, 9600, 19200, 38400, 57600, 115200, 230400, 460800, 921600, 1_000_000,
];

const SERIAL_KEYS: [&str; 4] = ["baud", "data_bits", "stop_bits", "parity"];

/// Read `transport` plus any serial options out of a driver's option map.
///
/// Serial keys are only accepted for `Transport::Rtu`, so a TCP driver carrying
/// a stray `baud` is a validation error instead of a silently ignored option.
pub fn parse_transport(
    options: &BTreeMap<String, serde_yaml::Value>,
    pointer: &str,
) -> Result<(Transport, SerialLink)> {
    let transport = match options.get("transport") {
        None => Transport::default(),
        Some(value) => match value.as_str() {
            Some("tcp") => Transport::Tcp,
            Some("rtu") => Transport::Rtu,
            _ => {
                return Err(ValidationError::new(
                    format!("{pointer}/transport"),
                    "transport must be \"tcp\" or \"rtu\"",
                )
                .into());
            }
        },
    };

    if transport == Transport::Tcp {
        for key in SERIAL_KEYS {
            if options.contains_key(key) {
                return Err(ValidationError::new(
                    format!("{pointer}/{key}"),
                    format!("{key} is only valid with transport: rtu"),
                )
                .into());
            }
        }
        return Ok((Transport::Tcp, SerialLink::default()));
    }

    let number = |key: &str, fallback: u64| -> Result<u64> {
        match options.get(key) {
            None => Ok(fallback),
            Some(value) => value.as_u64().ok_or_else(|| {
                Error::Validation(ValidationError::new(
                    format!("{pointer}/{key}"),
                    format!("{key} must be an integer"),
                ))
            }),
        }
    };

    let baud = number("baud", 9600)? as u32;
    if !BAUD_RATES.contains(&baud) {
        return Err(ValidationError::new(
            format!("{pointer}/baud"),
            format!(
                "unsupported baud {baud}; expected one of {}",
                BAUD_RATES
                    .iter()
                    .map(u32::to_string)
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        )
        .into());
    }
    let data_bits = number("data_bits", 8)? as u8;
    if !(5..=8).contains(&data_bits) {
        return Err(ValidationError::new(
            format!("{pointer}/data_bits"),
            "data_bits must be between 5 and 8",
        )
        .into());
    }
    let stop_bits = number("stop_bits", 1)? as u8;
    if !(1..=2).contains(&stop_bits) {
        return Err(ValidationError::new(
            format!("{pointer}/stop_bits"),
            "stop_bits must be 1 or 2",
        )
        .into());
    }
    let parity = match options.get("parity") {
        None => SerialParity::None,
        Some(value) => match value.as_str() {
            Some("none") => SerialParity::None,
            Some("even") => SerialParity::Even,
            Some("odd") => SerialParity::Odd,
            _ => {
                return Err(ValidationError::new(
                    format!("{pointer}/parity"),
                    "parity must be none, even, or odd",
                )
                .into());
            }
        },
    };

    Ok((
        Transport::Rtu,
        SerialLink {
            baud,
            data_bits,
            stop_bits,
            parity,
        },
    ))
}

/// A serial `bind` is a device path, not a socket address. Reject the `host:port`
/// shape (and the empty string) here so the failure names the config key instead
/// of surfacing as an opaque OS error when the port is opened.
pub fn validate_serial_bind(bind: &str, pointer: &str) -> Result<()> {
    if bind.trim().is_empty() {
        return Err(ValidationError::new(pointer, "serial bind must not be empty").into());
    }
    // Windows COM/LPT names and POSIX device paths both lack a colon; a
    // `host:port` value is the TCP shape used by mistake.
    if bind.contains(':') {
        return Err(ValidationError::new(
            pointer,
            "transport: rtu requires bind to be a serial device path, not host:port",
        )
        .into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options(pairs: &[(&str, &str)]) -> BTreeMap<String, serde_yaml::Value> {
        pairs
            .iter()
            .map(|(key, value)| {
                (
                    (*key).to_string(),
                    serde_yaml::from_str(value).expect("option value"),
                )
            })
            .collect()
    }

    #[test]
    fn tcp_is_the_default_and_rejects_serial_keys() {
        let (transport, link) = parse_transport(&options(&[]), "/drivers/a/options").unwrap();
        assert_eq!(transport, Transport::Tcp);
        assert_eq!(link, SerialLink::default());

        let error = parse_transport(&options(&[("baud", "9600")]), "/drivers/a/options")
            .expect_err("serial key on tcp");
        assert!(
            error.to_string().contains("/drivers/a/options/baud"),
            "{error}"
        );
    }

    #[test]
    fn rtu_defaults_and_overrides_resolve() {
        let (transport, link) =
            parse_transport(&options(&[("transport", "rtu")]), "/drivers/a/options").unwrap();
        assert_eq!(transport, Transport::Rtu);
        assert_eq!(link, SerialLink::default());
        assert_eq!(link.describe(), "9600 8N1");

        let (_, link) = parse_transport(
            &options(&[
                ("transport", "rtu"),
                ("baud", "19200"),
                ("data_bits", "7"),
                ("stop_bits", "2"),
                ("parity", "even"),
            ]),
            "/drivers/a/options",
        )
        .unwrap();
        assert_eq!(link.describe(), "19200 7E2");
    }

    #[test]
    fn invalid_transport_values_are_rejected() {
        // A bad transport name on its own.
        let error = parse_transport(&options(&[("transport", "ascii")]), "/drivers/a/options")
            .expect_err("unknown transport must be rejected");
        assert!(
            error.to_string().contains("/drivers/a/options/transport"),
            "{error}"
        );

        // Each serial key has a domain that `check` must enforce.
        for (key, value) in [
            ("baud", "100000"),
            ("data_bits", "4"),
            ("stop_bits", "3"),
            ("parity", "mark"),
            ("baud", "\"9600\""),
        ] {
            let error = parse_transport(
                &options(&[("transport", "rtu"), (key, value)]),
                "/drivers/a/options",
            )
            .expect_err("invalid serial option must be rejected");
            assert!(
                error
                    .to_string()
                    .contains(&format!("/drivers/a/options/{key}")),
                "{key}={value}: {error}"
            );
        }
    }

    #[test]
    fn serial_bind_rejects_socket_addresses() {
        validate_serial_bind("/dev/ttyUSB0", "/drivers/a/bind").unwrap();
        validate_serial_bind("COM4", "/drivers/a/bind").unwrap();
        for bad in ["127.0.0.1:1502", "", "   "] {
            let error = validate_serial_bind(bad, "/drivers/a/bind")
                .expect_err("socket-shaped or empty bind must be rejected");
            assert!(error.to_string().contains("/drivers/a/bind"), "{error}");
        }
    }
}
