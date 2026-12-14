use serde::{Deserialize, Serialize};

use crate::error::{Error, Result, ValidationError};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DataType {
    Bool,
    I16,
    U16,
    I32,
    U32,
    I64,
    U64,
    F32,
    F64,
    String,
    Bytes,
    Timestamp,
}

impl DataType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Bool => "bool",
            Self::I16 => "i16",
            Self::U16 => "u16",
            Self::I32 => "i32",
            Self::U32 => "u32",
            Self::I64 => "i64",
            Self::U64 => "u64",
            Self::F32 => "f32",
            Self::F64 => "f64",
            Self::String => "string",
            Self::Bytes => "bytes",
            Self::Timestamp => "timestamp",
        }
    }

    pub fn is_numeric(self) -> bool {
        matches!(
            self,
            Self::I16
                | Self::U16
                | Self::I32
                | Self::U32
                | Self::I64
                | Self::U64
                | Self::F32
                | Self::F64
        )
    }

    pub fn supports_modbus(self) -> bool {
        matches!(
            self,
            Self::Bool | Self::I16 | Self::U16 | Self::I32 | Self::U32 | Self::F32
        )
    }

    pub fn register_width(self) -> Option<u16> {
        match self {
            Self::Bool | Self::I16 | Self::U16 => Some(1),
            Self::I32 | Self::U32 | Self::F32 => Some(2),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Scalar {
    Bool(bool),
    Int(i64),
    UInt(u64),
    Float(f64),
    String(String),
}

impl Scalar {
    pub fn into_value(self, ty: DataType, pointer: &str) -> Result<Value> {
        match (ty, self) {
            (DataType::Bool, Scalar::Bool(v)) => Ok(Value::Bool(v)),
            (DataType::String, Scalar::String(v)) => Ok(Value::String(v)),
            (DataType::I16, Scalar::Int(v)) if (-32768..=32767).contains(&v) => Ok(Value::Int(v)),
            (DataType::U16, Scalar::Int(v)) if (0..=65535).contains(&v) => {
                Ok(Value::UInt(v as u64))
            }
            (DataType::I32, Scalar::Int(v)) if (i32::MIN as i64..=i32::MAX as i64).contains(&v) => {
                Ok(Value::Int(v))
            }
            (DataType::U32, Scalar::Int(v)) if (0..=u32::MAX as i64).contains(&v) => {
                Ok(Value::UInt(v as u64))
            }
            (DataType::I64, Scalar::Int(v)) => Ok(Value::Int(v)),
            (DataType::U64, Scalar::Int(v)) if v >= 0 => Ok(Value::UInt(v as u64)),
            (DataType::Timestamp, Scalar::Int(v)) => Ok(Value::Timestamp(v)),
            (DataType::F32 | DataType::F64, Scalar::Int(v)) => Ok(Value::Float(v as f64)),
            (DataType::F32 | DataType::F64, Scalar::UInt(v)) => Ok(Value::Float(v as f64)),
            (DataType::F32 | DataType::F64, Scalar::Float(v)) if v.is_finite() => {
                Ok(Value::Float(v))
            }
            (DataType::I16 | DataType::U16 | DataType::I32 | DataType::U32, Scalar::UInt(v))
                if v <= u32::MAX as u64 =>
            {
                Value::UInt(v).coerce_to(ty, pointer)
            }
            (DataType::I64, Scalar::UInt(v)) if v <= i64::MAX as u64 => Ok(Value::Int(v as i64)),
            (DataType::U64, Scalar::UInt(v)) => Ok(Value::UInt(v)),
            (DataType::Timestamp, Scalar::UInt(v)) if v <= i64::MAX as u64 => {
                Ok(Value::Timestamp(v as i64))
            }
            (DataType::F32 | DataType::F64, Scalar::Float(_)) => Err(Error::Validation(
                ValidationError::new(pointer, "non-finite float"),
            )),
            (ty, scalar) => Err(Error::Validation(ValidationError::new(
                pointer,
                format!("value {scalar:?} is not valid for type {}", ty.as_str()),
            ))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Value {
    Null,
    Bool(bool),
    Int(i64),
    UInt(u64),
    Float(f64),
    String(String),
    Bytes(Vec<u8>),
    Timestamp(i64),
}

impl Value {
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Int(v) => Some(*v as f64),
            Self::UInt(v) => Some(*v as f64),
            Self::Float(v) => Some(*v),
            Self::Timestamp(v) => Some(*v as f64),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(v) => Some(*v),
            _ => None,
        }
    }

    pub fn coerce_to(&self, ty: DataType, pointer: &str) -> Result<Value> {
        match (ty, self) {
            (DataType::Bool, Self::Bool(v)) => Ok(Self::Bool(*v)),
            (DataType::String, Self::String(v)) => Ok(Self::String(v.clone())),
            (DataType::Bytes, Self::Bytes(v)) => Ok(Self::Bytes(v.clone())),
            (DataType::I16, Self::Int(v)) if (-32768..=32767).contains(v) => Ok(Self::Int(*v)),
            (DataType::I16, Self::UInt(v)) if *v <= i16::MAX as u64 => Ok(Self::Int(*v as i64)),
            (DataType::U16, Self::UInt(v)) if *v <= 65535 => Ok(Self::UInt(*v)),
            (DataType::U16, Self::Int(v)) if (0..=65535).contains(v) => Ok(Self::UInt(*v as u64)),
            (DataType::I32, Self::Int(v)) if (i32::MIN as i64..=i32::MAX as i64).contains(v) => {
                Ok(Self::Int(*v))
            }
            (DataType::I32, Self::UInt(v)) if *v <= i32::MAX as u64 => Ok(Self::Int(*v as i64)),
            (DataType::U32, Self::UInt(v)) if *v <= u32::MAX as u64 => Ok(Self::UInt(*v)),
            (DataType::U32, Self::Int(v)) if (0..=u32::MAX as i64).contains(v) => {
                Ok(Self::UInt(*v as u64))
            }
            (DataType::I64, Self::Int(v)) => Ok(Self::Int(*v)),
            (DataType::I64, Self::UInt(v)) if *v <= i64::MAX as u64 => Ok(Self::Int(*v as i64)),
            (DataType::U64, Self::UInt(v)) => Ok(Self::UInt(*v)),
            (DataType::U64, Self::Int(v)) if *v >= 0 => Ok(Self::UInt(*v as u64)),
            (DataType::Timestamp, Self::Timestamp(v)) => Ok(Self::Timestamp(*v)),
            (DataType::Timestamp, Self::UInt(v)) if *v <= i64::MAX as u64 => {
                Ok(Self::Timestamp(*v as i64))
            }
            (DataType::F32 | DataType::F64, Self::Float(v)) if v.is_finite() => Ok(Self::Float(*v)),
            (DataType::F32 | DataType::F64, Self::Int(v)) => Ok(Self::Float(*v as f64)),
            (DataType::F32 | DataType::F64, Self::UInt(v)) => Ok(Self::Float(*v as f64)),
            (
                DataType::I16 | DataType::I32 | DataType::I64 | DataType::Timestamp,
                Self::Float(v),
            ) if v.is_finite() && v.fract() == 0.0 => {
                let n = *v as i64;
                Self::Int(n).coerce_to(ty, pointer)
            }
            (DataType::U16 | DataType::U32 | DataType::U64, Self::Float(v))
                if v.is_finite() && v.fract() == 0.0 && *v >= 0.0 =>
            {
                let n = *v as u64;
                Self::UInt(n).coerce_to(ty, pointer)
            }
            (ty, value) => Err(Error::Validation(ValidationError::new(
                pointer,
                format!("value {value:?} is not valid for type {}", ty.as_str()),
            ))),
        }
    }

    pub fn from_f64(value: f64, ty: DataType, pointer: &str) -> Result<Value> {
        if !value.is_finite() {
            return Err(Error::Validation(ValidationError::new(
                pointer,
                "non-finite source value",
            )));
        }
        match ty {
            DataType::F32 | DataType::F64 => Ok(Self::Float(value)),
            DataType::I16 | DataType::I32 | DataType::I64 | DataType::Timestamp => {
                Self::Int(value.round() as i64).coerce_to(ty, pointer)
            }
            DataType::U16 | DataType::U32 | DataType::U64 => {
                if value < 0.0 {
                    return Err(Error::Validation(ValidationError::new(
                        pointer,
                        "negative value for unsigned source",
                    )));
                }
                Self::UInt(value.round() as u64).coerce_to(ty, pointer)
            }
            DataType::Bool | DataType::String | DataType::Bytes => Err(Error::Validation(
                ValidationError::new(pointer, "numeric source on non-numeric type"),
            )),
        }
    }
}
