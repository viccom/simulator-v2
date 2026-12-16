//! C5 / D93: `devices` + `filter` are the *declared* scope of a driver, and a
//! mapping that points outside it is a configuration error — not something to
//! discover on the wire as a zero.
//!
//! Before this, five of the eight mapping faces called `driver_device_set` and
//! threw the answer away (`let _ = selected;`), and S7PPI/DLT645 never called
//! it at all. So a driver configured for `devices: [a]` could still read
//! `b.value` because the mapping table alone decided the projection, and the
//! overlap rule (D23) was silently inconsistent with what the wire served.

use std::fs;

use sim_core::model::Model;
use sim_core::validate::{driver_device_set, driver_point_scope, DriverPointRef};

fn load(name: &str, body: &str) -> Model {
    let dir =
        std::env::temp_dir().join(format!("simulator-v2-scope-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("plant.yaml");
    fs::write(&path, body).unwrap();
    Model::load(&path).unwrap_or_else(|error| panic!("{name}: the plant must load: {error}"))
}

fn bench_point(id: &str) -> String {
    format!(
        "      - {{ id: {id}, type: u16, kind: measurement, access: R, owner: source, default: 1,\n          source: {{ constant: {{ value: 1 }} }} }}"
    )
}

/// One driver whose `devices:` line and mapping table are supplied by the case.
fn plant(devices: &str, mappings: &str, extra_device: bool) -> String {
    let mut vars = vec![bench_point("a"), bench_point("b")];
    if extra_device {
        vars.push(bench_point("c"));
    }
    format!(
        r#"
version: 1
plant: {{ id: scope-bench }}
simulation: {{ tick_ms: 20, clock: virtual, epoch_ms: 0 }}
rest: {{ enabled: false }}
device_types:
  bench:
    variables:
{vars}
devices:
  - {{ id: dev1, type: bench }}
  - {{ id: dev2, type: bench }}
  - {{ id: off2, type: bench, enabled: false }}
drivers:
  s71:
    protocol: s7
    bind: "127.0.0.1:0"
{devices}
    options:
      mappings:
{mappings}
"#,
        vars = vars.join("\n"),
        devices = devices,
        mappings = mappings
    )
}

#[test]
fn a_mapping_outside_the_declared_device_set_is_rejected_with_a_pointer() {
    let model = load(
        "outside",
        &plant(
            "    devices: [dev1]",
            "        - { point: dev2.a, area: db, db: 1, byte: 0, type: u16 }",
            false,
        ),
    );
    let driver = &model.drivers["s71"];
    let error = driver_point_scope(
        &model,
        "s71",
        driver,
        &[DriverPointRef::new(
            "/drivers/s71/options/mappings/0/point",
            "dev2.a",
        )],
    )
    .expect_err("dev2 is not in the declared scope");
    let sim_core::error::Error::Validation(validation) = error else {
        panic!("expected a validation error, got {error:?}");
    };
    assert_eq!(
        validation.pointer, "/drivers/s71/options/mappings/0/point",
        "the error must point at the offending mapping row"
    );
    assert!(
        validation.message.contains("dev2.a"),
        "the message must name the point: {}",
        validation.message
    );
}

#[test]
fn a_mapping_to_a_variable_that_does_not_exist_is_rejected() {
    let model = load(
        "dangling",
        &plant(
            "    devices: [dev1]",
            "        - { point: dev1.nope, area: db, db: 1, byte: 0, type: u16 }",
            false,
        ),
    );
    let error = driver_point_scope(
        &model,
        "s71",
        &model.drivers["s71"],
        &[DriverPointRef::new(
            "/drivers/s71/options/mappings/0/point",
            "dev1.nope",
        )],
    )
    .expect_err("dev1.nope is not a model point");
    assert!(
        error.to_string().contains("dev1.nope"),
        "the message must name the missing point: {error}"
    );
}

#[test]
fn a_mapping_to_a_disabled_device_inside_the_scope_is_allowed() {
    // D93: disabling a device must not rewrite driver config. The mapping stays
    // (a lazy reference), which is also what blocks deleting that device.
    let model = load(
        "disabled",
        &plant(
            "    devices: [dev1, off2]",
            "        - { point: off2.a, area: db, db: 1, byte: 0, type: u16 }",
            false,
        ),
    );
    let scope = driver_point_scope(
        &model,
        "s71",
        &model.drivers["s71"],
        &[DriverPointRef::new(
            "/drivers/s71/options/mappings/0/point",
            "off2.a",
        )],
    )
    .expect("a disabled device in the declared set is a valid, lazy mapping");
    assert!(
        !scope.contains("off2.a"),
        "the runtime scope excludes disabled devices: {scope:?}"
    );
}

#[test]
fn an_omitted_device_list_selects_every_device_including_disabled_ones() {
    // The declared scope (what deletion protection consults) and the runtime
    // scope (what projects) are different sets on purpose.
    let model = load(
        "wildcard",
        &plant(
            "",
            "        - { point: dev1.a, area: db, db: 1, byte: 0, type: u16 }",
            false,
        ),
    );
    let driver = &model.drivers["s71"];
    let declared =
        driver_device_set(&model, "s71", driver).expect("an omitted devices list is legal");
    assert_eq!(
        declared,
        ["dev1".to_string(), "dev2".to_string()]
            .into_iter()
            .collect(),
        "the runtime set must hold enabled devices only"
    );
    let scope = driver_point_scope(
        &model,
        "s71",
        driver,
        &[DriverPointRef::new(
            "/drivers/s71/options/mappings/0/point",
            "off2.b",
        )],
    )
    .expect("an omitted device list covers every device, so a disabled one is still in scope");
    assert!(!scope.contains("off2.b"));
}

#[test]
fn a_wildcard_scope_covers_every_variable_of_the_enabled_devices() {
    let model = load(
        "full",
        &plant(
            "    devices: [\"*\"]",
            "        - { point: dev1.a, area: db, db: 1, byte: 0, type: u16 }",
            true,
        ),
    );
    let scope = driver_point_scope(
        &model,
        "s71",
        &model.drivers["s71"],
        &[
            DriverPointRef::new("/drivers/s71/options/mappings/0/point", "dev1.a"),
            DriverPointRef::new("/drivers/s71/options/mappings/1/point", "dev2.c"),
        ],
    )
    .expect("every enabled device is in scope");
    assert!(scope.contains("dev1.a"));
    assert!(scope.contains("dev2.c"), "got {scope:?}");
    assert!(
        !scope.contains("off2.a"),
        "a disabled device never enters the runtime scope"
    );
}

#[test]
fn a_filter_scope_respects_types_and_groups() {
    let model = load(
        "filter",
        &plant(
            "    filter:\n      types: [bench]",
            "        - { point: dev1.a, area: db, db: 1, byte: 0, type: u16 }",
            false,
        ),
    );
    let scope = driver_point_scope(
        &model,
        "s71",
        &model.drivers["s71"],
        &[DriverPointRef::new(
            "/drivers/s71/options/mappings/0/point",
            "dev1.a",
        )],
    )
    .expect("the type filter matches bench");
    assert!(scope.contains("dev1.a"));
}
