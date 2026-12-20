use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use sim_core::config::{LuaCfg, Owner};
use sim_core::data::DataValue;
use sim_core::quality::Quality;
use sim_core::seed::Rng;
use sim_core::snapshot::DeviceSnapshot;
use sim_core::value::{DataType, Scalar, Value};
use sim_lua::ctx::{self, CtxData, CtxVar};
use sim_lua::engine;

fn cfg() -> LuaCfg {
    LuaCfg::default()
}

fn var(index: usize, owner: Owner, script_override: bool, script_writable: bool) -> CtxVar {
    CtxVar {
        index,
        data_type: DataType::F32,
        owner,
        script_override,
        script_writable,
    }
}

fn data() -> Rc<RefCell<CtxData>> {
    let snapshot = DeviceSnapshot::new(
        "dev",
        vec!["a".to_string(), "b".to_string(), "c".to_string()],
        vec![
            DataValue::good(Value::Float(1.0), 10),
            DataValue::good(Value::UInt(2), 10),
            DataValue::good(Value::Float(3.0), 10),
        ],
    );
    let mut vars = BTreeMap::new();
    vars.insert("a".to_string(), var(0, Owner::Script, false, false));
    vars.insert(
        "b".to_string(),
        CtxVar {
            index: 1,
            data_type: DataType::U16,
            owner: Owner::Source,
            script_override: true,
            script_writable: false,
        },
    );
    vars.insert("c".to_string(), var(2, Owner::Client, false, true));
    let mut params = BTreeMap::new();
    params.insert("gain".to_string(), Scalar::Float(2.0));
    let writes = (0..vars.len()).map(|_| None).collect();
    Rc::new(RefCell::new(CtxData {
        device_id: "dev".to_string(),
        snapshot,
        vars,
        params,
        now_s: 1.5,
        local_day_sec: Some(9 * 3600),
        writes,
        in_on_write: false,
    }))
}

fn install(lua: &mlua::Lua, data: Rc<RefCell<CtxData>>) -> mlua::Result<mlua::Table> {
    let state = lua.create_table()?;
    let rng = Rc::new(RefCell::new(Rng::new(42)));
    let table = ctx::install(lua, data, &state, rng)?;
    lua.globals().set("ctx", table.clone())?;
    Ok(table)
}

#[test]
fn ctx_get_set_quality_param_and_time() {
    let lua = engine::new_vm(&cfg()).unwrap();
    let data = data();
    install(&lua, data.clone()).unwrap();
    let (old_a, gain, quality, now, local_day_sec): (f64, f64, String, f64, u32) = lua
        .load(
            r#"
            ctx:set("a", 2.5)
            ctx:set_quality("a", "uncertain", "high")
            ctx:set("b", 3)
            return ctx:get("a"), ctx:param("gain"), ctx:get_full("a").quality, ctx:now(),
              ctx:local_day_sec()
            "#,
        )
        .eval()
        .unwrap();
    assert_eq!(old_a, 1.0);
    assert_eq!(gain, 2.0);
    assert_eq!(quality, "good");
    assert_eq!(now, 1.5);
    assert_eq!(local_day_sec, 9 * 3600);
    let writes = ctx::take_writes(&data);
    assert_eq!(writes.len(), 2);
    let a = writes.iter().find(|write| write.variable == "a").unwrap();
    assert_eq!(a.value, Value::Float(2.5));
    assert_eq!(a.quality, Some(Quality::Uncertain));
    assert_eq!(a.reason.as_deref(), Some("high"));
    let b = writes.iter().find(|write| write.variable == "b").unwrap();
    assert_eq!(b.value, Value::UInt(3));
}

#[test]
fn ctx_rejects_unknown_tag_bad_type_and_denied_owner() {
    let lua = engine::new_vm(&cfg()).unwrap();
    let data = data();
    data.borrow_mut().vars.get_mut("c").unwrap().script_writable = false;
    install(&lua, data).unwrap();
    let (unknown, bad_type, denied): (bool, bool, bool) = lua
        .load(
            r#"
            local unknown = pcall(function() ctx:set("nope", 1) end)
            local bad_type = pcall(function() ctx:set("a", "not-a-number") end)
            local denied = pcall(function() ctx:set("c", 1) end)
            return unknown, bad_type, denied
            "#,
        )
        .eval()
        .unwrap();
    assert!(!unknown);
    assert!(!bad_type);
    assert!(!denied);
}

#[test]
fn ctx_allows_source_override_and_client_script_writable() {
    let lua = engine::new_vm(&cfg()).unwrap();
    let data = data();
    install(&lua, data.clone()).unwrap();
    let (b_ok, c_ok): (bool, bool) = lua
        .load(
            r#"
            local b_ok = pcall(function() ctx:set("b", 4) end)
            local c_ok = pcall(function() ctx:set("c", 5) end)
            return b_ok, c_ok
            "#,
        )
        .eval()
        .unwrap();
    assert!(b_ok);
    assert!(c_ok);
    let writes = ctx::take_writes(&data);
    assert_eq!(writes.len(), 2);
}

#[test]
fn on_write_context_cannot_set_model() {
    let lua = engine::new_vm(&cfg()).unwrap();
    let data = data();
    data.borrow_mut().in_on_write = true;
    install(&lua, data).unwrap();
    let (set_ok, quality_ok): (bool, bool) = lua
        .load(
            r#"
            local set_ok = pcall(function() ctx:set("a", 1) end)
            local quality_ok = pcall(function() ctx:set_quality("a", "good") end)
            return set_ok, quality_ok
            "#,
        )
        .eval()
        .unwrap();
    assert!(!set_ok);
    assert!(!quality_ok);
}

#[test]
fn set_quality_without_set_uses_snapshot_value() {
    let lua = engine::new_vm(&cfg()).unwrap();
    let data = data();
    install(&lua, data.clone()).unwrap();
    lua.load(r#"ctx:set_quality("a", "bad", "fault")"#)
        .exec()
        .unwrap();
    let writes = ctx::take_writes(&data);
    assert_eq!(writes.len(), 1);
    assert_eq!(writes[0].value, Value::Float(1.0));
    assert_eq!(writes[0].quality, Some(Quality::Bad));
}
