use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::mpsc::Sender;
use std::time::SystemTime;
use std::time::{Duration, Instant};

use sim_core::config::{LuaCfg, Owner};
use sim_core::data::DataValue;
use sim_core::model::{Device, Model};
use sim_core::runtime::Runtime;
use sim_core::seed::device_seed;
use sim_core::snapshot::Snapshot;
use sim_core::value::Value;
use sim_core::write::{ScriptWrite, WriteError, WriteSource};

use crate::ctx::{self, CtxData, CtxVar};
use crate::device::LuaDevice;
use crate::hotload;
use crate::loader;
use crate::{Error, Result};

pub struct LuaRuntime {
    pub core: Runtime,
    lua_devices: BTreeMap<String, LuaDevice>,
    mtimes: BTreeMap<String, SystemTime>,
    base_tick_ms: u64,
    next_due_s: BTreeMap<String, f64>,
}

impl LuaRuntime {
    pub fn new(model: std::sync::Arc<Model>) -> Result<Self> {
        Self::build(model, None)
    }

    /// Build with an explicit local-day start instead of the machine clock.
    /// Tests use this to pin 21:00 / 09:00 / midnight without depending on the
    /// wall clock; `None` exercises the script's fallback path.
    pub fn new_with_local_day_sec(
        model: std::sync::Arc<Model>,
        local_day_sec: Option<u32>,
    ) -> Result<Self> {
        Self::build(model, Some(local_day_sec))
    }

    fn build(
        model: std::sync::Arc<Model>,
        local_day_sec_override: Option<Option<u32>>,
    ) -> Result<Self> {
        let mut core = Runtime::new(model.clone())?;
        if let Some(local_day_sec) = local_day_sec_override {
            core.clock.local_day_sec_at_start = local_day_sec;
        }
        let require_paths = require_paths(&model);
        let mut lua_devices = BTreeMap::new();
        let mut mtimes = BTreeMap::new();
        for device in model.devices.values() {
            // D93: a disabled device gets no VM at all, so `on_init` never runs
            // and there is no `ctx.state` behind it. Creating the VM would have
            // executed user code for a device the operator switched off.
            if !device.enabled {
                continue;
            }
            let Some(script_name) = &device.script else {
                continue;
            };
            let script = loader::load_script(&model.scripts_root, script_name)?;
            let seed = device_seed(model.simulation.seed, &device.id);
            let data = new_ctx_data(&core, device)?;
            let lua_device = LuaDevice::new(
                device.id.clone(),
                script.clone(),
                device.lua.clone(),
                seed,
                require_paths.clone(),
                data,
            )?;
            if let Some(time) = hotload::modified(&script.path) {
                mtimes.insert(device.id.clone(), time);
            }
            lua_devices.insert(device.id.clone(), lua_device);
        }
        let base_tick_ms = core
            .devices
            .values()
            .map(|device| device.device.tick_ms)
            .reduce(gcd)
            .unwrap_or(100);
        let next_due_s = core.devices.keys().map(|id| (id.clone(), 0.0)).collect();
        let mut runtime = Self {
            core,
            lua_devices,
            mtimes,
            base_tick_ms,
            next_due_s,
        };
        let ids: Vec<String> = runtime.lua_devices.keys().cloned().collect();
        for id in ids {
            runtime.init_device(&id);
        }
        Ok(runtime)
    }

    pub fn base_tick_ms(&self) -> u64 {
        self.base_tick_ms
    }

    pub fn lua_device(&self, id: &str) -> Option<&LuaDevice> {
        self.lua_devices.get(id)
    }

    pub fn is_degraded(&self, id: &str) -> bool {
        self.lua_devices
            .get(id)
            .map(|device| device.degraded)
            .unwrap_or(false)
    }

    pub fn step_virtual(&mut self) -> Result<()> {
        self.core.clock.advance_virtual(self.base_tick_ms);
        self.core.tick_count += 1;
        self.run_due()
    }

    pub fn step_real(&mut self, elapsed_s: f64) -> Result<()> {
        self.core.clock.advance_real(elapsed_s, self.base_tick_ms);
        self.core.tick_count += 1;
        self.run_due()
    }

    pub fn run_real_for(&mut self, duration: Duration, poll: Duration) -> Result<()> {
        let start = Instant::now();
        let mut last = start;
        while start.elapsed() < duration {
            std::thread::sleep(poll);
            let now = Instant::now();
            let elapsed = (now - last).as_secs_f64();
            last = now;
            self.step_real(elapsed)?;
        }
        Ok(())
    }

    fn run_due(&mut self) -> Result<()> {
        let now = self.core.clock.now_s();
        let ids: Vec<String> = self.core.devices.keys().cloned().collect();
        for id in ids {
            let due = self.next_due_s.get(&id).copied().unwrap_or(0.0);
            if now + 1e-9 >= due {
                let dt = self.core.device_dt(&id, now);
                self.core.update_sources_for_device(&id, now)?;
                self.run_tick(&id, dt);
                let tick_s = self
                    .core
                    .devices
                    .get(&id)
                    .map(|device| {
                        device.device.tick_ms as f64 / 1000.0 * self.core.clock.time_scale
                    })
                    .unwrap_or(0.0);
                self.next_due_s.insert(id, due + tick_s);
            }
        }
        Ok(())
    }

    pub fn step_virtual_n(&mut self, steps: usize) -> Result<()> {
        for _ in 0..steps {
            self.step_virtual()?;
        }
        Ok(())
    }

    pub fn snapshot(&self) -> Snapshot {
        self.core.snapshot()
    }

    pub fn write(
        &mut self,
        device_id: &str,
        tag: &str,
        value: Value,
        source: WriteSource,
    ) -> Result<bool> {
        self.write_with_ack(device_id, tag, value, source, None)
    }

    pub fn write_with_ack(
        &mut self,
        device_id: &str,
        tag: &str,
        value: Value,
        source: WriteSource,
        ack: Option<Sender<std::result::Result<(), WriteError>>>,
    ) -> Result<bool> {
        let accepted = if let Some(lua_device) = self.lua_devices.get(device_id) {
            if lua_device.degraded {
                if let Some(ack) = ack {
                    let _ = ack.send(Err(WriteError::Rejected("device is degraded".to_string())));
                }
                return Ok(false);
            }
            self.prepare_ctx_data(device_id)?;
            match lua_device.call_on_write(tag, value.clone()) {
                Ok(accepted) => accepted,
                Err(error) => {
                    self.record_failure(device_id, error.to_string());
                    if let Some(ack) = ack {
                        let _ = ack.send(Err(WriteError::Rejected(error.to_string())));
                    }
                    return Ok(false);
                }
            }
        } else {
            true
        };
        if !accepted {
            if let Some(ack) = ack {
                let _ = ack.send(Err(WriteError::Rejected(
                    "on_write rejected the value".to_string(),
                )));
            }
            return Ok(false);
        }
        match self
            .core
            .apply_external_write(device_id, tag, value, source)
        {
            Ok(()) => {
                if let Some(ack) = ack {
                    let _ = ack.send(Ok(()));
                }
                Ok(true)
            }
            Err(error) => {
                if let Some(ack) = ack {
                    let _ = ack.send(Err(error));
                }
                Ok(false)
            }
        }
    }

    pub fn reload_device(&mut self, device_id: &str, reset_state: bool) -> Result<()> {
        let script_name = self
            .core
            .model
            .devices
            .get(device_id)
            .and_then(|device| device.script.clone())
            .ok_or_else(|| Error::Script(format!("device {device_id:?} has no script")))?;
        let script = loader::load_script(&self.core.model.scripts_root, &script_name)?;
        let Some(lua_device) = self.lua_devices.get_mut(device_id) else {
            return Err(Error::Script(format!("device {device_id:?} has no Lua VM")));
        };
        lua_device.reload(script.clone(), reset_state)?;
        if let Some(time) = hotload::modified(&script.path) {
            self.mtimes.insert(device_id.to_string(), time);
        }
        self.core.mark_recovered(device_id);
        if reset_state {
            self.init_device(device_id);
        }
        Ok(())
    }

    pub fn reload_if_changed(&mut self) -> Vec<(String, String)> {
        let ids: Vec<String> = self.lua_devices.keys().cloned().collect();
        let mut errors = Vec::new();
        for id in ids {
            let Some(lua_device) = self.lua_devices.get(&id) else {
                continue;
            };
            if !lua_device.cfg.watch {
                continue;
            }
            let Some(current) = hotload::modified(&lua_device.script.path) else {
                continue;
            };
            let changed = self
                .mtimes
                .get(&id)
                .map(|previous| current > *previous)
                .unwrap_or(true);
            if changed {
                if let Err(error) = self.reload_device(&id, false) {
                    errors.push((id, error.to_string()));
                }
            }
        }
        errors
    }

    fn init_device(&mut self, device_id: &str) {
        let result = (|| -> Result<()> {
            let Some(_) = self.lua_devices.get(device_id) else {
                return Ok(());
            };
            self.prepare_ctx_data(device_id)?;
            let writes = {
                let lua_device = self.lua_devices.get(device_id).unwrap();
                lua_device.call_on_init()?;
                ctx::take_writes(&lua_device.data)
            };
            self.core
                .apply_script_writes(device_id, writes)
                .map_err(|error| Error::Script(error.to_string()))?;
            Ok(())
        })();
        match result {
            Ok(()) => {
                if let Some(device) = self.lua_devices.get_mut(device_id) {
                    device.mark_success();
                }
            }
            Err(error) => self.record_failure(device_id, error.to_string()),
        }
    }

    fn run_tick(&mut self, device_id: &str, dt: f64) {
        let result = (|| -> Result<()> {
            {
                let Some(lua_device) = self.lua_devices.get(device_id) else {
                    return Ok(());
                };
                if lua_device.degraded {
                    return Ok(());
                }
            }
            self.prepare_ctx_data(device_id)?;
            let writes: Vec<ScriptWrite> = {
                let lua_device = self.lua_devices.get(device_id).unwrap();
                lua_device.call_on_tick(dt)?;
                ctx::take_writes(&lua_device.data)
            };
            self.core
                .apply_script_writes(device_id, writes)
                .map_err(|error| Error::Script(error.to_string()))?;
            Ok(())
        })();
        match result {
            Ok(()) => {
                if let Some(device) = self.lua_devices.get_mut(device_id) {
                    device.mark_success();
                }
            }
            Err(error) => self.record_failure(device_id, error.to_string()),
        }
    }

    fn record_failure(&mut self, device_id: &str, message: String) {
        eprintln!("[sim-lua] device {device_id} failure: {message}");
        let threshold = self
            .lua_devices
            .get(device_id)
            .map(|device| device.cfg.fail_threshold)
            .unwrap_or(1);
        if let Some(device) = self.lua_devices.get_mut(device_id) {
            device.mark_failure(message.clone(), threshold);
            if device.degraded {
                self.core.mark_degraded(device_id, message);
            }
        }
    }

    fn prepare_ctx_data(&self, device_id: &str) -> Result<()> {
        let snapshot = self
            .core
            .snapshot_device(device_id)
            .ok_or_else(|| Error::Script(format!("unknown device {device_id:?}")))?;
        let lua_device = self
            .lua_devices
            .get(device_id)
            .ok_or_else(|| Error::Script(format!("unknown device {device_id:?}")))?;
        let mut data = lua_device.data.borrow_mut();
        data.snapshot = snapshot;
        data.now_s = self.core.clock.now_s();
        data.local_day_sec = self.core.clock.local_day_sec();
        for slot in &mut data.writes {
            *slot = None;
        }
        data.in_on_write = false;
        Ok(())
    }
}

fn new_ctx_data(core: &Runtime, device: &Device) -> Result<Rc<RefCell<CtxData>>> {
    let snapshot = core
        .snapshot_device(&device.id)
        .ok_or_else(|| Error::Script(format!("unknown device {:?}", device.id)))?;
    let vars: BTreeMap<String, CtxVar> = device
        .variables
        .iter()
        .enumerate()
        .map(|(index, variable)| {
            (
                variable.id.clone(),
                CtxVar {
                    index,
                    data_type: variable.data_type,
                    owner: variable.owner,
                    script_override: variable.script_override,
                    script_writable: variable.script_writable,
                },
            )
        })
        .collect();
    let writes: Vec<Option<ScriptWrite>> = (0..vars.len()).map(|_| None).collect();
    Ok(Rc::new(RefCell::new(CtxData {
        device_id: device.id.clone(),
        snapshot,
        vars,
        params: device.cfg.params.clone(),
        now_s: core.clock.now_s(),
        local_day_sec: core.clock.local_day_sec(),
        writes,
        in_on_write: false,
    })))
}

fn gcd(a: u64, b: u64) -> u64 {
    if b == 0 {
        a
    } else {
        gcd(b, a % b)
    }
}

pub fn require_paths(model: &Model) -> Vec<std::path::PathBuf> {
    let mut paths = vec![model.scripts_root.join("lib")];
    let config_stdlib = model
        .source_path
        .parent()
        .map(|parent| parent.join("stdlib"))
        .filter(|path| path.is_dir());
    paths.push(config_stdlib.unwrap_or_else(|| {
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../stdlib")
    }));
    paths
}

pub fn validate_model(model: &Model) -> Result<()> {
    let roots = require_paths(model);
    // A device type may be instantiated only later (or not at all yet), but its
    // default script is still part of the configuration. Dry-run it under the
    // global Lua limits so an unused type cannot hide a syntax error (D94/C2).
    for device_type in model.device_types.values() {
        let Some(script_name) = &device_type.default_script else {
            continue;
        };
        let script = loader::load_script(&model.scripts_root, script_name)?;
        script.dry_run_with_roots(&model.lua, &roots)?;
    }
    for device in model.devices.values() {
        let Some(script_name) = &device.script else {
            continue;
        };
        let script = loader::load_script(&model.scripts_root, script_name)?;
        script.dry_run_with_roots(&device.lua, &roots)?;
    }
    Ok(())
}

#[allow(dead_code)]
fn _types(_: &Device, _: &LuaCfg, _: &DataValue, _: Owner) {}
