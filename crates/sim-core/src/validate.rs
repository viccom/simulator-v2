use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};

use crate::config::*;
use crate::error::{Error, Result, ValidationError};
use crate::iec104_flow::Iec104Flow;
use crate::model::{Model, VariableDef};
use crate::opcua_security::OpcuaSecurity;
use crate::source::CompiledSource;
use crate::transport::{parse_transport, validate_serial_bind, Transport};

pub fn validate_plant_file(file: &PlantFile) -> Result<()> {
    if file.version != 1 {
        return Err(ValidationError::new("/version", "only schema version 1 is supported").into());
    }
    validate_identifier(&file.plant.id, "/plant/id")?;
    if file.scripts_root.is_empty() {
        return Err(ValidationError::new("/scripts_root", "must not be empty").into());
    }
    if file.types_root.is_empty() {
        return Err(ValidationError::new("/types_root", "must not be empty").into());
    }
    validate_relative_root(&file.scripts_root, "/scripts_root")?;
    validate_relative_root(&file.types_root, "/types_root")?;
    if file.device_types.is_empty() {
        return Err(
            ValidationError::new("/device_types", "must declare at least one device type").into(),
        );
    }
    if file.devices.is_empty() {
        return Err(ValidationError::new("/devices", "must declare at least one device").into());
    }
    if file.simulation.tick_ms < 10 || file.simulation.tick_ms > 60000 {
        return Err(
            ValidationError::new("/simulation/tick_ms", "must be between 10 and 60000").into(),
        );
    }
    if !(file.simulation.time_scale.is_finite() && file.simulation.time_scale > 0.0) {
        return Err(ValidationError::new("/simulation/time_scale", "must be > 0").into());
    }
    if file.simulation.epoch_ms.is_some_and(|epoch| epoch < 0) {
        return Err(ValidationError::new("/simulation/epoch_ms", "must be >= 0").into());
    }
    validate_lua(&file.lua, "/lua")?;
    validate_rest(&file.rest)?;
    validate_log(&file.log)?;

    for (id, device_type) in &file.device_types {
        validate_identifier(id, &format!("/device_types/{id}"))?;
        if device_type.variables.is_empty() {
            return Err(ValidationError::new(
                format!("/device_types/{id}/variables"),
                "must declare at least one variable",
            )
            .into());
        }
        if let Some(script) = &device_type.default_script {
            validate_script_name(script, &format!("/device_types/{id}/default_script"))?;
        }
        reject_type_unit_id(
            &device_type.bindings,
            &format!("/device_types/{id}/bindings/modbus"),
        )?;
        let mut seen = BTreeSet::new();
        for (index, variable) in device_type.variables.iter().enumerate() {
            validate_identifier(
                &variable.id,
                &format!("/device_types/{id}/variables/{index}/id"),
            )?;
            if !seen.insert(variable.id.clone()) {
                return Err(ValidationError::new(
                    format!("/device_types/{id}/variables/{index}/id"),
                    "duplicate variable id",
                )
                .into());
            }
            validate_variable_cfg_shape(
                variable,
                &format!("/device_types/{id}/variables/{}", variable.id),
            )?;
        }
    }

    let mut seen_devices = BTreeSet::new();
    for (index, device) in file.devices.iter().enumerate() {
        validate_identifier(&device.id, &format!("/devices/{index}/id"))?;
        if !seen_devices.insert(device.id.clone()) {
            return Err(ValidationError::new(
                format!("/devices/{index}/id"),
                "duplicate device id",
            )
            .into());
        }
        if !file.device_types.contains_key(&device.device_type) {
            return Err(ValidationError::new(
                format!("/devices/{index}/type"),
                format!("unknown device type {:?}", device.device_type),
            )
            .into());
        }
        if let Some(tick_ms) = device.tick_ms {
            if !(10..=60000).contains(&tick_ms) {
                return Err(ValidationError::new(
                    format!("/devices/{}/tick_ms", device.id),
                    "must be between 10 and 60000",
                )
                .into());
            }
        }
        if let Some(script) = &device.script {
            validate_script_name(script, &format!("/devices/{}/script", device.id))?;
        }
        if let Some(lua) = &device.lua {
            validate_lua_override(lua, &format!("/devices/{}/lua", device.id))?;
        }
    }

    for (id, driver) in &file.drivers {
        validate_identifier(id, &format!("/drivers/{id}"))?;
        reject_bind_off(driver.bind.as_deref(), &format!("/drivers/{id}/bind"))?;
        if driver
            .devices
            .as_ref()
            .is_some_and(|devices| devices.is_empty())
        {
            return Err(ValidationError::new(
                format!("/drivers/{id}/devices"),
                "devices must not be empty; omit it to select all",
            )
            .into());
        }
    }

    Ok(())
}

pub fn validate_model(model: &Model) -> Result<()> {
    for (id, device_type) in &model.device_types {
        reject_type_unit_id(
            &device_type.bindings,
            &format!("/device_types/{id}/bindings/modbus"),
        )?;
        if let Some(script) = &device_type.default_script {
            let path = model.scripts_root.join(script);
            if !path.is_file() {
                return Err(ValidationError::new(
                    format!("/device_types/{id}/default_script"),
                    format!("script not found: {}", path.display()),
                )
                .into());
            }
        }
        validate_variable_list(
            &device_type.variables,
            &format!("/device_types/{id}/variables"),
            model.simulation.seed,
        )?;
    }
    for device in model.devices.values() {
        if device.tick_ms < 10 || device.tick_ms > 60000 {
            return Err(ValidationError::new(
                format!("/devices/{}/tick_ms", device.id),
                "must be between 10 and 60000",
            )
            .into());
        }
        validate_lua(&device.lua, &format!("/devices/{}/lua", device.id))?;
        validate_variable_list(
            &device.variables,
            &format!("/devices/{}/variables", device.id),
            model.simulation.seed,
        )?;
    }
    validate_drivers(model)?;
    Ok(())
}

fn validate_variable_list(variables: &[VariableDef], prefix: &str, seed: u64) -> Result<()> {
    let mut seen = BTreeSet::new();
    for variable in variables {
        let pointer = format!("{prefix}/{}", variable.id);
        if !seen.insert(variable.id.clone()) {
            return Err(
                ValidationError::new(format!("{pointer}/id"), "duplicate variable id").into(),
            );
        }
        validate_variable(variable, variables, &pointer)?;
        if let Some(source) = &variable.source {
            CompiledSource::compile(
                source,
                variable.data_type,
                seed,
                &format!("{pointer}/source"),
            )?;
        }
    }
    Ok(())
}

fn validate_variable(
    variable: &VariableDef,
    siblings: &[VariableDef],
    pointer: &str,
) -> Result<()> {
    match variable.owner {
        Owner::Source => {
            if variable.source.is_none() {
                return Err(ValidationError::new(
                    format!("{pointer}/source"),
                    "owner: source requires source",
                )
                .into());
            }
            if variable.access != Access::R {
                return Err(ValidationError::new(
                    format!("{pointer}/access"),
                    "owner: source requires access: R",
                )
                .into());
            }
        }
        Owner::Script => {
            if variable.source.is_some() {
                return Err(ValidationError::new(
                    format!("{pointer}/source"),
                    "owner: script cannot define source",
                )
                .into());
            }
            if variable.access != Access::R {
                return Err(ValidationError::new(
                    format!("{pointer}/access"),
                    "owner: script requires access: R",
                )
                .into());
            }
        }
        Owner::Client => {
            if variable.source.is_some() {
                return Err(ValidationError::new(
                    format!("{pointer}/source"),
                    "owner: client cannot define source",
                )
                .into());
            }
            if variable.access != Access::Rw {
                return Err(ValidationError::new(
                    format!("{pointer}/access"),
                    "owner: client requires access: RW",
                )
                .into());
            }
        }
    }
    if variable.script_override && variable.owner != Owner::Source {
        return Err(ValidationError::new(
            format!("{pointer}/script_override"),
            "script_override is only valid for owner: source",
        )
        .into());
    }
    if variable.script_writable && variable.owner != Owner::Client {
        return Err(ValidationError::new(
            format!("{pointer}/script_writable"),
            "script_writable is only valid for owner: client",
        )
        .into());
    }
    if let Some(interval_ms) = variable.interval_ms {
        if variable.owner != Owner::Source {
            return Err(ValidationError::new(
                format!("{pointer}/interval_ms"),
                "interval_ms is only valid for owner: source",
            )
            .into());
        }
        if !(10..=60000).contains(&interval_ms) {
            return Err(ValidationError::new(
                format!("{pointer}/interval_ms"),
                "must be between 10 and 60000",
            )
            .into());
        }
    }
    if let Some([min, max]) = variable.range {
        if !variable.data_type.is_numeric() {
            return Err(ValidationError::new(
                format!("{pointer}/range"),
                "range is only valid for numeric variables",
            )
            .into());
        }
        if !(min.is_finite() && max.is_finite() && min <= max) {
            return Err(ValidationError::new(
                format!("{pointer}/range"),
                "range must be finite and min <= max",
            )
            .into());
        }
    }
    if variable.precision.is_some() && !variable.data_type.is_numeric() {
        return Err(ValidationError::new(
            format!("{pointer}/precision"),
            "precision is only valid for numeric variables",
        )
        .into());
    }
    let mut enum_values = Vec::new();
    for (index, entry) in variable.enum_values.iter().enumerate() {
        if entry.label.is_empty() {
            return Err(ValidationError::new(
                format!("{pointer}/enum/{index}/label"),
                "label must not be empty",
            )
            .into());
        }
        let value = entry
            .value
            .clone()
            .into_value(variable.data_type, &format!("{pointer}/enum/{index}/value"))?;
        if enum_values.contains(&value) {
            return Err(ValidationError::new(
                format!("{pointer}/enum/{index}/value"),
                "duplicate enum value",
            )
            .into());
        }
        enum_values.push(value);
    }
    let mut deps = BTreeSet::new();
    for dep in &variable.depends_on {
        if dep == &variable.id {
            return Err(ValidationError::new(
                format!("{pointer}/depends_on"),
                "variable cannot depend on itself",
            )
            .into());
        }
        if !siblings.iter().any(|candidate| candidate.id == *dep) {
            return Err(ValidationError::new(
                format!("{pointer}/depends_on"),
                format!("unknown dependency {dep:?}"),
            )
            .into());
        }
        if !deps.insert(dep.clone()) {
            return Err(ValidationError::new(
                format!("{pointer}/depends_on"),
                "duplicate dependency",
            )
            .into());
        }
    }
    Ok(())
}

fn validate_drivers(model: &Model) -> Result<()> {
    // Overlap is scoped to a protocol *face* — (protocol, transport) — so one
    // device can legitimately be exposed over Modbus TCP and Modbus RTU at the
    // same time, the way v1 serves one point table on both faces (D56). Within
    // a single face a device still has exactly one owner.
    let mut by_face: BTreeMap<(Protocol, Transport), BTreeMap<String, String>> = BTreeMap::new();
    for (driver_id, driver) in &model.drivers {
        if !driver.enabled {
            continue;
        }
        let pointer = format!("/drivers/{driver_id}");
        reject_bind_off(driver.bind.as_deref(), &format!("{pointer}/bind"))?;
        let (transport, _) = parse_transport(
            &driver.options,
            &format!("{pointer}/options"),
            driver.protocol,
        )?;
        // A serial face addresses a line, not a socket, and the protocol must
        // actually have that face: an iec101 driver with `transport: tcp` was
        // already refused by `parse_transport`.
        if transport == Transport::Serial {
            let bind = driver.bind.as_deref().ok_or_else(|| {
                Error::Validation(ValidationError::new(
                    format!("{pointer}/bind"),
                    "transport: rtu requires a serial device path in bind",
                ))
            })?;
            validate_serial_bind(bind, &format!("{pointer}/bind"))?;
        }
        // 104's supervision numbers are validated at check time: a window the
        // sender can never satisfy would otherwise only surface as a link that
        // starts fine and then dies silently at t1. IEC 101 is deliberately not
        // covered — an unbalanced 101 slave implements no link timers (v1
        // assigns t1/t2/t3 to the master), so requiring them here would reject
        // a legitimate 101 face.
        if driver.protocol == Protocol::Iec104 {
            Iec104Flow::from_options(&driver.options, &format!("{pointer}/options"))?;
        }
        // OPC UA endpoint security is validated the same way: username/password
        // tokens over an unsecured endpoint would cross the wire in clear text,
        // which must fail at check rather than become the server's behaviour.
        if driver.protocol == Protocol::Opcua {
            OpcuaSecurity::from_options(&driver.options, &format!("{pointer}/options"))?;
        }
        let devices = driver_device_set(model, driver_id, driver)?;
        let slot = by_face.entry((driver.protocol, transport)).or_default();
        for device in devices {
            if let Some(previous) = slot.insert(device.clone(), driver_id.clone()) {
                return Err(ValidationError::new(
                    format!("{pointer}/devices"),
                    format!("device {device:?} is already selected by driver {previous:?}"),
                )
                .into());
            }
        }
    }
    Ok(())
}

/// Resolve the devices a driver selects.
///
/// `include_disabled` picks between the two scopes D93 separates:
///   * `false` - the **runtime** scope: what a face may actually project, so a
///     disabled device is absent. Turning a device off still rebuilds every face
///     through `apply_model`, so the wire follows on the next model version.
///   * `true` - the **declared** scope: what the configuration names. That is
///     what a mapping has to refer to, and what blocks deleting a device a
///     currently-disabled mapping still points at.
///
/// Deriving both from one path is the point. The declared set used to exist
/// nowhere, and five faces computed the runtime set and dropped it, so the
/// mapping table alone decided what the wire served (D93).
fn select_devices(
    model: &Model,
    driver_id: &str,
    driver: &DriverCfg,
    include_disabled: bool,
) -> Result<BTreeSet<String>> {
    let usable = |device: &crate::model::Device| include_disabled || device.enabled;
    let mut devices: BTreeSet<String> = match &driver.devices {
        Some(ids) => {
            let mut selected = BTreeSet::new();
            for id in ids {
                if id == "*" {
                    selected.extend(
                        model
                            .devices
                            .values()
                            .filter(|d| usable(d))
                            .map(|d| d.id.clone()),
                    );
                } else if !model.devices.contains_key(id) {
                    return Err(ValidationError::new(
                        format!("/drivers/{driver_id}/devices"),
                        format!("unknown device {id:?}"),
                    )
                    .into());
                } else if usable(&model.devices[id]) {
                    selected.insert(id.clone());
                }
            }
            selected
        }
        None => model
            .devices
            .values()
            .filter(|d| usable(d))
            .map(|d| d.id.clone())
            .collect(),
    };
    if let Some(filter) = &driver.filter {
        if let Some(types) = &filter.types {
            for ty in types {
                if !model.device_types.contains_key(ty) {
                    return Err(ValidationError::new(
                        format!("/drivers/{driver_id}/filter/types"),
                        format!("unknown device type {ty:?}"),
                    )
                    .into());
                }
            }
            devices.retain(|id| {
                model
                    .devices
                    .get(id)
                    .is_some_and(|device| types.contains(&device.device_type))
            });
        }
        if let Some(groups) = &filter.groups {
            let known: BTreeSet<&str> = model
                .devices
                .values()
                .flat_map(|device| device.variables.iter().filter_map(|v| v.group.as_deref()))
                .collect();
            for group in groups {
                if !known.contains(group.as_str()) {
                    return Err(ValidationError::new(
                        format!("/drivers/{driver_id}/filter/groups"),
                        format!("unknown group {group:?}"),
                    )
                    .into());
                }
            }
            devices.retain(|id| {
                model.devices.get(id).is_some_and(|device| {
                    device
                        .variables
                        .iter()
                        .any(|variable| variable.group.as_ref().is_some_and(|g| groups.contains(g)))
                })
            });
        }
    }
    Ok(devices)
}

/// The runtime device scope of a driver (enabled devices only).
pub fn driver_device_set(
    model: &Model,
    driver_id: &str,
    driver: &DriverCfg,
) -> Result<BTreeSet<String>> {
    select_devices(model, driver_id, driver, false)
}

/// The configuration-declared device scope of a driver (disabled devices
/// included). Used by pure validation to check every mapping the file names,
/// even when the device is currently switched off.
pub fn driver_declared_device_set(
    model: &Model,
    driver_id: &str,
    driver: &DriverCfg,
) -> Result<BTreeSet<String>> {
    select_devices(model, driver_id, driver, true)
}

/// One `device.variable` reference read out of a driver's mapping table, tagged
/// with the JSON Pointer that names where it was written. Every face keeps its
/// table in a different shape (`options/mappings/0/point`,
/// `options/tags/1/point`, `options/channels/phasors/0/re`,
/// `options/objects/2/point`), so the caller supplies the pointer rather than
/// this module guessing at eight layouts.
#[derive(Debug, Clone)]
pub struct DriverPointRef {
    pub pointer: String,
    pub point: String,
}

impl DriverPointRef {
    pub fn new(pointer: impl Into<String>, point: impl Into<String>) -> Self {
        Self {
            pointer: pointer.into(),
            point: point.into(),
        }
    }

    /// `point` as `(device, variable)`; `None` when it is not that shape.
    #[must_use]
    pub fn parts(&self) -> Option<(&str, &str)> {
        let (device, variable) = self.point.split_once('.')?;
        if device.is_empty() || variable.is_empty() {
            return None;
        }
        Some((device, variable))
    }

    fn bad_shape(&self) -> Error {
        ValidationError::new(
            self.pointer.as_str(),
            format!("point {:?} must be `device.variable`", self.point),
        )
        .into()
    }
}

/// Validate a face's point references against the driver's declared scope and
/// return the subset that is live right now.
///
/// A reference is rejected when it is malformed, names a device the driver does
/// not select, or names a variable that device does not have - each of which
/// used to arrive on the wire as a silent zero or `Null`. A reference to a
/// *disabled* device inside the declared scope is legal and simply absent from
/// the returned set, so switching a device off never rewrites driver config
/// (D93).
pub fn driver_point_scope(
    model: &Model,
    driver_id: &str,
    driver: &DriverCfg,
    refs: &[DriverPointRef],
) -> Result<BTreeSet<String>> {
    let declared = select_devices(model, driver_id, driver, true)?;
    let live = select_devices(model, driver_id, driver, false)?;
    let mut scope = BTreeSet::new();
    for reference in refs {
        let (device, variable) = reference.parts().ok_or_else(|| reference.bad_shape())?;
        if !declared.contains(device) {
            return Err(ValidationError::new(
                reference.pointer.as_str(),
                format!(
                    "point {:?} belongs to device {device:?}, which driver {driver_id:?} does not select",
                    reference.point
                ),
            )
            .into());
        }
        if !model.devices[device]
            .variables
            .iter()
            .any(|candidate| candidate.id == variable)
        {
            return Err(ValidationError::new(
                reference.pointer.as_str(),
                format!(
                    "point {:?} is not a variable of device {device:?}",
                    reference.point
                ),
            )
            .into());
        }
        if live.contains(device) {
            scope.insert(reference.point.clone());
        }
    }
    Ok(scope)
}

fn validate_rest(rest: &RestCfg) -> Result<()> {
    reject_bind_off(Some(&rest.bind), "/rest/bind")?;
    validate_host_port(&rest.bind, "/rest/bind")?;
    if let Some(dir) = &rest.console_dir {
        if dir.trim().is_empty() {
            return Err(
                ValidationError::new("/rest/console_dir", "must not be empty when set").into(),
            );
        }
    }
    Ok(())
}

fn validate_log(log: &LogCfg) -> Result<()> {
    if !matches!(
        log.level.as_str(),
        "trace" | "debug" | "info" | "warn" | "error"
    ) {
        return Err(ValidationError::new(
            "/log/level",
            "must be one of trace, debug, info, warn, error",
        )
        .into());
    }
    if !matches!(log.format.as_str(), "text" | "json") {
        return Err(ValidationError::new("/log/format", "must be one of text, json").into());
    }
    if !(1..=100_000).contains(&log.ring_buffer_capacity) {
        return Err(ValidationError::new(
            "/log/ring_buffer_capacity",
            "must be between 1 and 100000",
        )
        .into());
    }
    Ok(())
}

fn validate_lua(lua: &LuaCfg, pointer: &str) -> Result<()> {
    if !(1..=1024).contains(&lua.mem_limit_mb) {
        return Err(ValidationError::new(
            format!("{pointer}/mem_limit_mb"),
            "must be between 1 and 1024",
        )
        .into());
    }
    if !(1000..=100_000_000).contains(&lua.hook_instr_limit) {
        return Err(ValidationError::new(
            format!("{pointer}/hook_instr_limit"),
            "must be between 1000 and 100000000",
        )
        .into());
    }
    if !(1..=60000).contains(&lua.callback_timeout_ms) {
        return Err(ValidationError::new(
            format!("{pointer}/callback_timeout_ms"),
            "must be between 1 and 60000",
        )
        .into());
    }
    if !(1..=100).contains(&lua.fail_threshold) {
        return Err(ValidationError::new(
            format!("{pointer}/fail_threshold"),
            "must be between 1 and 100",
        )
        .into());
    }
    if !(1..=60000).contains(&lua.io.timeout_ms) {
        return Err(ValidationError::new(
            format!("{pointer}/io/timeout_ms"),
            "must be between 1 and 60000",
        )
        .into());
    }
    if !(1..=64).contains(&lua.io.max_connections) {
        return Err(ValidationError::new(
            format!("{pointer}/io/max_connections"),
            "must be between 1 and 64",
        )
        .into());
    }
    if !(1..=60000).contains(&lua.io.idle_gap_ms) {
        return Err(ValidationError::new(
            format!("{pointer}/io/idle_gap_ms"),
            "must be between 1 and 60000",
        )
        .into());
    }
    validate_io_allow(&lua.io.allow, &format!("{pointer}/io/allow"))?;
    Ok(())
}

fn validate_lua_override(lua: &LuaOverrideCfg, pointer: &str) -> Result<()> {
    if let Some(value) = lua.mem_limit_mb {
        if !(1..=1024).contains(&value) {
            return Err(ValidationError::new(
                format!("{pointer}/mem_limit_mb"),
                "must be between 1 and 1024",
            )
            .into());
        }
    }
    if let Some(value) = lua.hook_instr_limit {
        if !(1000..=100_000_000).contains(&value) {
            return Err(ValidationError::new(
                format!("{pointer}/hook_instr_limit"),
                "must be between 1000 and 100000000",
            )
            .into());
        }
    }
    if let Some(value) = lua.callback_timeout_ms {
        if !(1..=60000).contains(&value) {
            return Err(ValidationError::new(
                format!("{pointer}/callback_timeout_ms"),
                "must be between 1 and 60000",
            )
            .into());
        }
    }
    if let Some(value) = lua.fail_threshold {
        if !(1..=100).contains(&value) {
            return Err(ValidationError::new(
                format!("{pointer}/fail_threshold"),
                "must be between 1 and 100",
            )
            .into());
        }
    }
    if let Some(io) = &lua.io {
        if let Some(value) = io.timeout_ms {
            if !(1..=60000).contains(&value) {
                return Err(ValidationError::new(
                    format!("{pointer}/io/timeout_ms"),
                    "must be between 1 and 60000",
                )
                .into());
            }
        }
        if let Some(value) = io.idle_gap_ms {
            if !(1..=60000).contains(&value) {
                return Err(ValidationError::new(
                    format!("{pointer}/io/idle_gap_ms"),
                    "must be between 1 and 60000",
                )
                .into());
            }
        }
        if let Some(value) = io.max_connections {
            if !(1..=64).contains(&value) {
                return Err(ValidationError::new(
                    format!("{pointer}/io/max_connections"),
                    "must be between 1 and 64",
                )
                .into());
            }
        }
        if let Some(allow) = &io.allow {
            validate_io_allow(allow, &format!("{pointer}/io/allow"))?;
        }
    }
    Ok(())
}

fn validate_io_allow(allow: &[String], pointer: &str) -> Result<()> {
    if allow.len() > 64 {
        return Err(ValidationError::new(pointer, "at most 64 entries").into());
    }
    for (index, entry) in allow.iter().enumerate() {
        if entry.is_empty() || entry.len() > 256 {
            return Err(ValidationError::new(
                format!("{pointer}/{index}"),
                "must be between 1 and 256 bytes",
            )
            .into());
        }
    }
    Ok(())
}

fn reject_type_unit_id(bindings: &Bindings, pointer: &str) -> Result<()> {
    let Some(modbus) = bindings.get("modbus").and_then(|value| value.as_mapping()) else {
        return Ok(());
    };
    if modbus
        .get(serde_yaml::Value::String("unit_id".into()))
        .is_some()
    {
        return Err(ValidationError::new(
            pointer,
            "unit_id is only allowed at device-level bindings.modbus",
        )
        .into());
    }
    Ok(())
}

fn reject_bind_off(bind: Option<&str>, pointer: &str) -> Result<()> {
    if bind == Some("off") {
        return Err(ValidationError::new(
            pointer,
            "bind: off is not supported; use enabled: false",
        )
        .into());
    }
    Ok(())
}

/// Shape checks shared by type-declared variables and merged device variables.
///
/// `Model::from_file` only calls the full owner/access matrix on device
/// variables, so without this pass a device type that no device instantiates
/// could carry `precision: 99` or an empty group and still load. The config API
/// has to reject such a type when it is written, not when somebody finally uses
/// it (D94).
fn validate_variable_cfg_shape(variable: &VariableCfg, pointer: &str) -> Result<()> {
    if let Some(group) = &variable.group {
        validate_identifier(group, &format!("{pointer}/group"))?;
    }
    if variable.unit.as_deref() == Some("") {
        return Err(ValidationError::new(format!("{pointer}/unit"), "must not be empty").into());
    }
    if variable.precision.is_some_and(|precision| precision > 18) {
        return Err(ValidationError::new(
            format!("{pointer}/precision"),
            "must be between 0 and 18",
        )
        .into());
    }
    if variable
        .interval_ms
        .is_some_and(|interval| !(10..=60000).contains(&interval))
    {
        return Err(ValidationError::new(
            format!("{pointer}/interval_ms"),
            "must be between 10 and 60000",
        )
        .into());
    }
    Ok(())
}

/// `scripts_root`/`types_root` are relative to the plant file and must not be
/// able to climb out of it (D94).
pub fn validate_relative_root(value: &str, pointer: &str) -> Result<()> {
    let path = Path::new(value);
    if path.is_absolute() {
        return Err(ValidationError::new(pointer, "must be a relative path").into());
    }
    for component in path.components() {
        match component {
            Component::CurDir | Component::Normal(_) => {}
            Component::ParentDir => {
                return Err(ValidationError::new(pointer, "must not contain `..`").into());
            }
            Component::RootDir | Component::Prefix(_) => {
                return Err(ValidationError::new(pointer, "must be a relative path").into());
            }
        }
    }
    Ok(())
}

/// Resolve a path root against the plant directory and reject symlink escapes.
///
/// Lexical checks alone cannot see a symlink inside the project that points at
/// `/tmp`; canonicalising the existing part of both paths closes that hole.
pub fn resolve_root(base_dir: &Path, value: &str, pointer: &str) -> Result<PathBuf> {
    validate_relative_root(value, pointer)?;
    let base = canonicalize_allow_missing(base_dir)?;
    let candidate = base_dir.join(value);
    let resolved = canonicalize_allow_missing(&candidate)?;
    if !resolved.starts_with(&base) {
        return Err(
            ValidationError::new(pointer, "must resolve inside the plant directory").into(),
        );
    }
    Ok(resolved)
}

fn canonicalize_allow_missing(path: &Path) -> Result<PathBuf> {
    let mut missing = Vec::new();
    let mut current = path.to_path_buf();
    loop {
        match std::fs::canonicalize(&current) {
            Ok(mut resolved) => {
                for component in missing.iter().rev() {
                    resolved.push(component);
                }
                return Ok(resolved);
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let Some(name) = current.file_name().map(ToOwned::to_owned) else {
                    return Err(error.into());
                };
                missing.push(name);
                let Some(parent) = current.parent() else {
                    return Err(error.into());
                };
                current = parent.to_path_buf();
            }
            Err(error) => return Err(error.into()),
        }
    }
}

/// Validate `host:port` without resolving DNS or opening a socket.
pub fn validate_host_port(value: &str, pointer: &str) -> Result<()> {
    if value.is_empty() || value.trim() != value {
        return Err(ValidationError::new(pointer, "must be host:port").into());
    }
    let (host, port) = if let Some(rest) = value.strip_prefix('[') {
        let Some((host, port)) = rest.split_once("]:") else {
            return Err(ValidationError::new(pointer, "must be [ipv6]:port").into());
        };
        if host.is_empty() || host.contains(']') {
            return Err(ValidationError::new(pointer, "must be [ipv6]:port").into());
        }
        (host, port)
    } else {
        let Some((host, port)) = value.rsplit_once(':') else {
            return Err(ValidationError::new(pointer, "must be host:port").into());
        };
        if host.is_empty() || host.contains(':') {
            return Err(ValidationError::new(pointer, "must be host:port").into());
        }
        (host, port)
    };
    if host.chars().any(char::is_whitespace) || port.is_empty() || port.parse::<u16>().is_err() {
        return Err(ValidationError::new(pointer, "must be host:port").into());
    }
    Ok(())
}

pub fn validate_identifier(value: &str, pointer: &str) -> Result<()> {
    let mut chars = value.chars();
    let Some(first) = chars.next() else {
        return Err(ValidationError::new(pointer, "identifier must not be empty").into());
    };
    if !first.is_ascii_alphabetic() {
        return Err(ValidationError::new(pointer, "identifier must start with a letter").into());
    }
    if value.len() > 64 || !chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
        return Err(ValidationError::new(
            pointer,
            "identifier must be 1-64 chars of [A-Za-z0-9_-]",
        )
        .into());
    }
    Ok(())
}

pub fn validate_script_name(value: &str, pointer: &str) -> Result<()> {
    if value.len() > 124 || !value.ends_with(".lua") {
        return Err(ValidationError::new(pointer, "script must be a .lua file").into());
    }
    let stem = &value[..value.len() - 4];
    if stem.is_empty()
        || !stem
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return Err(ValidationError::new(pointer, "script name must be [A-Za-z0-9_-]+.lua").into());
    }
    Ok(())
}
