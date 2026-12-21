use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use mlua::{Lua, Table, Value as LuaValue};
use sim_core::config::LuaCfg;
use sim_core::seed::Rng;
use sim_core::value::Value;

use crate::ctx::{self, CtxData};
use crate::engine;
use crate::io::IoRegistry;
use crate::manifest::{self, Manifest};
use crate::script::LuaScript;
use crate::{Error, Result};

pub struct LuaDevice {
    pub id: String,
    pub script: LuaScript,
    pub lua: Lua,
    pub state: Table,
    pub data: Rc<RefCell<CtxData>>,
    ctx_api: Table,
    pub manifest: Manifest,
    pub cfg: LuaCfg,
    pub require_paths: Vec<PathBuf>,
    pub rng: Rc<RefCell<Rng>>,
    /// Opt-in client connections (D124); `None` when `lua.io.enable` is off.
    pub io: Option<Rc<RefCell<IoRegistry>>>,
    pub fail_count: u32,
    pub degraded: bool,
    pub last_error: Option<String>,
}

impl LuaDevice {
    pub fn new(
        id: String,
        script: LuaScript,
        cfg: LuaCfg,
        seed: u64,
        require_paths: Vec<PathBuf>,
        data: Rc<RefCell<CtxData>>,
    ) -> Result<Self> {
        let lua = engine::new_vm(&cfg)?;
        crate::script::install_require(&lua, &require_paths)?;
        script.load_into(&lua)?;
        let manifest = manifest::detect(&lua);
        if !manifest.any() {
            return Err(Error::Script(
                "script defines no on_init/on_tick/on_write/on_start/on_stop".to_string(),
            ));
        }
        let state = lua.create_table()?;
        let rng = Rc::new(RefCell::new(Rng::new(seed)));
        let io = cfg
            .io
            .enable
            .then(|| Rc::new(RefCell::new(IoRegistry::new(cfg.io.clone()))));
        let ctx_api = ctx::install_with_io(&lua, data.clone(), &state, rng.clone(), io.clone())?;
        Ok(Self {
            id,
            script,
            lua,
            state,
            data,
            ctx_api,
            manifest,
            cfg,
            require_paths,
            rng,
            io,
            fail_count: 0,
            degraded: false,
            last_error: None,
        })
    }

    pub fn call_on_init(&self) -> Result<()> {
        if !self.manifest.on_init {
            return Ok(());
        }
        engine::reset_instruction_budget(&self.lua, &self.cfg)?;
        let ctx_table = ctx::call_table(&self.lua, &self.ctx_api)?;
        let function: mlua::Function = self.lua.globals().get("on_init")?;
        function.call::<()>(ctx_table)?;
        Ok(())
    }

    pub fn call_on_tick(&self, dt: f64) -> Result<()> {
        if !self.manifest.on_tick {
            return Ok(());
        }
        engine::reset_instruction_budget(&self.lua, &self.cfg)?;
        let ctx_table = ctx::call_table(&self.lua, &self.ctx_api)?;
        let function: mlua::Function = self.lua.globals().get("on_tick")?;
        function.call::<()>((ctx_table, dt))?;
        Ok(())
    }

    pub fn call_on_write(&self, tag: &str, value: Value) -> Result<bool> {
        if !self.manifest.on_write {
            return Ok(true);
        }
        engine::reset_instruction_budget(&self.lua, &self.cfg)?;
        self.data.borrow_mut().in_on_write = true;
        let result = (|| {
            let ctx_table = ctx::call_table(&self.lua, &self.ctx_api)?;
            let function: mlua::Function = self.lua.globals().get("on_write")?;
            let lua_value = ctx::value_to_lua(&self.lua, &value)?;
            let accepted: LuaValue = function.call((ctx_table, tag.to_string(), lua_value))?;
            Ok(matches!(accepted, LuaValue::Boolean(true)))
        })();
        self.data.borrow_mut().in_on_write = false;
        result
    }

    pub fn reload(&mut self, script: LuaScript, reset_state: bool) -> Result<()> {
        let lua = engine::new_vm(&self.cfg)?;
        crate::script::install_require(&lua, &self.require_paths)?;
        script.load_into(&lua)?;
        let manifest = manifest::detect(&lua);
        if !manifest.any() {
            return Err(Error::Script(
                "script defines no on_init/on_tick/on_write/on_start/on_stop".to_string(),
            ));
        }
        let state = lua.create_table()?;
        let ctx_api = ctx::install_with_io(
            &lua,
            self.data.clone(),
            &state,
            self.rng.clone(),
            self.io.clone(),
        )?;
        if !reset_state {
            copy_table_values(&lua, &self.state, &state)?;
        }
        // Clear only after every fallible step: a failed reload must leave the
        // old VM's live connections untouched (D124).
        if reset_state {
            if let Some(io) = &self.io {
                io.borrow_mut().clear();
            }
        }
        self.script = script;
        self.lua = lua;
        self.state = state;
        self.ctx_api = ctx_api;
        self.manifest = manifest;
        self.fail_count = 0;
        self.degraded = false;
        self.last_error = None;
        Ok(())
    }

    pub fn mark_failure(&mut self, message: String, threshold: u32) {
        self.fail_count = self.fail_count.saturating_add(1);
        self.last_error = Some(message);
        if self.fail_count >= threshold {
            self.degraded = true;
        }
    }

    pub fn mark_success(&mut self) {
        self.fail_count = 0;
        self.last_error = None;
    }
}

fn copy_table_values(lua: &Lua, from: &Table, to: &Table) -> mlua::Result<()> {
    for pair in from.pairs::<LuaValue, LuaValue>() {
        let (key, value) = pair?;
        to.set(copy_value(lua, key)?, copy_value(lua, value)?)?;
    }
    Ok(())
}

fn copy_value(lua: &Lua, value: LuaValue) -> mlua::Result<LuaValue> {
    match value {
        LuaValue::Nil => Ok(LuaValue::Nil),
        LuaValue::Boolean(_) | LuaValue::Integer(_) | LuaValue::Number(_) => Ok(value),
        LuaValue::String(text) => Ok(LuaValue::String(
            lua.create_string(text.to_str()?.as_ref())?,
        )),
        LuaValue::Table(table) => {
            let copied = lua.create_table()?;
            copy_table_values(lua, &table, &copied)?;
            Ok(LuaValue::Table(copied))
        }
        other => Err(mlua::Error::RuntimeError(format!(
            "cannot preserve Lua state value {other:?}"
        ))),
    }
}
