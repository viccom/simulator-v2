use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::bindings::merge_bindings;
use crate::config::*;
use crate::error::{Result, ValidationError};
use crate::iec101_map::Iec101Map;
use crate::iec104_map::Iec104Map;
use crate::modbus_map::ModbusMap;
use crate::validate;
use crate::value::{DataType, Value};

#[derive(Debug, Clone)]
pub struct Model {
    pub source_path: PathBuf,
    pub file: PlantFile,
    pub plant: PlantCfg,
    pub simulation: SimulationCfg,
    pub lua: LuaCfg,
    pub scripts_root: PathBuf,
    pub types_root: PathBuf,
    pub rest: RestCfg,
    pub log: LogCfg,
    pub device_types: BTreeMap<String, DeviceType>,
    pub devices: BTreeMap<String, Device>,
    pub drivers: BTreeMap<String, DriverCfg>,
    pub modbus: BTreeMap<String, ModbusMap>,
    pub iec104: BTreeMap<String, Iec104Map>,
    pub iec101: BTreeMap<String, Iec101Map>,
    pub model_version: u64,
}

#[derive(Debug, Clone)]
pub struct DeviceType {
    pub id: String,
    pub description: Option<String>,
    pub default_script: Option<String>,
    pub variables: Vec<VariableDef>,
    pub bindings: Bindings,
}

#[derive(Debug, Clone)]
pub struct Device {
    pub id: String,
    pub cfg: DeviceCfg,
    pub device_type: String,
    pub variables: Vec<VariableDef>,
    pub script: Option<String>,
    pub enabled: bool,
    pub tick_ms: u64,
    pub lua: LuaCfg,
    pub bindings: Bindings,
}

#[derive(Debug, Clone)]
pub struct VariableDef {
    pub id: String,
    pub data_type: DataType,
    pub kind: VariableKind,
    pub access: Access,
    pub owner: Owner,
    pub group: Option<String>,
    pub unit: Option<String>,
    pub range: Option<[f64; 2]>,
    pub precision: Option<u8>,
    pub interval_ms: Option<u64>,
    pub enum_values: Vec<EnumEntry>,
    pub default: Option<Value>,
    pub source: Option<SourceCfg>,
    pub script_override: bool,
    pub script_writable: bool,
    pub depends_on: Vec<String>,
    pub bindings: Bindings,
    pub description: Option<String>,
}

impl Model {
    pub fn load(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let text = std::fs::read_to_string(path)?;
        let file: PlantFile = serde_yaml::from_str(&text)?;
        Self::from_file(file, path)
    }

    pub fn from_file(file: PlantFile, path: &Path) -> Result<Self> {
        validate::validate_plant_file(&file)?;
        let raw_file = file.clone();
        let base_dir = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let scripts_root = validate::resolve_root(base_dir, &file.scripts_root, "/scripts_root")?;
        let types_root = validate::resolve_root(base_dir, &file.types_root, "/types_root")?;

        let mut device_types = BTreeMap::new();
        for (id, cfg) in &file.device_types {
            let mut variables = Vec::with_capacity(cfg.variables.len());
            for variable in &cfg.variables {
                let pointer = format!("/device_types/{id}/variables/{}", variable.id);
                variables.push(build_variable(variable, &pointer)?);
            }
            device_types.insert(
                id.clone(),
                DeviceType {
                    id: id.clone(),
                    description: cfg.description.clone(),
                    default_script: cfg.default_script.clone(),
                    variables,
                    bindings: cfg.bindings.clone(),
                },
            );
        }

        let mut devices = BTreeMap::new();
        for cfg in &file.devices {
            let pointer = format!("/devices/{}", cfg.id);
            let device_type = device_types.get(&cfg.device_type).ok_or_else(|| {
                ValidationError::new(
                    format!("{pointer}/type"),
                    format!("unknown device type {:?}", cfg.device_type),
                )
            })?;
            let mut variables = device_type.variables.clone();
            for (variable_id, over) in &cfg.overrides {
                let Some(variable) = variables.iter_mut().find(|v| v.id == *variable_id) else {
                    return Err(ValidationError::new(
                        format!("{pointer}/overrides/{variable_id}"),
                        "unknown variable override",
                    )
                    .into());
                };
                apply_override(
                    variable,
                    over,
                    &format!("{pointer}/overrides/{variable_id}"),
                )?;
            }
            let script = cfg
                .script
                .clone()
                .or_else(|| device_type.default_script.clone());
            if let Some(script) = &script {
                validate::validate_script_name(script, &format!("{pointer}/script"))?;
                if !scripts_root.join(script).is_file() {
                    return Err(ValidationError::new(
                        format!("{pointer}/script"),
                        format!("script not found: {}", scripts_root.join(script).display()),
                    )
                    .into());
                }
            }
            let tick_ms = cfg.tick_ms.unwrap_or(file.simulation.tick_ms);
            let default_lua = LuaOverrideCfg::default();
            let device = Device {
                id: cfg.id.clone(),
                cfg: cfg.clone(),
                device_type: cfg.device_type.clone(),
                variables,
                script,
                enabled: cfg.enabled,
                tick_ms,
                lua: file
                    .lua
                    .apply_override(cfg.lua.as_ref().unwrap_or(&default_lua)),
                bindings: merge_bindings(&device_type.bindings, &cfg.bindings),
            };
            if devices.insert(cfg.id.clone(), device).is_some() {
                return Err(ValidationError::new(
                    format!("/devices/{}", cfg.id),
                    "duplicate device id",
                )
                .into());
            }
        }

        let mut model = Model {
            source_path: path.to_path_buf(),
            file: raw_file,
            plant: file.plant,
            simulation: file.simulation,
            lua: file.lua,
            scripts_root,
            types_root,
            rest: file.rest,
            log: file.log,
            device_types,
            devices,
            drivers: file.drivers,
            modbus: BTreeMap::new(),
            iec104: BTreeMap::new(),
            iec101: BTreeMap::new(),
            model_version: 1,
        };
        validate::validate_model(&model)?;
        let modbus_drivers: Vec<(String, DriverCfg)> = model
            .drivers
            .iter()
            .filter(|(_, driver)| driver.enabled && driver.protocol == Protocol::Modbus)
            .map(|(id, driver)| (id.clone(), driver.clone()))
            .collect();
        if modbus_drivers.is_empty() {
            model.modbus.insert(
                "__default__".to_string(),
                ModbusMap::build(&model.devices, None)?,
            );
        } else {
            for (driver_id, driver) in modbus_drivers {
                let selected = validate::driver_device_set(&model, &driver_id, &driver)?;
                let map = ModbusMap::build(&model.devices, Some(&selected))?;
                model.modbus.insert(driver_id, map);
            }
        }
        let iec104_drivers: Vec<(String, DriverCfg)> = model
            .drivers
            .iter()
            .filter(|(_, driver)| driver.enabled && driver.protocol == Protocol::Iec104)
            .map(|(id, driver)| (id.clone(), driver.clone()))
            .collect();
        if iec104_drivers.is_empty() {
            model.iec104.insert(
                "__default__".to_string(),
                Iec104Map::build(&model.devices, None)?,
            );
        } else {
            for (driver_id, driver) in iec104_drivers {
                let selected = validate::driver_device_set(&model, &driver_id, &driver)?;
                let map = Iec104Map::build(&model.devices, Some(&selected))?;
                model.iec104.insert(driver_id, map);
            }
        }
        let iec101_drivers: Vec<(String, DriverCfg)> = model
            .drivers
            .iter()
            .filter(|(_, driver)| driver.enabled && driver.protocol == Protocol::Iec101)
            .map(|(id, driver)| (id.clone(), driver.clone()))
            .collect();
        if iec101_drivers.is_empty() {
            model.iec101.insert(
                "__default__".to_string(),
                Iec101Map::build(&model.devices, None)?,
            );
        } else {
            for (driver_id, driver) in iec101_drivers {
                let selected = validate::driver_device_set(&model, &driver_id, &driver)?;
                let map = Iec101Map::build(&model.devices, Some(&selected))?;
                model.iec101.insert(driver_id, map);
            }
        }
        Ok(model)
    }

    pub fn device(&self, id: &str) -> Option<&Device> {
        self.devices.get(id)
    }

    pub fn variable(&self, device: &str, variable: &str) -> Option<&VariableDef> {
        self.devices
            .get(device)
            .and_then(|device| device.variables.iter().find(|v| v.id == variable))
    }

    pub fn variable_index(&self, device: &str, variable: &str) -> Option<usize> {
        self.devices
            .get(device)
            .and_then(|device| device.variables.iter().position(|v| v.id == variable))
    }

    pub fn modbus_map(&self, driver_id: &str) -> Option<&ModbusMap> {
        self.modbus.get(driver_id)
    }

    pub fn modbus_map_any(&self) -> Option<&ModbusMap> {
        self.modbus.values().next()
    }

    pub fn modbus_points(&self) -> usize {
        self.modbus.values().map(|map| map.points.len()).sum()
    }

    pub fn iec104_map(&self, driver_id: &str) -> Option<&Iec104Map> {
        self.iec104.get(driver_id)
    }

    pub fn iec104_points(&self) -> usize {
        self.iec104.values().map(|map| map.points.len()).sum()
    }

    pub fn iec101_map(&self, driver_id: &str) -> Option<&Iec101Map> {
        self.iec101.get(driver_id)
    }

    pub fn iec101_points(&self) -> usize {
        self.iec101.values().map(|map| map.points.len()).sum()
    }
}

fn build_variable(cfg: &VariableCfg, pointer: &str) -> Result<VariableDef> {
    let default = match &cfg.default {
        Some(value) => Some(
            value
                .clone()
                .into_value(cfg.data_type, &format!("{pointer}/default"))?,
        ),
        None => None,
    };
    Ok(VariableDef {
        id: cfg.id.clone(),
        data_type: cfg.data_type,
        kind: cfg.kind,
        access: cfg.access,
        owner: cfg.owner,
        group: cfg.group.clone(),
        unit: cfg.unit.clone(),
        range: cfg.range,
        precision: cfg.precision,
        interval_ms: cfg.interval_ms,
        enum_values: cfg.enum_values.clone(),
        default,
        source: cfg.source.clone(),
        script_override: cfg.script_override,
        script_writable: cfg.script_writable,
        depends_on: cfg.depends_on.clone(),
        bindings: cfg.bindings.clone(),
        description: cfg.description.clone(),
    })
}

fn apply_override(
    variable: &mut VariableDef,
    over: &VariableOverrideCfg,
    pointer: &str,
) -> Result<()> {
    if let Some(data_type) = over.data_type {
        variable.data_type = data_type;
        if let Some(default) = &over.default {
            variable.default = Some(
                default
                    .clone()
                    .into_value(data_type, &format!("{pointer}/default"))?,
            );
        } else if let Some(default) = &variable.default {
            variable.default = Some(default.coerce_to(data_type, &format!("{pointer}/default"))?);
        }
    }
    if let Some(kind) = over.kind {
        variable.kind = kind;
    }
    if let Some(access) = over.access {
        variable.access = access;
    }
    if let Some(owner) = over.owner {
        variable.owner = owner;
        if owner != Owner::Source && over.source.is_none() {
            variable.source = None;
        }
    }
    if let Some(group) = &over.group {
        variable.group = Some(group.clone());
    }
    if let Some(unit) = &over.unit {
        variable.unit = Some(unit.clone());
    }
    if let Some(range) = over.range {
        variable.range = Some(range);
    }
    if let Some(precision) = over.precision {
        variable.precision = Some(precision);
    }
    if let Some(interval_ms) = over.interval_ms {
        variable.interval_ms = Some(interval_ms);
    }
    if let Some(enum_values) = &over.enum_values {
        variable.enum_values = enum_values.clone();
    }
    if let Some(default) = &over.default {
        variable.default = Some(
            default
                .clone()
                .into_value(variable.data_type, &format!("{pointer}/default"))?,
        );
    }
    if let Some(source) = &over.source {
        variable.source = Some(source.clone());
    }
    if let Some(script_override) = over.script_override {
        variable.script_override = script_override;
    }
    if let Some(script_writable) = over.script_writable {
        variable.script_writable = script_writable;
    }
    if let Some(depends_on) = &over.depends_on {
        variable.depends_on = depends_on.clone();
    }
    if let Some(bindings) = &over.bindings {
        variable.bindings = merge_bindings(&variable.bindings, bindings);
    }
    if let Some(description) = &over.description {
        variable.description = Some(description.clone());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bare_plant_filename_uses_current_directory_as_base() {
        let path = Path::new("plant.yaml");
        let base = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        assert_eq!(base, Path::new("."));
        assert_eq!(
            Path::new("examples/plant.yaml").parent(),
            Some(Path::new("examples"))
        );
    }
}
