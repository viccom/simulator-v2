use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn example_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/plant.example.yaml")
}

#[test]
fn check_accepts_example_and_rejects_invalid_config() {
    let output = Command::new(env!("CARGO_BIN_EXE_simulator"))
        .args(["check", example_path().to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("modbus_points=8"), "{stdout}");

    let path =
        std::env::temp_dir().join(format!("simulator-v2-cli-bad-{}.yaml", std::process::id()));
    fs::write(
        &path,
        r#"
version: 1
plant: { id: demo }
device_types:
  bad:
    variables:
      - { id: x, type: f32, kind: control, access: R, owner: client }
devices:
  - { id: d1, type: bad }
"#,
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_simulator"))
        .args(["check", path.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("/device_types/bad/variables/x/access"),
        "{stderr}"
    );
    let _ = fs::remove_file(path);
}

/// D124: `lua.io.enable` must be a valid config and `simulator check` must not
/// run `on_init`, so an opt-in IO script never opens a socket during check.
#[test]
fn check_accepts_opt_in_lua_io_without_running_on_init() {
    let dir = std::env::temp_dir().join(format!("simulator-v2-cli-lua-io-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    // Grab a port and close it: if `check` ever runs `on_init`, the connect
    // fails and the script's assert turns the check red.
    let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let closed_port = probe.local_addr().unwrap().port();
    drop(probe);
    fs::write(
        dir.join("io.lua"),
        format!(
            r#"
function on_init(ctx)
  local ok, err = ctx.io.tcp("plc", {{ host = "127.0.0.1", port = {closed_port} }})
  assert(ok, err)
end

function on_tick(ctx, dt) end
"#
        ),
    )
    .unwrap();
    let path = dir.join("plant.yaml");
    fs::write(
        &path,
        r#"
version: 1
plant: { id: lua-io }
simulation: { tick_ms: 20, clock: virtual, epoch_ms: 0 }
scripts_root: "."
rest: { enabled: false }
lua: { io: { enable: true } }
device_types:
  bench:
    default_script: io.lua
    variables:
      - { id: value, type: f32, kind: measurement, access: R, owner: script }
devices:
  - { id: dev1, type: bench }
"#,
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_simulator"))
        .args(["check", path.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn check_rejects_lua_syntax_errors() {
    let dir = std::env::temp_dir().join(format!("simulator-v2-cli-lua-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("plant.yaml"),
        r#"
version: 1
plant: { id: demo }
scripts_root: "."
device_types:
  bad:
    default_script: bad.lua
    variables:
      - { id: x, type: f32, kind: measurement, access: R, owner: script }
devices:
  - { id: d1, type: bad }
"#,
    )
    .unwrap();
    fs::write(dir.join("bad.lua"), "function on_tick(ctx, dt)").unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_simulator"))
        .args(["check", dir.join("plant.yaml").to_str().unwrap()])
        .output()
        .unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("syntax") || stderr.contains("expected"),
        "{stderr}"
    );
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn migrate_rewrites_a_v1_pair_into_a_loadable_plant() {
    let dir = std::env::temp_dir().join(format!("simulator-v2-cli-migrate-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("config.yaml"),
        r#"
modbus: { bind: "off" }
opcua: { endpoint: "off" }
iec104: { bind: "off" }
rest: { bind: "off" }
points_file: points.yaml
update_ms: 100
"#,
    )
    .unwrap();
    fs::write(
        dir.join("points.yaml"),
        r#"
points:
  - name: temp
    kind: holding_register
    address: 7
    data_type: f32
    source: { constant: { value: 21.5 } }
"#,
    )
    .unwrap();
    let out = dir.join("plant.yaml");
    let output = Command::new(env!("CARGO_BIN_EXE_simulator"))
        .args([
            "migrate",
            dir.join("config.yaml").to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let yaml = fs::read_to_string(&out).unwrap();
    assert!(yaml.contains("modbus"), "{yaml}");
    let checked = Command::new(env!("CARGO_BIN_EXE_simulator"))
        .args(["check", out.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        checked.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&checked.stderr)
    );
    let _ = fs::remove_dir_all(dir);
}
