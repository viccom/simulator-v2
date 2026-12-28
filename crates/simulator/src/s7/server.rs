//! Process wiring for the S7comm server: bind synchronously (startup
//! errors are fatal, like every other protocol), then run the accept
//! loop and the model → DataStore sync task.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use snap7_server::store::DataStore;
use snap7_server::S7Server as VendorS7Server;
use snap7_server::ServerConfig;

use sim_core::config::Protocol;
use sim_core::model::Model;
use sim_core::transport::{parse_transport, Transport};

use crate::driver::{
    DriverCtx, DriverError, DriverResult, DriverState, DriverStatus, ProtocolDriver,
};
use crate::simulation::SimulationState;

use super::config::{S7CpuState, S7Map};
use super::image::S7Image;

pub struct S7Server {
    driver_id: String,
    configured_bind: String,
    bind: String,
    max_connections: usize,
    idle_timeout_s: u64,
    /// Advertised CPU run-state, resolved at bind and pushed into the store by
    /// `start` so `get_plc_status` / SZL 0x0424 report what the config says.
    /// Before T6.12 the parsed value was dropped, so the wire always carried the
    /// store's own default (STOP) even for `cpu_state: run`.
    cpu_state: S7CpuState,
    maps: Arc<Vec<S7Map>>,
    /// The subset of `maps` this instance actually projects: the mappings whose
    /// device is selected *and* enabled (D93). Kept separate from the table so
    /// `status()` can report the live projection instead of the table length,
    /// and so disabling a device stays a switch rather than a config rewrite.
    projected: std::collections::BTreeSet<String>,
    runtime: Option<tokio::runtime::Runtime>,
    handle: Option<S7Handle>,
    driver_state: DriverState,
    last_error: Option<String>,
    model_version: u64,
}

struct S7Handle {
    server: tokio::task::JoinHandle<()>,
    sync: tokio::task::JoinHandle<()>,
}

impl S7Handle {
    /// Both tasks are pure tokio; abort is safe (no OS-exclusive handle
    /// is dropped from another thread).
    fn abort(self) {
        self.server.abort();
        self.sync.abort();
    }
}

impl S7Server {
    /// Resolve configuration only; the socket opens in
    /// [`ProtocolDriver::start`], so `simulator check` never binds.
    pub fn bind(model: &Model, driver_id: &str) -> anyhow::Result<Self> {
        let cfg_driver = model
            .drivers
            .get(driver_id)
            .ok_or_else(|| anyhow::anyhow!("unknown driver {driver_id:?}"))?;
        if cfg_driver.protocol != Protocol::S7 {
            anyhow::bail!("driver {driver_id:?} is not s7");
        }
        let (transport, _) = parse_transport(
            &cfg_driver.options,
            &format!("/drivers/{driver_id}/options"),
            cfg_driver.protocol,
        )?;
        if transport != Transport::Tcp {
            anyhow::bail!("driver {driver_id:?} is not an s7 tcp instance");
        }
        let configured_bind = cfg_driver
            .bind
            .clone()
            .ok_or_else(|| anyhow::anyhow!("s7 driver {driver_id:?} has no bind"))?;
        let bind_addr: SocketAddr = configured_bind.parse().map_err(|error| {
            anyhow::anyhow!("/drivers/{driver_id}/bind {configured_bind:?}: {error}")
        })?;
        let number = |key: &str, fallback: u64| -> u64 {
            cfg_driver
                .options
                .get(key)
                .and_then(serde_yaml::Value::as_u64)
                .unwrap_or(fallback)
        };
        let max_connections = number("max_connections", 16);
        let idle_timeout_s = number("idle_timeout_s", 300);
        let cpu_state = match cfg_driver
            .options
            .get("cpu_state")
            .and_then(serde_yaml::Value::as_str)
        {
            None => S7CpuState::default(),
            Some(value) => match value {
                "stop" => S7CpuState::Stop,
                "run" => S7CpuState::Run,
                other => {
                    return Err(anyhow::anyhow!(
                        "/drivers/{driver_id}/options/cpu_state must be run or stop (got {other:?})"
                    ))
                }
            },
        };
        let maps: Vec<S7Map> = cfg_driver
            .options
            .get("mappings")
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("/drivers/{driver_id}/options/mappings is required"))
            .and_then(|value| {
                serde_yaml::from_value(value).map_err(|error| {
                    anyhow::anyhow!("/drivers/{driver_id}/options/mappings: {error}")
                })
            })?;
        super::config::validate_maps(&maps)
            .map_err(|error| anyhow::anyhow!("/drivers/{driver_id}/options/mappings: {error}"))?;
        // D93: the mapping table is only a projection if the driver actually
        // selects the device it names. Before this the set was computed and
        // dropped, so `devices: [a]` could still serve `b.value`.
        let refs: Vec<sim_core::validate::DriverPointRef> = maps
            .iter()
            .enumerate()
            .map(|(index, map)| {
                sim_core::validate::DriverPointRef::new(
                    format!("/drivers/{driver_id}/options/mappings/{index}/point"),
                    map.point.clone(),
                )
            })
            .collect();
        let projected =
            sim_core::validate::driver_point_scope(model, driver_id, cfg_driver, &refs)?;
        Ok(Self {
            driver_id: driver_id.to_string(),
            configured_bind,
            bind: bind_addr.to_string(),
            max_connections: max_connections.max(1) as usize,
            idle_timeout_s: idle_timeout_s.clamp(1, 86_400),
            cpu_state,
            maps: Arc::new(maps),
            projected,
            runtime: None,
            handle: None,
            driver_state: DriverState::Stopped,
            last_error: None,
            model_version: model.model_version,
        })
    }

    pub fn bind_addr(&self) -> &str {
        &self.bind
    }
}

impl ProtocolDriver for S7Server {
    fn id(&self) -> &str {
        &self.driver_id
    }

    fn protocol(&self) -> &'static str {
        "s7"
    }

    fn validate(&self, _model: &Model) -> DriverResult<()> {
        // mappings were validated at bind time; S7 addresses do not depend on
        // the model version.
        Ok(())
    }

    fn start(&mut self, ctx: DriverCtx) -> DriverResult<()> {
        if self.handle.is_some() {
            return Err(DriverError::AlreadyRunning(self.driver_id.clone()));
        }
        let bind_addr: SocketAddr = self
            .configured_bind
            .parse()
            .map_err(|error| DriverError::Failed(self.driver_id.clone(), format!("{error}")))?;
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .map_err(|error| {
                self.driver_state = DriverState::Failed;
                self.last_error = Some(error.to_string());
                DriverError::Io(self.driver_id.clone(), error.to_string())
            })?;
        let maps = self.maps.clone();
        let state = ctx.state;
        let max_connections = self.max_connections;
        let idle_timeout = Duration::from_secs(self.idle_timeout_s);
        let cpu_state = self.cpu_state;
        let driver_id = self.driver_id.clone();
        let task_driver_id = driver_id.clone();
        // This sync trait method may be called from a tokio worker (the test
        // harness is one), so `block_on` is not available. The setup runs on
        // the runtime and the result comes back over a channel; the accepting
        // tasks keep running on the same runtime for the lifetime of the
        // driver.
        let (tx, rx) = std::sync::mpsc::channel();
        runtime.spawn(async move {
            let result = async {
                let server = VendorS7Server::bind(ServerConfig {
                    bind_addr,
                    max_connections,
                    idle_timeout,
                })
                .await
                .map_err(|error| anyhow::anyhow!("s7 bind {bind_addr}: {error}"))?;
                let bind = server
                    .local_addr()
                    .map_err(|error| anyhow::anyhow!("s7 local_addr: {error}"))?;
                let store = DataStore::new();
                store.set_cpu_state(match cpu_state {
                    S7CpuState::Run => snap7_server::store::CpuState::Run,
                    S7CpuState::Stop => snap7_server::store::CpuState::Stop,
                });
                let image = S7Image::new_with_driver_id(
                    store.clone(),
                    (*maps).clone(),
                    state,
                    task_driver_id.clone(),
                );
                image.install_writeback();
                image.sync_once();
                let server_driver_id = task_driver_id.clone();
                let server_task = tokio::spawn(async move {
                    if let Err(error) = server.serve(store).await {
                        tracing::error!(
                            target: "simulator::driver",
                            driver_id = server_driver_id.as_str(),
                            protocol = "s7",
                            event = "server_error",
                            error = %error,
                            "s7 server stopped"
                        );
                    }
                });
                let sync_task = tokio::spawn(sync_loop(image));
                tracing::info!(
                    target: "simulator::driver",
                    driver_id = task_driver_id.as_str(),
                    protocol = "s7",
                    event = "server_start",
                    bind = %bind,
                    "s7 server started"
                );
                Ok::<_, anyhow::Error>(S7Handle {
                    server: server_task,
                    sync: sync_task,
                })
            }
            .await;
            let _ = tx.send(result);
        });
        let handle = rx
            .recv()
            .map_err(|_| {
                DriverError::Io(
                    driver_id.clone(),
                    "s7 setup task died before answering".to_string(),
                )
            })?
            .map_err(|error| {
                self.driver_state = DriverState::Failed;
                self.last_error = Some(error.to_string());
                DriverError::Io(driver_id, error.to_string())
            })?;
        self.runtime = Some(runtime);
        self.handle = Some(handle);
        self.driver_state = DriverState::Running;
        self.last_error = None;
        Ok(())
    }

    fn stop(&mut self) -> DriverResult<()> {
        if let Some(handle) = self.handle.take() {
            handle.abort();
        }
        if let Some(runtime) = self.runtime.take() {
            // Dropping the runtime is what joins its tasks and closes the
            // sockets they own, and a reload rebinds the same ports right
            // after, so the drop has to be waited on (D95). It still happens
            // off-thread: `Runtime::drop` joins worker threads, which is
            // illegal to trigger from inside an async context.
            if !crate::driver_shutdown::drop_runtime_and_wait(runtime) {
                self.driver_state = DriverState::Failed;
                self.last_error = Some("driver runtime did not release its sockets".to_string());
                return Err(DriverError::Io(
                    self.driver_id.clone(),
                    "timed out releasing the driver runtime".to_string(),
                ));
            }
        }
        self.driver_state = DriverState::Stopped;
        tracing::info!(
            target: "simulator::driver",
            driver_id = self.driver_id.as_str(),
            protocol = "s7",
            event = "server_stop",
            "s7 server stopped"
        );
        Ok(())
    }

    fn status(&self) -> DriverStatus {
        DriverStatus {
            id: self.driver_id.clone(),
            protocol: "s7",
            enabled: true,
            state: self.driver_state,
            bind: Some(self.bind.clone()),
            devices: self
                .projected
                .iter()
                .filter_map(|point| point.split('.').next())
                .collect::<std::collections::BTreeSet<_>>()
                .len(),
            points: self.projected.len(),
            model_version: self.model_version,
            trace_kind: crate::observability::TraceKind::None,
            last_error: self.last_error.clone(),
        }
    }

    fn rebuild(&mut self, model: &Model, state: Arc<SimulationState>) -> DriverResult<()> {
        self.stop()?;
        let refreshed = Self::bind(model, &self.driver_id)
            .map_err(|error| DriverError::Failed(self.driver_id.clone(), error.to_string()))?;
        *self = refreshed;
        self.start(DriverCtx { state })
    }
}

async fn sync_loop(image: S7Image) {
    let period = Duration::from_millis(100);
    let mut tick = tokio::time::interval(period);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tick.tick().await;
        image.sync_once();
    }
}
