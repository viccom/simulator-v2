use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result, ValidationError};
use crate::model::Device;
use crate::value::DataType;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Iec104Access {
    #[default]
    Read,
    ReadWrite,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Iec104TypeId {
    #[serde(rename = "m_sp_na_1")]
    MSpNa1,
    #[serde(rename = "m_dp_na_1")]
    MDpNa1,
    #[serde(rename = "m_st_na_1")]
    MStNa1,
    #[serde(rename = "m_bo_na_1")]
    MBoNa1,
    #[serde(rename = "m_me_na_1")]
    MMeNa1,
    #[serde(rename = "m_me_nb_1")]
    MMeNb1,
    #[serde(rename = "m_me_nc_1")]
    MMeNc1,
}

impl Iec104TypeId {
    pub const fn id(self) -> u8 {
        match self {
            Self::MSpNa1 => 1,
            Self::MDpNa1 => 3,
            Self::MStNa1 => 5,
            Self::MBoNa1 => 7,
            Self::MMeNa1 => 9,
            Self::MMeNb1 => 11,
            Self::MMeNc1 => 13,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Iec104BindingCfg {
    pub ca: Option<u16>,
    pub ioa_base: Option<u32>,
    pub ioa: Option<u32>,
    pub asdu_type: Option<Iec104TypeId>,
    pub access: Option<Iec104Access>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Iec104Point {
    pub device: String,
    pub variable: String,
    pub data_type: DataType,
    pub ca: u16,
    pub ioa: u32,
    pub ti: u8,
    pub writable: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Iec104Map {
    pub points: Vec<Iec104Point>,
    index: HashMap<(u16, u32), usize>,
}

impl Iec104Map {
    pub fn build(
        devices: &BTreeMap<String, Device>,
        selected: Option<&BTreeSet<String>>,
    ) -> Result<Self> {
        let mut used: BTreeMap<u16, Vec<(u32, u32)>> = BTreeMap::new();
        let mut next_auto: BTreeMap<u16, u32> = BTreeMap::new();
        let mut points = Vec::new();
        for device in devices.values().filter(|device| {
            device.enabled && selected.is_none_or(|selected| selected.contains(&device.id))
        }) {
            for variable in &device.variables {
                let pointer = format!("/devices/{}/variables/{}", device.id, variable.id);
                let Some(value) = variable.bindings.get("iec104") else {
                    continue;
                };
                let cfg: Iec104BindingCfg =
                    serde_yaml::from_value(value.clone()).map_err(|error| {
                        Error::Validation(ValidationError::new(
                            pointer.clone(),
                            format!("invalid iec104 binding: {error}"),
                        ))
                    })?;
                if cfg.ca.is_some() {
                    return Err(ValidationError::new(
                        pointer,
                        "ca is only allowed at device-level bindings.iec104",
                    )
                    .into());
                }
                let ca = device_binding_ca(device, &pointer)?;
                let base = device_binding_base(device, &pointer)?;
                let ioa = match cfg.ioa {
                    Some(ioa) => ioa,
                    None => allocate(&mut used, &mut next_auto, ca, base, &pointer)?,
                };
                if ioa == 0 || ioa > 0x00FF_FFFF {
                    return Err(ValidationError::new(
                        pointer,
                        "iec104 ioa must be in 1..=16777215",
                    )
                    .into());
                }
                reserve(&mut used, ca, ioa, &pointer)?;
                let ti = match cfg.asdu_type {
                    Some(asdu_type) => asdu_type.id(),
                    None => default_ti(variable.data_type)
                        .ok_or_else(|| no_monitor_type("iec104", variable.data_type, &pointer))?,
                };
                validate_ti(ti, variable.data_type, &pointer)?;
                points.push(Iec104Point {
                    device: device.id.clone(),
                    variable: variable.id.clone(),
                    data_type: variable.data_type,
                    ca,
                    ioa,
                    ti,
                    writable: cfg.access == Some(Iec104Access::ReadWrite),
                });
            }
        }
        let mut map = Self::default();
        for point in points {
            let key = (point.ca, point.ioa);
            if map.index.insert(key, map.points.len()).is_some() {
                return Err(ValidationError::new(
                    format!("/devices/{}/variables/{}", point.device, point.variable),
                    "duplicate iec104 ca/ioa",
                )
                .into());
            }
            map.points.push(point);
        }
        Ok(map)
    }

    /// Common addresses this projection actually serves. A 104 slave answers
    /// an ASDU for any other CA with the unknown-CA pseudo cause instead of
    /// pretending the object exists (same gate the 101 face applies).
    #[must_use]
    pub fn has_ca(&self, ca: u16) -> bool {
        self.points.iter().any(|point| point.ca == ca)
    }

    pub fn get(&self, ca: u16, ioa: u32) -> Option<&Iec104Point> {
        self.index
            .get(&(ca, ioa))
            .and_then(|index| self.points.get(*index))
    }
}

fn device_binding_ca(device: &Device, pointer: &str) -> Result<u16> {
    let Some(value) = device.bindings.get("iec104") else {
        return Ok(1);
    };
    let cfg: Iec104BindingCfg = serde_yaml::from_value(value.clone()).map_err(|error| {
        Error::Validation(ValidationError::new(
            pointer.to_string(),
            format!("invalid device iec104 binding: {error}"),
        ))
    })?;
    Ok(cfg.ca.unwrap_or(1))
}

fn device_binding_base(device: &Device, pointer: &str) -> Result<u32> {
    let Some(value) = device.bindings.get("iec104") else {
        return Ok(1);
    };
    let cfg: Iec104BindingCfg = serde_yaml::from_value(value.clone()).map_err(|error| {
        Error::Validation(ValidationError::new(
            pointer.to_string(),
            format!("invalid device iec104 binding: {error}"),
        ))
    })?;
    Ok(cfg.ioa_base.unwrap_or(1).max(1))
}

/// Default monitor type for a variable. `None` means the protocol has no
/// representation for the data type at all (see [`no_monitor_type`]), which is
/// a load-time error rather than a silent 0.0 on the wire.
fn default_ti(data_type: DataType) -> Option<u8> {
    match data_type {
        DataType::Bool => Some(1),
        DataType::Bytes => Some(7),
        DataType::String | DataType::Timestamp => None,
        _ => Some(13),
    }
}

fn no_monitor_type(protocol: &str, data_type: DataType, pointer: &str) -> Error {
    let detail = match data_type {
        DataType::String => {
            "has no string type in the monitor direction; model the value as bytes \
             (m_bo_na_1, up to 4 octets) or drop this binding"
        }
        DataType::Timestamp => {
            "has no standalone timestamp value type; CP56Time2a only tags TI 30..=40, \
             which this server does not implement"
        }
        _ => "has no monitor type for this data type",
    };
    ValidationError::new(pointer.to_string(), format!("{protocol} {detail}")).into()
}

fn validate_ti(ti: u8, data_type: DataType, pointer: &str) -> Result<()> {
    let valid = match ti {
        1 => matches!(data_type, DataType::Bool),
        3 => matches!(data_type, DataType::Bool | DataType::U16),
        5 | 9 | 11 | 13 => data_type.is_numeric(),
        7 => matches!(data_type, DataType::U32 | DataType::I32 | DataType::Bytes),
        _ => false,
    };
    if valid {
        Ok(())
    } else {
        Err(ValidationError::new(
            pointer.to_string(),
            format!(
                "iec104 type id {ti} is not compatible with {}",
                data_type.as_str()
            ),
        )
        .into())
    }
}

fn reserve(
    used: &mut BTreeMap<u16, Vec<(u32, u32)>>,
    ca: u16,
    ioa: u32,
    pointer: &str,
) -> Result<()> {
    let ranges = used.entry(ca).or_default();
    if ranges
        .iter()
        .any(|(start, end)| *start <= ioa && ioa < *end)
    {
        return Err(ValidationError::new(pointer.to_string(), "duplicate iec104 ioa").into());
    }
    ranges.push((ioa, ioa + 1));
    ranges.sort_by_key(|range| range.0);
    Ok(())
}

fn allocate(
    used: &mut BTreeMap<u16, Vec<(u32, u32)>>,
    next_auto: &mut BTreeMap<u16, u32>,
    ca: u16,
    base: u32,
    pointer: &str,
) -> Result<u32> {
    let mut candidate = (*next_auto.get(&ca).unwrap_or(&base)).max(base);
    loop {
        if candidate == 0 || candidate > 0x00FF_FFFF {
            return Err(ValidationError::new(pointer.to_string(), "no free iec104 ioa").into());
        }
        let occupied = used.get(&ca).is_some_and(|ranges| {
            ranges
                .iter()
                .any(|(start, end)| *start <= candidate && candidate < *end)
        });
        if !occupied {
            next_auto.insert(ca, candidate + 1);
            return Ok(candidate);
        }
        candidate += 1;
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use crate::error::Result;
    use crate::model::Model;

    /// Load one client-owned variable so non-numeric data types can exist
    /// without a source (numeric sources refuse them by design).
    fn load_variable(data_type: &str, variable_bindings: &str) -> Result<Model> {
        let dir = std::env::temp_dir().join(format!(
            "sim-core-iec104-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("plant.yaml");
        fs::write(
            &path,
            format!(
                r#"
version: 1
plant: {{ id: iec104-types }}
simulation: {{ tick_ms: 10, clock: virtual, epoch_ms: 0 }}
rest: {{ enabled: false }}
device_types:
  bench:
    variables:
      - {{ id: v, type: {data_type}, kind: measurement, access: RW, owner: client,
          bindings: {{ iec104: {variable_bindings} }} }}
devices:
  - {{ id: dev1, type: bench, bindings: {{ iec104: {{ ca: 1, ioa_base: 1 }} }} }}
"#
            ),
        )
        .unwrap();
        let model = Model::load(&path);
        let _ = fs::remove_dir_all(dir);
        model
    }

    #[test]
    fn bytes_default_to_the_bitstring_type() {
        let model = load_variable("bytes", "{ ioa: 9 }").expect("bytes are projectable");
        let map = model.iec104.values().next().expect("projection");
        assert_eq!(map.points[0].ti, 7, "bytes default to M_BO_NA_1");
        assert_eq!(map.points[0].ioa, 9);
    }

    #[test]
    fn double_point_accepts_bool_and_raw_u16_dpi() {
        assert!(
            load_variable("bool", "{ ioa: 31, asdu_type: m_dp_na_1 }").is_ok(),
            "bool is the natural DPI representation"
        );
        let model = load_variable("u16", "{ ioa: 32, asdu_type: m_dp_na_1 }")
            .expect("u16 carries the raw DPI 0..3 used by v1/rs-iot");
        let map = model.iec104.values().next().expect("projection");
        assert_eq!(map.points[0].ti, 3);
        assert!(
            load_variable("f32", "{ ioa: 33, asdu_type: m_dp_na_1 }").is_err(),
            "a float cannot be a double-point state"
        );
    }

    #[test]
    fn bitstring_accepts_bytes_and_32_bit_integers_only() {
        assert!(
            load_variable("bytes", "{ ioa: 9, asdu_type: m_bo_na_1 }").is_ok(),
            "explicit m_bo_na_1 on bytes stays valid"
        );
        assert!(
            load_variable("u16", "{ ioa: 9, asdu_type: m_bo_na_1 }").is_err(),
            "a 16-bit integer cannot fill a 32-bit bitstring"
        );
    }

    #[test]
    fn string_has_no_monitor_type() {
        let error = load_variable("string", "{ ioa: 9 }").expect_err("must be rejected");
        let text = format!("{error}");
        assert!(text.contains("string"), "message names the type: {text}");
        assert!(
            text.contains("no string type"),
            "message explains the protocol limit: {text}"
        );
    }

    #[test]
    fn timestamp_has_no_standalone_value_type() {
        let error = load_variable("timestamp", "{ ioa: 9 }").expect_err("must be rejected");
        let text = format!("{error}");
        assert!(text.contains("timestamp"), "message names the type: {text}");
        assert!(
            text.contains("CP56Time2a"),
            "message points at the only time representation: {text}"
        );
    }

    #[test]
    fn numeric_defaults_stay_short_float() {
        let model = load_variable("f32", "{ ioa: 9 }").expect("f32 is projectable");
        let map = model.iec104.values().next().expect("projection");
        assert_eq!(map.points[0].ti, 13, "f32 still defaults to M_ME_NC_1");
    }
}
