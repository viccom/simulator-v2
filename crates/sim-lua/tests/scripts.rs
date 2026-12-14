use std::path::PathBuf;

use sim_core::config::LuaCfg;
use sim_lua::engine;
use sim_lua::loader;
use sim_lua::script::{self, LuaScript};

fn stdlib() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../stdlib")
}

#[test]
fn dry_run_detects_callbacks_and_rejects_empty_scripts() {
    let script = LuaScript {
        name: "test.lua".to_string(),
        path: PathBuf::from("test.lua"),
        source: "function on_tick(ctx, dt) end".to_string(),
    };
    let manifest = script.dry_run(&LuaCfg::default()).unwrap();
    assert!(manifest.on_tick);
    assert!(!manifest.on_write);

    let empty = LuaScript {
        name: "empty.lua".to_string(),
        path: PathBuf::from("empty.lua"),
        source: "local x = 1".to_string(),
    };
    assert!(empty.dry_run(&LuaCfg::default()).is_err());
}

#[test]
fn loader_reads_scripts_and_rejects_path_traversal() {
    let dir = std::env::temp_dir().join(format!("simulator-v2-loader-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("ok.lua"), "function on_tick() end").unwrap();
    let script = loader::load_script(&dir, "ok.lua").unwrap();
    assert_eq!(script.name, "ok.lua");
    assert!(loader::load_script(&dir, "../ok.lua").is_err());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn require_resolves_only_stdlib_and_physics_works() {
    let lua = engine::new_vm(&LuaCfg::default()).unwrap();
    script::install_require(&lua, &[stdlib()]).unwrap();
    let (clamped, lag): (f64, f64) = lua
        .load("local p = require('physics'); return p.clamp(5, 0, 3), p.lag(0, 10, 1, 1)")
        .eval()
        .unwrap();
    assert_eq!(clamped, 3.0);
    assert!((lag - 6.321205588).abs() < 1e-6, "lag={lag}");
    let (ok, _): (bool, mlua::Value) = lua
        .load("pcall(function() require('../../etc/passwd') end)")
        .eval()
        .unwrap();
    assert!(!ok);
}

#[test]
fn dry_run_with_roots_matches_runtime_require_behavior() {
    let script = LuaScript {
        name: "require.lua".to_string(),
        path: PathBuf::from("require.lua"),
        source: "local p = require('physics')\nfunction on_tick(ctx, dt) end".to_string(),
    };
    assert!(script.dry_run(&LuaCfg::default()).is_err());
    assert!(script
        .dry_run_with_roots(&LuaCfg::default(), &[stdlib()])
        .is_ok());
}
