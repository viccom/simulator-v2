use std::path::PathBuf;

use mlua::{Lua, Value as LuaValue};
use sim_core::config::LuaCfg;

use crate::engine;
use crate::manifest::{self, Manifest};
use crate::{Error, Result};

#[derive(Debug, Clone)]
pub struct LuaScript {
    pub name: String,
    pub path: PathBuf,
    pub source: String,
}

impl LuaScript {
    pub fn load_into(&self, lua: &mlua::Lua) -> Result<()> {
        lua.load(&self.source)
            .set_name(&self.name)
            .exec()
            .map_err(Error::from)
    }

    pub fn dry_run(&self, cfg: &LuaCfg) -> Result<Manifest> {
        self.dry_run_with_roots(cfg, &[])
    }

    pub fn dry_run_with_roots(&self, cfg: &LuaCfg, roots: &[PathBuf]) -> Result<Manifest> {
        let lua = engine::new_vm(cfg)?;
        install_require(&lua, roots)?;
        self.load_into(&lua)?;
        let manifest = manifest::detect(&lua);
        if !manifest.any() {
            return Err(Error::Script(
                "script defines no on_init/on_tick/on_write/on_start/on_stop".to_string(),
            ));
        }
        Ok(manifest)
    }
}

pub fn install_require(lua: &Lua, roots: &[PathBuf]) -> mlua::Result<()> {
    let roots = roots.to_vec();
    let loaded = lua.create_table()?;
    let cache = loaded.clone();
    lua.globals().set(
        "require",
        lua.create_function(move |lua, name: String| {
            if let Ok(value) = cache.get::<LuaValue>(name.clone()) {
                if !value.is_nil() {
                    return Ok(value);
                }
            }
            let path = resolve_module(&roots, &name).ok_or_else(|| {
                mlua::Error::RuntimeError(format!("module {name:?} is not allowed or not found"))
            })?;
            let source = std::fs::read_to_string(&path).map_err(|error| {
                mlua::Error::RuntimeError(format!("cannot read {}: {error}", path.display()))
            })?;
            let value: LuaValue = lua
                .load(&source)
                .set_name(path.to_string_lossy().as_ref())
                .eval()?;
            cache.set(name, value.clone())?;
            Ok(value)
        })?,
    )?;
    Ok(())
}

fn resolve_module(roots: &[PathBuf], name: &str) -> Option<PathBuf> {
    if name.is_empty()
        || name.starts_with('/')
        || name.contains("..")
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '/'))
    {
        return None;
    }
    let relative = format!("{}.lua", name.replace('.', "/"));
    roots
        .iter()
        .map(|root| root.join(&relative))
        .find(|path| path.is_file())
}
