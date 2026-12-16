//! IEC 60870-5-101 projection: the same CA/IOA/TI semantics as
//! [`crate::iec104_map`] laid out for the 101 header widths.
//!
//! 101 and 104 share the application layer, so a point's ASDU type and access
//! are decided by the identical rules (see [`Iec104TypeId`] / [`Iec104Access`]).
//! What differs is the address space: 101 carries a **one-byte** common address
//! and its own information-object addresses, so `bindings.iec101` is a separate
//! key with a separate allocation — exactly the v1 stance, where one point could
//! be visible on both companions under unrelated IOAs.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result, ValidationError};
use crate::iec104_map::{Iec104Access, Iec104TypeId};
use crate::model::Device;
use crate::value::DataType;

/// Common address every device uses when its binding does not name one.
pub const DEFAULT_CA: u8 = 1;
/// The 101 global-broadcast CA. A slave configured *as* the broadcast would
/// answer every broadcast on the wire, so it is refused (same ruling as v1).
pub const BROADCAST_CA: u8 = 255;

/// ASDU type / access vocabulary alias for 101 bindings.
///
/// The type identifiers are defined by the shared application layer, so 101
/// reuses the 104 enumeration rather than mirroring its variants.
pub type Iec101TypeId = Iec104TypeId;
/// Access alias for 101 bindings.
pub type Iec101Access = Iec104Access;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Iec101BindingCfg {
    pub ca: Option<u8>,
    pub ioa_base: Option<u32>,
    pub ioa: Option<u32>,
    pub asdu_type: Option<Iec101TypeId>,
    pub access: Option<Iec101Access>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Iec101Point {
    pub device: String,
    pub variable: String,
    pub data_type: DataType,
    pub ca: u8,
    pub ioa: u32,
    pub ti: u8,
    pub writable: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Iec101Map {
    pub points: Vec<Iec101Point>,
    index: HashMap<(u8, u32), usize>,
}

impl Iec101Map {
    pub fn build(
        devices: &BTreeMap<String, Device>,
        selected: Option<&BTreeSet<String>>,
    ) -> Result<Self> {
        let mut used: BTreeMap<u8, Vec<(u32, u32)>> = BTreeMap::new();
        let mut next_auto: BTreeMap<u8, u32> = BTreeMap::new();
        let mut points = Vec::new();
        for device in devices.values().filter(|device| {
            device.enabled && selected.is_none_or(|selected| selected.contains(&device.id))
        }) {
            let device_pointer = format!("/devices/{}", device.id);
            let device_cfg = device_binding(device, &device_pointer)?;
            let ca = device_cfg.ca.unwrap_or(DEFAULT_CA);
            if ca == BROADCAST_CA {
                return Err(ValidationError::new(
                    device_pointer,
                    "iec101 ca must not be 255 (the 101 broadcast address; a slave cannot be the broadcast)",
                )
                .into());
            }
            let base = device_cfg.ioa_base.unwrap_or(1).max(1);
            for variable in &device.variables {
                let pointer = format!("/devices/{}/variables/{}", device.id, variable.id);
                let Some(value) = variable.bindings.get("iec101") else {
                    continue;
                };
                let cfg: Iec101BindingCfg =
                    serde_yaml::from_value(value.clone()).map_err(|error| {
                        Error::Validation(ValidationError::new(
                            pointer.clone(),
                            format!("invalid iec101 binding: {error}"),
                        ))
                    })?;
                if cfg.ca.is_some() {
                    return Err(ValidationError::new(
                        pointer,
                        "ca is only allowed at device-level bindings.iec101",
                    )
                    .into());
                }
                let ioa = match cfg.ioa {
                    Some(ioa) => ioa,
                    None => allocate(&mut used, &mut next_auto, ca, base, &pointer)?,
                };
                if ioa == 0 || ioa > 0x00FF_FFFF {
                    return Err(ValidationError::new(
                        pointer,
                        "iec101 ioa must be in 1..=16777215",
                    )
                    .into());
                }
                reserve(&mut used, ca, ioa, &pointer)?;
                let ti = match cfg.asdu_type {
                    Some(asdu_type) => asdu_type.id(),
                    None => default_ti(variable.data_type)
                        .ok_or_else(|| no_monitor_type("iec101", variable.data_type, &pointer))?,
                };
                validate_ti(ti, variable.data_type, &pointer)?;
                points.push(Iec101Point {
                    device: device.id.clone(),
                    variable: variable.id.clone(),
                    data_type: variable.data_type,
                    ca,
                    ioa,
                    ti,
                    writable: cfg.access == Some(Iec101Access::ReadWrite),
                });
            }
        }
        let mut map = Self::default();
        for point in points {
            let key = (point.ca, point.ioa);
            if map.index.insert(key, map.points.len()).is_some() {
                return Err(ValidationError::new(
                    format!("/devices/{}/variables/{}", point.device, point.variable),
                    "duplicate iec101 ca/ioa",
                )
                .into());
            }
            map.points.push(point);
        }
        Ok(map)
    }

    pub fn get(&self, ca: u8, ioa: u32) -> Option<&Iec101Point> {
        self.index
            .get(&(ca, ioa))
            .and_then(|index| self.points.get(*index))
    }

    /// Common addresses this projection exposes. The session uses this to
    /// answer a foreign CA with the unknown-CA pseudo cause instead of
    /// interpreting the body against someone else's point table.
    #[must_use]
    pub fn addresses(&self) -> BTreeSet<u8> {
        self.points.iter().map(|point| point.ca).collect()
    }
}

fn device_binding(device: &Device, pointer: &str) -> Result<Iec101BindingCfg> {
    let Some(value) = device.bindings.get("iec101") else {
        return Ok(Iec101BindingCfg {
            ca: None,
            ioa_base: None,
            ioa: None,
            asdu_type: None,
            access: None,
        });
    };
    serde_yaml::from_value(value.clone()).map_err(|error| {
        Error::Validation(ValidationError::new(
            pointer.to_string(),
            format!("invalid device iec101 binding: {error}"),
        ))
    })
}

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
                "iec101 type id {ti} is not compatible with {}",
                data_type.as_str()
            ),
        )
        .into())
    }
}

fn reserve(
    used: &mut BTreeMap<u8, Vec<(u32, u32)>>,
    ca: u8,
    ioa: u32,
    pointer: &str,
) -> Result<()> {
    let ranges = used.entry(ca).or_default();
    if ranges
        .iter()
        .any(|(start, end)| *start <= ioa && ioa < *end)
    {
        return Err(ValidationError::new(pointer.to_string(), "duplicate iec101 ioa").into());
    }
    ranges.push((ioa, ioa + 1));
    ranges.sort_by_key(|range| range.0);
    Ok(())
}

fn allocate(
    used: &mut BTreeMap<u8, Vec<(u32, u32)>>,
    next_auto: &mut BTreeMap<u8, u32>,
    ca: u8,
    base: u32,
    pointer: &str,
) -> Result<u32> {
    let mut candidate = (*next_auto.get(&ca).unwrap_or(&base)).max(base);
    loop {
        if candidate == 0 || candidate > 0x00FF_FFFF {
            return Err(ValidationError::new(pointer.to_string(), "no free iec101 ioa").into());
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

    /// Load a one-device plant whose device/variable bindings are supplied as
    /// two-space-indented YAML fragments, so each case stays about the
    /// projection rather than about the envelope.
    fn plant(device_bindings: &str, variable_bindings: &str, data_type: &str) -> Model {
        load(device_bindings, variable_bindings, data_type).expect("load")
    }

    fn load(device_bindings: &str, variable_bindings: &str, data_type: &str) -> Result<Model> {
        let default = if data_type == "bool" { "false" } else { "1" };
        let dir = std::env::temp_dir().join(format!(
            "sim-core-iec101-{}-{}",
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
plant: {{ id: iec101-bench }}
simulation: {{ tick_ms: 10, clock: virtual, epoch_ms: 0 }}
rest: {{ enabled: false }}
device_types:
  bench:
    variables:
      - {{ id: v, type: {data_type}, kind: measurement, access: R, owner: source,
          default: {default}, source: {{ constant: {{ value: {default} }} }},
          bindings: {{ iec101: {variable_bindings} }} }}
devices:
  - {{ id: dev1, type: bench, bindings: {{ iec101: {device_bindings} }} }}
"#
            ),
        )
        .unwrap();
        let model = Model::load(&path);
        let _ = fs::remove_dir_all(dir);
        model
    }

    #[test]
    fn ioa_allocates_per_ca_from_the_device_base() {
        let map = plant("{ ca: 2, ioa_base: 100 }", "{}", "f32")
            .iec101
            .values()
            .next()
            .expect("default projection")
            .clone();
        assert_eq!(map.points.len(), 1);
        assert_eq!(map.points[0].ca, 2);
        assert_eq!(map.points[0].ioa, 100);
        assert_eq!(map.points[0].ti, 13, "f32 defaults to M_ME_NC_1");
        assert!(!map.points[0].writable);
        assert_eq!(map.addresses().into_iter().collect::<Vec<_>>(), vec![2]);
    }

    #[test]
    fn bool_defaults_to_single_point_and_access_grants_write() {
        let map = plant("{}", "{ ioa: 7, access: read_write }", "bool")
            .iec101
            .values()
            .next()
            .expect("projection")
            .clone();
        assert_eq!(map.points[0].ca, 1, "CA defaults to 1");
        assert_eq!(map.points[0].ti, 1);
        assert!(map.points[0].writable);
        assert_eq!(map.get(1, 7).map(|p| p.variable.as_str()), Some("v"));
        assert!(map.get(2, 7).is_none(), "CA is part of the key");
    }

    #[test]
    fn double_point_accepts_bool_and_raw_u16_dpi() {
        let bool_map = plant("{}", "{ ioa: 31, asdu_type: m_dp_na_1 }", "bool");
        assert_eq!(bool_map.iec101.values().next().unwrap().points[0].ti, 3);
        let u16_map = plant("{}", "{ ioa: 32, asdu_type: m_dp_na_1 }", "u16");
        assert_eq!(u16_map.iec101.values().next().unwrap().points[0].ti, 3);
        assert!(
            load("{}", "{ ioa: 33, asdu_type: m_dp_na_1 }", "f32").is_err(),
            "a float cannot be a double-point state"
        );
    }

    #[test]
    fn variable_level_ca_and_bad_type_are_rejected() {
        let error = load("{}", "{ ca: 3 }", "f32").expect_err("variable-level ca");
        assert!(
            error.to_string().contains("only allowed at device-level"),
            "{error}"
        );

        // M_SP_NA_1 carries a single point, so it cannot describe an f32.
        let error = load("{}", "{ asdu_type: m_sp_na_1 }", "f32").expect_err("type mismatch");
        assert!(error.to_string().contains("not compatible"), "{error}");

        // An unknown key in the binding is a schema-visible mistake, not a typo
        // that silently drops the mapping.
        let error = load("{}", "{ ioa: 5, acceas: read_write }", "f32").expect_err("typo");
        assert!(
            error.to_string().contains("invalid iec101 binding"),
            "{error}"
        );
    }

    #[test]
    fn duplicate_ioa_is_rejected() {
        // Same IOA twice inside one device: the second allocation must collide
        // rather than silently alias two points to one address.
        let dir = std::env::temp_dir().join(format!("sim-core-iec101-dup-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("plant.yaml");
        fs::write(
            &path,
            r#"
version: 1
plant: { id: iec101-bench }
simulation: { tick_ms: 10, clock: virtual, epoch_ms: 0 }
rest: { enabled: false }
device_types:
  bench:
    variables:
      - { id: a, type: f32, kind: measurement, access: R, owner: source, default: 1,
          source: { constant: { value: 1 } }, bindings: { iec101: { ioa: 5 } } }
      - { id: b, type: f32, kind: measurement, access: R, owner: source, default: 1,
          source: { constant: { value: 1 } }, bindings: { iec101: { ioa: 5 } } }
devices:
  - { id: dev1, type: bench }
"#,
        )
        .unwrap();
        let error = Model::load(&path).expect_err("duplicate ioa");
        let _ = fs::remove_dir_all(dir);
        assert!(
            error.to_string().contains("duplicate iec101 ioa"),
            "{error}"
        );
    }

    #[test]
    fn iec101_is_an_address_space_independent_of_iec104() {
        // A point mapped only for 101 must not appear in the 104 map even though
        // both use the same TI vocabulary. Per-driver-instance scoping is in m1.rs.
        let loaded = plant("{ ca: 3 }", "{ ioa: 21 }", "f32");
        let iec101 = loaded.iec101_map("__default__").expect("101 projection");
        assert_eq!(iec101.points[0].ioa, 21);
        assert!(
            loaded
                .iec104_map("__default__")
                .expect("104 projection")
                .points
                .is_empty(),
            "an iec101-only binding must not appear in the 104 map"
        );
    }

    /// Client-owned helper for data types numeric sources refuse.
    fn load_variable(data_type: &str, variable_bindings: &str) -> Result<Model> {
        let dir = std::env::temp_dir().join(format!(
            "sim-core-iec101-types-{}-{}",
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
plant: {{ id: iec101-types }}
simulation: {{ tick_ms: 10, clock: virtual, epoch_ms: 0 }}
rest: {{ enabled: false }}
device_types:
  bench:
    variables:
      - {{ id: v, type: {data_type}, kind: measurement, access: RW, owner: client,
          bindings: {{ iec101: {variable_bindings} }} }}
devices:
  - {{ id: dev1, type: bench, bindings: {{ iec101: {{ ca: 1, ioa_base: 1 }} }} }}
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
        let map = model.iec101.values().next().expect("projection");
        assert_eq!(map.points[0].ti, 7, "bytes default to M_BO_NA_1");
    }

    #[test]
    fn string_and_timestamp_have_no_monitor_type() {
        let string = format!(
            "{}",
            load_variable("string", "{ ioa: 9 }").expect_err("string must be rejected")
        );
        assert!(string.contains("no string type"), "{string}");
        let timestamp = format!(
            "{}",
            load_variable("timestamp", "{ ioa: 9 }").expect_err("timestamp must be rejected")
        );
        assert!(timestamp.contains("CP56Time2a"), "{timestamp}");
    }
}
