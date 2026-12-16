use std::process::ExitCode;

use sim_core::model::Model;

fn main() -> ExitCode {
    match run(std::env::args().skip(1).collect()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: Vec<String>) -> anyhow::Result<()> {
    let Some(command) = args.first().map(String::as_str) else {
        anyhow::bail!(
            "usage: simulator <check|run> <plant.yaml> [--print-model]\n       simulator migrate <v1-config.yaml> [v1-points.yaml] [--out plant.yaml]"
        );
    };
    if command == "migrate" {
        return migrate_command(&args[1..]);
    }
    if command == "new-device" {
        return new_device_command(&args[1..]);
    }
    let Some(path) = args.get(1) else {
        anyhow::bail!(
            "usage: simulator <check|run> <plant.yaml> [--print-model]\n       simulator migrate <v1-config.yaml> [v1-points.yaml] [--out plant.yaml]"
        );
    };
    let model = load_and_validate(path)?;
    match command {
        "check" => {
            if args.iter().any(|arg| arg == "--print-model") {
                println!("{}", render_model(&model)?);
            } else {
                println!(
                    "ok: plant={} types={} devices={} drivers={} modbus_points={} iec104_points={}",
                    model.plant.id,
                    model.device_types.len(),
                    model.devices.len(),
                    model.drivers.len(),
                    model.modbus_points(),
                    model.iec104_points()
                );
            }
        }
        "run" => simulator::runner::run_plant(path)?,
        other => {
            anyhow::bail!("unknown command {other:?}; expected check, run, migrate or new-device")
        }
    }
    Ok(())
}

fn load_and_validate(path: &str) -> anyhow::Result<Model> {
    let model = Model::load(path)?;
    #[cfg(feature = "lua")]
    sim_lua::runtime::validate_model(&model).map_err(|error| anyhow::anyhow!(error.to_string()))?;
    #[cfg(not(feature = "lua"))]
    if model.devices.values().any(|device| device.script.is_some()) {
        anyhow::bail!(
            "this binary was built without the `lua` feature; device scripts are unavailable"
        );
    }
    simulator::registry::Registry::new(model.drivers.clone())
        .validate_all()
        .map_err(|error| anyhow::anyhow!(error.to_string()))?;
    // ... and resolve each enabled driver's option tables exactly as `run` will.
    // `Registry::validate_all` only sees `bind` + feature availability; the
    // per-face constructors are what reject a missing mapping table or a bad
    // COSEM object list, so `check` has to reach them too (no sockets open here).
    for warning in simulator::manager::validate_driver_configs_report(&model)? {
        eprintln!(
            "warning: driver {}: {} ({})",
            warning.driver, warning.message, warning.code
        );
    }
    Ok(model)
}

/// `simulator migrate`: rewrite a v1 config/points pair into one v2 plant.
///
/// The points path is optional: when omitted, the v1 config's `points_file`
/// is resolved relative to the config file (the normal v1 layout).
fn migrate_command(args: &[String]) -> anyhow::Result<()> {
    let Some(config_path) = args.first() else {
        anyhow::bail!(
            "usage: simulator migrate <v1-config.yaml> [v1-points.yaml] [--out plant.yaml]"
        );
    };
    let config_text = std::fs::read_to_string(config_path)
        .map_err(|error| anyhow::anyhow!("read {config_path}: {error}"))?;
    let config: serde_yaml::Value = serde_yaml::from_str(&config_text)
        .map_err(|error| anyhow::anyhow!("parse {config_path}: {error}"))?;
    let points_arg = args.get(1).filter(|arg| !arg.starts_with("--"));
    let points_path = match points_arg {
        Some(path) => std::path::PathBuf::from(path),
        None => {
            let points_file = config
                .get("points_file")
                .and_then(serde_yaml::Value::as_str)
                .ok_or_else(|| {
                    anyhow::anyhow!("no points file given and {config_path} has no points_file")
                })?;
            std::path::Path::new(config_path)
                .parent()
                .unwrap_or_else(|| std::path::Path::new("."))
                .join(points_file)
        }
    };
    let points_text = std::fs::read_to_string(&points_path)
        .map_err(|error| anyhow::anyhow!("read {}: {error}", points_path.display()))?;
    let yaml = simulator::migrate::migrate_str(&config_text, &points_text)
        .map_err(|error| anyhow::anyhow!("migrate: {error}"))?;
    if let Some(index) = args.iter().position(|arg| arg == "--out") {
        let Some(out) = args.get(index + 1) else {
            anyhow::bail!("--out requires a path");
        };
        std::fs::write(out, &yaml).map_err(|error| anyhow::anyhow!("write {out}: {error}"))?;
        eprintln!("wrote {out}");
    } else {
        print!("{yaml}");
    }
    Ok(())
}

/// `simulator new-device <plant.yaml> --type <type> --id <id> [--copy-script]`.
///
/// The type is copied from `<types_root>/<type>/type.yaml` into the plant's
/// `device_types`; the default Lua is copied to `scripts/<type>.lua` (shared)
/// or `scripts/<id>.lua` (`--copy-script`). The plant is written atomically
/// only after the candidate loads, its Lua dry-runs, and the drivers validate.
fn new_device_command(args: &[String]) -> anyhow::Result<()> {
    let Some(plant_path) = args.first() else {
        anyhow::bail!(
            "usage: simulator new-device <plant.yaml> --type <type> --id <id> [--copy-script] [--types-root <dir>]"
        );
    };
    let mut type_name = None;
    let mut device_id = None;
    let mut copy_script = false;
    let mut types_root_override = None;
    let mut index = 1;
    while index < args.len() {
        match args[index].as_str() {
            "--type" => {
                type_name = Some(
                    args.get(index + 1)
                        .ok_or_else(|| anyhow::anyhow!("--type requires a value"))?
                        .clone(),
                );
                index += 2;
            }
            "--id" => {
                device_id = Some(
                    args.get(index + 1)
                        .ok_or_else(|| anyhow::anyhow!("--id requires a value"))?
                        .clone(),
                );
                index += 2;
            }
            "--copy-script" => {
                copy_script = true;
                index += 1;
            }
            "--types-root" => {
                types_root_override = Some(
                    args.get(index + 1)
                        .ok_or_else(|| anyhow::anyhow!("--types-root requires a value"))?
                        .clone(),
                );
                index += 2;
            }
            other => anyhow::bail!("unknown new-device option {other:?}"),
        }
    }
    let type_name = type_name.ok_or_else(|| anyhow::anyhow!("--type is required"))?;
    let device_id = device_id.ok_or_else(|| anyhow::anyhow!("--id is required"))?;

    let plant_path = std::path::Path::new(plant_path);
    let plant_dir = plant_path
        .parent()
        .unwrap_or_else(|| std::path::Path::new("."));
    let plant_text = std::fs::read_to_string(plant_path)
        .map_err(|error| anyhow::anyhow!("read {}: {error}", plant_path.display()))?;
    let mut plant: serde_yaml::Value = serde_yaml::from_str(&plant_text)
        .map_err(|error| anyhow::anyhow!("parse {}: {error}", plant_path.display()))?;
    let root = plant
        .as_mapping_mut()
        .ok_or_else(|| anyhow::anyhow!("{} is not a YAML mapping", plant_path.display()))?;
    let types_root = types_root_override
        .or_else(|| {
            root.get(serde_yaml::Value::from("types_root"))
                .and_then(serde_yaml::Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_else(|| "types".to_string());
    let types_root = plant_dir.join(types_root);
    let scripts_root = root
        .get(serde_yaml::Value::from("scripts_root"))
        .and_then(serde_yaml::Value::as_str)
        .unwrap_or("scripts");
    let scripts_root = plant_dir.join(scripts_root);

    let type_path = types_root.join(&type_name).join("type.yaml");
    let type_text = std::fs::read_to_string(&type_path)
        .map_err(|error| anyhow::anyhow!("read {}: {error}", type_path.display()))?;
    let type_def: serde_yaml::Value = serde_yaml::from_str(&type_text)
        .map_err(|error| anyhow::anyhow!("parse {}: {error}", type_path.display()))?;
    let type_map = type_def
        .as_mapping()
        .ok_or_else(|| anyhow::anyhow!("{} is not a mapping", type_path.display()))?
        .clone();
    let type_has = |protocol: &str| -> bool {
        type_map
            .get(serde_yaml::Value::from("variables"))
            .and_then(serde_yaml::Value::as_sequence)
            .is_some_and(|variables| {
                variables.iter().any(|variable| {
                    variable
                        .get("bindings")
                        .and_then(|bindings| bindings.get(protocol))
                        .is_some()
                })
            })
    };
    let has_modbus = type_has("modbus");
    let has_iec104 = type_has("iec104");

    let device_types = root
        .get_mut(serde_yaml::Value::from("device_types"))
        .and_then(serde_yaml::Value::as_mapping_mut)
        .ok_or_else(|| anyhow::anyhow!("plant has no device_types mapping"))?;
    let mut created_scripts = Vec::new();
    if !device_types.contains_key(serde_yaml::Value::from(type_name.as_str())) {
        let mut inserted = type_map;
        if !copy_script {
            let source = types_root.join(&type_name).join("default.lua");
            let target = scripts_root.join(format!("{type_name}.lua"));
            copy_if_missing(&source, &target, &mut created_scripts)?;
            inserted.insert(
                serde_yaml::Value::from("default_script"),
                serde_yaml::Value::from(format!("{type_name}.lua")),
            );
        }
        device_types.insert(
            serde_yaml::Value::from(type_name.as_str()),
            serde_yaml::Value::Mapping(inserted),
        );
    }
    if copy_script {
        let source = types_root.join(&type_name).join("default.lua");
        let target = scripts_root.join(format!("{device_id}.lua"));
        copy_fresh(&source, &target, &mut created_scripts)?;
    }

    let devices = root
        .get_mut(serde_yaml::Value::from("devices"))
        .and_then(serde_yaml::Value::as_sequence_mut)
        .ok_or_else(|| anyhow::anyhow!("plant has no devices list"))?;
    if devices.iter().any(|device| {
        device.get("id").and_then(serde_yaml::Value::as_str) == Some(device_id.as_str())
    }) {
        anyhow::bail!("device id {device_id:?} already exists");
    }
    let next_unit = if has_modbus {
        let max = devices
            .iter()
            .filter_map(|device| {
                device
                    .get("bindings")
                    .and_then(|b| b.get("modbus"))
                    .and_then(|m| m.get("unit_id"))
                    .and_then(serde_yaml::Value::as_u64)
            })
            .max()
            .unwrap_or(1);
        max + 1
    } else {
        0
    };
    if has_modbus && next_unit > 247 {
        anyhow::bail!("no free Modbus unit id left (next={next_unit})");
    }
    let next_ca = if has_iec104 {
        let max = devices
            .iter()
            .filter_map(|device| {
                device
                    .get("bindings")
                    .and_then(|b| b.get("iec104"))
                    .and_then(|m| m.get("ca"))
                    .and_then(serde_yaml::Value::as_u64)
            })
            .max()
            .unwrap_or(1);
        max + 1
    } else {
        0
    };
    if has_iec104 && next_ca > 254 {
        anyhow::bail!("no free IEC104 common address left (next={next_ca})");
    }

    let mut device = serde_yaml::Mapping::new();
    device.insert(
        serde_yaml::Value::from("id"),
        serde_yaml::Value::from(device_id.as_str()),
    );
    device.insert(
        serde_yaml::Value::from("type"),
        serde_yaml::Value::from(type_name.as_str()),
    );
    if copy_script {
        device.insert(
            serde_yaml::Value::from("script"),
            serde_yaml::Value::from(format!("{device_id}.lua")),
        );
    }
    if has_modbus || has_iec104 {
        let mut bindings = serde_yaml::Mapping::new();
        if has_modbus {
            let mut modbus = serde_yaml::Mapping::new();
            modbus.insert(
                serde_yaml::Value::from("unit_id"),
                serde_yaml::Value::from(next_unit),
            );
            bindings.insert(
                serde_yaml::Value::from("modbus"),
                serde_yaml::Value::Mapping(modbus),
            );
        }
        if has_iec104 {
            let mut iec104 = serde_yaml::Mapping::new();
            iec104.insert(
                serde_yaml::Value::from("ca"),
                serde_yaml::Value::from(next_ca),
            );
            iec104.insert(
                serde_yaml::Value::from("ioa_base"),
                serde_yaml::Value::from(1),
            );
            bindings.insert(
                serde_yaml::Value::from("iec104"),
                serde_yaml::Value::Mapping(iec104),
            );
        }
        device.insert(
            serde_yaml::Value::from("bindings"),
            serde_yaml::Value::Mapping(bindings),
        );
    }
    devices.push(serde_yaml::Value::Mapping(device));

    let output = serde_yaml::to_string(&plant)
        .map_err(|error| anyhow::anyhow!("serialize plant: {error}"))?;
    let temp = plant_path.with_extension(format!("tmp-{}", std::process::id()));
    std::fs::write(&temp, output)
        .map_err(|error| anyhow::anyhow!("write {}: {error}", temp.display()))?;
    let validation = load_and_validate(temp.to_str().unwrap_or_default());
    match validation {
        Ok(_) => {
            std::fs::rename(&temp, plant_path)
                .map_err(|error| anyhow::anyhow!("replace {}: {error}", plant_path.display()))?;
            println!("added device {device_id} (type {type_name}); unit={next_unit} ca={next_ca}");
            Ok(())
        }
        Err(error) => {
            let _ = std::fs::remove_file(&temp);
            for script in created_scripts {
                let _ = std::fs::remove_file(script);
            }
            Err(error)
        }
    }
}

fn copy_if_missing(
    source: &std::path::Path,
    target: &std::path::Path,
    created: &mut Vec<std::path::PathBuf>,
) -> anyhow::Result<()> {
    if target.exists() {
        return Ok(());
    }
    copy_fresh(source, target, created)
}

fn copy_fresh(
    source: &std::path::Path,
    target: &std::path::Path,
    created: &mut Vec<std::path::PathBuf>,
) -> anyhow::Result<()> {
    if target.exists() {
        anyhow::bail!("{} already exists; refusing to overwrite", target.display());
    }
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| anyhow::anyhow!("create {}: {error}", parent.display()))?;
    }
    std::fs::copy(source, target)
        .map_err(|error| anyhow::anyhow!("copy {}: {error}", source.display()))?;
    created.push(target.to_path_buf());
    Ok(())
}

fn render_model(model: &Model) -> anyhow::Result<serde_json::Value> {
    let devices = model
        .devices
        .values()
        .map(|device| {
            serde_json::json!({
                "id": device.id,
                "type": device.device_type,
                "script": device.script,
                "enabled": device.enabled,
                "tick_ms": device.tick_ms,
                "variables": device.variables.iter().map(|variable| {
                    serde_json::json!({
                        "id": variable.id,
                        "type": variable.data_type.as_str(),
                        "owner": format!("{:?}", variable.owner).to_lowercase(),
                        "access": match variable.access { sim_core::config::Access::R => "R", sim_core::config::Access::Rw => "RW" },
                    })
                }).collect::<Vec<_>>(),
            })
        })
        .collect::<Vec<_>>();
    Ok(serde_json::json!({
        "plant": model.plant.id,
        "model_version": model.model_version,
        "devices": devices,
        "modbus_points": model.modbus_points(),
        "iec104_points": model.iec104_points(),
    }))
}
