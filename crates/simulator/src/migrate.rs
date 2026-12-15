//! v1 → v2 plant file migration.
//!
//! v1 splits a deployment over two files (`config.yaml` + `points.yaml`)
//! and hangs protocol mappings off the flat point list. v2 is one
//! `plant.yaml` with a device object model, so this module rewrites the
//! pair into a single v1-shaped document the v2 loader accepts:
//!
//! * each v1 point becomes a v2 device (one variable per point), with
//!   protocol mappings moved from point fields into `bindings`;
//! * the v1 `source.script.expr` becomes v2's `source.expr`;
//! * the v1 per-section binds become named drivers with a v2 transport
//!   shape (pmu/dlms move their channel tables into `options`);
//! * `unit_id`/address semantics are preserved: Modbus addresses map to
//!   the same register numbers, IOAs and OBIS names carry over verbatim.
//!
//! Migration is deterministic and pure: parse → rewrite → emit YAML.
//! Differential tests run the migrated file through the v2 loader and
//! compare the projected addresses/values against the v1 originals.

use serde_yaml::{Mapping, Value};

/// Rewrite one v1 point mapping into a v2 `bindings` entry.
fn bindings_from_point(point: &Mapping) -> Mapping {
    let mut bindings = Mapping::new();
    // Modbus: kind/address (+ byte_order, unit_id default 1).
    let kind = point.get(Value::from("kind")).and_then(Value::as_str);
    let address = point.get(Value::from("address")).and_then(Value::as_u64);
    if let (Some(kind), Some(address)) = (kind, address) {
        let mut mb = Mapping::new();
        mb.insert(Value::from("kind"), Value::from(kind));
        mb.insert(Value::from("address"), Value::from(address));
        if let Some(order) = point.get(Value::from("byte_order")) {
            mb.insert(Value::from("byte_order"), order.clone());
        }
        bindings.insert(Value::from("modbus"), Value::Mapping(mb));
    }
    // IEC 104: ca/ioa_base are device-level (defaults 1/1), so only ioa and
    // asdu_type carry over per point.
    if let Some(iec104) = point.get(Value::from("iec104")).and_then(Value::as_mapping) {
        let mut v2 = Mapping::new();
        for key in ["ioa", "asdu_type", "access"] {
            if let Some(v) = iec104.get(Value::from(key)) {
                v2.insert(Value::from(key), v.clone());
            }
        }
        bindings.insert(Value::from("iec104"), Value::Mapping(v2));
    }
    if let Some(iec101) = point.get(Value::from("iec101")).and_then(Value::as_mapping) {
        let mut v2 = Mapping::new();
        for key in ["ioa", "asdu_type", "access"] {
            if let Some(v) = iec101.get(Value::from(key)) {
                v2.insert(Value::from(key), v.clone());
            }
        }
        bindings.insert(Value::from("iec101"), Value::Mapping(v2));
    }
    bindings
}

/// The ASDU type the v2 projections infer for a point that does not name one,
/// as the `_type_id` strings the bindings accept. Mirrors `default_ti` in
/// `sim_core::iec104_map` / `sim_core::iec101_map` (private there): bool is
/// M_SP_NA_1, bytes is M_BO_NA_1, string and timestamp have no monitor type at
/// all, and every other data type defaults to M_ME_NC_1. Only used to make the
/// collision message name what each point would claim, so the mapping has to
/// stay in step with those two functions.
fn inferred_ti_name(data_type: &str) -> Option<&'static str> {
    match data_type {
        "bool" => Some("m_sp_na_1"),
        "bytes" => Some("m_bo_na_1"),
        "string" | "timestamp" => None,
        _ => Some("m_me_nc_1"),
    }
}

/// True when the v1 section actually produces a v2 driver for that companion.
/// Mirrors the 104/101 driver-emission conditions in [`migrate`]: v1 defaults the
/// 104 bind on when the section is absent, and 101 needs a serial device. (Modbus
/// is likewise defaulted on in v1, but it is not an IEC companion, so this
/// function is never consulted for it.)
fn face_is_created(config: &Mapping, protocol: &str) -> bool {
    let section = config
        .get(Value::from(protocol))
        .and_then(Value::as_mapping);
    let bind = match protocol {
        "iec104" => Some(
            section
                .and_then(|m| m.get(Value::from("bind")))
                .and_then(Value::as_str)
                .unwrap_or("0.0.0.0:2404"),
        ),
        "iec101" => section
            .and_then(|m| m.get(Value::from("serial")))
            .and_then(Value::as_str),
        _ => None,
    };
    bind.is_some_and(|bind| enabled(Some(bind)))
}

/// v2 claims one variable per `(ca, ioa)` on a companion, and its migration
/// emits one variable per v2 device, so two v1 points cannot share an IOA on the
/// same companion the way v1 allows. Rather than emitting a plant that
/// `simulator check` then refuses, fail here and name both points.
///
/// The key is the IOA **alone**, deliberately not v1's `(ca, ioa, type id)`:
/// sharing an IOA with different ASDU types is the case v1 accepts and v2
/// rejects, so keying on v1's identity would miss exactly the inputs that break.
/// The check only fires when the pair really reaches a built projection (the
/// driver for that companion must be created), and the message says which v2
/// rule is in play instead of pretending the input is malformed.
fn check_iec_ioa_exclusivity(config: &Mapping, points_list: &[Value]) -> Result<(), String> {
    for (protocol, ca) in [
        ("iec104", iec104_default_ca(config)),
        ("iec101", iec101_default_ca(config)),
    ] {
        if !face_is_created(config, protocol) {
            continue;
        }
        let mut claimed: std::collections::BTreeMap<u64, (String, String)> =
            std::collections::BTreeMap::new();
        for point_value in points_list {
            let Some(point) = point_value.as_mapping() else {
                continue;
            };
            let Some(binding) = point.get(Value::from(protocol)).and_then(Value::as_mapping) else {
                continue;
            };
            let Some(name) = point.get(Value::from("name")).and_then(Value::as_str) else {
                continue;
            };
            // Only an explicit ioa can collide: the projections auto-allocate the
            // rest into free slots. Values outside the 24-bit address space are left
            // to the loader, which rejects them (`iec104_map.rs:112`) — skipping them
            // here also avoids narrowing a u64 into a smaller key and inventing a
            // collision between two addresses that merely agree after truncation.
            let Some(ioa) = binding
                .get(Value::from("ioa"))
                .and_then(Value::as_u64)
                .filter(|ioa| (1..=0x00FF_FFFF).contains(ioa))
            else {
                continue;
            };
            let data_type = point
                .get(Value::from("data_type"))
                .and_then(Value::as_str)
                .unwrap_or("f64");
            let ti = binding
                .get(Value::from("asdu_type"))
                .and_then(Value::as_str)
                .map(str::to_string)
                .or_else(|| inferred_ti_name(data_type).map(str::to_string))
                .unwrap_or_else(|| format!("<{data_type}>"));
            if let Some((previous, previous_ti)) =
                claimed.insert(ioa, (name.to_string(), ti.clone()))
            {
                // Each name is printed next to the type it would claim, so the
                // pair order cannot be misread.
                let v1_note = if previous_ti == ti {
                    String::new()
                } else {
                    "; v1 allows one IOA per ASDU type, v2 does not".to_string()
                };
                return Err(format!(
                    "v2 maps at most one variable per ({protocol} ca={ca}, ioa): point \
                     {previous:?} ({previous_ti}) and point {name:?} ({ti}) both claim \
                     {protocol} ioa {ioa}{v1_note}. Give the two points different \
                     {protocol} IOAs before migrating."
                ));
            }
        }
    }
    Ok(())
}

/// v1's `iec104.default_ca`, which v2 carries on the migrated device.
fn iec104_default_ca(config: &Mapping) -> u64 {
    config
        .get(Value::from("iec104"))
        .and_then(Value::as_mapping)
        .and_then(|m| m.get(Value::from("default_ca")))
        .and_then(Value::as_u64)
        .unwrap_or(1)
}

/// v1's `iec101.ca`, which v2 carries on the migrated device.
fn iec101_default_ca(config: &Mapping) -> u64 {
    config
        .get(Value::from("iec101"))
        .and_then(Value::as_mapping)
        .and_then(|m| m.get(Value::from("ca")))
        .and_then(Value::as_u64)
        .unwrap_or(1)
}

/// Rewrite one v1 point's source into the v2 shape
/// (`source.script.expr` → `source.expr`).
fn source_from_point(point: &Mapping) -> Option<Mapping> {
    let src = point.get(Value::from("source"))?.as_mapping()?;
    let mut out = Mapping::new();
    if let Some(script) = src.get(Value::from("script")).and_then(Value::as_mapping) {
        // `script: {expr: …}` → `expr: {expr: …}` (the v2 ExprSrc keeps the
        // same `expr` key; the wrapper name changes).
        if let Some(expr) = script.get(Value::from("expr")) {
            let mut expr_map = Mapping::new();
            expr_map.insert(Value::from("expr"), expr.clone());
            out.insert(Value::from("expr"), Value::Mapping(expr_map));
        }
    }
    for key in ["constant", "sine", "random", "ramp", "step"] {
        if let Some(v) = src.get(Value::from(key)) {
            out.insert(Value::from(key), v.clone());
        }
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

fn enabled(value: Option<&str>) -> bool {
    value.is_some_and(|value| !value.trim().is_empty() && !value.eq_ignore_ascii_case("off"))
}

fn driver_value(
    protocol: &str,
    bind: Option<String>,
    options: Mapping,
    devices: Option<Vec<Value>>,
) -> Value {
    let mut driver = Mapping::new();
    driver.insert(Value::from("protocol"), Value::from(protocol));
    if let Some(bind) = bind {
        driver.insert(Value::from("bind"), Value::from(bind));
    }
    if !options.is_empty() {
        driver.insert(Value::from("options"), Value::Mapping(options));
    }
    if let Some(devices) = devices {
        driver.insert(Value::from("devices"), Value::Sequence(devices));
    }
    Value::Mapping(driver)
}

fn copy_options(section: &Mapping, keys: &[&str], options: &mut Mapping) {
    for key in keys {
        if let Some(value) = section.get(Value::from(*key)) {
            options.insert(Value::from(*key), value.clone());
        }
    }
}

/// Copy a v1 mapping list, rewriting every named point reference to the
/// migrated `device.variable` form (each v1 point is its own v2 device).
fn prefixed_points(value: Option<&Value>, fields: &[&str]) -> Option<Value> {
    let entries = value?.as_sequence()?;
    Some(Value::Sequence(
        entries
            .iter()
            .map(|entry| {
                let mut mapping = entry.as_mapping().cloned().unwrap_or_default();
                for field in fields {
                    if let Some(name) = mapping.get(Value::from(*field)).and_then(Value::as_str) {
                        mapping.insert(Value::from(*field), Value::from(format!("{name}.{name}")));
                    }
                }
                Value::Mapping(mapping)
            })
            .collect(),
    ))
}

/// Migrate a v1 `config` + `points` document pair into a v2 plant
/// mapping. `config` is the parsed v1 config YAML (sections per
/// protocol), `points` is the parsed v1 points YAML (`points:` list).
pub fn migrate(config: &Mapping, points: &Mapping) -> Result<Mapping, String> {
    let mut plant = Mapping::new();
    plant.insert(Value::from("version"), Value::from(1));
    let plant_id = config
        .get(Value::from("plant"))
        .cloned()
        .unwrap_or_else(|| Value::from("migrated"));
    plant.insert(
        Value::from("plant"),
        Value::Mapping({
            let mut m = Mapping::new();
            m.insert(Value::from("id"), plant_id);
            m
        }),
    );
    let update_ms = config
        .get(Value::from("update_ms"))
        .and_then(Value::as_u64)
        .unwrap_or(200);
    plant.insert(
        Value::from("simulation"),
        Value::Mapping({
            let mut m = Mapping::new();
            m.insert(Value::from("tick_ms"), Value::from(update_ms));
            m.insert(Value::from("clock"), Value::from("real"));
            m
        }),
    );

    let empty = Vec::new();
    let points_list = points
        .get(Value::from("points"))
        .and_then(Value::as_sequence)
        .unwrap_or(&empty);
    // v1's `modbus.default_unit_id` applies to points that omit `unit_id`.
    // v2 keeps `unit_id` at device level (D22), so it is materialised on the
    // migrated device only when the point actually carries a Modbus mapping.
    let modbus_default_unit = config
        .get(Value::from("modbus"))
        .and_then(Value::as_mapping)
        .and_then(|m| m.get(Value::from("default_unit_id")))
        .and_then(Value::as_u64)
        .unwrap_or(1) as u8;
    let iec104_default_ca = iec104_default_ca(config);
    let iec101_default_ca = iec101_default_ca(config);
    check_iec_ioa_exclusivity(config, points_list)?;

    // Devices: one per v1 point, one device type per point (v2 bindings live
    // at the type level, so a shared type would make every device project
    // every mapping — and v1 addresses would collide across points).
    let mut variables: Vec<(String, Value)> = Vec::new();
    let mut devices: Vec<Value> = Vec::new();
    let mut opcua_points: Vec<Value> = Vec::new();
    for (i, point_value) in points_list.iter().enumerate() {
        let Some(point) = point_value.as_mapping() else {
            return Err(format!("points[{i}] is not a mapping"));
        };
        let Some(name) = point.get(Value::from("name")).and_then(Value::as_str) else {
            return Err(format!("points[{i}] has no name"));
        };
        let data_type = point
            .get(Value::from("data_type"))
            .cloned()
            .unwrap_or_else(|| Value::from("f64"));
        let mut variable = Mapping::new();
        variable.insert(Value::from("id"), Value::from(name));
        variable.insert(Value::from("type"), data_type.clone());
        // v1 point semantics: a source-driven point is read-only simulation;
        // a point without a source keeps the last client-written value (README
        // "points without a source keep the value the client last wrote").
        // Every source-less point is therefore client-owned in v2, including
        // OPC UA-only static points with no Modbus kind.
        let has_source = source_from_point(point).is_some();
        let is_client = !has_source;
        variable.insert(
            Value::from("kind"),
            Value::from(if is_client { "control" } else { "measurement" }),
        );
        variable.insert(
            Value::from("access"),
            Value::from(if is_client { "RW" } else { "R" }),
        );
        variable.insert(
            Value::from("owner"),
            Value::from(if is_client { "client" } else { "source" }),
        );
        if let Some(interval) = point.get(Value::from("interval_ms")) {
            variable.insert(Value::from("interval_ms"), interval.clone());
        }
        if let Some(source) = source_from_point(point) {
            variable.insert(Value::from("source"), Value::Mapping(source));
        }
        let bindings = bindings_from_point(point);
        if !bindings.is_empty() {
            variable.insert(Value::from("bindings"), Value::Mapping(bindings));
        }
        variables.push((name.to_string(), Value::Mapping(variable)));
        // One device type per v1 point: v2 bindings live at the type level,
        // so a shared type would make every device project every mapping
        // (and v1 addresses would collide across points).
        devices.push(Value::Mapping({
            let mut d = Mapping::new();
            d.insert(Value::from("id"), Value::from(name));
            d.insert(Value::from("type"), Value::from(name));
            let has_modbus = point.get(Value::from("kind")).is_some()
                && point.get(Value::from("address")).is_some();
            if has_modbus {
                let unit = point
                    .get(Value::from("unit_id"))
                    .and_then(Value::as_u64)
                    .unwrap_or(u64::from(modbus_default_unit)) as u8;
                if unit != 1 {
                    let mut mb = Mapping::new();
                    mb.insert(Value::from("unit_id"), Value::from(unit));
                    let mut bindings = Mapping::new();
                    bindings.insert(Value::from("modbus"), Value::Mapping(mb));
                    d.insert(Value::from("bindings"), Value::Mapping(bindings));
                }
            }
            // v1 keeps the IEC CA in the protocol section; v2 keeps it on the
            // device. Materialise non-default CAs so the projection is equal.
            let mut protocol_bindings = Mapping::new();
            if point.get(Value::from("iec104")).is_some() && iec104_default_ca != 1 {
                let mut iec = Mapping::new();
                iec.insert(Value::from("ca"), Value::from(iec104_default_ca));
                protocol_bindings.insert(Value::from("iec104"), Value::Mapping(iec));
            }
            if point.get(Value::from("iec101")).is_some() && iec101_default_ca != 1 {
                let mut iec = Mapping::new();
                iec.insert(Value::from("ca"), Value::from(iec101_default_ca));
                protocol_bindings.insert(Value::from("iec101"), Value::Mapping(iec));
            }
            if !protocol_bindings.is_empty() {
                let mut bindings = d
                    .get(Value::from("bindings"))
                    .and_then(Value::as_mapping)
                    .cloned()
                    .unwrap_or_default();
                bindings.extend(protocol_bindings);
                d.insert(Value::from("bindings"), Value::Mapping(bindings));
            }
            d
        }));
        // v1's per-point `opcua: off` toggle has no v2 point-level switch;
        // the equivalent is the OPC UA driver's device selection.
        let opcua_on = point
            .get(Value::from("opcua"))
            .and_then(Value::as_str)
            .map(|toggle| !toggle.eq_ignore_ascii_case("off"))
            .unwrap_or(true);
        if opcua_on {
            opcua_points.push(Value::from(name));
        }
    }

    // One device type per v1 point (see the device loop above).
    let mut device_types = Mapping::new();
    for (name, variable) in &variables {
        let mut device_type = Mapping::new();
        device_type.insert(
            Value::from("variables"),
            Value::Sequence(vec![variable.clone()]),
        );
        device_types.insert(Value::from(name.as_str()), Value::Mapping(device_type));
    }
    plant.insert(Value::from("device_types"), Value::Mapping(device_types));
    plant.insert(Value::from("devices"), Value::Sequence(devices));

    // Drivers from the v1 sections.
    let mut drivers = Mapping::new();
    let section = |key: &str| -> Option<&Mapping> {
        config.get(Value::from(key)).and_then(Value::as_mapping)
    };

    // v1 defaults Modbus to 0.0.0.0:502 even when the section is absent.
    let modbus = section("modbus");
    let modbus_bind = modbus
        .and_then(|m| m.get(Value::from("bind")))
        .and_then(Value::as_str)
        .unwrap_or("0.0.0.0:502");
    if enabled(Some(modbus_bind)) {
        let mut options = Mapping::new();
        if let Some(m) = modbus {
            copy_options(m, &["max_connections"], &mut options);
        }
        drivers.insert(
            Value::from("modbus_tcp"),
            driver_value("modbus", Some(modbus_bind.to_string()), options, None),
        );
    }
    if let Some(m) = modbus {
        if let Some(serial) = m.get(Value::from("serial")).and_then(Value::as_str) {
            if enabled(Some(serial)) {
                let mut options = Mapping::new();
                options.insert(Value::from("transport"), Value::from("rtu"));
                copy_options(
                    m,
                    &["baud", "data_bits", "stop_bits", "parity"],
                    &mut options,
                );
                drivers.insert(
                    Value::from("modbus_rtu"),
                    driver_value("modbus", Some(serial.to_string()), options, None),
                );
            }
        }
    }

    if let Some(opcua) = section("opcua") {
        // v1's opcua.endpoint is an opc.tcp:// URL; v2 binds host:port.
        if let Some(endpoint) = opcua.get(Value::from("endpoint")).and_then(Value::as_str) {
            if enabled(Some(endpoint)) {
                let host_port = endpoint.trim_start_matches("opc.tcp://").to_string();
                let devices =
                    (opcua_points.len() != points_list.len()).then_some(opcua_points.clone());
                let mut options = Mapping::new();
                // v1 spells these keys the same way v2 does, except the
                // certificate pair, which drops the `_path` suffix. Dropping the
                // whole block would silently migrate a secured server onto
                // none + anonymous, i.e. remove authentication it had.
                // v1's max_sessions / max_subscriptions / max_monitored_items are
                // deliberately NOT carried: the v2 driver enforces no such caps,
                // so copying them would create options nothing reads.
                copy_options(
                    opcua,
                    &["security_policies", "anonymous", "users"],
                    &mut options,
                );
                for (from, to) in [
                    ("certificate_path", "certificate"),
                    ("private_key_path", "private_key"),
                ] {
                    if let Some(value) = opcua.get(Value::from(from)) {
                        options.insert(Value::from(to), value.clone());
                    }
                }
                drivers.insert(
                    Value::from("opcua_main"),
                    driver_value("opcua", Some(host_port), options, devices),
                );
            }
        }
    }

    // v1 defaults IEC 104 to 0.0.0.0:2404 even when the section is absent.
    let iec104 = section("iec104");
    let iec104_bind = iec104
        .and_then(|m| m.get(Value::from("bind")))
        .and_then(Value::as_str)
        .unwrap_or("0.0.0.0:2404");
    if enabled(Some(iec104_bind)) {
        let mut options = Mapping::new();
        if let Some(m) = iec104 {
            copy_options(m, &["max_connections", "push_ms"], &mut options);
            // v1 keeps all five flow-control numbers in a nested `timing:`
            // block and spells the timers in seconds; v2 flattens them into
            // `options` and uses milliseconds for every timing key (D69).
            // Carrying them over matters now that the slave enforces the
            // window: dropping them would migrate a tuned master onto
            // default timers and change how it is supervised.
            if let Some(timing) = m.get(Value::from("timing")).and_then(Value::as_mapping) {
                for key in ["k", "w"] {
                    if let Some(value) = timing.get(Value::from(key)) {
                        options.insert(Value::from(key), value.clone());
                    }
                }
                for (from, to) in [("t1", "t1_ms"), ("t2", "t2_ms"), ("t3", "t3_ms")] {
                    if let Some(seconds) = timing.get(Value::from(from)).and_then(Value::as_u64) {
                        let ms = seconds.saturating_mul(1000);
                        options.insert(
                            Value::from(to),
                            Value::from(i64::try_from(ms).unwrap_or(i64::MAX)),
                        );
                    }
                }
            }
        }
        drivers.insert(
            Value::from("iec104_main"),
            driver_value("iec104", Some(iec104_bind.to_string()), options, None),
        );
    }

    if let Some(iec101) = section("iec101") {
        if let Some(serial) = iec101.get(Value::from("serial")).and_then(Value::as_str) {
            if enabled(Some(serial)) {
                let mut options = Mapping::new();
                copy_options(
                    iec101,
                    &["baud", "data_bits", "stop_bits", "parity", "link_addr"],
                    &mut options,
                );
                drivers.insert(
                    Value::from("iec101_main"),
                    driver_value("iec101", Some(serial.to_string()), options, None),
                );
            }
        }
    }

    if let Some(pmu) = section("pmu") {
        if let Some(bind) = pmu.get(Value::from("bind")).and_then(Value::as_str) {
            if enabled(Some(bind)) {
                let mut options = Mapping::new();
                copy_options(pmu, &["data_rate_fps"], &mut options);
                // PMU channels reference v1 point names; the migrated model is
                // one device per point, so a reference is `name.name`.
                let prefix = |name: &Value| -> Value {
                    match name.as_str() {
                        Some(n) => Value::from(format!("{n}.{n}")),
                        None => name.clone(),
                    }
                };
                let mut channels = Mapping::new();
                channels.insert(
                    Value::from("idcode"),
                    pmu.get(Value::from("idcode"))
                        .cloned()
                        .unwrap_or_else(|| Value::from("SIMPMU1")),
                );
                channels.insert(
                    Value::from("stn"),
                    pmu.get(Value::from("stn"))
                        .cloned()
                        .unwrap_or_else(|| Value::from("MIGRATED")),
                );
                if let Some(phasors) = pmu.get(Value::from("phasors")).and_then(Value::as_sequence)
                {
                    let phasors: Vec<Value> = phasors
                        .iter()
                        .map(|p| {
                            let mut m = p.as_mapping().cloned().unwrap_or_default();
                            for key in ["re", "im"] {
                                if let Some(v) = m.get(Value::from(key)).cloned() {
                                    m.insert(Value::from(key), prefix(&v));
                                }
                            }
                            Value::Mapping(m)
                        })
                        .collect();
                    channels.insert(Value::from("phasors"), Value::Sequence(phasors));
                }
                if let Some(freq) = pmu.get(Value::from("freq")) {
                    channels.insert(Value::from("freq"), prefix(freq));
                }
                if let Some(dfreq) = pmu.get(Value::from("dfreq")) {
                    channels.insert(Value::from("dfreq"), prefix(dfreq));
                }
                for (key, field) in [("analogs", "point"), ("digitals", "point")] {
                    if let Some(entries) = pmu.get(Value::from(key)).and_then(Value::as_sequence) {
                        let entries: Vec<Value> = entries
                            .iter()
                            .map(|entry| {
                                let mut m = entry.as_mapping().cloned().unwrap_or_default();
                                if let Some(v) = m.get(Value::from(field)).cloned() {
                                    m.insert(Value::from(field), prefix(&v));
                                }
                                Value::Mapping(m)
                            })
                            .collect();
                        channels.insert(Value::from(key), Value::Sequence(entries));
                    }
                }
                options.insert(Value::from("channels"), Value::Mapping(channels));
                drivers.insert(
                    Value::from("pmu_main"),
                    driver_value("pmu", Some(bind.to_string()), options, None),
                );
            }
        }
    }

    // Opt-in PLC faces: v1 stores mappings under `points`, v2 under
    // `options.mappings`; point references become `device.variable`.
    for (key, id, protocol, mapping_key) in [
        ("s7", "s7_main", "s7", "mappings"),
        ("melsec", "melsec_main", "melsec", "mappings"),
    ] {
        if let Some(section) = section(key) {
            if let Some(bind) = section.get(Value::from("bind")).and_then(Value::as_str) {
                if enabled(Some(bind)) {
                    let mut options = Mapping::new();
                    copy_options(
                        section,
                        &[
                            "max_connections",
                            "idle_timeout_s",
                            "cpu_state",
                            "frame",
                            "word_order",
                        ],
                        &mut options,
                    );
                    if let Some(mappings) =
                        prefixed_points(section.get(Value::from("points")), &["point"])
                    {
                        options.insert(Value::from(mapping_key), mappings);
                    }
                    drivers.insert(
                        Value::from(id),
                        driver_value(protocol, Some(bind.to_string()), options, None),
                    );
                }
            }
        }
    }

    if let Some(fins) = section("fins") {
        let udp = fins.get(Value::from("udp_bind")).and_then(Value::as_str);
        let tcp = fins.get(Value::from("tcp_bind")).and_then(Value::as_str);
        if enabled(udp) || enabled(tcp) {
            let mut options = Mapping::new();
            copy_options(
                fins,
                &[
                    "udp_bind",
                    "tcp_bind",
                    "node",
                    "max_connections",
                    "idle_timeout_s",
                    "word_order",
                ],
                &mut options,
            );
            if let Some(mappings) = prefixed_points(fins.get(Value::from("points")), &["point"]) {
                options.insert(Value::from("mappings"), mappings);
            }
            let bind = udp.filter(|v| enabled(Some(v))).map(str::to_string);
            drivers.insert(
                Value::from("fins_main"),
                driver_value("fins", bind, options, None),
            );
        }
    }

    if let Some(eip) = section("eip") {
        let explicit = eip
            .get(Value::from("explicit_bind"))
            .and_then(Value::as_str);
        let io_tcp = eip.get(Value::from("io_tcp_bind")).and_then(Value::as_str);
        let io_udp = eip.get(Value::from("io_udp_bind")).and_then(Value::as_str);
        if enabled(explicit) || enabled(io_tcp) || enabled(io_udp) {
            let mut options = Mapping::new();
            copy_options(
                eip,
                &["io_tcp_bind", "io_udp_bind", "run_idle_header"],
                &mut options,
            );
            for key in ["tags", "assemblies", "assembly_points"] {
                let fields: &[&str] = if key == "assemblies" { &[] } else { &["point"] };
                if let Some(value) = prefixed_points(eip.get(Value::from(key)), fields) {
                    options.insert(Value::from(key), value);
                }
            }
            let bind = explicit.filter(|v| enabled(Some(v))).map(str::to_string);
            drivers.insert(
                Value::from("eip_main"),
                driver_value("eip", bind, options, None),
            );
        }
    }

    if let Some(dlms) = section("dlms") {
        if let Some(bind) = dlms.get(Value::from("bind")).and_then(Value::as_str) {
            if enabled(Some(bind)) {
                let mut options = Mapping::new();
                copy_options(
                    dlms,
                    &[
                        "max_connections",
                        "idle_timeout_s",
                        "max_pdu_size",
                        "device_sap",
                        "authentication",
                        "security",
                        "system_title",
                        "password",
                        "encryption_key",
                        "authentication_key",
                    ],
                    &mut options,
                );
                if let Some(objects) = prefixed_points(dlms.get(Value::from("objects")), &["point"])
                {
                    options.insert(Value::from("objects"), objects);
                }
                drivers.insert(
                    Value::from("dlms_main"),
                    driver_value("dlms", Some(bind.to_string()), options, None),
                );
            }
        }
    }

    if let Some(rest) = section("rest") {
        let bind = rest.get(Value::from("bind")).and_then(Value::as_str);
        let mut cfg = Mapping::new();
        match bind {
            Some(bind) if enabled(Some(bind)) => {
                cfg.insert(Value::from("enabled"), Value::from(true));
                cfg.insert(Value::from("bind"), Value::from(bind));
            }
            Some(_) => {
                cfg.insert(Value::from("enabled"), Value::from(false));
            }
            None => {}
        }
        if !cfg.is_empty() {
            plant.insert(Value::from("rest"), Value::Mapping(cfg));
        }
    }
    if !drivers.is_empty() {
        plant.insert(Value::from("drivers"), Value::Mapping(drivers));
    }
    Ok(plant)
}

/// Convenience: migrate from YAML text.
pub fn migrate_str(config_yaml: &str, points_yaml: &str) -> Result<String, String> {
    let config: Mapping = serde_yaml::from_str(config_yaml).map_err(|e| format!("config: {e}"))?;
    let points: Mapping = serde_yaml::from_str(points_yaml).map_err(|e| format!("points: {e}"))?;
    let plant = migrate(&config, &points)?;
    serde_yaml::to_string(&plant).map_err(|e| format!("emit: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONFIG: &str = r#"
modbus:
  bind: "0.0.0.0:1502"
opcua:
  endpoint: "opc.tcp://0.0.0.0:4840"
rest:
  bind: "127.0.0.1:8080"
iec104:
  bind: "0.0.0.0:2404"
points_file: points-100.yaml
update_ms: 200
"#;

    const POINTS: &str = r#"
points:
  - name: temp
    kind: holding_register
    address: 0
    data_type: f32
    iec104: {ioa: 1}
    source:
      constant: {value: 1.5}
  - name: pump
    kind: coil
    address: 3
    data_type: bool
  - name: script_pt
    data_type: u16
    iec104: {ioa: 6}
    source:
      script: {expr: "50 + 50 * sin(t / 15)"}
"#;

    #[test]
    fn migrates_to_a_loadable_v2_plant() {
        let plant = migrate_str(CONFIG, POINTS).expect("migrate");
        let dir = std::env::temp_dir().join(format!(
            "migrate-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("plant.yaml");
        std::fs::write(&path, &plant).unwrap();
        let model = sim_core::model::Model::load(&path).expect("migrated plant must load");
        assert_eq!(model.devices.len(), 3);
        // Modbus address carries over: temp is holding_register address 0.
        let map = model.modbus_map("modbus_tcp").expect("modbus projection");
        assert_eq!(
            map.points.len(),
            2,
            "pump is a coil, temp a holding register"
        );
        let temp = map
            .points
            .iter()
            .find(|p| p.variable == "temp")
            .expect("temp mapped");
        assert_eq!(temp.kind, sim_core::modbus_map::PointKind::HoldingRegister);
        assert_eq!(temp.address, 0);
        // IEC104 IOA carries over.
        let iec104 = model.iec104_map("iec104_main").expect("iec104 projection");
        let pt = iec104
            .points
            .iter()
            .find(|p| p.variable == "temp")
            .expect("temp mapped");
        assert_eq!(pt.ioa, 1);
        // source.script.expr became source.expr.
        let script_pt = model
            .variable("script_pt", "script_pt")
            .map(|v| v.source.is_some())
            .unwrap_or(false);
        assert!(script_pt, "script source must survive migration");
        // Drivers were created from the v1 sections.
        assert!(model.drivers.contains_key("modbus_tcp"));
        assert!(model.drivers.contains_key("opcua_main"));
        assert!(model.drivers.contains_key("iec104_main"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn client_driven_points_keep_their_shape() {
        let plant = migrate_str(CONFIG, POINTS).expect("migrate");
        // pump has a coil mapping and no source: client-driven.
        assert!(plant.contains("kind: control"), "{plant}");
        assert!(plant.contains("owner: client"), "{plant}");
    }
}
