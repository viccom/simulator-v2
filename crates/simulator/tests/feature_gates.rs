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
fn uncompiled_m5_protocols_are_rejected() {
    // Once a feature is compiled in its dedicated e2e owns the positive path;
    // this case only proves that every *missing* face fails loudly instead of
    // being silently ignored. In a full build the list is empty.
    let dir = temp_dir("m5-uncompiled");
    let cases = [
        ("iec101", cfg!(feature = "iec101"), "/dev/ttyUSB-sim-v2"),
        ("pmu", cfg!(feature = "pmu"), "127.0.0.1:0"),
        ("s7", cfg!(feature = "s7"), "127.0.0.1:0"),
        ("eip", cfg!(feature = "eip"), "127.0.0.1:0"),
        ("melsec", cfg!(feature = "melsec"), "127.0.0.1:0"),
        ("fins", cfg!(feature = "fins"), "127.0.0.1:0"),
        ("dlms", cfg!(feature = "dlms"), "127.0.0.1:0"),
        ("dlt645", cfg!(feature = "dlt645"), "127.0.0.1:0"),
    ];
    for (protocol, compiled, bind) in cases {
        if compiled {
            continue;
        }
        let path = write_drivers(
            &dir,
            &format!(
                "  {protocol}1:\n    protocol: {protocol}\n    bind: \"{bind}\"\n    devices: [dev1]"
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

/// The 101 face is a serial protocol (D59): it needs the `iec101` feature, and
/// `available_features` must report it exactly when the driver is compiled in.
#[cfg(feature = "iec101")]
#[test]
fn iec101_face_follows_the_feature() {
    assert!(
        simulator::manager::available_features().contains(&"iec101"),
        "the features list must include the compiled iec101 face"
    );
    let dir = temp_dir("iec101-compiled");
    // A 101 driver is addressed by a serial path; no `transport` key is needed
    // because the protocol has exactly one face.
    let (ok, stderr) = check(&write_drivers(
        &dir,
        "  iec101_1:\n    protocol: iec101\n    bind: \"/dev/ttyUSB-sim-v2\"\n    devices: [dev1]",
    ));
    assert!(ok, "with `iec101` the serial face must validate: {stderr}");
    // Naming a TCP face on a serial-only protocol is a config mistake, caught at
    // check time rather than silently opening a line.
    let (ok, stderr) = check(&write_drivers(
        &dir,
        "  iec101_2:\n    protocol: iec101\n    bind: \"/dev/ttyUSB-sim-v2\"\n    devices: [dev1]\n    options: { transport: tcp }",
    ));
    assert!(!ok, "iec101 has no tcp face");
    assert!(
        stderr.contains("transport"),
        "the error must name the bad transport: {stderr}"
    );
    let _ = fs::remove_dir_all(dir);
}

#[cfg(not(feature = "iec101"))]
#[test]
fn iec101_face_is_rejected_when_not_compiled() {
    assert!(
        !simulator::manager::available_features().contains(&"iec101"),
        "the features list must not advertise a face that is not compiled in"
    );
    // A serial bind proves the refusal is the missing feature, not the address
    // shape: with the feature on, exactly this configuration checks clean.
    let dir = temp_dir("iec101-absent");
    let (ok, stderr) = check(&write_drivers(
        &dir,
        "  iec101_1:\n    protocol: iec101\n    bind: \"/dev/ttyUSB-sim-v2\"\n    devices: [dev1]",
    ));
    assert!(!ok, "without `iec101` the serial face must fail");
    assert!(
        stderr.contains("not compiled in") && stderr.contains("iec101"),
        "the error must name the missing face: {stderr}"
    );
    let _ = fs::remove_dir_all(dir);
}

/// PPI is its own protocol face, not a transport of `s7`: it needs `s7-ppi`, and
/// `available_features` must report it exactly when the driver is compiled in.
#[cfg(feature = "s7-ppi")]
#[test]
fn s7ppi_face_follows_the_feature() {
    assert!(
        simulator::manager::available_features().contains(&"s7-ppi"),
        "the features list must include the compiled s7-ppi face"
    );
    let dir = temp_dir("s7ppi-compiled");
    // Serial-only, so a device path is the address and no `transport` key is
    // needed. The mapping is required: a face with no table has nothing to serve.
    let (ok, stderr) = check(&write_drivers(
        &dir,
        "  ppi_1:\n    protocol: s7ppi\n    bind: \"/dev/ttyUSB-sim-v2\"\n    devices: [dev1]\n    options:\n      mappings:\n        - { point: dev1.value, area: v, byte: 0, type: u16 }",
    ));
    assert!(ok, "with `s7-ppi` the serial face must validate: {stderr}");
    // Naming a TCP face on a serial-only protocol is a config mistake.
    let (ok, stderr) = check(&write_drivers(
        &dir,
        "  ppi_2:\n    protocol: s7ppi\n    bind: \"/dev/ttyUSB-sim-v2\"\n    devices: [dev1]\n    options: { transport: tcp }",
    ));
    assert!(!ok, "s7ppi has no tcp face");
    assert!(
        stderr.contains("transport"),
        "the error must name the bad transport: {stderr}"
    );
    // The `s7` face stays TCP-only: asking it for a line is the mistake this
    // split exists to make loud.
    let (ok, stderr) = check(&write_drivers(
        &dir,
        "  s7_2:\n    protocol: s7\n    bind: \"/dev/ttyUSB-sim-v2\"\n    devices: [dev1]\n    options: { transport: rtu }",
    ));
    assert!(!ok, "s7 has no serial face");
    assert!(
        stderr.contains("transport"),
        "the error must name the bad transport: {stderr}"
    );
    let _ = fs::remove_dir_all(dir);
}

#[cfg(not(feature = "s7-ppi"))]
#[test]
fn s7ppi_face_is_rejected_when_not_compiled() {
    assert!(
        !simulator::manager::available_features().contains(&"s7-ppi"),
        "the features list must not advertise a face that is not compiled in"
    );
    let dir = temp_dir("s7ppi-absent");
    let (ok, stderr) = check(&write_drivers(
        &dir,
        "  ppi_1:\n    protocol: s7ppi\n    bind: \"/dev/ttyUSB-sim-v2\"\n    devices: [dev1]\n    options:\n      mappings:\n        - { point: dev1.value, area: v, byte: 0, type: u16 }",
    ));
    assert!(!ok, "without `s7-ppi` the face must fail");
    assert!(
        stderr.contains("not compiled in") && stderr.contains("s7ppi"),
        "the error must name the missing face: {stderr}"
    );
    let _ = fs::remove_dir_all(dir);
}

/// DL/T 645 has a TCP default face and an optional serial face (`transport:
/// rtu`); both are gated by the single `dlt645` feature, and an implicit
/// mapping/option error must be caught by `check` (D84).
#[cfg(feature = "dlt645")]
#[test]
fn dlt645_face_follows_the_feature() {
    assert!(
        simulator::manager::available_features().contains(&"dlt645"),
        "the features list must include the compiled dlt645 face"
    );
    let dir = temp_dir("dlt645-compiled");
    let (ok, stderr) = check(&write_drivers(
        &dir,
        "  dlt_1:\n    protocol: dlt645\n    bind: \"127.0.0.1:0\"\n    devices: [dev1]\n    options:\n      mappings:\n        - { point: dev1.value, di: \"00010000\" }",
    ));
    assert!(ok, "with `dlt645` the TCP face must validate: {stderr}");

    let (ok, stderr) = check(&write_drivers(
        &dir,
        "  dlt_2:\n    protocol: dlt645\n    bind: \"/dev/ttyUSB-sim-v2\"\n    devices: [dev1]\n    options:\n      transport: rtu\n      mappings:\n        - { point: dev1.value, di: \"00010000\" }",
    ));
    assert!(
        ok,
        "with `dlt645` the serial face (transport: rtu) must validate: {stderr}"
    );

    let (ok, stderr) = check(&write_drivers(
        &dir,
        "  dlt_3:\n    protocol: dlt645\n    bind: \"127.0.0.1:0\"\n    devices: [dev1]",
    ));
    assert!(!ok, "a dlt645 face without mappings is refused");
    assert!(
        stderr.contains("mappings"),
        "the error must name mappings: {stderr}"
    );

    let (ok, stderr) = check(&write_drivers(
        &dir,
        "  dlt_4:\n    protocol: dlt645\n    bind: \"127.0.0.1:0\"\n    devices: [dev1]\n    options:\n      baud: 2400\n      mappings:\n        - { point: dev1.value, di: \"00010000\" }",
    ));
    assert!(!ok, "serial options on the TCP face must be rejected");
    assert!(
        stderr.contains("baud"),
        "the error must name baud: {stderr}"
    );
    let _ = fs::remove_dir_all(dir);
}

#[cfg(not(feature = "dlt645"))]
#[test]
fn dlt645_face_is_rejected_when_not_compiled() {
    assert!(
        !simulator::manager::available_features().contains(&"dlt645"),
        "the features list must not advertise a face that is not compiled in"
    );
    let dir = temp_dir("dlt645-absent");
    let (ok, stderr) = check(&write_drivers(
        &dir,
        "  dlt_1:\n    protocol: dlt645\n    bind: \"127.0.0.1:0\"\n    devices: [dev1]\n    options:\n      mappings:\n        - { point: dev1.value, di: \"00010000\" }",
    ));
    assert!(!ok, "without `dlt645` the face must fail");
    assert!(
        stderr.contains("not compiled in") && stderr.contains("dlt645"),
        "the error must name the missing face: {stderr}"
    );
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
