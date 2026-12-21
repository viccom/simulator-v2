use mlua::{HookTriggers, Lua, LuaOptions, StdLib};

use sim_core::config::LuaCfg;

pub fn new_vm(cfg: &LuaCfg) -> mlua::Result<Lua> {
    let lua = Lua::new_with(
        StdLib::TABLE | StdLib::STRING | StdLib::MATH | StdLib::COROUTINE,
        LuaOptions::new().catch_rust_panics(true),
    )?;
    reset_instruction_budget(&lua, cfg)?;
    lua.set_memory_limit((cfg.mem_limit_mb as usize).saturating_mul(1024 * 1024))?;
    Ok(lua)
}

/// Re-arms the instruction-count hook so `hook_instr_limit` is a per-callback
/// budget rather than a VM-lifetime one.
///
/// `lua_sethook` resets the VM's instruction counter, so calling this right
/// before each `on_init` / `on_tick` / `on_write` gives every callback the full
/// limit. An infinite loop still trips the hook inside one callback.
pub fn reset_instruction_budget(lua: &Lua, cfg: &LuaCfg) -> mlua::Result<()> {
    let limit = cfg.hook_instr_limit.min(u32::MAX as u64) as u32;
    lua.set_hook(
        HookTriggers::new().every_nth_instruction(limit.max(1)),
        move |_lua, _debug| {
            Err(mlua::Error::RuntimeError(format!(
                "instruction limit ({limit}) exceeded"
            )))
        },
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sim_core::config::IoCfg;

    fn cfg() -> LuaCfg {
        LuaCfg {
            mem_limit_mb: 32,
            hook_instr_limit: 100_000,
            callback_timeout_ms: 1000,
            fail_threshold: 3,
            watch: true,
            io: IoCfg::default(),
        }
    }

    #[test]
    fn dangerous_libraries_are_blocked() {
        let lua = new_vm(&cfg()).unwrap();
        let (ok, _): (bool, mlua::Value) = lua
            .load("pcall(function() return io.read end)")
            .eval()
            .unwrap();
        assert!(!ok);
        let (ok, _): (bool, mlua::Value) = lua
            .load("pcall(function() return os.execute end)")
            .eval()
            .unwrap();
        assert!(!ok);
    }

    #[test]
    fn infinite_loop_is_interrupted() {
        let lua = new_vm(&cfg()).unwrap();
        let result: mlua::Result<()> = lua.load("while true do end").exec();
        assert!(result.is_err());
    }

    #[test]
    fn memory_limit_is_enforced() {
        let mut cfg = cfg();
        cfg.mem_limit_mb = 1;
        let lua = new_vm(&cfg).unwrap();
        let result: mlua::Result<String> = lua
            .load("local s='x'; for i=1,1000000 do s=s..string.rep('x',100) end; return s")
            .eval();
        assert!(result.is_err());
    }

    #[test]
    fn coroutine_library_is_available() {
        let lua = new_vm(&cfg()).unwrap();
        let value: i64 = lua
            .load("local function f() coroutine.yield() end; return 42")
            .eval()
            .unwrap();
        assert_eq!(value, 42);
    }
}
