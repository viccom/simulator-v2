use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use crate::data::DataValue;

#[derive(Debug, Clone)]
pub struct DeviceSnapshot {
    pub device_id: String,
    /// Variable ids in `values` order, shared across snapshots of one model
    /// version so a tick does not reallocate the table.
    pub variable_ids: Arc<Vec<String>>,
    /// `variable id -> values index`, built once per model version.
    pub(crate) index: Arc<HashMap<String, usize>>,
    pub values: Vec<DataValue>,
}

impl DeviceSnapshot {
    pub fn get(&self, variable: &str) -> Option<&DataValue> {
        self.index
            .get(variable)
            .and_then(|index| self.values.get(*index))
    }
}

#[derive(Debug, Clone)]
pub struct Snapshot {
    pub sim_time_s: f64,
    pub epoch_ms: i64,
    pub devices: BTreeMap<String, DeviceSnapshot>,
}

impl Snapshot {
    pub fn device(&self, id: &str) -> Option<&DeviceSnapshot> {
        self.devices.get(id)
    }
}
