use serde::{Deserialize, Serialize};

use crate::quality::Quality;
use crate::value::Value;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DataValue {
    pub value: Value,
    pub quality: Quality,
    pub quality_reason: Option<String>,
    pub source_ts: i64,
    pub server_ts: i64,
}

impl DataValue {
    pub fn good(value: Value, ts: i64) -> Self {
        Self {
            value,
            quality: Quality::Good,
            quality_reason: None,
            source_ts: ts,
            server_ts: ts,
        }
    }

    pub fn with_quality(mut self, quality: Quality, reason: Option<String>) -> Self {
        self.quality = quality;
        self.quality_reason = reason;
        self
    }

    pub fn bad(ts: i64, reason: impl Into<String>) -> Self {
        Self {
            value: Value::Null,
            quality: Quality::Bad,
            quality_reason: Some(reason.into()),
            source_ts: ts,
            server_ts: ts,
        }
    }
}
