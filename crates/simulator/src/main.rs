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
    let Some(path) = args.get(1) else {
        anyhow::bail!(
            "usage: simulator <check|run> <plant.yaml> [--print-model]\n       simulator migrate <v1-config.yaml> [v1-points.yaml] [--out plant.yaml]"
        );
    };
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
        other => anyhow::bail!("unknown command {other:?}; expected check, run or migrate"),
    }
    Ok(())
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
