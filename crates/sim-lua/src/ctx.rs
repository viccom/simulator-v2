use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use mlua::{Lua, Table, Value as LuaValue};
use sim_core::config::Owner;
use sim_core::quality::Quality;
use sim_core::seed::Rng;
use sim_core::snapshot::DeviceSnapshot;
use sim_core::value::{DataType, Scalar, Value};
use sim_core::write::ScriptWrite;

use crate::io::IoRegistry;

#[derive(Debug, Clone, Copy)]
pub struct CtxVar {
    pub index: usize,
    pub data_type: DataType,
    pub owner: Owner,
    pub script_override: bool,
    pub script_writable: bool,
}

pub struct CtxData {
    pub device_id: String,
    pub snapshot: DeviceSnapshot,
    pub vars: BTreeMap<String, CtxVar>,
    pub params: BTreeMap<String, Scalar>,
    pub now_s: f64,
    /// Local wall-clock seconds since midnight, already advanced by the
    /// simulation clock. `None` when the host has no local-time capability.
    pub local_day_sec: Option<u32>,
    /// One slot per device variable; `Some` means the script wrote it this
    /// callback. A vector keeps last-write-wins O(1) and avoids a string-keyed
    /// map on the hottest path.
    pub writes: Vec<Option<ScriptWrite>>,
    pub in_on_write: bool,
}

const CTX_API_KEYS: [&str; 11] = [
    "state",
    "get",
    "get_full",
    "set",
    "set_quality",
    "param",
    "now",
    "local_day_sec",
    "random",
    "log",
    "io",
];

impl CtxData {
    pub fn can_script_write(var: &CtxVar) -> bool {
        match var.owner {
            Owner::Script => true,
            Owner::Source => var.script_override,
            Owner::Client => var.script_writable,
        }
    }
}

pub fn install(
    lua: &Lua,
    data: Rc<RefCell<CtxData>>,
    state: &Table,
    rng: Rc<RefCell<Rng>>,
) -> mlua::Result<Table> {
    install_with_io(lua, data, state, rng, None)
}

/// `install` plus the opt-in `ctx.io` namespace (D124). `io` is `None` unless
/// `lua.io.enable` is true, so the default sandbox keeps its documented shape.
pub fn install_with_io(
    lua: &Lua,
    data: Rc<RefCell<CtxData>>,
    state: &Table,
    rng: Rc<RefCell<Rng>>,
    io: Option<Rc<RefCell<IoRegistry>>>,
) -> mlua::Result<Table> {
    let ctx = lua.create_table_with_capacity(0, CTX_API_KEYS.len())?;
    ctx.set("state", state.clone())?;

    let get_data = data.clone();
    ctx.set(
        "get",
        lua.create_function(move |lua, (_self, tag): (Table, String)| {
            let data = get_data.borrow();
            match data.snapshot.get(&tag) {
                Some(value) => value_to_lua(lua, &value.value),
                None => Ok(LuaValue::Nil),
            }
        })?,
    )?;

    let full_data = data.clone();
    ctx.set(
        "get_full",
        lua.create_function(move |lua, (_self, tag): (Table, String)| {
            let data = full_data.borrow();
            let Some(value) = data.snapshot.get(&tag) else {
                return Ok(LuaValue::Nil);
            };
            let table = lua.create_table()?;
            table.set("value", value_to_lua(lua, &value.value)?)?;
            table.set("quality", quality_str(value.quality))?;
            table.set("quality_reason", value.quality_reason.clone())?;
            table.set("source_ts", value.source_ts)?;
            table.set("server_ts", value.server_ts)?;
            Ok(LuaValue::Table(table))
        })?,
    )?;

    let set_data = data.clone();
    ctx.set(
        "set",
        lua.create_function(move |lua, (_self, tag, value): (Table, String, LuaValue)| {
            let mut data = set_data.borrow_mut();
            if data.in_on_write {
                return Err(mlua::Error::RuntimeError(
                    "ctx:set is not allowed from on_write".to_string(),
                ));
            }
            let var = data
                .vars
                .get(&tag)
                .copied()
                .ok_or_else(|| mlua::Error::RuntimeError(format!("unknown tag {tag:?}")))?;
            if !CtxData::can_script_write(&var) {
                return Err(mlua::Error::RuntimeError(format!(
                    "script cannot write tag {tag:?}"
                )));
            }
            let value = lua_to_value(lua, value)?;
            let value = value
                .coerce_to(var.data_type, "ctx:set")
                .map_err(|error| mlua::Error::RuntimeError(error.to_string()))?;
            let existing = data.writes[var.index].take();
            let (quality, reason) = existing
                .map(|write| (write.quality, write.reason))
                .unwrap_or((None, None));
            data.writes[var.index] = Some(ScriptWrite {
                index: var.index,
                variable: tag,
                value,
                quality,
                reason,
            });
            Ok(())
        })?,
    )?;

    let quality_data = data.clone();
    ctx.set(
        "set_quality",
        lua.create_function(
            move |_lua, (_self, tag, quality, reason): (Table, String, String, Option<String>)| {
                let mut data = quality_data.borrow_mut();
                if data.in_on_write {
                    return Err(mlua::Error::RuntimeError(
                        "ctx:set_quality is not allowed from on_write".to_string(),
                    ));
                }
                let var = data
                    .vars
                    .get(&tag)
                    .copied()
                    .ok_or_else(|| mlua::Error::RuntimeError(format!("unknown tag {tag:?}")))?;
                if !CtxData::can_script_write(&var) {
                    return Err(mlua::Error::RuntimeError(format!(
                        "script cannot write tag {tag:?}"
                    )));
                }
                let quality = Quality::parse(&quality, "ctx:set_quality")
                    .map_err(|error| mlua::Error::RuntimeError(error.to_string()))?;
                let existing = data.writes[var.index].take();
                let value = match existing {
                    Some(write) => write.value,
                    None => data
                        .snapshot
                        .get(&tag)
                        .map(|value| value.value.clone())
                        .unwrap_or(Value::Null),
                };
                data.writes[var.index] = Some(ScriptWrite {
                    index: var.index,
                    variable: tag,
                    value,
                    quality: Some(quality),
                    reason,
                });
                Ok(())
            },
        )?,
    )?;

    let param_data = data.clone();
    ctx.set(
        "param",
        lua.create_function(move |lua, (_self, name): (Table, String)| {
            let data = param_data.borrow();
            match data.params.get(&name) {
                Some(value) => scalar_to_lua(lua, value),
                None => Ok(LuaValue::Nil),
            }
        })?,
    )?;

    let now_data = data.clone();
    ctx.set(
        "now",
        lua.create_function(move |_, _self: Table| Ok(now_data.borrow().now_s))?,
    )?;

    let local_data = data.clone();
    ctx.set(
        "local_day_sec",
        lua.create_function(move |_, _self: Table| Ok(local_data.borrow().local_day_sec))?,
    )?;

    let random_rng = rng;
    ctx.set(
        "random",
        lua.create_function(move |_, _self: Table| Ok(random_rng.borrow_mut().next_f64()))?,
    )?;

    let log_data = data.clone();
    ctx.set(
        "log",
        lua.create_function(
            move |_, (_self, level, values): (Table, String, mlua::Variadic<LuaValue>)| {
                let message = values
                    .iter()
                    .map(|value| match value {
                        LuaValue::String(string) => string
                            .to_str()
                            .map(|text| text.to_string())
                            .unwrap_or_else(|_| format!("{value:?}")),
                        _ => format!("{value:?}"),
                    })
                    .collect::<Vec<_>>()
                    .join(" ");
                let device_id = log_data.borrow().device_id.clone();
                emit_log(&level, &device_id, &message);
                Ok(())
            },
        )?,
    )?;
    if let Some(io) = io {
        ctx.set("io", crate::io::install(lua, data.clone(), io)?)?;
    }
    lua.globals().set("ctx", ctx.clone())?;
    Ok(ctx)
}

fn emit_log(level: &str, device_id: &str, message: &str) {
    match level.to_ascii_lowercase().as_str() {
        "error" => tracing::error!(target: "sim_lua", device_id, "{}", message),
        "warn" | "warning" => tracing::warn!(target: "sim_lua", device_id, "{}", message),
        "debug" => tracing::debug!(target: "sim_lua", device_id, "{}", message),
        "trace" => tracing::trace!(target: "sim_lua", device_id, "{}", message),
        _ => tracing::info!(target: "sim_lua", device_id, "{}", message),
    }
}

/// Build the per-callback `ctx` table from a cached API table.
///
/// The Rust closures and `ctx.state` are installed once per Lua VM. The table
/// itself is recreated each callback so `ctx.foo = ...` cannot leak into the
/// next tick; copying ten slots is much cheaper than rebuilding ten
/// `mlua::Function`s.
pub fn call_table(lua: &Lua, api: &Table) -> mlua::Result<Table> {
    let ctx = lua.create_table_with_capacity(0, CTX_API_KEYS.len())?;
    for key in CTX_API_KEYS {
        let value: LuaValue = api.get(key)?;
        ctx.set(key, value)?;
    }
    lua.globals().set("ctx", ctx.clone())?;
    Ok(ctx)
}

pub fn take_writes(data: &Rc<RefCell<CtxData>>) -> Vec<ScriptWrite> {
    let mut data = data.borrow_mut();
    data.writes.iter_mut().filter_map(Option::take).collect()
}

pub fn value_to_lua(lua: &Lua, value: &Value) -> mlua::Result<LuaValue> {
    match value {
        Value::Null => Ok(LuaValue::Nil),
        Value::Bool(value) => Ok(LuaValue::Boolean(*value)),
        Value::Int(value) | Value::Timestamp(value) => Ok(LuaValue::Integer(*value)),
        Value::UInt(value) => {
            if *value <= i64::MAX as u64 {
                Ok(LuaValue::Integer(*value as i64))
            } else {
                Ok(LuaValue::Number(*value as f64))
            }
        }
        Value::Float(value) => Ok(LuaValue::Number(*value)),
        Value::String(value) => Ok(LuaValue::String(lua.create_string(value)?)),
        Value::Bytes(value) => Ok(LuaValue::String(lua.create_string(value)?)),
    }
}

pub fn lua_to_value(_lua: &Lua, value: LuaValue) -> mlua::Result<Value> {
    match value {
        LuaValue::Nil => Ok(Value::Null),
        LuaValue::Boolean(value) => Ok(Value::Bool(value)),
        LuaValue::Integer(value) => Ok(Value::Int(value)),
        LuaValue::Number(value) => Ok(Value::Float(value)),
        LuaValue::String(value) => Ok(Value::String(value.to_str()?.to_string())),
        other => Err(mlua::Error::RuntimeError(format!(
            "unsupported Lua value {other:?}"
        ))),
    }
}

pub fn scalar_to_lua(lua: &Lua, value: &Scalar) -> mlua::Result<LuaValue> {
    match value {
        Scalar::Bool(value) => Ok(LuaValue::Boolean(*value)),
        Scalar::Int(value) => Ok(LuaValue::Integer(*value)),
        Scalar::UInt(value) => {
            if *value <= i64::MAX as u64 {
                Ok(LuaValue::Integer(*value as i64))
            } else {
                Ok(LuaValue::Number(*value as f64))
            }
        }
        Scalar::Float(value) => Ok(LuaValue::Number(*value)),
        Scalar::String(value) => Ok(LuaValue::String(lua.create_string(value)?)),
    }
}

pub fn quality_str(quality: Quality) -> &'static str {
    match quality {
        Quality::Good => "good",
        Quality::Uncertain => "uncertain",
        Quality::Bad => "bad",
    }
}
