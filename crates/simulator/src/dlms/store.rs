// Adapted from the simulator v1 project (MIT OR Apache-2.0) Copyright (c) 2026 viccom — /home/ncpe/iot-git/simulator

//! COSEM object store backed by the shared point table.
//!
//! The DLMS framework owns associations, authentication, ciphering and
//! framing; this file answers only the three protocol-independent
//! questions: what an attribute holds, what may be written, and what
//! access the association has. Values are resolved from the **current**
//! `SimulationState` on every access, so a model swap is picked up without a
//! sync task or a reload signal.
//!
//! Missing points never panic: the first access logs one warning and the object
//! reads `Data::Null`. Unlike v1 this store keeps **no** memory of a point's
//! last known type, so a point that has gone away reads `Null` rather than a
//! typed zero. v1 could remember one because its point table is mutated in
//! place under a running server; v2 swaps one immutable `Model` for another, so
//! the deleted variable's type is not derivable from anything the store holds.
//! Guessing a type would misreport the object's shape on the wire, so `Null`
//! ("no value available") is the honest answer — and it still never serves a
//! stale value. See `dlms_lifecycle`.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use dlms_cosem_kit::axdr::Data;
use dlms_cosem_kit::codec::{Encode, Writer};
use dlms_cosem_kit::cosem::{AttributeAccess, MethodAccess};
use dlms_cosem_kit::obis::Obis;
use dlms_cosem_kit::server::{AuditEvent, ObjectStore, StoreResult};
use dlms_cosem_kit::xdlms::{ActionResult, DataAccessResult, SelectiveAccess};

use sim_core::value::Value;
use sim_core::write::WriteSource;

use crate::simulation::SimulationState;

use super::config::{DlmsObject, DlmsSource};

/// v2 model value type mirror: the store encodes/decodes against the model's
/// declared variable type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DlmsDataType {
    Bool,
    F32,
    F64,
    I16,
    U16,
    I32,
    U32,
}

pub struct DlmsStore {
    state: Arc<SimulationState>,
    objects: Arc<HashMap<(u16, Obis), DlmsObject>>,
    /// Names already warned about; shared across connections so a
    /// missing point warns once per process, not once per client.
    warned: Arc<Mutex<HashSet<String>>>,
}

impl DlmsStore {
    pub fn new(
        state: Arc<SimulationState>,
        objects: Arc<HashMap<(u16, Obis), DlmsObject>>,
        warned: Arc<Mutex<HashSet<String>>>,
    ) -> Self {
        Self {
            state,
            objects,
            warned,
        }
    }

    fn object(&self, class_id: u16, logical_name: Obis) -> Option<&DlmsObject> {
        self.objects.get(&(class_id, logical_name))
    }

    fn known_type(&self, name: &str) -> Option<DlmsDataType> {
        // v2 resolves `device.variable` against the model.
        let (device, variable) = name.split_once('.')?;
        let def = self.state.model.variable(device, variable);
        if def.is_none() {
            let mut warned = self.warned.lock().unwrap_or_else(|e| e.into_inner());
            if warned.insert(name.to_string()) {
                let reason = self.state.absence_reason(name);
                eprintln!(
                    "[dlms] mapped point {name} is not projected ({reason}); reads 0 until it is"
                );
            }
        }
        let def = def?;
        Some(match def.data_type {
            sim_core::value::DataType::Bool => DlmsDataType::Bool,
            sim_core::value::DataType::F32 => DlmsDataType::F32,
            sim_core::value::DataType::F64 => DlmsDataType::F64,
            sim_core::value::DataType::I16 => DlmsDataType::I16,
            sim_core::value::DataType::U16 => DlmsDataType::U16,
            sim_core::value::DataType::I32 => DlmsDataType::I32,
            sim_core::value::DataType::U32 => DlmsDataType::U32,
            // The COSEM face exposes the same value set as v1: 64-bit and
            // opaque model types are not mapped (recorded in the known
            // gaps, same as the 104 face).
            _ => return None,
        })
    }

    fn read_value(&self, name: &str) -> Option<f64> {
        let (device, variable) = name.split_once('.')?;
        self.state
            .project("dlms", device, variable)
            .map(|value| match &value.value {
                Value::Bool(on) => f64::from(u8::from(*on)),
                v => v.as_f64().unwrap_or(0.0),
            })
    }

    fn write_value(&self, obj: &DlmsObject, w: &mut dyn Writer) -> StoreResult<()> {
        let bad = |_| DataAccessResult::OtherReason;
        match &obj.source {
            DlmsSource::VisibleString(bytes) => Data::VisibleString(bytes).encode(w).map_err(bad),
            DlmsSource::OctetString(bytes) => Data::OctetString(bytes).encode(w).map_err(bad),
            DlmsSource::Point(name) => {
                let Some(dt) = self.known_type(name) else {
                    // Never seen: a typed zero is impossible, and a
                    // guessed type would lie about the object's shape.
                    return Data::Null.encode(w).map_err(bad);
                };
                let value = self.read_value(name).unwrap_or(0.0);
                encode_point(dt, value, w)
            }
        }
    }
}

impl ObjectStore for DlmsStore {
    fn get_attribute(
        &self,
        class_id: u16,
        logical_name: Obis,
        attribute_id: i8,
        selective_access: Option<SelectiveAccess<'_>>,
        w: &mut dyn Writer,
    ) -> StoreResult<()> {
        let Some(obj) = self.object(class_id, logical_name) else {
            return Err(DataAccessResult::ObjectUndefined);
        };
        // Selective access is for profile buffers; these scalar objects
        // have nothing to narrow, so answering the whole value would be
        // pretending the selector was applied.
        if selective_access.is_some() {
            return Err(DataAccessResult::ScopeOfAccessViolated);
        }
        let bad = |_| DataAccessResult::OtherReason;
        match attribute_id {
            // Attribute 1 is the logical name for every class here.
            1 => Data::OctetString(logical_name.as_bytes())
                .encode(w)
                .map_err(bad),
            2 => self.write_value(obj, w),
            // Register / Extended Register scaler_unit:
            // structure { integer scaler, enum unit }.
            3 if matches!(obj.class_id, 3 | 4) => w
                .write_bytes(&[0x02, 0x02, 0x0F, obj.scaler as u8, 0x16, obj.unit])
                .map_err(bad),
            _ => Err(DataAccessResult::ObjectUndefined),
        }
    }

    fn set_attribute(
        &mut self,
        class_id: u16,
        logical_name: Obis,
        attribute_id: i8,
        selective_access: Option<SelectiveAccess<'_>>,
        value: Data<'_>,
    ) -> StoreResult<()> {
        let Some(obj) = self.object(class_id, logical_name) else {
            return Err(DataAccessResult::ObjectUndefined);
        };
        if selective_access.is_some() {
            return Err(DataAccessResult::ScopeOfAccessViolated);
        }
        if attribute_id != 2 || !obj.writable {
            return Err(DataAccessResult::ReadWriteDenied);
        }
        let DlmsSource::Point(name) = &obj.source else {
            return Err(DataAccessResult::ReadWriteDenied);
        };
        let Some((device, variable)) = name.split_once('.') else {
            return Err(DataAccessResult::ObjectUndefined);
        };
        let Some(dt) = self.known_type(name) else {
            return Err(DataAccessResult::ObjectUndefined);
        };
        let Some(v) = data_to_value(dt, &value) else {
            return Err(DataAccessResult::TypeUnmatched);
        };
        let model_value = if dt == DlmsDataType::Bool {
            Value::Bool(v != 0.0)
        } else {
            Value::Float(v)
        };
        self.state
            .write(device, variable, model_value, WriteSource::Protocol)
            .map_err(|_| DataAccessResult::ObjectUndefined)
    }

    fn attribute_access(
        &self,
        class_id: u16,
        logical_name: Obis,
        attribute_id: i8,
    ) -> AttributeAccess {
        let Some(obj) = self.object(class_id, logical_name) else {
            // Let the service methods answer "object undefined" — the
            // protocol's error for an unknown logical name — instead of
            // the access layer's "read/write denied". No object exists,
            // so nothing can be read or written either way.
            return AttributeAccess::READ | AttributeAccess::WRITE;
        };
        match attribute_id {
            1 => AttributeAccess::READ,
            2 if obj.writable => AttributeAccess::READ | AttributeAccess::WRITE,
            2 => AttributeAccess::READ,
            // Any other attribute id of a KNOWN object flows to the
            // store, whose fallthrough answers ObjectUndefined — the
            // protocol's error for an attribute the class does not
            // define. An empty mask here would become ReadWriteDenied at
            // the framework's gate, which describes a permission problem
            // that does not exist.
            _ => AttributeAccess::READ,
        }
    }

    fn method_access(&self, _class_id: u16, _logical_name: Obis, _method_id: i8) -> MethodAccess {
        // Route every ACTION to invoke_method, which answers
        // ObjectUndefined — the protocol's own error both for an
        // unknown object and for a known object without methods. The
        // trait's default empty mask would never reach the store: the
        // framework's access gate answers ReadWriteDenied first, which
        // describes neither case.
        MethodAccess::ACCESS
    }

    fn invoke_method(
        &mut self,
        _class_id: u16,
        _logical_name: Obis,
        _method_id: i8,
        _parameters: Option<Data<'_>>,
        _w: &mut dyn Writer,
    ) -> Result<bool, ActionResult> {
        // No methods are mapped in this POC (class 1/3/4 have none):
        // known object or not, every ACTION is object-undefined.
        Err(ActionResult::ObjectUndefined)
    }

    fn audit(&mut self, event: AuditEvent) {
        let _ = event;
    }
}

/// Encode a shared point as the COSEM type its `data_type` maps to.
/// Integer conversion follows the Modbus path (round + clamp) so every
/// protocol exposes the same value for the same point.
fn encode_point(dt: DlmsDataType, v: f64, w: &mut dyn Writer) -> StoreResult<()> {
    let bad = |_| DataAccessResult::OtherReason;
    match dt {
        DlmsDataType::Bool => Data::Boolean(v != 0.0).encode(w).map_err(bad),
        DlmsDataType::F32 => Data::Float32(v as f32).encode(w).map_err(bad),
        DlmsDataType::F64 => Data::Float64(v).encode(w).map_err(bad),
        DlmsDataType::I16 => Data::Long(v.round().clamp(i16::MIN as f64, i16::MAX as f64) as i16)
            .encode(w)
            .map_err(bad),
        DlmsDataType::U16 => Data::LongUnsigned(v.round().clamp(0.0, u16::MAX as f64) as u16)
            .encode(w)
            .map_err(bad),
        DlmsDataType::I32 => {
            Data::DoubleLong(v.round().clamp(i32::MIN as f64, i32::MAX as f64) as i32)
                .encode(w)
                .map_err(bad)
        }
        DlmsDataType::U32 => Data::DoubleLongUnsigned(v.round().clamp(0.0, u32::MAX as f64) as u32)
            .encode(w)
            .map_err(bad),
    }
}

/// The inverse of `encode_point` for SET. Only the exact COSEM type the
/// object advertises is accepted; anything else is TypeUnmatched rather
/// than a silent conversion.
fn data_to_value(dt: DlmsDataType, value: &Data<'_>) -> Option<f64> {
    match (dt, value) {
        (DlmsDataType::Bool, Data::Boolean(b)) => Some(f64::from(u8::from(*b))),
        (DlmsDataType::F32, Data::Float32(v)) => Some(f64::from(*v)),
        (DlmsDataType::F64, Data::Float64(v)) => Some(*v),
        (DlmsDataType::I16, Data::Long(v)) => Some(f64::from(*v)),
        (DlmsDataType::U16, Data::LongUnsigned(v)) => Some(f64::from(*v)),
        (DlmsDataType::I32, Data::DoubleLong(v)) => Some(f64::from(*v)),
        (DlmsDataType::U32, Data::DoubleLongUnsigned(v)) => Some(f64::from(*v)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dlms_cosem_kit::codec::SliceWriter;

    #[test]
    fn value_conversion_is_strict() {
        assert_eq!(
            data_to_value(DlmsDataType::U32, &Data::DoubleLongUnsigned(7)),
            Some(7.0)
        );
        assert_eq!(
            data_to_value(DlmsDataType::U32, &Data::LongUnsigned(7)),
            None
        );
        assert_eq!(
            data_to_value(DlmsDataType::Bool, &Data::Boolean(true)),
            Some(1.0)
        );
        assert_eq!(data_to_value(DlmsDataType::Bool, &Data::Long(1)), None);
        assert_eq!(
            data_to_value(DlmsDataType::F64, &Data::Float64(-1.5)),
            Some(-1.5)
        );
    }

    #[test]
    fn integer_encoding_rounds_and_clamps() {
        let mut buf = [0u8; 32];
        let mut w = SliceWriter::new(&mut buf);
        encode_point(DlmsDataType::U16, 65535.6, &mut w).unwrap();
        assert_eq!(w.as_slice(), [0x12, 0xFF, 0xFF]);

        let mut buf = [0u8; 32];
        let mut w = SliceWriter::new(&mut buf);
        encode_point(DlmsDataType::I16, -2.4, &mut w).unwrap();
        assert_eq!(w.as_slice(), [0x10, 0xFF, 0xFE]);

        let mut buf = [0u8; 32];
        let mut w = SliceWriter::new(&mut buf);
        encode_point(DlmsDataType::I16, 70_000.0, &mut w).unwrap();
        assert_eq!(w.as_slice(), [0x10, 0x7F, 0xFF]);
    }
}
