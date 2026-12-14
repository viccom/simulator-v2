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
        anyhow::bail!("usage: simulator <check|run> <plant.yaml> [--print-model]");
    };
    let Some(path) = args.get(1) else {
        anyhow::bail!("usage: simulator <check|run> <plant.yaml> [--print-model]");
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
        other => anyhow::bail!("unknown command {other:?}; expected check or run"),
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
