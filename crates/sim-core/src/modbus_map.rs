use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde::{Deserialize, Serialize};

use crate::bindings::merge_bindings;
use crate::error::{Error, Result, ValidationError};
use crate::model::Device;
use crate::value::DataType;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PointKind {
    Coil,
    DiscreteInput,
    HoldingRegister,
    InputRegister,
}

impl PointKind {
    pub fn is_bit(self) -> bool {
        matches!(self, Self::Coil | Self::DiscreteInput)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ByteOrder {
    #[default]
    #[serde(rename = "ab_cd")]
    AbCd,
    #[serde(rename = "cd_ab")]
    CdAb,
    #[serde(rename = "ba_dc")]
    BaDc,
    #[serde(rename = "dc_ba")]
    DcBa,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ModbusDataType {
    Bool,
    I16,
    U16,
    I32,
    U32,
    F32,
}

impl ModbusDataType {
    pub fn from_model(ty: DataType, pointer: &str) -> Result<Self> {
        match ty {
            DataType::Bool => Ok(Self::Bool),
            DataType::I16 => Ok(Self::I16),
            DataType::U16 => Ok(Self::U16),
            DataType::I32 => Ok(Self::I32),
            DataType::U32 => Ok(Self::U32),
            DataType::F32 => Ok(Self::F32),
            other => Err(Error::Validation(ValidationError::new(
                pointer,
                format!("{} cannot be mapped to Modbus", other.as_str()),
            ))),
        }
    }

    pub fn width(self) -> u32 {
        match self {
            Self::Bool | Self::I16 | Self::U16 => 1,
            Self::I32 | Self::U32 | Self::F32 => 2,
        }
    }
}

fn model_data_type(dt: ModbusDataType) -> DataType {
    match dt {
        ModbusDataType::Bool => DataType::Bool,
        ModbusDataType::I16 => DataType::I16,
        ModbusDataType::U16 => DataType::U16,
        ModbusDataType::I32 => DataType::I32,
        ModbusDataType::U32 => DataType::U32,
        ModbusDataType::F32 => DataType::F32,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModbusBindingCfg {
    pub unit_id: Option<u8>,
    #[serde(default)]
    pub blocks: BTreeMap<PointKind, ModbusBlockCfg>,
    pub kind: Option<PointKind>,
    pub address: Option<u16>,
    #[serde(rename = "type")]
    pub data_type: Option<ModbusDataType>,
    pub byte_order: Option<ByteOrder>,
    pub scale: Option<f64>,
    pub offset: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModbusBlockCfg {
    pub base: u16,
    pub size: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ModbusPoint {
    pub device: String,
    pub variable: String,
    pub unit_id: u8,
    pub kind: PointKind,
    pub address: u16,
    pub data_type: ModbusDataType,
    pub byte_order: ByteOrder,
    pub scale: f64,
    pub offset: f64,
}

/// Every Modbus data type is at most one 32-bit word (two registers).
const MAX_POINT_WIDTH: u32 = 2;

type UsedRanges = BTreeMap<u32, u32>;

#[derive(Debug, Clone, Default)]
pub struct ModbusMap {
    pub points: Vec<ModbusPoint>,
    index: HashMap<(u8, PointKind, u16), usize>,
    /// Per-(unit, kind) point indices sorted by address, so a register read
    /// only visits the points inside its window instead of every point.
    by_unit_kind: HashMap<(u8, PointKind), Vec<usize>>,
}

enum Pending {
    Point(ModbusPoint),
    Auto(AutoCandidate),
}

struct AutoCandidate {
    pointer: String,
    device: String,
    variable: String,
    unit_id: u8,
    kind: PointKind,
    data_type: ModbusDataType,
    byte_order: ByteOrder,
    scale: f64,
    offset: f64,
    block: Option<(u16, u32)>,
}

impl ModbusMap {
    pub fn build(
        devices: &BTreeMap<String, Device>,
        selected: Option<&BTreeSet<String>>,
    ) -> Result<Self> {
        let mut used: BTreeMap<(u8, PointKind), UsedRanges> = BTreeMap::new();
        let mut pending: Vec<Pending> = Vec::new();

        for device in devices.values().filter(|device| {
            device.enabled && selected.is_none_or(|selected| selected.contains(&device.id))
        }) {
            for variable in &device.variables {
                let pointer = format!("/devices/{}/variables/{}", device.id, variable.id);
                let merged = merge_bindings(&device.bindings, &variable.bindings);
                let Some(modbus) = merged.get("modbus") else {
                    continue;
                };
                reject_variable_unit_id(variable, &pointer)?;

                let cfg: ModbusBindingCfg =
                    serde_yaml::from_value(modbus.clone()).map_err(|error| {
                        Error::Validation(ValidationError::new(
                            pointer.clone(),
                            format!("invalid modbus binding: {error}"),
                        ))
                    })?;
                let kind = cfg.kind.ok_or_else(|| {
                    ValidationError::new(pointer.clone(), "modbus binding requires kind")
                })?;
                if kind.is_bit() && variable.data_type != DataType::Bool {
                    return Err(ValidationError::new(
                        pointer,
                        "coil/discrete_input variables must be bool",
                    )
                    .into());
                }
                let data_type = match cfg.data_type {
                    Some(binding_type) => {
                        if model_data_type(binding_type) != variable.data_type {
                            return Err(ValidationError::new(
                                pointer,
                                format!(
                                    "binding type {binding_type:?} does not match variable type {}",
                                    variable.data_type.as_str()
                                ),
                            )
                            .into());
                        }
                        binding_type
                    }
                    None => ModbusDataType::from_model(variable.data_type, &pointer)?,
                };
                if kind.is_bit() && data_type != ModbusDataType::Bool {
                    return Err(ValidationError::new(
                        pointer,
                        "coil/discrete_input binding type must be bool",
                    )
                    .into());
                }

                let unit_id = cfg.unit_id.unwrap_or(1);
                let block = cfg.blocks.get(&kind).map(|block| {
                    let end = u32::from(block.base) + block.size;
                    if end > 65536 {
                        Err(ValidationError::new(
                            pointer.clone(),
                            "modbus block exceeds 65536 address units",
                        ))
                    } else {
                        Ok((block.base, block.size))
                    }
                });
                let block = match block {
                    Some(Ok(block)) => Some(block),
                    Some(Err(error)) => return Err(error.into()),
                    None => None,
                };
                let base = block.map(|(base, _)| base);
                let width = data_type.width();

                if let Some(relative) = cfg.address {
                    let absolute = u32::from(base.unwrap_or(0)) + u32::from(relative);
                    if absolute + width > 65536 {
                        return Err(ValidationError::new(pointer, "modbus address overflow").into());
                    }
                    if let Some((_, size)) = block {
                        if u32::from(relative) + width > size {
                            return Err(ValidationError::new(
                                pointer,
                                "explicit address outside modbus block",
                            )
                            .into());
                        }
                    }
                    let address = absolute as u16;
                    reserve(&mut used, unit_id, kind, absolute, width, &pointer)?;
                    pending.push(Pending::Point(ModbusPoint {
                        device: device.id.clone(),
                        variable: variable.id.clone(),
                        unit_id,
                        kind,
                        address,
                        data_type,
                        byte_order: cfg.byte_order.unwrap_or_default(),
                        scale: cfg.scale.unwrap_or(1.0),
                        offset: cfg.offset.unwrap_or(0.0),
                    }));
                } else {
                    pending.push(Pending::Auto(AutoCandidate {
                        pointer,
                        device: device.id.clone(),
                        variable: variable.id.clone(),
                        unit_id,
                        kind,
                        data_type,
                        byte_order: cfg.byte_order.unwrap_or_default(),
                        scale: cfg.scale.unwrap_or(1.0),
                        offset: cfg.offset.unwrap_or(0.0),
                        block,
                    }));
                }
            }
        }

        // Explicit addresses are reserved during collection. Auto addresses are
        // allocated now, in declaration order, into the remaining gaps.
        let mut points = Vec::with_capacity(pending.len());
        for item in pending {
            match item {
                Pending::Point(point) => points.push(point),
                Pending::Auto(candidate) => {
                    let address = allocate(
                        &mut used,
                        candidate.unit_id,
                        candidate.kind,
                        candidate.block,
                        candidate.data_type.width(),
                        &candidate.pointer,
                    )?;
                    points.push(ModbusPoint {
                        device: candidate.device,
                        variable: candidate.variable,
                        unit_id: candidate.unit_id,
                        kind: candidate.kind,
                        address,
                        data_type: candidate.data_type,
                        byte_order: candidate.byte_order,
                        scale: candidate.scale,
                        offset: candidate.offset,
                    });
                }
            }
        }

        let mut map = Self::default();
        for point in points {
            let key = (point.unit_id, point.kind, point.address);
            if map.index.insert(key, map.points.len()).is_some() {
                return Err(ValidationError::new(
                    format!("/devices/{}/variables/{}", point.device, point.variable),
                    "duplicate modbus address",
                )
                .into());
            }
            map.points.push(point);
        }
        let mut by_unit_kind: HashMap<(u8, PointKind), Vec<usize>> = HashMap::new();
        for (index, point) in map.points.iter().enumerate() {
            by_unit_kind
                .entry((point.unit_id, point.kind))
                .or_default()
                .push(index);
        }
        for indices in by_unit_kind.values_mut() {
            indices.sort_by_key(|&index| map.points[index].address);
        }
        map.by_unit_kind = by_unit_kind;
        Ok(map)
    }

    pub fn get(&self, unit_id: u8, kind: PointKind, address: u16) -> Option<&ModbusPoint> {
        self.index
            .get(&(unit_id, kind, address))
            .and_then(|index| self.points.get(*index))
    }

    /// Points of `(unit_id, kind)` whose register window intersects
    /// `[start, end)`. Callers walk only these instead of scanning the map.
    pub fn overlapping(
        &self,
        unit_id: u8,
        kind: PointKind,
        start: u32,
        end: u32,
    ) -> impl Iterator<Item = &ModbusPoint> {
        let indices = self
            .by_unit_kind
            .get(&(unit_id, kind))
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let points = &self.points;
        let first = indices
            .partition_point(|&index| u32::from(points[index].address) + MAX_POINT_WIDTH <= start);
        indices[first..]
            .iter()
            .map(move |&index| &points[index])
            .take_while(move |point| u32::from(point.address) < end)
    }

    pub fn for_device<'a>(&'a self, device: &'a str) -> impl Iterator<Item = &'a ModbusPoint> + 'a {
        self.points
            .iter()
            .filter(move |point| point.device == device)
    }
}

fn reject_variable_unit_id(variable: &crate::model::VariableDef, pointer: &str) -> Result<()> {
    let Some(modbus) = variable.bindings.get("modbus") else {
        return Ok(());
    };
    let Some(map) = modbus.as_mapping() else {
        return Ok(());
    };
    if map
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

fn reserve(
    used: &mut BTreeMap<(u8, PointKind), UsedRanges>,
    unit_id: u8,
    kind: PointKind,
    start: u32,
    width: u32,
    pointer: &str,
) -> Result<()> {
    let end = start + width;
    if end > 65536 {
        return Err(ValidationError::new(pointer, "modbus address overflow").into());
    }
    let ranges = used.entry((unit_id, kind)).or_default();
    let previous = ranges
        .range(..=start)
        .next_back()
        .map(|(&start, &end)| (start, end));
    if let Some((_, existing_end)) = previous {
        if existing_end > start {
            return Err(
                ValidationError::new(pointer, "modbus address overlaps another point").into(),
            );
        }
    }
    let next = ranges
        .range(start..)
        .next()
        .map(|(&start, &end)| (start, end));
    if let Some((existing_start, _)) = next {
        if existing_start < end {
            return Err(
                ValidationError::new(pointer, "modbus address overlaps another point").into(),
            );
        }
    }
    let merge_previous = previous.filter(|&(_, existing_end)| existing_end == start);
    let merge_next = next.filter(|&(existing_start, _)| existing_start == end);
    if let Some((existing_start, _)) = merge_previous {
        ranges.remove(&existing_start);
    }
    if let Some((existing_start, _)) = merge_next {
        ranges.remove(&existing_start);
    }
    let merged_start = merge_previous
        .map(|(existing_start, _)| existing_start)
        .unwrap_or(start);
    let merged_end = merge_next
        .map(|(_, existing_end)| existing_end)
        .unwrap_or(end);
    ranges.insert(merged_start, merged_end);
    Ok(())
}

fn allocate(
    used: &mut BTreeMap<(u8, PointKind), UsedRanges>,
    unit_id: u8,
    kind: PointKind,
    block: Option<(u16, u32)>,
    width: u32,
    pointer: &str,
) -> Result<u16> {
    let (base, size) = block.unwrap_or((0, 65536));
    let end = u32::from(base) + size;
    if end > 65536 {
        return Err(ValidationError::new(pointer, "modbus block exceeds 65536").into());
    }
    let candidate = {
        let ranges = used.entry((unit_id, kind)).or_default();
        let mut candidate = u32::from(base);
        while candidate + width <= end {
            if let Some(&existing_end) = ranges.range(..=candidate).next_back().map(|(_, end)| end)
            {
                if existing_end > candidate {
                    candidate = existing_end;
                    continue;
                }
            }
            let next = ranges
                .range(candidate..)
                .next()
                .map(|(&start, &end)| (start, end));
            if let Some((existing_start, existing_end)) = next {
                if existing_start < candidate + width {
                    candidate = existing_end;
                    continue;
                }
            }
            break;
        }
        if candidate + width > end {
            return Err(ValidationError::new(pointer, "no free address in modbus block").into());
        }
        candidate
    };
    reserve(used, unit_id, kind, candidate, width, pointer)?;
    Ok(candidate as u16)
}
