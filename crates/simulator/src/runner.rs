//! Process-level startup and shutdown for `simulator run`.

use std::sync::{Arc, Mutex};

use sim_core::model::Model;
#[cfg(feature = "lua")]
use sim_lua::runtime::validate_model as validate_lua_model;

use crate::manager::DriverManager;
use crate::observability::Observability;
#[cfg(feature = "rest")]
use crate::rest::RestServer;

pub fn run_plant(path: &str) -> anyhow::Result<()> {
    let model = Arc::new(Model::load(path)?);
    let observability = Observability::new(model.log.ring_buffer_capacity);
    crate::logging::init_with_observability(&model.log, &observability)?;
    tracing::debug!(
        plant = %model.plant.id,
        model_version = model.model_version,
        "simulator starting"
    );
    #[cfg(feature = "lua")]
    validate_lua_model(&model).map_err(|error| anyhow::anyhow!(error.to_string()))?;
    #[cfg(not(feature = "lua"))]
    if model.devices.values().any(|device| device.script.is_some()) {
        anyhow::bail!(
            "this binary was built without the `lua` feature; device scripts are unavailable"
        );
    }
    #[cfg(not(feature = "rest"))]
    if model.rest.enabled {
        anyhow::bail!("this binary was built without the `rest` feature");
    }

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|error| anyhow::anyhow!("build tokio runtime: {error}"))?;
    runtime.block_on(async move {
        let manager = Arc::new(Mutex::new(DriverManager::start_with_observability(
            model,
            observability,
        )?));
        run_async(manager).await
    })
}

async fn run_async(manager: Arc<Mutex<DriverManager>>) -> anyhow::Result<()> {
    #[cfg(feature = "rest")]
    let mut rest = None;

    let (model, statuses, ready) = {
        let manager = manager.lock().unwrap_or_else(|error| error.into_inner());
        (manager.model(), manager.driver_status(), manager.is_ready())
    };
    for status in statuses.iter().filter(|status| status.enabled) {
        println!(
            "[simulator] {} {} listening on {} ({} devices, {} points)",
            status.protocol,
            status.id,
            status.bind.as_deref().unwrap_or("<none>"),
            status.devices,
            status.points
        );
    }

    #[cfg(feature = "rest")]
    if model.rest.enabled {
        let mut server = RestServer::bind(&model)?;
        server.start(manager.clone())?;
        println!("[simulator] rest listening on {}", server.bind_addr());
        rest = Some(server);
    }
    #[cfg(not(feature = "rest"))]
    if model.rest.enabled {
        manager
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .stop();
        anyhow::bail!("this binary was built without the `rest` feature");
    }

    if !ready {
        manager
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .stop();
        anyhow::bail!("simulator did not become ready");
    }
    println!(
        "[simulator] ready: plant={} model_version={} drivers={}",
        model.plant.id,
        model.model_version,
        statuses.iter().filter(|status| status.enabled).count()
    );

    shutdown_signal().await;
    println!("[simulator] shutdown requested");
    #[cfg(feature = "rest")]
    if let Some(rest) = &mut rest {
        rest.stop();
    }
    manager
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .stop();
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
