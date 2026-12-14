//! Process-level startup and shutdown for `simulator run`.

use std::sync::{Arc, Mutex};

use sim_core::config::Protocol;
use sim_core::model::Model;
use sim_lua::runtime::validate_model as validate_lua_model;

use crate::driver::{DriverCtx, ProtocolDriver};
use crate::driver_modbus::ModbusServer;
use crate::driver_opcua::OpcuaServer;
use crate::registry::Registry;
use crate::rest::RestServer;
use crate::simulation::SimulationHandle;

pub fn run_plant(path: &str) -> anyhow::Result<()> {
    let model = Arc::new(Model::load(path)?);
    validate_lua_model(&model).map_err(|error| anyhow::anyhow!(error.to_string()))?;
    let registry = Arc::new(Mutex::new(Registry::new(model.drivers.clone())));
    registry
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .validate_all()
        .map_err(|error| anyhow::anyhow!(error.to_string()))?;

    let simulation = SimulationHandle::new(model.clone())?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|error| anyhow::anyhow!("build tokio runtime: {error}"))?;
    runtime.block_on(run_async(model, simulation, registry))
}

async fn run_async(
    model: Arc<Model>,
    mut simulation: SimulationHandle,
    registry: Arc<Mutex<Registry>>,
) -> anyhow::Result<()> {
    let state = simulation.state();
    let mut drivers: Vec<Box<dyn ProtocolDriver>> = Vec::new();
    let mut rest = None;

    let startup = (|| -> anyhow::Result<()> {
        for (driver_id, cfg) in &model.drivers {
            if !cfg.enabled {
                continue;
            }
            let mut driver: Box<dyn ProtocolDriver> = match cfg.protocol {
                Protocol::Modbus => Box::new(ModbusServer::bind(&model, driver_id)?),
                Protocol::Opcua => Box::new(OpcuaServer::bind(&model, driver_id)?),
                protocol => {
                    anyhow::bail!(
                        "driver {driver_id:?} protocol {protocol:?} is not available in M3"
                    );
                }
            };
            driver
                .validate(&model)
                .map_err(|error| anyhow::anyhow!(error.to_string()))?;
            driver
                .start(DriverCtx {
                    state: state.clone(),
                })
                .map_err(|error| anyhow::anyhow!(error.to_string()))?;
            let status = driver.status();
            registry
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .set_status(status.clone());
            println!(
                "[simulator] {} {} listening on {} ({} devices, {} points)",
                status.protocol,
                status.id,
                status.bind.as_deref().unwrap_or("<none>"),
                status.devices,
                status.points
            );
            drivers.push(driver);
        }
        if model.rest.enabled {
            let mut server = RestServer::bind(&model)?;
            server.start(state.clone(), registry.clone())?;
            println!("[simulator] rest listening on {}", server.bind_addr());
            rest = Some(server);
        }
        state.set_ready(true);
        println!(
            "[simulator] ready: plant={} model_version={} drivers={}",
            model.plant.id,
            model.model_version,
            drivers.len()
        );
        Ok(())
    })();

    if let Err(error) = startup {
        state.set_ready(false);
        if let Some(rest) = &mut rest {
            rest.stop();
        }
        for driver in &mut drivers {
            let _ = driver.stop();
        }
        simulation.stop();
        return Err(error);
    }

    shutdown_signal().await;
    println!("[simulator] shutdown requested");
    state.set_ready(false);
    if let Some(rest) = &mut rest {
        rest.stop();
    }
    for driver in &mut drivers {
        if let Err(error) = driver.stop() {
            eprintln!("[simulator] stop {} failed: {error}", driver.id());
        }
    }
    simulation.stop();
    println!("[simulator] stopped");
    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    {
        let mut terminate =
            match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
                Ok(signal) => signal,
                Err(_) => {
                    ctrl_c.await;
                    return;
                }
            };
        tokio::select! {
            _ = ctrl_c => {}
            _ = terminate.recv() => {}
        }
    }
    #[cfg(not(unix))]
    {
        ctrl_c.await;
    }
}
