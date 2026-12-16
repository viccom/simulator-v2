//! Transport selection and serial-link parameters for protocol drivers.
//!
//! A protocol can be exposed over more than one transport (Modbus TCP and
//! Modbus RTU are two faces of one point table, per D56), so driver overlap is
//! scoped by `(protocol, transport)` rather than by protocol alone. Protocols
//! with exactly one face name it implicitly: `iec101` is a serial protocol, so
//! its default face is [`Transport::Serial`] and writing `transport` on it is a
//! configuration mistake (D59).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::config::Protocol;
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
    /// Serial line; `bind` is a device path (`/dev/ttyUSB0`, `COM4`). Spelled
    /// `rtu` in a plant file because Modbus named this face first (D56).
    #[serde(rename = "rtu")]
    Serial,
}

impl Transport {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Tcp => "tcp",
            Self::Serial => "rtu",
        }
    }

    /// The face a protocol takes when the plant file does not name one.
    ///
    /// Modbus and DL/T 645 each have a TCP face and a serial face, so their
    /// default stays TCP and serial is selected explicitly with
    /// `transport: rtu`; 101 and PPI only ever run on a line.
    #[must_use]
    pub const fn default_for(protocol: Protocol) -> Self {
        match protocol {
            Protocol::Iec101 => Self::Serial,
            Protocol::S7Ppi => Self::Serial,
            _ => Self::Tcp,
        }
    }

    /// Whether this protocol may be exposed over `self`.
    ///
    /// Modbus and DL/T 645 have more than one face; every other protocol is
    /// single-face and an explicit `transport` on it is a mistake worth naming
    /// at `check` time rather than a value to honour at runtime.
    #[must_use]
    pub const fn supports(self, protocol: Protocol) -> bool {
        match protocol {
            Protocol::Modbus => true,
            Protocol::Dlt645 => true,
            Protocol::Iec101 => matches!(self, Self::Serial),
            Protocol::S7Ppi => matches!(self, Self::Serial),
            _ => matches!(self, Self::Tcp),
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

/// FT1.2 (and therefore IEC 101) is specified with even parity, so a 101 line
/// defaults to 8E1 while Modbus RTU keeps the classic 8N1. Spell `parity`
/// explicitly on either to override.
/// The serial frame a protocol expects when the plant file does not say.
#[must_use]
pub const fn default_link(protocol: Protocol) -> SerialLink {
    match protocol {
        Protocol::Iec101 => SerialLink {
            baud: 9600,
            data_bits: 8,
            stop_bits: 1,
            parity: SerialParity::Even,
        },
        // PPI is specified on an 8E1 line; 9600 is the S7-200 programming-port
        // default (PPI also runs at 19200/38400/115200 — set `baud` to change it).
        Protocol::S7Ppi => SerialLink {
            baud: 9600,
            data_bits: 8,
            stop_bits: 1,
            parity: SerialParity::Even,
        },
        // DL/T 645-2007 specifies even parity and a standard 2400 bps default
        // (the same default the rs-iot `dlt645Client` uses).
        Protocol::Dlt645 => SerialLink {
            baud: 2400,
            data_bits: 8,
            stop_bits: 1,
            parity: SerialParity::Even,
        },
        _ => SerialLink {
            baud: 9600,
            data_bits: 8,
            stop_bits: 1,
            parity: SerialParity::None,
        },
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
/// `protocol` supplies the default face, so a serial-only protocol needs no
/// `transport` key. Serial keys are only accepted when the resolved face is the
/// line, which makes a stray `baud` on a TCP driver a validation error instead
/// of a silently ignored option.
pub fn parse_transport(
    options: &BTreeMap<String, serde_yaml::Value>,
    pointer: &str,
    protocol: Protocol,
) -> Result<(Transport, SerialLink)> {
    let transport = match options.get("transport") {
        None => Transport::default_for(protocol),
        Some(value) => {
            let parsed = match value.as_str() {
                Some("tcp") => Transport::Tcp,
                Some("rtu") => Transport::Serial,
                _ => {
                    return Err(ValidationError::new(
                        format!("{pointer}/transport"),
                        "transport must be \"tcp\" or \"rtu\"",
                    )
                    .into());
                }
            };
            if !parsed.supports(protocol) {
                return Err(ValidationError::new(
                    format!("{pointer}/transport"),
                    format!(
                        "{} is only exposed over {}",
                        protocol_key(protocol),
                        if Transport::default_for(protocol) == Transport::Serial {
                            "a serial line (transport: rtu)"
                        } else {
                            "TCP (transport: tcp)"
                        }
                    ),
                )
                .into());
            }
            parsed
        }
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

    let defaults = default_link(protocol);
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

    let baud = number("baud", u64::from(defaults.baud))? as u32;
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
    let data_bits = number("data_bits", u64::from(defaults.data_bits))? as u8;
    if !(5..=8).contains(&data_bits) {
        return Err(ValidationError::new(
            format!("{pointer}/data_bits"),
            "data_bits must be between 5 and 8",
        )
        .into());
    }
    let stop_bits = number("stop_bits", u64::from(defaults.stop_bits))? as u8;
    if !(1..=2).contains(&stop_bits) {
        return Err(ValidationError::new(
            format!("{pointer}/stop_bits"),
            "stop_bits must be 1 or 2",
        )
        .into());
    }
    let parity = match options.get("parity") {
        None => defaults.parity,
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
        Transport::Serial,
        SerialLink {
            baud,
            data_bits,
            stop_bits,
            parity,
        },
    ))
}

/// Protocol name as it appears in a plant file, for validation messages.
fn protocol_key(protocol: Protocol) -> &'static str {
    match protocol {
        Protocol::Opcua => "opcua",
        Protocol::Modbus => "modbus",
        Protocol::Iec104 => "iec104",
        Protocol::Iec101 => "iec101",
        Protocol::Pmu => "pmu",
        Protocol::S7 => "s7",
        Protocol::S7Ppi => "s7ppi",
        Protocol::Eip => "eip",
        Protocol::Melsec => "melsec",
        Protocol::Fins => "fins",
        Protocol::Dlms => "dlms",
        Protocol::Dlt645 => "dlt645",
    }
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
        let (transport, link) =
            parse_transport(&options(&[]), "/drivers/a/options", Protocol::Modbus).unwrap();
        assert_eq!(transport, Transport::Tcp);
        assert_eq!(link, SerialLink::default());

        let error = parse_transport(
            &options(&[("baud", "9600")]),
            "/drivers/a/options",
            Protocol::Modbus,
        )
        .expect_err("serial key on tcp");
        assert!(
            error.to_string().contains("/drivers/a/options/baud"),
            "{error}"
        );
    }

    #[test]
    fn rtu_defaults_and_overrides_resolve() {
        let (transport, link) = parse_transport(
            &options(&[("transport", "rtu")]),
            "/drivers/a/options",
            Protocol::Modbus,
        )
        .unwrap();
        assert_eq!(transport, Transport::Serial);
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
            Protocol::Modbus,
        )
        .unwrap();
        assert_eq!(link.describe(), "19200 7E2");
    }

    #[test]
    fn invalid_transport_values_are_rejected() {
        // A bad transport name on its own.
        let error = parse_transport(
            &options(&[("transport", "ascii")]),
            "/drivers/a/options",
            Protocol::Modbus,
        )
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
                Protocol::Modbus,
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
    fn serial_only_protocols_default_to_the_line() {
        // iec101 has no TCP face: the default is the line, so serial keys are
        // legal without naming a transport, and naming `tcp` is rejected.
        let (transport, link) =
            parse_transport(&options(&[]), "/drivers/a/options", Protocol::Iec101).unwrap();
        assert_eq!(transport, Transport::Serial);
        // FT1.2 is specified with even parity, so a 101 line defaults to 8E1
        // while Modbus RTU stays 8N1.
        assert_eq!(link.describe(), "9600 8E1");

        let (transport, link) = parse_transport(
            &options(&[("parity", "even")]),
            "/drivers/a/options",
            Protocol::Iec101,
        )
        .unwrap();
        assert_eq!(transport, Transport::Serial);
        assert_eq!(link.describe(), "9600 8E1");

        for protocol in [Protocol::Opcua, Protocol::Iec104] {
            let error = parse_transport(
                &options(&[("transport", "rtu")]),
                "/drivers/a/options",
                protocol,
            )
            .expect_err("a single-TCP protocol cannot be moved to a line");
            assert!(
                error.to_string().contains("/drivers/a/options/transport"),
                "{protocol:?}: {error}"
            );
        }
        let error = parse_transport(
            &options(&[("transport", "tcp")]),
            "/drivers/a/options",
            Protocol::Iec101,
        )
        .expect_err("iec101 has no tcp face");
        assert!(error.to_string().contains("iec101"), "{error}");
    }

    #[test]
    fn ppi_defaults_to_the_line_at_8e1() {
        // PPI is serial-only and specified on an 8E1 line, like FT1.2. The parity
        // default is a config-resolution fact, so it is asserted here rather than
        // over a pty: a pty carries no parity bits, so no serial e2e in this repo
        // could tell 8E1 from 8N1.
        let (transport, link) =
            parse_transport(&options(&[]), "/drivers/a/options", Protocol::S7Ppi).unwrap();
        assert_eq!(transport, Transport::Serial);
        assert_eq!(link.describe(), "9600 8E1");

        // PPI also runs faster on real hardware; the whitelist must allow it.
        let (_, link) = parse_transport(
            &options(&[("baud", "19200")]),
            "/drivers/a/options",
            Protocol::S7Ppi,
        )
        .unwrap();
        assert_eq!(link.describe(), "19200 8E1");

        // Naming the TCP face on this protocol is the same class of mistake as on
        // 101, and is refused for the same reason.
        let error = parse_transport(
            &options(&[("transport", "tcp")]),
            "/drivers/a/options",
            Protocol::S7Ppi,
        )
        .expect_err("s7ppi has no tcp face");
        assert!(error.to_string().contains("s7ppi"), "{error}");
    }

    #[test]
    fn dlt645_has_tcp_default_and_2400_8e1_serial_face() {
        // DL/T 645 is a serial bus protocol with a common TCP wrapper; like
        // Modbus, the simulator defaults to the TCP wrapper and accepts the
        // line only when `transport: rtu` asks for it.
        let (transport, link) =
            parse_transport(&options(&[]), "/drivers/a/options", Protocol::Dlt645).unwrap();
        assert_eq!(transport, Transport::Tcp);
        assert_eq!(link, SerialLink::default());

        let (transport, link) = parse_transport(
            &options(&[("transport", "rtu")]),
            "/drivers/a/options",
            Protocol::Dlt645,
        )
        .unwrap();
        assert_eq!(transport, Transport::Serial);
        // 2400 8E1 is the protocol's default line, not Modbus's 8N1.
        assert_eq!(link.describe(), "2400 8E1");

        let (_, link) = parse_transport(
            &options(&[("transport", "rtu"), ("baud", "9600")]),
            "/drivers/a/options",
            Protocol::Dlt645,
        )
        .unwrap();
        assert_eq!(link.describe(), "9600 8E1");

        let error = parse_transport(
            &options(&[("baud", "2400")]),
            "/drivers/a/options",
            Protocol::Dlt645,
        )
        .expect_err("serial keys belong to transport: rtu");
        assert!(
            error.to_string().contains("/drivers/a/options/baud"),
            "{error}"
        );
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
