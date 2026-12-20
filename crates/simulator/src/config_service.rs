//! Configuration API orchestration: ETags, redaction, references, views and
//! the one save path shared by every CRUD endpoint (D89/D94).

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use axum::http::{header, HeaderMap, StatusCode};
use serde_json::{json, Value};
use sim_core::config::*;
use sim_core::model::Model;

use crate::manager::{
    ApplyFailure, DriverManager, ExternalChange, PendingScript, PersistenceError,
};

#[derive(Debug, Clone)]
pub struct ConfigError {
    pub status: StatusCode,
    pub code: String,
    pub message: String,
    pub details: Vec<Value>,
    pub extra: BTreeMap<String, Value>,
}

impl ConfigError {
    pub fn new(status: StatusCode, code: &str, message: impl Into<String>) -> Self {
        Self {
            status,
            code: code.to_string(),
            message: message.into(),
            details: Vec::new(),
            extra: BTreeMap::new(),
        }
    }

    pub fn with_code(mut self, code: &str) -> Self {
        self.code = code.to_string();
        self
    }

    pub fn validation(pointer: impl Into<String>, message: impl Into<String>) -> Self {
        let pointer = pointer.into();
        let message = message.into();
        let mut error = Self::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "validation_error",
            message.clone(),
        );
        error
            .details
            .push(json!({ "pointer": pointer, "message": message }));
        error
    }

    pub fn conflict(code: &str, message: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, code, message)
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, "not_found", message)
    }

    pub fn precondition_required(manager: &DriverManager) -> Self {
        let mut error = Self::new(
            StatusCode::PRECONDITION_REQUIRED,
            "precondition_required",
            "If-Match is required for configuration writes",
        );
        error.extra.insert(
            "current_model_version".into(),
            json!(manager.model_version()),
        );
        error
            .extra
            .insert("current_etag".into(), json!(manager.current_etag()));
        error
    }

    pub fn model_version_conflict(manager: &DriverManager) -> Self {
        let mut error = Self::new(
            StatusCode::CONFLICT,
            "model_version_conflict",
            "If-Match does not match the current configuration generation",
        );
        error.extra.insert(
            "current_model_version".into(),
            json!(manager.model_version()),
        );
        error
            .extra
            .insert("current_etag".into(), json!(manager.current_etag()));
        error
    }

    pub fn external_change(manager: &DriverManager) -> Self {
        let mut error = Self::new(
            StatusCode::CONFLICT,
            "external_change_detected",
            "the plant file changed on disk; reload it before saving",
        );
        error.extra.insert(
            "current_model_version".into(),
            json!(manager.model_version()),
        );
        error
            .extra
            .insert("current_etag".into(), json!(manager.current_etag()));
        error
    }

    pub fn from_anyhow(error: anyhow::Error, manager: &DriverManager) -> Self {
        if let Some(failure) = error.downcast_ref::<ApplyFailure>() {
            let mut mapped = Self::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "apply_failed",
                &failure.message,
            );
            mapped.extra.insert(
                "rollback".into(),
                serde_json::to_value(failure.rollback).unwrap_or(Value::Null),
            );
            return mapped;
        }
        if error.downcast_ref::<ExternalChange>().is_some() {
            return Self::external_change(manager);
        }
        if let Some(persistence) = error.downcast_ref::<PersistenceError>() {
            return Self::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "persistence_unavailable",
                persistence.to_string(),
            );
        }
        if let Some(driver_error) = error.downcast_ref::<crate::driver::DriverError>() {
            if matches!(driver_error, crate::driver::DriverError::Unsupported(_, _)) {
                return Self::new(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "unsupported_feature",
                    driver_error.to_string(),
                );
            }
        }
        if let Some(sim_core::error::Error::Validation(validation)) =
            error.downcast_ref::<sim_core::error::Error>()
        {
            let pointer = validation.pointer.clone();
            let message = validation.message.clone();
            if message.contains("already selected by driver") {
                let mut overlap = Self::conflict("overlap_conflict", message.clone());
                overlap
                    .details
                    .push(json!({ "pointer": pointer, "message": message }));
                return overlap;
            }
            let code = if pointer.contains("/options/transport") {
                "invalid_transport"
            } else if pointer.ends_with("/bind") {
                "invalid_bind"
            } else if pointer.contains("/script") || pointer.contains("/default_script") {
                "invalid_script"
            } else {
                "validation_error"
            };
            return Self::validation(pointer, message).with_code(code);
        }
        let mut mapped = Self::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "validation_error",
            error.to_string(),
        );
        mapped
            .details
            .push(json!({ "pointer": "", "message": error.to_string() }));
        mapped
    }
}

pub fn require_if_match(headers: &HeaderMap, manager: &DriverManager) -> Result<(), ConfigError> {
    let Some(value) = headers.get(header::IF_MATCH) else {
        return Err(ConfigError::precondition_required(manager));
    };
    let text = value
        .to_str()
        .map_err(|_| ConfigError::model_version_conflict(manager))?;
    let text = text.trim();
    let text = text.strip_prefix("W/").unwrap_or(text).trim_matches('"');
    if text != manager.current_etag() {
        return Err(ConfigError::model_version_conflict(manager));
    }
    Ok(())
}

pub fn validate_candidate(
    file: PlantFile,
    manager: &DriverManager,
) -> Result<Vec<Value>, ConfigError> {
    let path = manager.model().source_path.clone();
    crate::validation::validate_candidate(file, &path)
        .map(|(_, warnings)| {
            warnings
                .into_iter()
                .map(|warning| {
                    json!({
                        "code": warning.code,
                        "message": warning.message,
                        "driver_ids": [warning.driver],
                    })
                })
                .collect()
        })
        .map_err(|error| ConfigError::from_anyhow(error, manager))
}

pub fn save(
    manager: &mut DriverManager,
    candidate: PlantFile,
    scripts: Vec<PendingScript>,
    warnings: Vec<Value>,
) -> Result<crate::manager::SaveOutcome, ConfigError> {
    manager
        .save_plant(candidate, scripts, warnings)
        .map_err(|error| ConfigError::from_anyhow(error, manager))
}

pub fn plant_for_response(manager: &DriverManager) -> (PlantFile, Vec<String>) {
    let mut plant = manager.persisted_plant().clone();
    let fields = redact_plant(&mut plant, "/plant");
    (plant, fields)
}

pub fn redact_plant(plant: &mut PlantFile, prefix: &str) -> Vec<String> {
    let mut fields = Vec::new();
    for (driver_id, driver) in &mut plant.drivers {
        let pointer = format!("{prefix}/drivers/{driver_id}/options");
        fields.extend(redact_driver_options(
            driver.protocol,
            &mut driver.options,
            &pointer,
        ));
    }
    fields
}

pub fn redact_driver_options(
    protocol: Protocol,
    options: &mut BTreeMap<String, serde_yaml::Value>,
    prefix: &str,
) -> Vec<String> {
    let mut fields = Vec::new();
    let transport = sim_core::transport::parse_transport(options, prefix, protocol)
        .map(|(transport, _)| transport)
        .unwrap_or_else(|_| sim_core::transport::Transport::default_for(protocol));
    for spec in crate::capability::options_for(protocol, transport) {
        if !spec.secret {
            continue;
        }
        if let Some(value) = options.get_mut(spec.name) {
            if value.as_str().is_some() {
                *value = serde_yaml::Value::String("***".to_string());
                fields.push(format!("{prefix}/{}", spec.name));
            }
        }
    }
    if protocol == Protocol::Opcua {
        if let Some(users) = options
            .get_mut("users")
            .and_then(|value| value.as_sequence_mut())
        {
            for (index, user) in users.iter_mut().enumerate() {
                let Some(user) = user.as_mapping_mut() else {
                    continue;
                };
                if user
                    .get(serde_yaml::Value::String("password".into()))
                    .and_then(serde_yaml::Value::as_str)
                    .is_some()
                {
                    user.insert(
                        serde_yaml::Value::String("password".into()),
                        serde_yaml::Value::String("***".into()),
                    );
                    fields.push(format!("{prefix}/users/{index}/password"));
                }
            }
        }
    }
    fields
}

pub fn restore_secrets(candidate: &mut PlantFile, baseline: &PlantFile) -> Result<(), ConfigError> {
    let baseline_drivers = baseline.drivers.clone();
    for (driver_id, driver) in &mut candidate.drivers {
        let transport = sim_core::transport::parse_transport(
            &driver.options,
            &format!("/drivers/{driver_id}/options"),
            driver.protocol,
        )
        .map(|(transport, _)| transport)
        .unwrap_or_else(|_| sim_core::transport::Transport::default_for(driver.protocol));
        for spec in crate::capability::options_for(driver.protocol, transport) {
            if !spec.secret {
                continue;
            }
            let Some(value) = driver.options.get(spec.name) else {
                continue;
            };
            if value.as_str() != Some("***") {
                continue;
            }
            let previous = baseline_drivers
                .get(driver_id)
                .and_then(|driver| driver.options.get(spec.name))
                .cloned()
                .ok_or_else(|| {
                    secret_unresolved(format!("/drivers/{driver_id}/options/{}", spec.name))
                })?;
            driver.options.insert(spec.name.to_string(), previous);
        }
        if driver.protocol == Protocol::Opcua {
            restore_opcua_users(driver_id, driver, baseline_drivers.get(driver_id))?;
        }
    }
    Ok(())
}

fn restore_opcua_users(
    driver_id: &str,
    driver: &mut DriverCfg,
    baseline: Option<&DriverCfg>,
) -> Result<(), ConfigError> {
    let Some(users) = driver
        .options
        .get_mut("users")
        .and_then(|value| value.as_sequence_mut())
    else {
        return Ok(());
    };
    let baseline_users = baseline
        .and_then(|driver| driver.options.get("users"))
        .and_then(|value| value.as_sequence());
    for (index, user) in users.iter_mut().enumerate() {
        let Some(user) = user.as_mapping_mut() else {
            continue;
        };
        let password_key = serde_yaml::Value::String("password".into());
        if user.get(&password_key).and_then(serde_yaml::Value::as_str) != Some("***") {
            continue;
        }
        let username = user
            .get(serde_yaml::Value::String("username".into()))
            .and_then(serde_yaml::Value::as_str)
            .ok_or_else(|| {
                secret_unresolved(format!(
                    "/drivers/{driver_id}/options/users/{index}/username"
                ))
            })?;
        let matches: Vec<_> = baseline_users
            .into_iter()
            .flatten()
            .filter(|entry| {
                entry.get("username").and_then(serde_yaml::Value::as_str) == Some(username)
            })
            .collect();
        if matches.len() != 1 {
            return Err(secret_unresolved(format!(
                "/drivers/{driver_id}/options/users/{index}/password"
            )));
        }
        let password = matches[0].get("password").cloned().ok_or_else(|| {
            secret_unresolved(format!(
                "/drivers/{driver_id}/options/users/{index}/password"
            ))
        })?;
        user.insert(password_key, password);
    }
    Ok(())
}

fn secret_unresolved(pointer: String) -> ConfigError {
    let mut error = ConfigError::validation(pointer, "cannot resolve the persisted secret");
    error.code = "secret_placeholder_unresolved".to_string();
    error
}

pub fn device_type_view(id: &str, cfg: &DeviceTypeCfg) -> Value {
    json!({
        "id": id,
        "description": cfg.description,
        "default_script": cfg.default_script,
        "variables": cfg.variables,
        "bindings": cfg.bindings,
    })
}

pub fn device_type_summary(plant: &PlantFile, id: &str, cfg: &DeviceTypeCfg) -> Value {
    json!({
        "id": id,
        "description": cfg.description,
        "default_script": cfg.default_script,
        "variables": cfg.variables,
        "bindings": cfg.bindings,
        "instance_count": plant.devices.iter().filter(|device| device.device_type == id).count(),
    })
}

pub fn type_references(plant: &PlantFile, type_id: &str) -> Vec<Value> {
    let mut references = Vec::new();
    for device in &plant.devices {
        if device.device_type == type_id {
            references.push(json!({
                "kind": "device",
                "id": device.id,
                "pointer": format!("/devices/{}", device.id),
            }));
        }
    }
    for (driver_id, driver) in &plant.drivers {
        if driver
            .filter
            .as_ref()
            .and_then(|filter| filter.types.as_ref())
            .is_some_and(|types| types.contains(&type_id.to_string()))
        {
            references.push(json!({
                "kind": "filter",
                "id": driver_id,
                "pointer": format!("/drivers/{driver_id}/filter/types"),
            }));
        }
    }
    references
}

pub fn device_references(plant: &PlantFile, device_id: &str) -> Vec<Value> {
    let mut references = Vec::new();
    for (driver_id, driver) in &plant.drivers {
        if driver
            .devices
            .as_ref()
            .is_some_and(|devices| devices.iter().any(|id| id == device_id))
        {
            references.push(json!({
                "kind": "driver",
                "id": driver_id,
                "pointer": format!("/drivers/{driver_id}/devices"),
            }));
        }
        for (pointer, point) in
            mapping_points(&driver.options, &format!("/drivers/{driver_id}/options"))
        {
            if point
                .split_once('.')
                .is_some_and(|(device, _)| device == device_id)
            {
                references.push(json!({
                    "kind": "driver",
                    "id": driver_id,
                    "pointer": pointer,
                }));
            }
        }
    }
    references
}

pub fn variable_references(plant: &PlantFile, type_id: &str, variable_id: &str) -> Vec<Value> {
    let mut references = Vec::new();
    for device in plant
        .devices
        .iter()
        .filter(|device| device.device_type == type_id)
    {
        if device.overrides.contains_key(variable_id) {
            references.push(json!({
                "kind": "variable",
                "id": device.id,
                "pointer": format!("/devices/{}/overrides/{variable_id}", device.id),
            }));
        }
        for (driver_id, driver) in &plant.drivers {
            for (pointer, point) in
                mapping_points(&driver.options, &format!("/drivers/{driver_id}/options"))
            {
                if point == format!("{}.{}", device.id, variable_id) {
                    references.push(json!({
                        "kind": "driver",
                        "id": driver_id,
                        "pointer": pointer,
                    }));
                }
            }
        }
    }
    if let Some(device_type) = plant.device_types.get(type_id) {
        for variable in &device_type.variables {
            if variable.depends_on.iter().any(|dep| dep == variable_id) {
                references.push(json!({
                    "kind": "variable",
                    "id": variable.id,
                    "pointer": format!("/device_types/{type_id}/variables/{}/depends_on", variable.id),
                }));
            }
        }
    }
    references
}

/// Filter groups must still resolve after a variable/type edit. The model
/// validates unknown groups, but that would surface as a generic 422; the API
/// spec requires 409 `reference_conflict` with the driver pointers instead.
pub fn dangling_filter_groups(plant: &PlantFile) -> Vec<Value> {
    let groups = effective_groups(plant);
    let mut references = Vec::new();
    for (driver_id, driver) in &plant.drivers {
        let Some(filter) = &driver.filter else {
            continue;
        };
        let Some(filter_groups) = &filter.groups else {
            continue;
        };
        for group in filter_groups {
            if !groups.contains(group) {
                references.push(json!({
                    "kind": "filter",
                    "id": driver_id,
                    "group": group,
                    "pointer": format!("/drivers/{driver_id}/filter/groups"),
                }));
            }
        }
    }
    references
}

fn effective_groups(plant: &PlantFile) -> BTreeSet<String> {
    let mut groups = BTreeSet::new();
    for device in &plant.devices {
        let Some(device_type) = plant.device_types.get(&device.device_type) else {
            continue;
        };
        for variable in &device_type.variables {
            let group = device
                .overrides
                .get(&variable.id)
                .and_then(|override_cfg| override_cfg.group.as_ref())
                .or(variable.group.as_ref());
            if let Some(group) = group {
                groups.insert(group.clone());
            }
        }
    }
    groups
}

pub fn mapping_points(
    options: &BTreeMap<String, serde_yaml::Value>,
    pointer: &str,
) -> Vec<(String, String)> {
    fn walk(value: &serde_yaml::Value, pointer: &str, out: &mut Vec<(String, String)>) {
        match value {
            serde_yaml::Value::Mapping(map) => {
                for (key, value) in map {
                    let Some(key) = key.as_str() else {
                        continue;
                    };
                    let child = format!("{pointer}/{key}");
                    if matches!(key, "point" | "re" | "im" | "freq" | "dfreq") {
                        if let Some(point) = value.as_str() {
                            out.push((child, point.to_string()));
                        }
                    } else {
                        walk(value, &child, out);
                    }
                }
            }
            serde_yaml::Value::Sequence(sequence) => {
                for (index, value) in sequence.iter().enumerate() {
                    walk(value, &format!("{pointer}/{index}"), out);
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    for (key, value) in options {
        walk(value, &format!("{pointer}/{key}"), &mut out);
    }
    out
}

pub fn resolved(manager: &DriverManager, driver_id: &str) -> Result<Value, ConfigError> {
    let plant = manager.persisted_plant();
    let driver = plant
        .drivers
        .get(driver_id)
        .ok_or_else(|| ConfigError::not_found(format!("unknown driver {driver_id:?}")))?;
    let path = manager.model().source_path.clone();
    let model = Model::from_file(plant.clone(), &path)
        .map_err(|error| ConfigError::from_anyhow(error.into(), manager))?;
    let selected = sim_core::validate::driver_declared_device_set(&model, driver_id, driver)
        .map_err(|error| ConfigError::from_anyhow(error.into(), manager))?;
    let active = sim_core::validate::driver_device_set(&model, driver_id, driver)
        .map_err(|error| ConfigError::from_anyhow(error.into(), manager))?;
    let (transport, compiled) = match sim_core::transport::parse_transport(
        &driver.options,
        &format!("/drivers/{driver_id}/options"),
        driver.protocol,
    ) {
        Ok((transport, _)) => (
            Some(transport.as_str().to_string()),
            crate::registry::face_compiled(driver.protocol, transport),
        ),
        Err(_) => (None, false),
    };
    let projection = projected(&model, driver_id, driver, &selected, &active)?;
    Ok(json!({
        "transport": transport,
        "compiled": compiled,
        "selected_devices": selected,
        "active_devices": active,
        "projected_devices": projection.devices,
        "projected_points": projection.points,
        "warnings": projection.warnings,
    }))
}

struct Projection {
    devices: BTreeSet<String>,
    points: Vec<Value>,
    warnings: Vec<Value>,
}

/// Where a binding-driven point is declared. Same convention the compiled maps
/// use for their own validation errors, so a resolved row and a `check` failure
/// point the operator at the same place.
fn variable_pointer(device: &str, variable: &str) -> String {
    format!("/devices/{device}/variables/{variable}")
}

/// The wire spelling a map entry carries (`"holding_register"`, `"f32"`,
/// `"ab_cd"`), taken from the same serde renames the config file accepts so the
/// console and the YAML can never disagree.
fn wire_name<T: serde::Serialize>(value: &T) -> String {
    serde_json::to_value(value)
        .ok()
        .and_then(|name| name.as_str().map(str::to_string))
        .unwrap_or_default()
}

fn projected(
    model: &Model,
    driver_id: &str,
    driver: &DriverCfg,
    selected: &BTreeSet<String>,
    active: &BTreeSet<String>,
) -> Result<Projection, ConfigError> {
    match driver.protocol {
        Protocol::Modbus => {
            let map = sim_core::modbus_map::ModbusMap::build(&model.devices, Some(selected))
                .map_err(map_validation)?;
            let points = map
                .points
                .iter()
                .map(|point| {
                    let mut address = format!(
                        "unit {} · {}@{}",
                        point.unit_id,
                        wire_name(&point.kind),
                        point.address
                    );
                    if !point.kind.is_bit() {
                        address.push_str(&format!(" · {}", wire_name(&point.byte_order)));
                    }
                    json!({
                        "point": format!("{}.{}", point.device, point.variable),
                        "source": "variable",
                        "pointer": variable_pointer(&point.device, &point.variable),
                        "address": address,
                        "type": wire_name(&point.data_type),
                    })
                })
                .collect::<Vec<_>>();
            Ok(Projection {
                devices: devices_from_points(&points),
                points,
                warnings: Vec::new(),
            })
        }
        Protocol::Iec104 => {
            let map = sim_core::iec104_map::Iec104Map::build(&model.devices, Some(selected))
                .map_err(map_validation)?;
            let points = map
                .points
                .iter()
                .map(|point| {
                    json!({
                        "point": format!("{}.{}", point.device, point.variable),
                        "source": "variable",
                        "pointer": variable_pointer(&point.device, &point.variable),
                        "address": iec_address(point.ca, point.ioa, point.ti, point.writable),
                        "type": point.data_type.as_str(),
                    })
                })
                .collect::<Vec<_>>();
            Ok(Projection {
                devices: devices_from_points(&points),
                points,
                warnings: Vec::new(),
            })
        }
        Protocol::Iec101 => {
            let map = sim_core::iec101_map::Iec101Map::build(&model.devices, Some(selected))
                .map_err(map_validation)?;
            let points = map
                .points
                .iter()
                .map(|point| {
                    json!({
                        "point": format!("{}.{}", point.device, point.variable),
                        "source": "variable",
                        "pointer": variable_pointer(&point.device, &point.variable),
                        "address": iec_address(
                            u16::from(point.ca),
                            point.ioa,
                            point.ti,
                            point.writable
                        ),
                        "type": point.data_type.as_str(),
                    })
                })
                .collect::<Vec<_>>();
            Ok(Projection {
                devices: devices_from_points(&points),
                points,
                warnings: Vec::new(),
            })
        }
        Protocol::Opcua => {
            let points = active
                .iter()
                .filter_map(|id| model.devices.get(id))
                .flat_map(|device| {
                    device.variables.iter().map(|variable| {
                        json!({
                            "point": format!("{}.{}", device.id, variable.id),
                            "source": "variable",
                            "pointer": variable_pointer(&device.id, &variable.id),
                            // The NodeId's string identifier. The namespace index
                            // is assigned per server, so it is not part of the
                            // address the operator configures.
                            "address": format!("Devices/{}/{}", device.id, variable.id),
                            "type": variable.data_type.as_str(),
                        })
                    })
                })
                .collect::<Vec<_>>();
            Ok(Projection {
                devices: active.clone(),
                points,
                warnings: Vec::new(),
            })
        }
        _ => {
            let mut points = Vec::new();
            let mut warnings = Vec::new();
            for (pointer, point) in
                mapping_points(&driver.options, &format!("/drivers/{driver_id}/options"))
            {
                let Some((device, _)) = point.split_once('.') else {
                    continue;
                };
                if !selected.contains(device) {
                    continue;
                }
                if active.contains(device) {
                    points.push(json!({
                        "point": point,
                        "source": "mapping",
                        "pointer": pointer,
                    }));
                } else {
                    warnings.push(json!({
                        "code": "mapping_device_disabled",
                        "pointer": pointer,
                        "message": format!("device {device} is disabled; mapping is inactive"),
                    }));
                }
            }
            Ok(Projection {
                devices: devices_from_points(&points),
                points,
                warnings,
            })
        }
    }
}

/// `CA 1 · IOA 16640 · TI 13`, with the write access the 104/101 maps resolved.
fn iec_address(ca: u16, ioa: u32, ti: u8, writable: bool) -> String {
    let mut address = format!("CA {ca} · IOA {ioa} · TI {ti}");
    if writable {
        address.push_str(" · RW");
    }
    address
}

fn devices_from_points(points: &[Value]) -> BTreeSet<String> {
    points
        .iter()
        .filter_map(|point| point["point"].as_str())
        .filter_map(|point| point.split_once('.').map(|(device, _)| device.to_string()))
        .collect()
}

fn map_validation(error: sim_core::error::Error) -> ConfigError {
    if let sim_core::error::Error::Validation(validation) = error {
        ConfigError::validation(validation.pointer, validation.message)
    } else {
        ConfigError::validation("", error.to_string())
    }
}

pub fn scripts(manager: &DriverManager) -> Result<Vec<Value>, ConfigError> {
    let plant = manager.persisted_plant();
    let source_path = manager.model().source_path.clone();
    let base = source_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let root = sim_core::validate::resolve_root(base, &plant.scripts_root, "/scripts_root")
        .map_err(|error| ConfigError::from_anyhow(error.into(), manager))?;
    let entries = match std::fs::read_dir(&root) {
        Ok(entries) => entries,
        // A script-less plant legitimately has no scripts_root directory yet.
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => {
            return Err(ConfigError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "persistence_unavailable",
                error.to_string(),
            ))
        }
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if sim_core::validate::validate_script_name(&name, "/script").is_err() {
            continue;
        }
        let Ok(meta) = entry.metadata() else { continue };
        let used_by_devices: Vec<_> = plant
            .devices
            .iter()
            .filter(|device| device.script.as_deref() == Some(name.as_str()))
            .map(|device| device.id.clone())
            .collect();
        let used_by_types: Vec<_> = plant
            .device_types
            .iter()
            .filter(|(_, device_type)| device_type.default_script.as_deref() == Some(name.as_str()))
            .map(|(id, _)| id.clone())
            .collect();
        out.push(json!({
            "name": name,
            "size": meta.len(),
            "modified_ms": meta.modified().ok()
                .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|duration| duration.as_millis() as u64),
            "used_by_devices": used_by_devices,
            "used_by_types": used_by_types,
        }));
    }
    out.sort_by(|left, right| left["name"].as_str().cmp(&right["name"].as_str()));
    Ok(out)
}

pub fn script_transaction(
    manager: &DriverManager,
    type_id: &str,
    device_id: &str,
    overwrite: bool,
) -> Result<(Option<PendingScript>, Vec<Value>), ConfigError> {
    let plant = manager.persisted_plant();
    let device_type = plant
        .device_types
        .get(type_id)
        .ok_or_else(|| ConfigError::not_found(format!("unknown device type {type_id:?}")))?;
    let source_path = manager.model().source_path.clone();
    let base = source_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let scripts_root = sim_core::validate::resolve_root(base, &plant.scripts_root, "/scripts_root")
        .map_err(|error| ConfigError::from_anyhow(error.into(), manager))?;
    let types_root = sim_core::validate::resolve_root(base, &plant.types_root, "/types_root")
        .map_err(|error| ConfigError::from_anyhow(error.into(), manager))?;
    let target_name = format!("{device_id}.lua");
    let target = scripts_root.join(&target_name);
    let preferred = types_root.join(type_id).join("default.lua");
    let source = if preferred.is_file() {
        preferred
    } else if let Some(default_script) = &device_type.default_script {
        let path = scripts_root.join(default_script);
        if !path.is_file() {
            return Err(ConfigError::validation(
                format!("/device_types/{type_id}/default_script"),
                "default script does not exist",
            )
            .with_code("invalid_script"));
        }
        path
    } else {
        return Err(ConfigError::validation(
            "/copy_script",
            "the device type has no default script to copy",
        )
        .with_code("invalid_script"));
    };
    if target.exists() && !overwrite {
        if source.canonicalize().ok() == target.canonicalize().ok() {
            return Ok((None, Vec::new()));
        }
        return Err(ConfigError::conflict(
            "script_exists",
            format!("{} already exists", target.display()),
        ));
    }
    let bytes = std::fs::read(&source).map_err(|error| {
        ConfigError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "persistence_unavailable",
            error.to_string(),
        )
    })?;
    let mut warnings = Vec::new();
    if target.exists() {
        let used_by_devices: Vec<_> = plant
            .devices
            .iter()
            .filter(|device| device.script.as_deref() == Some(target_name.as_str()))
            .map(|device| device.id.clone())
            .collect();
        let used_by_types: Vec<_> = plant
            .device_types
            .iter()
            .filter(|(_, device_type)| {
                device_type.default_script.as_deref() == Some(target_name.as_str())
            })
            .map(|(id, _)| id.clone())
            .collect();
        if !used_by_devices.is_empty() || !used_by_types.is_empty() {
            warnings.push(json!({
                "code": "shared_script_overwritten",
                "message": format!("{target_name} is shared by other devices/types"),
                "used_by_devices": used_by_devices,
                "used_by_types": used_by_types,
            }));
        }
    }
    Ok((
        Some(PendingScript {
            name: target_name,
            bytes,
            overwrite,
        }),
        warnings,
    ))
}

pub fn allocate_bindings(plant: &PlantFile, device_type: &str) -> Result<Value, ConfigError> {
    let type_has = |binding: &str| {
        plant
            .device_types
            .get(device_type)
            .is_some_and(|device_type| {
                device_type.bindings.contains_key(binding)
                    || device_type
                        .variables
                        .iter()
                        .any(|variable| variable.bindings.contains_key(binding))
            })
    };
    let mut allocated = serde_json::Map::new();
    if type_has("modbus") {
        let next = plant
            .devices
            .iter()
            .filter_map(|device| {
                device
                    .bindings
                    .get("modbus")
                    .and_then(|binding| binding.get("unit_id"))
                    .and_then(|value| value.as_u64())
            })
            .max()
            .unwrap_or(1)
            + 1;
        if next > 247 {
            return Err(ConfigError::validation(
                "/bindings/modbus/unit_id",
                "no free Modbus unit id left (next > 247)",
            ));
        }
        allocated.insert("modbus".into(), json!({ "unit_id": next }));
    }
    if type_has("iec104") {
        let next = plant
            .devices
            .iter()
            .filter_map(|device| {
                device
                    .bindings
                    .get("iec104")
                    .and_then(|binding| binding.get("ca"))
                    .and_then(|value| value.as_u64())
            })
            .max()
            .unwrap_or(1)
            + 1;
        if next > 254 {
            return Err(ConfigError::validation(
                "/bindings/iec104/ca",
                "no free IEC104 common address left (next > 254)",
            ));
        }
        allocated.insert("iec104".into(), json!({ "ca": next, "ioa_base": 1 }));
    }
    Ok(Value::Object(allocated))
}

pub fn merge_allocated_bindings(device: &mut DeviceCfg, allocated: &Value) {
    let Some(allocated) = allocated.as_object() else {
        return;
    };
    for (protocol, binding) in allocated {
        let Some(binding) = binding.as_object() else {
            continue;
        };
        let entry = device
            .bindings
            .entry(protocol.clone())
            .or_insert_with(|| serde_yaml::Value::Mapping(Default::default()));
        let Some(entry) = entry.as_mapping_mut() else {
            continue;
        };
        for (key, value) in binding {
            if entry.contains_key(serde_yaml::Value::String(key.clone())) {
                continue;
            }
            if let Ok(value) = serde_yaml::to_value(value) {
                entry.insert(serde_yaml::Value::String(key.clone()), value);
            }
        }
    }
}
