//! T5.10: every example and every type template must load, dry-run, and pass
//! `simulator check`; `new-device` must copy a template and allocate faces.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_yaml::{Mapping, Value};
use sim_core::model::Model;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "simulator-v2-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn check(path: &Path) -> (bool, String, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_simulator"))
        .args(["check", path.to_str().unwrap()])
        .output()
        .unwrap();
    (
        output.status.success(),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

#[test]
fn every_example_passes_simulator_check() {
    let examples = root().join("examples");
    let mut found = 0;
    for entry in fs::read_dir(&examples).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().and_then(|e| e.to_str()) != Some("yaml") {
            continue;
        }
        found += 1;
        let (ok, stdout, stderr) = check(&path);
        assert!(
            ok,
            "{} failed:\nstdout: {stdout}\nstderr: {stderr}",
            path.display()
        );
    }
    assert!(found > 0, "no example configs found");
}

#[test]
fn every_type_template_loads_and_dry_runs() {
    let types = root().join("types");
    let mut found = 0;
    for entry in fs::read_dir(&types).unwrap() {
        let dir = entry.unwrap().path();
        let type_yaml = dir.join("type.yaml");
        if !type_yaml.is_file() {
            continue;
        }
        found += 1;
        let name = dir.file_name().unwrap().to_str().unwrap().to_string();
        let type_text = fs::read_to_string(&type_yaml).unwrap();
        let mut type_def: Value = serde_yaml::from_str(&type_text).unwrap();
        // The template's default.lua lives next to type.yaml, not in the
        // plant's scripts_root; copy it and point the type at the copy.
        let work = temp_dir(&format!("type-{name}"));
        fs::create_dir_all(work.join("scripts")).unwrap();
        fs::copy(
            dir.join("default.lua"),
            work.join(format!("scripts/{name}.lua")),
        )
        .unwrap();
        type_def.as_mapping_mut().unwrap().insert(
            Value::from("default_script"),
            Value::from(format!("{name}.lua")),
        );
        let mut plant = Mapping::new();
        plant.insert(Value::from("version"), Value::from(1));
        plant.insert(
            Value::from("plant"),
            Value::Mapping({
                let mut p = Mapping::new();
                p.insert(Value::from("id"), Value::from(format!("type-{name}")));
                p
            }),
        );
        plant.insert(
            Value::from("simulation"),
            Value::Mapping({
                let mut s = Mapping::new();
                s.insert(Value::from("tick_ms"), Value::from(100));
                s.insert(Value::from("clock"), Value::from("virtual"));
                s
            }),
        );
        plant.insert(
            Value::from("device_types"),
            Value::Mapping({
                let mut t = Mapping::new();
                t.insert(Value::from(name.as_str()), type_def);
                t
            }),
        );
        plant.insert(
            Value::from("devices"),
            Value::Sequence(vec![Value::Mapping({
                let mut d = Mapping::new();
                d.insert(Value::from("id"), Value::from("d1"));
                d.insert(Value::from("type"), Value::from(name.as_str()));
                d
            })]),
        );
        let path = work.join("plant.yaml");
        fs::write(&path, serde_yaml::to_string(&plant).unwrap()).unwrap();
        let (ok, stdout, stderr) = check(&path);
        assert!(
            ok,
            "type {name} failed:\nstdout: {stdout}\nstderr: {stderr}"
        );
        let model = Model::load(&path).unwrap();
        sim_lua::runtime::validate_model(&model).unwrap();
    }
    assert!(found >= 8, "expected the full type library, found {found}");
}

#[test]
fn new_device_copies_templates_and_allocates_unit_and_ca() {
    let work = temp_dir("new-device");
    fs::create_dir_all(work.join("scripts")).unwrap();
    fs::copy(
        root().join("examples/plant.example.yaml"),
        work.join("plant.yaml"),
    )
    .unwrap();
    fs::copy(
        root().join("examples/scripts/tank.lua"),
        work.join("scripts/tank.lua"),
    )
    .unwrap();
    let types = root().join("types");
    for (id, copy_script) in [("wm1", false), ("wm2", true)] {
        let mut args = vec![
            "new-device".to_string(),
            work.join("plant.yaml").to_str().unwrap().to_string(),
            "--type".to_string(),
            "water_meter".to_string(),
            "--id".to_string(),
            id.to_string(),
            "--types-root".to_string(),
            types.to_str().unwrap().to_string(),
        ];
        if copy_script {
            args.push("--copy-script".to_string());
        }
        let output = Command::new(env!("CARGO_BIN_EXE_simulator"))
            .args(&args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "new-device {id} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let (ok, stdout, stderr) = check(&work.join("plant.yaml"));
    assert!(
        ok,
        "generated plant failed:\nstdout: {stdout}\nstderr: {stderr}"
    );
    let plant: Value =
        serde_yaml::from_str(&fs::read_to_string(work.join("plant.yaml")).unwrap()).unwrap();
    let devices = plant["devices"].as_sequence().unwrap();
    let wm1 = devices.iter().find(|d| d["id"] == "wm1").unwrap();
    let wm2 = devices.iter().find(|d| d["id"] == "wm2").unwrap();
    assert_eq!(wm1["bindings"]["modbus"]["unit_id"], 3);
    assert_eq!(wm2["bindings"]["modbus"]["unit_id"], 4);
    assert_eq!(wm1["bindings"]["iec104"]["ca"], 3);
    assert_eq!(wm2["bindings"]["iec104"]["ca"], 4);
    assert!(work.join("scripts/water_meter.lua").is_file());
    assert!(work.join("scripts/wm2.lua").is_file());
}

#[test]
fn plant_demo_backwash_latch_self_stops() {
    use std::sync::Arc;

    use sim_core::value::Value as Scalar;
    use sim_core::write::WriteSource;
    use sim_lua::runtime::LuaRuntime;

    let work = temp_dir("backwash");
    fs::create_dir_all(work.join("scripts")).unwrap();
    for script in ["plant_demo.lua", "pv_model.lua"] {
        fs::copy(
            root().join("examples/scripts").join(script),
            work.join("scripts").join(script),
        )
        .unwrap();
    }
    let text = fs::read_to_string(root().join("examples/plant-demo.yaml")).unwrap();
    fs::write(
        work.join("plant.yaml"),
        text.replace("clock: real", "clock: virtual"),
    )
    .unwrap();

    let model = Arc::new(Model::load(work.join("plant.yaml")).unwrap());
    let mut runtime = LuaRuntime::new(model).unwrap();
    assert!(runtime
        .write(
            "plant_demo",
            "filter_backwash",
            Scalar::UInt(1),
            WriteSource::Rest,
        )
        .unwrap());

    // 50 ticks x 200 ms = 10 s: still backwashing, about half the budget left.
    runtime.step_virtual_n(50).unwrap();
    let snapshot = runtime.snapshot();
    let device = &snapshot.devices["plant_demo"];
    assert!(matches!(
        device.get("filter_backwashing").unwrap().value,
        Scalar::UInt(1)
    ));
    let remaining = match device.get("filter_backwash_remaining").unwrap().value {
        Scalar::Float(value) => value,
        ref other => panic!("unexpected remaining value: {other:?}"),
    };
    assert!((8.0..=12.0).contains(&remaining), "remaining={remaining}");

    // 60 more ticks (22 s total): the 20 s timer has expired and flow recovered.
    runtime.step_virtual_n(60).unwrap();
    let snapshot = runtime.snapshot();
    let device = &snapshot.devices["plant_demo"];
    assert!(matches!(
        device.get("filter_backwashing").unwrap().value,
        Scalar::UInt(0)
    ));
    assert!(matches!(
        device.get("filter_backwash_last_duration").unwrap().value,
        Scalar::Float(value) if (value - 20.0).abs() < 1e-6
    ));
    assert!(matches!(
        device.get("filter_flow").unwrap().value,
        Scalar::Float(value) if value > 0.0
    ));
    let _ = fs::remove_dir_all(work);
}
