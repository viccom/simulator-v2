//! T6.14: the PLC mapping tables are validated **before** a socket opens, so a
//! bad table must fail the way a bad port does — the face never starts. Each of
//! the three vendors had this rule covered only by a unit test over the
//! validator function; nothing asserted that the driver entry point a deployment
//! actually calls (`bind`, reached from `DriverManager` and `simulator check`)
//! enforces it.
//!
//! That gap matters because the call is easy to lose by accident: the checks live
//! in `<proto>/config.rs` and are invoked from `<proto>/server.rs::bind`, so a
//! refactor that moves parsing around can drop the call while every unit test
//! stays green. Asserting through `bind` pins the wiring, not just the rule.
//!
//! Nothing binds here: every case is expected to fail *before* `start`, which is
//! also what keeps `simulator check` free of sockets (D31).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use sim_core::model::Model;
use simulator::eip::EipServer;
use simulator::melsec::MelsecServer;
use simulator::s7::S7Server;

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "simulator-v2-guardrails-{}-{name}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// Two u16 variables is all any of these tables needs in order to overlap.
fn plant(driver: &str, protocol: &str, options: &str) -> String {
    format!(
        r#"
version: 1
plant: {{ id: guardrails }}
simulation: {{ tick_ms: 20, clock: virtual, epoch_ms: 0 }}
rest: {{ enabled: false }}
device_types:
  bench:
    variables:
      - {{ id: a, type: u16, kind: measurement, access: R, owner: source, default: 1,
          source: {{ constant: {{ value: 1 }} }} }}
      - {{ id: b, type: u16, kind: measurement, access: R, owner: source, default: 2,
          source: {{ constant: {{ value: 2 }} }} }}
devices:
  - {{ id: dev1, type: bench }}
drivers:
  {driver}:
    protocol: {protocol}
    bind: "127.0.0.1:0"
    devices: [dev1]
    options:
{options}
"#,
        options = options.trim_end()
    )
}

fn load(dir: &Path, text: &str, tag: &str) -> Model {
    let path = dir.join(format!("{tag}.yaml"));
    fs::write(&path, text).unwrap();
    Model::load(&path).unwrap_or_else(|error| panic!("{tag}: the plant must load: {error}"))
}

/// Bind must fail; hands back the message. `expect_err` would need `Debug`,
/// which the server types do not implement.
fn bind_error<T>(result: Result<T, anyhow::Error>, what: &str) -> String {
    match result {
        Ok(_) => panic!("{what}: bind must have failed"),
        Err(error) => error.to_string(),
    }
}

#[test]
fn s7_bind_refuses_overlapping_and_duplicate_mappings() {
    let dir = temp_dir("s7");

    // Two claims over the same DB byte.
    let overlapping = plant(
        "s71",
        "s7",
        r#"
      mappings:
        - { point: dev1.a, area: db, db: 1, byte: 0, type: u16 }
        - { point: dev1.b, area: db, db: 1, byte: 0, type: u16 }
"#,
    );
    let model = load(&dir, &overlapping, "s7-overlap");
    let error = bind_error(S7Server::bind(&model, "s71"), "overlapping DB range");
    assert!(
        error.contains("overlap"),
        "the error must name the rule: {error}"
    );

    // The same rule on a bit area rather than a byte area.
    let bits = plant(
        "s71",
        "s7",
        r#"
      mappings:
        - { point: dev1.a, area: mk, byte: 0, bit: 0, type: bool }
        - { point: dev1.b, area: mk, byte: 0, bit: 0, type: bool }
"#,
    );
    let model = load(&dir, &bits, "s7-bits");
    let error = bind_error(S7Server::bind(&model, "s71"), "two points on one M bit");
    assert!(
        error.contains("overlap") && error.contains("area mk"),
        "the error must name the bit-area collision: {error}"
    );
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn melsec_bind_refuses_overlapping_and_misplaced_mappings() {
    let dir = temp_dir("melsec");

    // D100 as u32 occupies D100..=D101, so a second claim at D101 overlaps it.
    let overlapping = plant(
        "melsec1",
        "melsec",
        r#"
      mappings:
        - { point: dev1.a, device: D, address: 100, type: u32 }
        - { point: dev1.b, device: D, address: 101, type: u16 }
"#,
    );
    let model = load(&dir, &overlapping, "melsec-overlap");
    let error = bind_error(MelsecServer::bind(&model, "melsec1"), "overlapping D range");
    assert!(
        error.contains("overlap"),
        "the error must name the rule: {error}"
    );

    // A bool on a word-only device is the other half of the same guard.
    let misplaced = plant(
        "melsec1",
        "melsec",
        r#"
      mappings:
        - { point: dev1.a, device: D, address: 100, type: bool }
"#,
    );
    let model = load(&dir, &misplaced, "melsec-misplaced");
    let error = bind_error(
        MelsecServer::bind(&model, "melsec1"),
        "a bit type on a word device",
    );
    assert!(
        error.contains("is word but type bool"),
        "the error must name the misplaced bit: {error}"
    );
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn eip_bind_refuses_duplicate_tags_and_overlapping_assemblies() {
    let dir = temp_dir("eip");

    // One tag name mapped twice: the registry would keep whichever write landed
    // last and answer the other point under a name the operator cannot see.
    let duplicate_tag = plant(
        "eip1",
        "eip",
        r#"
      tags:
        - { point: dev1.a, tag: Dup, type: uint }
        - { point: dev1.b, tag: Dup, type: uint }
      assemblies: []
      assembly_points: []
"#,
    );
    let model = load(&dir, &duplicate_tag, "eip-dup-tag");
    let error = bind_error(EipServer::bind(&model, "eip1"), "duplicated tag name");
    assert!(
        error.contains("more than once"),
        "the error must name the rule: {error}"
    );

    // The mirror defect: one point published under two tags.
    let duplicate_point = plant(
        "eip1",
        "eip",
        r#"
      tags:
        - { point: dev1.a, tag: First, type: uint }
        - { point: dev1.a, tag: Second, type: uint }
      assemblies: []
      assembly_points: []
"#,
    );
    let model = load(&dir, &duplicate_point, "eip-dup-point");
    let error = bind_error(
        EipServer::bind(&model, "eip1"),
        "one point mapped to two tags",
    );
    assert!(
        error.contains("more than once"),
        "the error must name the duplicated point: {error}"
    );

    // Overlapping members inside one assembly: the wire layout is ambiguous.
    let overlapping = plant(
        "eip1",
        "eip",
        r#"
      tags: []
      assemblies:
        - { instance: 100, kind: input, size: 8 }
      assembly_points:
        - { point: dev1.a, assembly: 100, offset: 0, type: uint }
        - { point: dev1.b, assembly: 100, offset: 0, type: uint }
"#,
    );
    let model = load(&dir, &overlapping, "eip-asm-overlap");
    let error = bind_error(EipServer::bind(&model, "eip1"), "two members at one offset");
    assert!(
        error.contains("overlap"),
        "the error must name the rule: {error}"
    );
    let _ = fs::remove_dir_all(dir);
}

/// Positive control: a well-formed table for each vendor does bind. Without it
/// the three tests above could pass because of an unrelated load or parse failure
/// rather than the guardrail under test.
#[test]
fn well_formed_tables_still_bind() {
    let dir = temp_dir("ok");

    let s7 = plant(
        "s71",
        "s7",
        r#"
      mappings:
        - { point: dev1.a, area: db, db: 1, byte: 0, type: u16 }
        - { point: dev1.b, area: db, db: 1, byte: 2, type: u16 }
"#,
    );
    assert!(
        S7Server::bind(&load(&dir, &s7, "s7-ok"), "s71").is_ok(),
        "a disjoint S7 table must bind"
    );

    let melsec = plant(
        "melsec1",
        "melsec",
        r#"
      mappings:
        - { point: dev1.a, device: D, address: 100, type: u32 }
        - { point: dev1.b, device: D, address: 110, type: u16 }
"#,
    );
    assert!(
        MelsecServer::bind(&load(&dir, &melsec, "melsec-ok"), "melsec1").is_ok(),
        "a disjoint MELSEC table must bind"
    );

    let eip = plant(
        "eip1",
        "eip",
        r#"
      tags:
        - { point: dev1.a, tag: A, type: uint }
        - { point: dev1.b, tag: B, type: uint }
      assemblies:
        - { instance: 100, kind: input, size: 8 }
      assembly_points:
        - { point: dev1.a, assembly: 100, offset: 0, type: uint }
        - { point: dev1.b, assembly: 100, offset: 2, type: uint }
"#,
    );
    assert!(
        EipServer::bind(&load(&dir, &eip, "eip-ok"), "eip1").is_ok(),
        "a disjoint EIP table must bind"
    );

    let _ = fs::remove_dir_all(dir);
}

/// `simulator check` must resolve driver options exactly as `run` does, without
/// opening a socket. Before T6.9 it only verified "bind present and face
/// compiled", so an S7 face with no mapping table passed check and then failed
/// at startup — found while proving the shipped examples actually run, not by a
/// test aimed at the CLI.
#[test]
fn check_rejects_options_that_only_bind_would_catch() {
    let dir = temp_dir("check-vs-run");

    // Valid model and driver, but no `mappings`: S7Server::bind refuses it.
    let path = dir.join("no-mappings.yaml");
    fs::write(
        &path,
        plant(
            "s71",
            "s7",
            r#"
      max_connections: 4
"#,
        ),
    )
    .unwrap();
    assert!(
        S7Server::bind(
            &load(&dir, &fs::read_to_string(&path).unwrap(), "guard"),
            "s71"
        )
        .is_err(),
        "the fixture must be one bind refuses, or this case proves nothing"
    );

    let output = Command::new(env!("CARGO_BIN_EXE_simulator"))
        .args(["check", path.to_str().unwrap()])
        .output()
        .expect("run simulator check");
    assert!(
        !output.status.success(),
        "check accepted a plant that run refuses; stdout: {}",
        String::from_utf8_lossy(&output.stdout)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("mappings is required"),
        "the error must be the one bind produces: {stderr}"
    );

    // The same plant with a table passes, so the rejection is about the option
    // table and not a blanket failure of the fixture.
    let ok_path = dir.join("with-mappings.yaml");
    fs::write(
        &ok_path,
        plant(
            "s71",
            "s7",
            r#"
      mappings:
        - { point: dev1.a, area: db, db: 1, byte: 0, type: u16 }
"#,
        ),
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_simulator"))
        .args(["check", ok_path.to_str().unwrap()])
        .output()
        .expect("run simulator check");
    assert!(
        output.status.success(),
        "a well-formed table must still pass check: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let _ = fs::remove_dir_all(dir);
}
