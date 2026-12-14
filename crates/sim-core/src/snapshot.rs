use std::collections::BTreeMap;

use crate::data::DataValue;

#[derive(Debug, Clone)]
pub struct DeviceSnapshot {
    pub device_id: String,
    pub variable_ids: Vec<String>,
    pub values: Vec<DataValue>,
}

impl DeviceSnapshot {
    pub fn get(&self, variable: &str) -> Option<&DataValue> {
        self.variable_ids
            .iter()
            .position(|id| id == variable)
            .and_then(|index| self.values.get(index))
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
