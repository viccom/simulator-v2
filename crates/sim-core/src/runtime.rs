use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use crate::clock::ClockState;
use crate::config::{Access, Owner};
use crate::data::DataValue;
use crate::error::{Result, ValidationError};
use crate::model::{Device, Model};
use crate::seed::variable_seed;
use crate::snapshot::{DeviceSnapshot, Snapshot};
use crate::source::{CompiledSource, SourceRuntime};
use crate::value::{DataType, Value};
use crate::write::{ScriptWrite, WriteError, WriteQueue, WriteRequest, WriteSource};

pub struct DeviceRuntime {
    pub device: Device,
    pub values: Vec<DataValue>,
    pub sources: Vec<Option<SourceRuntime>>,
    pub variable_ids: Arc<Vec<String>>,
    pub variable_index: Arc<HashMap<String, usize>>,
    pub last_tick_s: Option<f64>,
    pub degraded: bool,
}

pub struct Runtime {
    pub model: Arc<Model>,
    pub clock: ClockState,
    pub devices: BTreeMap<String, DeviceRuntime>,
    pub tick_count: u64,
}

impl Runtime {
    pub fn new(model: Arc<Model>) -> Result<Self> {
        let clock = ClockState::from_config(&model.simulation);
        let mut devices = BTreeMap::new();
        for device in model.devices.values() {
            // D93: `enabled: false` is a runtime statement, not just a write
            // gate. A disabled device gets no values, no compiled source and no
            // snapshot entry, so no protocol face can project it and `GET
            // /values` cannot show a live simulated number for it. Its config is
            // still validated (the model built it: owner/access/source,
            // bindings, tick and Lua limits were all checked), it just does not
            // run.
            if !device.enabled {
                continue;
            }
            let mut values = Vec::with_capacity(device.variables.len());
            let mut sources = Vec::with_capacity(device.variables.len());
            for variable in &device.variables {
                let initial = variable.default.clone().unwrap_or(Value::Null);
                values.push(DataValue::good(initial, clock.now_ms()));
                let source = if variable.owner == Owner::Source {
                    let cfg = variable.source.as_ref().ok_or_else(|| {
                        ValidationError::new(
                            format!("/devices/{}/variables/{}/source", device.id, variable.id),
                            "owner: source requires source",
                        )
                    })?;
                    let seed = variable_seed(model.simulation.seed, &device.id, &variable.id);
                    let compiled = CompiledSource::compile(
                        cfg,
                        variable.data_type,
                        seed,
                        &format!("/devices/{}/variables/{}/source", device.id, variable.id),
                    )?;
                    let interval_ms = variable.interval_ms.unwrap_or(device.tick_ms);
                    let effective_ms = interval_ms.div_ceil(device.tick_ms) * device.tick_ms;
                    Some(SourceRuntime::new(compiled, effective_ms as f64 / 1000.0))
                } else {
                    None
                };
                sources.push(source);
            }
            let variable_ids: Vec<String> = device.variables.iter().map(|v| v.id.clone()).collect();
            let variable_index: HashMap<String, usize> = variable_ids
                .iter()
                .enumerate()
                .map(|(index, id)| (id.clone(), index))
                .collect();
            devices.insert(
                device.id.clone(),
                DeviceRuntime {
                    device: device.clone(),
                    values,
                    sources,
                    variable_ids: Arc::new(variable_ids),
                    variable_index: Arc::new(variable_index),
                    last_tick_s: None,
                    degraded: false,
                },
            );
        }
        Ok(Self {
            model,
            clock,
            devices,
            tick_count: 0,
        })
    }

    pub fn now_ms(&self) -> i64 {
        self.clock.now_ms()
    }

    pub fn update_sources_for_device(&mut self, device_id: &str, now_s: f64) -> Result<()> {
        let ts = self.clock.now_ms();
        let Some(device) = self.devices.get_mut(device_id) else {
            return Err(
                ValidationError::new(format!("/devices/{device_id}"), "unknown device").into(),
            );
        };
        if busy_sources(&device.sources) {
            let DeviceRuntime {
                sources, values, ..
            } = device;
            for (index, source) in sources.iter_mut().enumerate() {
                if let Some(source) = source {
                    if let Some(value) = source.tick(now_s) {
                        values[index] = DataValue::good(value, ts);
                    }
                }
            }
        }
        device.last_tick_s = Some(now_s);
        Ok(())
    }

    pub fn device_dt(&self, device_id: &str, now_s: f64) -> f64 {
        let Some(device) = self.devices.get(device_id) else {
            return 0.0;
        };
        match device.last_tick_s {
            Some(last) => (now_s - last).max(0.0),
            None => device.device.tick_ms as f64 / 1000.0 * self.clock.time_scale,
        }
    }

    pub fn apply_external_write(
        &mut self,
        device_id: &str,
        variable: &str,
        value: Value,
        source: WriteSource,
    ) -> std::result::Result<(), WriteError> {
        let now = self.clock.now_ms();
        // A disabled device is absent from `self.devices`, so ask the model
        // first: writing to it is a *declined* operation (409 on the REST face),
        // not a 404 for something that does not exist.
        if self
            .model
            .devices
            .get(device_id)
            .is_some_and(|device| !device.enabled)
        {
            return Err(WriteError::DeviceDisabled(device_id.to_string()));
        }
        let Some(device) = self.devices.get_mut(device_id) else {
            return Err(WriteError::UnknownDevice(device_id.to_string()));
        };
        let Some(index) = device
            .device
            .variables
            .iter()
            .position(|v| v.id == variable)
        else {
            return Err(WriteError::UnknownVariable(variable.to_string()));
        };
        let def = &device.device.variables[index];
        if def.owner != Owner::Client || def.access != Access::Rw {
            return Err(WriteError::NotWritable(variable.to_string(), source));
        }
        let value = value
            .coerce_to(def.data_type, "write")
            .map_err(|error| WriteError::TypeMismatch(error.to_string()))?;
        device.values[index] = DataValue::good(value, now);
        Ok(())
    }

    pub fn apply_script_writes(
        &mut self,
        device_id: &str,
        writes: Vec<ScriptWrite>,
    ) -> std::result::Result<(), WriteError> {
        let now = self.clock.now_ms();
        let Some(device) = self.devices.get_mut(device_id) else {
            return Err(WriteError::UnknownDevice(device_id.to_string()));
        };
        for write in writes {
            let Some(index) = device
                .device
                .variables
                .iter()
                .position(|v| v.id == write.variable)
            else {
                return Err(WriteError::UnknownVariable(write.variable));
            };
            let def = &device.device.variables[index];
            let allowed = match def.owner {
                Owner::Script => true,
                Owner::Source => def.script_override,
                Owner::Client => def.script_writable,
            };
            if !allowed {
                return Err(WriteError::NotWritable(write.variable, WriteSource::Script));
            }
            let value = write
                .value
                .coerce_to(def.data_type, "script write")
                .map_err(|error| WriteError::TypeMismatch(error.to_string()))?;
            let previous = &device.values[index];
            let quality = write.quality.unwrap_or(previous.quality);
            let reason = if write.quality.is_some() {
                write.reason
            } else {
                previous.quality_reason.clone()
            };
            device.values[index] = DataValue {
                value,
                quality,
                quality_reason: reason,
                source_ts: now,
                server_ts: now,
            };
        }
        Ok(())
    }

    pub fn drain_writes(&mut self, queue: &WriteQueue) {
        while let Some(request) = queue.try_recv() {
            let WriteRequest {
                device,
                variable,
                value,
                source,
                ack,
            } = request;
            let result = self.apply_external_write(&device, &variable, value, source);
            if let Some(ack) = ack {
                let _ = ack.send(result);
            }
        }
    }

    pub fn snapshot(&self) -> Snapshot {
        let devices = self
            .devices
            .values()
            .map(|device| {
                (
                    device.device.id.clone(),
                    DeviceSnapshot {
                        device_id: device.device.id.clone(),
                        variable_ids: device.variable_ids.clone(),
                        index: device.variable_index.clone(),
                        values: device.values.clone(),
                    },
                )
            })
            .collect();
        Snapshot {
            sim_time_s: self.clock.now_s(),
            epoch_ms: self.clock.epoch_ms,
            devices,
        }
    }

    pub fn snapshot_device(&self, device_id: &str) -> Option<DeviceSnapshot> {
        self.devices.get(device_id).map(|device| DeviceSnapshot {
            device_id: device.device.id.clone(),
            variable_ids: device.variable_ids.clone(),
            index: device.variable_index.clone(),
            values: device.values.clone(),
        })
    }

    /// Carry forward values that still exist with a compatible type after a
    /// model reload. Devices/scripts are rebuilt from the new model; this only
    /// preserves the observable values, including quality and timestamps.
    pub fn adopt_snapshot(&mut self, previous: &Snapshot) {
        for (device_id, device) in &mut self.devices {
            let Some(old_device) = previous.devices.get(device_id) else {
                continue;
            };
            for (index, variable) in device.device.variables.iter().enumerate() {
                let Some(old_value) = old_device.get(&variable.id) else {
                    continue;
                };
                if old_value
                    .value
                    .coerce_to(variable.data_type, "adopt snapshot")
                    .is_ok()
                {
                    device.values[index] = old_value.clone();
                }
            }
        }
    }

    pub fn mark_degraded(&mut self, device_id: &str, reason: impl Into<String>) {
        if let Some(device) = self.devices.get_mut(device_id) {
            device.degraded = true;
            let reason = reason.into();
            for value in &mut device.values {
                value.quality = crate::quality::Quality::Bad;
                value.quality_reason = Some(reason.clone());
            }
        }
    }

    pub fn mark_recovered(&mut self, device_id: &str) {
        if let Some(device) = self.devices.get_mut(device_id) {
            device.degraded = false;
            for value in &mut device.values {
                if value.quality == crate::quality::Quality::Bad {
                    value.quality = crate::quality::Quality::Good;
                    value.quality_reason = None;
                }
            }
        }
    }

    pub fn value(&self, device_id: &str, variable: &str) -> Option<&DataValue> {
        let device = self.devices.get(device_id)?;
        let index = device
            .device
            .variables
            .iter()
            .position(|v| v.id == variable)?;
        device.values.get(index)
    }

    pub fn type_of(&self, device_id: &str, variable: &str) -> Option<DataType> {
        self.devices
            .get(device_id)?
            .device
            .variables
            .iter()
            .find(|v| v.id == variable)
            .map(|v| v.data_type)
    }
}

fn busy_sources(sources: &[Option<SourceRuntime>]) -> bool {
    sources.iter().any(Option::is_some)
}
