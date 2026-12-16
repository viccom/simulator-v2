//! Machine-readable driver capability table and strict option validation.
//!
//! `simulator check`, the config API and the future console must agree on what
//! an option is called, what type it has and which values it accepts. Keeping
//! that description in one place is what stops one face from silently
//! defaulting an unknown enum while another rejects it (D92/C3).

use std::collections::BTreeMap;

use sim_core::config::Protocol;
use sim_core::error::{Error, Result, ValidationError};
use sim_core::transport::Transport;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValueKind {
    String,
    Integer,
    Number,
    Bool,
    Sequence,
    Mapping,
    Any,
}

#[derive(Debug, Clone, Copy)]
pub struct OptionSpec {
    pub name: &'static str,
    pub kind: ValueKind,
    pub required: bool,
    pub default: Option<&'static str>,
    pub values: &'static [&'static str],
    pub min: Option<i64>,
    pub max: Option<i64>,
    pub secret: bool,
}

#[derive(Debug, Clone)]
pub struct ProtocolCapability {
    pub protocol: &'static str,
    pub default_transport: &'static str,
    pub transports: Vec<&'static str>,
    pub options: Vec<OptionSpec>,
    pub mapping_point_paths: Vec<&'static str>,
}

const fn spec(
    name: &'static str,
    kind: ValueKind,
    min: Option<i64>,
    max: Option<i64>,
    values: &'static [&'static str],
) -> OptionSpec {
    OptionSpec {
        name,
        kind,
        required: false,
        default: None,
        values,
        min,
        max,
        secret: false,
    }
}

const fn string(name: &'static str) -> OptionSpec {
    spec(name, ValueKind::String, None, None, &[])
}

const fn integer(name: &'static str, min: i64, max: i64) -> OptionSpec {
    spec(name, ValueKind::Integer, Some(min), Some(max), &[])
}

const fn boolean(name: &'static str) -> OptionSpec {
    spec(name, ValueKind::Bool, None, None, &[])
}

const fn sequence(name: &'static str) -> OptionSpec {
    spec(name, ValueKind::Sequence, None, None, &[])
}

const fn mapping(name: &'static str) -> OptionSpec {
    spec(name, ValueKind::Mapping, None, None, &[])
}

const fn any(name: &'static str) -> OptionSpec {
    spec(name, ValueKind::Any, None, None, &[])
}

const fn enumerated(name: &'static str, values: &'static [&'static str]) -> OptionSpec {
    spec(name, ValueKind::String, None, None, values)
}

const fn secret(name: &'static str) -> OptionSpec {
    OptionSpec {
        secret: true,
        ..string(name)
    }
}

fn serial_options() -> Vec<OptionSpec> {
    vec![
        integer("baud", 1, 1_000_000),
        integer("data_bits", 5, 8),
        integer("stop_bits", 1, 2),
        enumerated("parity", &["none", "even", "odd"]),
    ]
}

fn base_options() -> Vec<OptionSpec> {
    vec![enumerated("transport", &["tcp", "rtu"])]
}

pub fn protocol_name(protocol: Protocol) -> &'static str {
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

pub fn feature_name(protocol: Protocol, transport: Transport) -> &'static str {
    match (protocol, transport) {
        (Protocol::Modbus, Transport::Serial) => "modbus-rtu",
        (Protocol::S7Ppi, _) => "s7-ppi",
        (Protocol::Opcua, _) => "opcua",
        (Protocol::Modbus, _) => "modbus",
        (Protocol::Iec104, _) => "iec104",
        (Protocol::Iec101, _) => "iec101",
        (Protocol::Pmu, _) => "pmu",
        (Protocol::S7, _) => "s7",
        (Protocol::Eip, _) => "eip",
        (Protocol::Melsec, _) => "melsec",
        (Protocol::Fins, _) => "fins",
        (Protocol::Dlms, _) => "dlms",
        (Protocol::Dlt645, _) => "dlt645",
    }
}

pub fn options_for(protocol: Protocol, transport: Transport) -> Vec<OptionSpec> {
    let mut options = base_options();
    match protocol {
        Protocol::Modbus => {
            if transport == Transport::Tcp {
                options.push(integer("max_connections", 1, 4096));
            }
        }
        Protocol::Opcua => options.extend([
            sequence("security_policies"),
            boolean("anonymous"),
            sequence("users"),
            string("certificate"),
            string("private_key"),
            boolean("trust_client_certs"),
        ]),
        Protocol::Iec104 => options.extend([
            integer("push_ms", 10, 60000),
            integer("max_connections", 1, 4096),
            integer("t1_ms", 1, 3_600_000),
            integer("t2_ms", 1, 3_600_000),
            integer("t3_ms", 1, 3_600_000),
            integer("k", 1, 32767),
            integer("w", 1, 32767),
        ]),
        Protocol::Iec101 => {
            options.extend([integer("link_addr", 0, 254), integer("push_ms", 10, 60000)])
        }
        Protocol::Pmu => options.extend([integer("data_rate_fps", 1, 100), mapping("channels")]),
        Protocol::S7 => options.extend([
            integer("max_connections", 1, 4096),
            integer("idle_timeout_s", 1, 86400),
            enumerated("cpu_state", &["run", "stop"]),
            sequence("mappings"),
        ]),
        Protocol::S7Ppi => options.extend([
            integer("station", 0, 126),
            integer("push_ms", 10, 60000),
            sequence("mappings"),
        ]),
        Protocol::Eip => options.extend([
            string("io_tcp_bind"),
            string("io_udp_bind"),
            boolean("run_idle_header"),
            sequence("tags"),
            sequence("assemblies"),
            sequence("assembly_points"),
        ]),
        Protocol::Melsec => options.extend([
            integer("max_connections", 1, 4096),
            integer("idle_timeout_s", 1, 86400),
            enumerated("frame", &["auto", "3e", "4e"]),
            enumerated("word_order", &["low_high", "high_low"]),
            sequence("mappings"),
        ]),
        Protocol::Fins => options.extend([
            string("udp_bind"),
            string("tcp_bind"),
            integer("node", 1, 254),
            enumerated("word_order", &["low_high", "high_low"]),
            integer("max_connections", 1, 4096),
            integer("idle_timeout_s", 1, 86400),
            sequence("mappings"),
        ]),
        Protocol::Dlms => options.extend([
            integer("max_pdu_size", 64, 65535),
            integer("device_sap", 1, 65535),
            enumerated("authentication", &["none", "low", "high_gmac"]),
            enumerated("security", &["none", "encrypted"]),
            string("system_title"),
            secret("password"),
            secret("encryption_key"),
            secret("authentication_key"),
            sequence("objects"),
            integer("max_connections", 1, 4096),
            integer("idle_timeout_s", 1, 86400),
        ]),
        Protocol::Dlt645 => options.extend([
            any("station"),
            secret("password"),
            sequence("mappings"),
            integer("max_connections", 1, 4096),
        ]),
    }
    if transport == Transport::Serial {
        options.extend(serial_options());
    }
    for spec in &mut options {
        spec.required = matches!(
            (protocol, spec.name),
            (Protocol::S7, "mappings")
                | (Protocol::S7Ppi, "mappings")
                | (Protocol::Melsec, "mappings")
                | (Protocol::Fins, "mappings")
                | (Protocol::Dlt645, "mappings")
                | (Protocol::Dlms, "objects")
                | (Protocol::Pmu, "channels")
        );
    }
    options
}

pub fn mapping_point_paths(protocol: Protocol) -> Vec<&'static str> {
    match protocol {
        Protocol::S7 | Protocol::S7Ppi | Protocol::Melsec | Protocol::Fins | Protocol::Dlt645 => {
            vec!["options/mappings/*/point"]
        }
        Protocol::Eip => vec!["options/tags/*/point", "options/assembly_points/*/point"],
        Protocol::Dlms => vec!["options/objects/*/point"],
        Protocol::Pmu => vec![
            "options/channels/phasors/*/re",
            "options/channels/phasors/*/im",
            "options/channels/freq",
            "options/channels/dfreq",
            "options/channels/analogs/*/point",
            "options/channels/digitals/*/point",
        ],
        Protocol::Opcua | Protocol::Modbus | Protocol::Iec104 | Protocol::Iec101 => vec![],
    }
}

pub fn capabilities() -> Vec<ProtocolCapability> {
    const PROTOCOLS: [Protocol; 12] = [
        Protocol::Modbus,
        Protocol::Opcua,
        Protocol::Iec104,
        Protocol::Iec101,
        Protocol::Pmu,
        Protocol::S7,
        Protocol::S7Ppi,
        Protocol::Eip,
        Protocol::Melsec,
        Protocol::Fins,
        Protocol::Dlms,
        Protocol::Dlt645,
    ];
    PROTOCOLS
        .into_iter()
        .map(|protocol| {
            let default_transport = Transport::default_for(protocol);
            let mut transports = vec![default_transport.as_str()];
            if matches!(protocol, Protocol::Modbus | Protocol::Dlt645)
                && !transports.contains(&"rtu")
            {
                transports.push("rtu");
            }
            ProtocolCapability {
                protocol: protocol_name(protocol),
                default_transport: default_transport.as_str(),
                transports,
                options: options_for(protocol, default_transport),
                mapping_point_paths: mapping_point_paths(protocol),
            }
        })
        .collect()
}

/// Reject unknown keys and mistyped/out-of-range values **before** a face's
/// parser can silently default them. Nested tables (`mappings`, `objects`, …)
/// are still parsed by their own `deny_unknown_fields` structs.
pub fn validate_options(
    protocol: Protocol,
    transport: Transport,
    options: &BTreeMap<String, serde_yaml::Value>,
    pointer: &str,
) -> Result<()> {
    let specs = options_for(protocol, transport);
    for (name, value) in options {
        let Some(spec) = specs.iter().find(|spec| spec.name == name) else {
            return Err(ValidationError::new(
                format!("{pointer}/{name}"),
                format!(
                    "unknown option for {} over {}",
                    protocol_name(protocol),
                    transport.as_str()
                ),
            )
            .into());
        };
        validate_value(value, *spec, &format!("{pointer}/{name}"))?;
    }
    Ok(())
}

fn validate_value(value: &serde_yaml::Value, spec: OptionSpec, pointer: &str) -> Result<()> {
    let type_error = || -> Error {
        ValidationError::new(pointer, format!("must be {}", kind_name(spec.kind))).into()
    };
    match spec.kind {
        ValueKind::String => {
            let text = value.as_str().ok_or_else(type_error)?;
            if !spec.values.is_empty() && !spec.values.contains(&text) {
                return Err(ValidationError::new(
                    pointer,
                    format!("must be one of {}", spec.values.join(", ")),
                )
                .into());
            }
        }
        ValueKind::Integer => {
            let number = value.as_i64().ok_or_else(type_error)?;
            check_range(number, spec, pointer)?;
        }
        ValueKind::Number => {
            let number = value.as_f64().ok_or_else(type_error)?;
            if !number.is_finite() {
                return Err(ValidationError::new(pointer, "must be finite").into());
            }
            check_range(number as i64, spec, pointer)?;
        }
        ValueKind::Bool => {
            value.as_bool().ok_or_else(type_error)?;
        }
        ValueKind::Sequence => {
            value.as_sequence().ok_or_else(type_error)?;
        }
        ValueKind::Mapping => {
            value.as_mapping().ok_or_else(type_error)?;
        }
        ValueKind::Any => {}
    }
    Ok(())
}

fn check_range(number: i64, spec: OptionSpec, pointer: &str) -> Result<()> {
    if spec.min.is_some_and(|min| number < min) || spec.max.is_some_and(|max| number > max) {
        return Err(ValidationError::new(
            pointer,
            format!(
                "must be between {} and {}",
                spec.min.unwrap_or(i64::MIN),
                spec.max.unwrap_or(i64::MAX)
            ),
        )
        .into());
    }
    Ok(())
}

fn kind_name(kind: ValueKind) -> &'static str {
    match kind {
        ValueKind::String => "a string",
        ValueKind::Integer => "an integer",
        ValueKind::Number => "a number",
        ValueKind::Bool => "true or false",
        ValueKind::Sequence => "a list",
        ValueKind::Mapping => "a mapping",
        ValueKind::Any => "any value",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options(text: &str) -> BTreeMap<String, serde_yaml::Value> {
        serde_yaml::from_str(text).expect("options")
    }

    #[test]
    fn unknown_keys_are_rejected_with_their_pointer() {
        let error = validate_options(
            Protocol::S7,
            Transport::Tcp,
            &options("{ link_addr: 1 }"),
            "/drivers/s7/options",
        )
        .expect_err("s7 must not accept iec101's link_addr");
        assert!(error.to_string().contains("/drivers/s7/options/link_addr"));
    }

    #[test]
    fn enumerations_are_strict_instead_of_defaulted() {
        let error = validate_options(
            Protocol::Melsec,
            Transport::Tcp,
            &options("{ frame: 5e }"),
            "/drivers/m/options",
        )
        .expect_err("5e is not a melsec frame");
        assert!(error.to_string().contains("must be one of auto, 3e, 4e"));
    }

    #[test]
    fn serial_keys_are_only_accepted_on_a_serial_face() {
        validate_options(
            Protocol::Modbus,
            Transport::Serial,
            &options("{ transport: rtu, baud: 19200, parity: even }"),
            "/drivers/m/options",
        )
        .expect("serial keys are legal here");
        let error = validate_options(
            Protocol::Modbus,
            Transport::Tcp,
            &options("{ baud: 19200 }"),
            "/drivers/m/options",
        )
        .expect_err("baud on tcp is a typo, not a default");
        assert!(error.to_string().contains("/drivers/m/options/baud"));
    }

    #[test]
    fn ranges_and_types_are_checked() {
        let error = validate_options(
            Protocol::Pmu,
            Transport::Tcp,
            &options("{ data_rate_fps: 101 }"),
            "/drivers/p/options",
        )
        .expect_err("fps is capped");
        assert!(error.to_string().contains("between 1 and 100"));
        let error = validate_options(
            Protocol::Iec104,
            Transport::Tcp,
            &options("{ push_ms: quickly }"),
            "/drivers/i/options",
        )
        .expect_err("push_ms is an integer");
        assert!(error.to_string().contains("an integer"));
    }
}
