//! Shared fixture for the `ctx.io` tests (D124).
#![allow(dead_code)]

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use sim_core::config::{IoCfg, LuaCfg};
use sim_core::snapshot::DeviceSnapshot;
use sim_core::value::Scalar;
use sim_lua::ctx::{CtxData, CtxVar};
use sim_lua::device::LuaDevice;
use sim_lua::script::LuaScript;

pub fn script(source: &str) -> LuaScript {
    LuaScript {
        name: "io.lua".to_string(),
        path: "io.lua".into(),
        source: source.to_string(),
    }
}

pub fn device(source: &str, io: IoCfg) -> LuaDevice {
    let cfg = LuaCfg {
        io,
        ..LuaCfg::default()
    };
    LuaDevice::new(
        "dev".to_string(),
        script(source),
        cfg,
        7,
        Vec::new(),
        ctx_data(),
    )
    .unwrap()
}

pub fn number(device: &LuaDevice, key: &str) -> f64 {
    device.state.get::<f64>(key).unwrap()
}

pub fn text(device: &LuaDevice, key: &str) -> Option<String> {
    device.state.get::<String>(key).ok()
}

pub fn is_nil(device: &LuaDevice, key: &str) -> bool {
    matches!(device.state.get::<mlua::Value>(key), Ok(mlua::Value::Nil))
}

fn ctx_data() -> Rc<RefCell<CtxData>> {
    let snapshot = DeviceSnapshot::new("dev", Vec::new(), Vec::new());
    let vars: BTreeMap<String, CtxVar> = BTreeMap::new();
    let params: BTreeMap<String, Scalar> = BTreeMap::new();
    Rc::new(RefCell::new(CtxData {
        device_id: "dev".to_string(),
        snapshot,
        vars,
        params,
        now_s: 0.0,
        local_day_sec: None,
        writes: Vec::new(),
        in_on_write: false,
    }))
}
