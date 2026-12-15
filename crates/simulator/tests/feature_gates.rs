//! Feature-trim error paths (T4.0).
//!
//! The binary under test is built with the same feature set as this test
//! target, so the assertions are split by `cfg` and hold in the `minimal`
//! (`--no-default-features --features rest`), `default` and `full` builds.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "simulator-v2-features-{}-{name}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// A source-only project: no scripts, no protocol drivers.
fn write_source_only(dir: &Path) -> PathBuf {
    let path = dir.join("source-only.yaml");
    fs::write(
        &path,
        r#"
version: 1
plant: { id: feature-bench }
simulation: { tick_ms: 10, clock: real, epoch_ms: 0 }
rest: { enabled: false }
device_types:
  bench:
    variables:
      - { id: value, type: u16, kind: measurement, access: R, owner: source, default: 3,
          source: { constant: { value: 3 } } }
devices:
  - { id: dev1, type: bench }
"#,
    )
    .unwrap();
    path
}

fn write_scripted(dir: &Path) -> PathBuf {
    fs::write(
        dir.join("loop.lua"),
        "function on_tick(ctx, dt) ctx:set(\"value\", 1) end\n",
    )
    .unwrap();
    let path = dir.join("scripted.yaml");
    fs::write(
        &path,
        r#"
version: 1
plant: { id: feature-bench }
simulation: { tick_ms: 10, clock: real, epoch_ms: 0 }
scripts_root: "."
rest: { enabled: false }
device_types:
  bench:
    default_script: loop.lua
    variables:
      - { id: value, type: f32, kind: measurement, access: R, owner: script }
devices:
  - { id: dev1, type: bench }
"#,
    )
    .unwrap();
    path
}

fn write_drivers(dir: &Path, extra: &str) -> PathBuf {
    let path = dir.join("drivers.yaml");
    fs::write(
        &path,
        format!(
            r#"
version: 1
plant: {{ id: feature-bench }}
simulation: {{ tick_ms: 10, clock: real, epoch_ms: 0 }}
rest: {{ enabled: false }}
device_types:
  bench:
    variables:
      - {{ id: value, type: u16, kind: measurement, access: R, owner: source, default: 3,
          source: {{ constant: {{ value: 3 }} }} }}
devices:
  - {{ id: dev1, type: bench }}
drivers:
{extra}
"#
        ),
    )
    .unwrap();
    path
}

fn check(path: &Path) -> (bool, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_simulator"))
        .args(["check", path.to_str().unwrap()])
        .output()
        .expect("run simulator check");
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    (output.status.success(), stderr)
}

#[test]
fn source_only_config_always_checks_clean() {
    let dir = temp_dir("source-only");
    let (ok, stderr) = check(&write_source_only(&dir));
    assert!(
        ok,
        "source-only must check clean without any feature: {stderr}"
    );
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn scripted_config_follows_the_lua_feature() {
    let dir = temp_dir("scripted");
    let (ok, stderr) = check(&write_scripted(&dir));
    #[cfg(feature = "lua")]
    assert!(ok, "with `lua` the script must validate: {stderr}");
    #[cfg(not(feature = "lua"))]
    {
        assert!(!ok, "without `lua` the script must be rejected");
        assert!(
            stderr.contains("without the `lua` feature"),
            "rejection must name the missing feature: {stderr}"
        );
    }
    let _ = fs::remove_dir_all(dir);
}

#[cfg(not(feature = "modbus"))]
#[test]
fn uncompiled_protocol_is_rejected_not_ignored() {
    let dir = temp_dir("no-modbus");
    let (ok, stderr) = check(&write_drivers(
        &dir,
        "  mb1:\n    protocol: modbus\n    bind: \"127.0.0.1:0\"\n    devices: [dev1]",
    ));
    assert!(!ok, "a driver whose protocol is not compiled in must fail");
    assert!(
        stderr.contains("not compiled in"),
        "error must say the protocol is not compiled in: {stderr}"
    );
    let _ = fs::remove_dir_all(dir);
}

#[cfg(feature = "modbus")]
#[test]
fn compiled_protocol_checks_clean() {
    let dir = temp_dir("with-modbus");
    let (ok, stderr) = check(&write_drivers(
        &dir,
        "  mb1:\n    protocol: modbus\n    bind: \"127.0.0.1:0\"\n    devices: [dev1]",
    ));
    assert!(
        ok,
        "with `modbus` compiled in the driver must validate: {stderr}"
    );
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn reserved_m5_protocols_are_always_rejected() {
    // M4 reserves these feature names but must not register or fake them.
    let dir = temp_dir("reserved");
    for protocol in ["iec101", "pmu", "s7", "eip", "melsec", "fins", "dlms"] {
        let path = write_drivers(
            &dir,
            &format!(
                "  {protocol}1:\n    protocol: {protocol}\n    bind: \"127.0.0.1:0\"\n    devices: [dev1]"
            ),
        );
        let (ok, stderr) = check(&path);
        assert!(!ok, "{protocol} must not be accepted in this build");
        assert!(
            stderr.contains("not compiled in"),
            "{protocol} must report Unsupported: {stderr}"
        );
    }
    let _ = fs::remove_dir_all(dir);
}

/// The RTU face is gated separately from Modbus TCP (D57): `transport: rtu` is
/// only valid once `modbus-rtu` is compiled in, and `GET /api/v1/features` must
/// report the face exactly when the driver exists.
#[cfg(feature = "modbus-rtu")]
#[test]
fn rtu_face_is_advertised_when_compiled() {
    assert!(
        simulator::manager::available_features().contains(&"modbus-rtu"),
        "the features list must include the compiled rtu face"
    );
    let dir = temp_dir("rtu-compiled");
    let (ok, stderr) = check(&write_drivers(
        &dir,
        "  mb_rtu:\n    protocol: modbus\n    bind: \"/dev/ttyUSB-sim-v2\"\n    devices: [dev1]\n    options: { transport: rtu }",
    ));
    assert!(ok, "with `modbus-rtu` the rtu face must validate: {stderr}");
    let _ = fs::remove_dir_all(dir);
}

#[cfg(not(feature = "modbus-rtu"))]
#[test]
fn rtu_face_is_rejected_when_not_compiled() {
    assert!(
        !simulator::manager::available_features().contains(&"modbus-rtu"),
        "the features list must not advertise a face that is not compiled in"
    );
    // TCP compiles but RTU does not, so the same protocol must be accepted on
    // one face and refused on the other.
    let dir = temp_dir("rtu-absent");
    let (ok, stderr) = check(&write_drivers(
        &dir,
        "  mb_rtu:\n    protocol: modbus\n    bind: \"/dev/ttyUSB-sim-v2\"\n    devices: [dev1]\n    options: { transport: rtu }",
    ));
    assert!(!ok, "without `modbus-rtu` the rtu face must fail");
    assert!(
        stderr.contains("not compiled in") && stderr.contains("modbus-rtu"),
        "the error must name the missing face: {stderr}"
    );
    let _ = fs::remove_dir_all(dir);
}
