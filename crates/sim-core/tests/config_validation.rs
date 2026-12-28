use std::fs;
use std::path::{Path, PathBuf};

use sim_core::config::LogCfg;
use sim_core::model::Model;

fn project(name: &str, body: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "simulator-v2-config-validation-{}-{name}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("plant.yaml");
    fs::write(&path, body).unwrap();
    path
}

fn minimal(extra_root: &str, extra_type: &str, extra_device: &str) -> String {
    format!(
        r#"
version: 1
plant: {{ id: validation }}
simulation: {{ tick_ms: 10 }}
scripts_root: scripts
types_root: types
{extra_root}
device_types:
  bench:
    variables:
      - {{ id: value, type: u16, kind: measurement, access: R, owner: source,
          default: 1, source: {{ constant: {{ value: 1 }} }} }}
{extra_type}
devices:
  - {{ id: d1, type: bench }}
{extra_device}
"#
    )
}

fn error(path: &Path) -> String {
    Model::load(path)
        .expect_err("the configuration must be rejected")
        .to_string()
}

#[test]
fn schema_equivalent_counts_and_enums_are_enforced() {
    let path = project(
        "no-types",
        r#"
version: 1
plant: { id: p }
device_types: {}
devices: [{ id: d1, type: t }]
"#,
    );
    assert!(error(&path).contains("/device_types"));

    let path = project(
        "no-devices",
        r#"
version: 1
plant: { id: p }
device_types:
  t:
    variables:
      - { id: v, type: u16, kind: measurement, access: R, owner: source,
          source: { constant: { value: 1 } } }
devices: []
"#,
    );
    assert!(error(&path).contains("/devices"));

    let path = project(
        "empty-type",
        r#"
version: 1
plant: { id: p }
device_types:
  t: { variables: [] }
devices: [{ id: d1, type: t }]
"#,
    );
    assert!(error(&path).contains("at least one variable"));

    let path = project(
        "precision",
        &minimal(
            "",
            "  unused:\n    variables:\n      - { id: p, type: f32, kind: measurement, access: R, owner: source, precision: 19, source: { constant: { value: 1 } } }",
            "",
        ),
    );
    assert!(error(&path).contains("precision"));

    let path = project("log", &minimal("log: { level: verbose }", "", ""));
    assert!(error(&path).contains("/log/level"));

    let path = project(
        "log-ring-capacity-zero",
        &minimal("log: { ring_buffer_capacity: 0 }", "", ""),
    );
    assert!(error(&path).contains("/log/ring_buffer_capacity"));

    let path = project("rest", &minimal("rest: { bind: not-a-host-port }", "", ""));
    assert!(error(&path).contains("/rest/bind"));

    let path = project("lua", &minimal("lua: { mem_limit_mb: 2048 }", "", ""));
    assert!(error(&path).contains("/lua/mem_limit_mb"));

    // D124: the opt-in IO block has its own ranges; the schema and the Rust
    // validator must reject the same values.
    let path = project(
        "lua-io-timeout",
        &minimal("lua: { io: { timeout_ms: 0 } }", "", ""),
    );
    assert!(error(&path).contains("/lua/io/timeout_ms"));

    let path = project(
        "lua-io-connections",
        &minimal("lua: { io: { max_connections: 0 } }", "", ""),
    );
    assert!(error(&path).contains("/lua/io/max_connections"));

    let path = project(
        "lua-io-idle-gap",
        &minimal("lua: { io: { idle_gap_ms: 0 } }", "", ""),
    );
    assert!(error(&path).contains("/lua/io/idle_gap_ms"));

    let path = project(
        "lua-io-allow-empty",
        &minimal("lua: { io: { allow: [\"\"] } }", "", ""),
    );
    assert!(error(&path).contains("/lua/io/allow/0"));
}

#[test]
fn log_config_defaults_to_2000_ring_entries() {
    assert_eq!(LogCfg::default().ring_buffer_capacity, 2000);
}

#[test]
fn lua_io_override_merges_per_device() {
    use sim_core::config::{IoCfg, IoOverrideCfg, LuaCfg, LuaOverrideCfg};

    let base = LuaCfg {
        io: IoCfg {
            timeout_ms: 500,
            ..IoCfg::default()
        },
        ..LuaCfg::default()
    };
    let over = LuaOverrideCfg {
        io: Some(IoOverrideCfg {
            enable: Some(true),
            idle_gap_ms: Some(5),
            ..IoOverrideCfg::default()
        }),
        ..LuaOverrideCfg::default()
    };
    let merged = base.apply_override(&over);
    assert!(merged.io.enable);
    assert_eq!(merged.io.timeout_ms, 500);
    assert_eq!(merged.io.idle_gap_ms, 5);
    assert_eq!(merged.io.max_connections, 8);
}

#[test]
fn a_device_can_opt_into_lua_io_without_enabling_the_plant() {
    let path = project(
        "device-io",
        r#"
version: 1
plant: { id: p }
lua: { io: { enable: false } }
device_types:
  bench:
    variables:
      - { id: v, type: u16, kind: measurement, access: R, owner: source, default: 1,
          source: { constant: { value: 1 } } }
devices:
  - id: d1
    type: bench
    lua: { io: { enable: true, idle_gap_ms: 5 } }
"#,
    );
    let model = Model::load(&path).unwrap();
    let lua = &model.devices["d1"].lua;
    assert!(lua.io.enable);
    assert_eq!(lua.io.idle_gap_ms, 5);
    assert_eq!(lua.io.timeout_ms, 200);
}

#[test]
fn an_unused_type_is_fully_validated() {
    let path = project(
        "unused-owner",
        &minimal(
            "",
            "  spare:\n    variables:\n      - { id: bad, type: u16, kind: control, access: R, owner: client }",
            "",
        ),
    );
    let message = error(&path);
    assert!(
        message.contains("/device_types/spare/variables/bad/access"),
        "{message}"
    );

    let path = project(
        "unused-script",
        &minimal(
            "",
            "  spare:\n    default_script: missing.lua\n    variables:\n      - { id: v, type: u16, kind: measurement, access: R, owner: script }",
            "",
        ),
    );
    assert!(error(&path).contains("script not found"));

    let path = project(
        "unused-source",
        &minimal(
            "",
            "  spare:\n    variables:\n      - { id: wave, type: f32, kind: measurement, access: R, owner: source, source: { sine: { amplitude: 1, period_s: 0 } } }",
            "",
        ),
    );
    assert!(error(&path).contains("period_s"));
}

#[test]
fn disabled_devices_do_not_excuse_bad_sources() {
    let path = project(
        "disabled-source",
        &minimal(
            "",
            "",
            "  - { id: off, type: bench, enabled: false, overrides: { value: { source: { sine: { amplitude: 1, period_s: 0 } } } } }",
        ),
    );
    assert!(error(&path).contains("period_s"));
}

#[test]
fn path_roots_must_stay_inside_the_plant_directory() {
    let path = project(
        "absolute",
        &minimal("", "", "").replace("scripts_root: scripts", "scripts_root: /tmp"),
    );
    assert!(error(&path).contains("relative path"));

    let path = project(
        "parent",
        &minimal("", "", "").replace("scripts_root: scripts", "scripts_root: ../scripts"),
    );
    assert!(error(&path).contains("must not contain `..`"));

    #[cfg(unix)]
    {
        let outside = std::env::temp_dir().join(format!(
            "simulator-v2-config-outside-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&outside);
        fs::create_dir_all(&outside).unwrap();
        let path = project("symlink", &minimal("", "", ""));
        let dir = path.parent().unwrap();
        std::os::unix::fs::symlink(&outside, dir.join("scripts")).unwrap();
        let message = error(&path);
        assert!(message.contains("inside the plant directory"), "{message}");
    }

    let path = project("valid", &minimal("", "", ""));
    Model::load(&path).expect("a relative root inside the project is legal");
}
