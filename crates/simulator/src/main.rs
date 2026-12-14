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
        anyhow::bail!("usage: simulator check <plant.yaml> [--print-model]");
    };
    if command != "check" {
        anyhow::bail!("usage: simulator check <plant.yaml> [--print-model]");
    }
    let Some(path) = args.get(1) else {
        anyhow::bail!("usage: simulator check <plant.yaml> [--print-model]");
    };
    let print_model = args.iter().any(|arg| arg == "--print-model");
    let model = Model::load(path)?;
    sim_lua::runtime::validate_model(&model).map_err(|error| anyhow::anyhow!(error.to_string()))?;
    if print_model {
        println!("{}", render_model(&model));
    } else {
        println!(
            "ok: plant={} types={} devices={} drivers={} modbus_points={}",
            model.plant.id,
            model.device_types.len(),
            model.devices.len(),
            model.drivers.len(),
            model.modbus_points()
        );
    }
    Ok(())
}

fn render_model(model: &Model) -> serde_json::Value {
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
    serde_json::json!({
        "plant": model.plant.id,
        "model_version": model.model_version,
        "devices": devices,
        "modbus_points": model.modbus_points(),
    })
}
