//! Process wiring for the EtherNet/IP faces.
//!
//! Explicit messaging (`TagServer`) and Class 1 I/O (`Adapter`) each
//! bind their own TCP listener, so they are configured as two ports.
//! Every bind happens before the function returns; a busy port is a
//! startup error like every other protocol.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use ethernetip_connections::{
    start_adapter, AdapterConfig, AdapterHandle, Assembly, AssemblyRegistry,
};
use ethernetip_logix::{start_tag_server, TagRegistry, TagServerConfig, TagServerHandle};

use sim_core::config::Protocol;
use sim_core::model::Model;
use sim_core::transport::{parse_transport, Transport};

use crate::driver::{
    DriverCtx, DriverError, DriverResult, DriverState, DriverStatus, ProtocolDriver,
};
use crate::simulation::SimulationState;

use super::config::{EipAssemblyCfg, EipAssemblyPointMap, EipTagMap};
use super::image::EipImage;

pub struct EipServer {
    driver_id: String,
    configured_explicit: Option<String>,
    configured_io_tcp: Option<String>,
    configured_io_udp: Option<String>,
    explicit_bind: Option<String>,
    io_tcp_bind: Option<String>,
    io_udp_bind: Option<String>,
    run_idle_header: bool,
    tags: Arc<Vec<EipTagMap>>,
    assemblies: Arc<Vec<EipAssemblyCfg>>,
    assembly_points: Arc<Vec<EipAssemblyPointMap>>,
    /// The points this instance actually projects (selected *and* enabled
    /// devices across both faces, D93), so `status()` reports the live
    /// projection rather than the combined table length.
    projected: std::collections::BTreeSet<String>,
    runtime: Option<tokio::runtime::Runtime>,
    handle: Option<EipHandle>,
    driver_state: DriverState,
    last_error: Option<String>,
    model_version: u64,
}

struct EipHandle {
    explicit: Option<TagServerHandle>,
    io: Option<AdapterHandle>,
    sync: tokio::task::JoinHandle<()>,
}

impl EipHandle {
    /// Stop both listeners and the image sync task. The library handles
    /// close their sessions/tasks before returning.
    async fn shutdown(self) {
        self.sync.abort();
        if let Some(handle) = self.explicit {
            handle.shutdown().await;
        }
        if let Some(handle) = self.io {
            handle.shutdown().await;
        }
    }
}

impl EipServer {
    /// Resolve configuration only; the sockets open in
    /// [`ProtocolDriver::start`], so `simulator check` never binds.
    pub fn bind(model: &Model, driver_id: &str) -> anyhow::Result<Self> {
        let cfg_driver = model
            .drivers
            .get(driver_id)
            .ok_or_else(|| anyhow::anyhow!("unknown driver {driver_id:?}"))?;
        if cfg_driver.protocol != Protocol::Eip {
            anyhow::bail!("driver {driver_id:?} is not eip");
        }
        let (transport, _) = parse_transport(
            &cfg_driver.options,
            &format!("/drivers/{driver_id}/options"),
            cfg_driver.protocol,
        )?;
        if transport != Transport::Tcp {
            anyhow::bail!("driver {driver_id:?} is not an eip tcp instance");
        }
        let option_str = |key: &str| -> Option<String> {
            cfg_driver
                .options
                .get(key)
                .and_then(serde_yaml::Value::as_str)
                .map(str::to_string)
        };
        let configured_explicit = cfg_driver.bind.clone();
        let configured_io_tcp = option_str("io_tcp_bind");
        let configured_io_udp = option_str("io_udp_bind");
        let run_idle_header = cfg_driver
            .options
            .get("run_idle_header")
            .and_then(serde_yaml::Value::as_bool)
            .unwrap_or(true);
        let tags: Vec<EipTagMap> = cfg_driver
            .options
            .get("tags")
            .cloned()
            .map(serde_yaml::from_value::<Vec<EipTagMap>>)
            .transpose()
            .map_err(|error| anyhow::anyhow!("/drivers/{driver_id}/options/tags: {error}"))?
            .unwrap_or_default();
        let assemblies: Vec<EipAssemblyCfg> = cfg_driver
            .options
            .get("assemblies")
            .cloned()
            .map(serde_yaml::from_value::<Vec<EipAssemblyCfg>>)
            .transpose()
            .map_err(|error| anyhow::anyhow!("/drivers/{driver_id}/options/assemblies: {error}"))?
            .unwrap_or_default();
        let assembly_points: Vec<EipAssemblyPointMap> = cfg_driver
            .options
            .get("assembly_points")
            .cloned()
            .map(serde_yaml::from_value::<Vec<EipAssemblyPointMap>>)
            .transpose()
            .map_err(|error| {
                anyhow::anyhow!("/drivers/{driver_id}/options/assembly_points: {error}")
            })?
            .unwrap_or_default();
        super::config::validate_mappings(&tags, &assemblies, &assembly_points)
            .map_err(|error| anyhow::anyhow!("/drivers/{driver_id}/options: {error}"))?;
        // D93: both faces of this driver project by name, so both tables must
        // stay inside the selected devices. The old code computed the set and
        // dropped it, which let an explicit-messaging tag serve any point.
        let mut refs: Vec<sim_core::validate::DriverPointRef> = Vec::new();
        refs.extend(tags.iter().enumerate().map(|(index, tag)| {
            sim_core::validate::DriverPointRef::new(
                format!("/drivers/{driver_id}/options/tags/{index}/point"),
                tag.point.clone(),
            )
        }));
        refs.extend(assembly_points.iter().enumerate().map(|(index, point)| {
            sim_core::validate::DriverPointRef::new(
                format!("/drivers/{driver_id}/options/assembly_points/{index}/point"),
                point.point.clone(),
            )
        }));
        let projected =
            sim_core::validate::driver_point_scope(model, driver_id, cfg_driver, &refs)?;
        // The bind addresses are resolved at start; the configured strings are
        // kept for status and restart.
        Ok(Self {
            driver_id: driver_id.to_string(),
            configured_explicit: configured_explicit.clone(),
            configured_io_tcp: configured_io_tcp.clone(),
            configured_io_udp: configured_io_udp.clone(),
            explicit_bind: None,
            io_tcp_bind: None,
            io_udp_bind: None,
            run_idle_header,
            tags: Arc::new(tags),
            assemblies: Arc::new(assemblies),
            assembly_points: Arc::new(assembly_points),
            projected,
            runtime: None,
            handle: None,
            driver_state: DriverState::Stopped,
            last_error: None,
            model_version: model.model_version,
        })
    }

    pub fn bind_addr(&self) -> &str {
        self.explicit_bind.as_deref().unwrap_or("<not running>")
    }

    pub fn io_addr(&self) -> &str {
        self.io_tcp_bind.as_deref().unwrap_or("<not running>")
    }

    pub fn udp_addr(&self) -> &str {
        self.io_udp_bind.as_deref().unwrap_or("<not running>")
    }
}

fn parse_bind(name: &str, bind: &str) -> anyhow::Result<SocketAddr> {
    bind.parse().map_err(|error| {
        anyhow::anyhow!("{name} {bind:?} is not a host:port socket address: {error}")
    })
}

impl ProtocolDriver for EipServer {
    fn id(&self) -> &str {
        &self.driver_id
    }

    fn protocol(&self) -> &'static str {
        "eip"
    }

    fn validate(&self, _model: &Model) -> DriverResult<()> {
        Ok(())
    }

    fn start(&mut self, ctx: DriverCtx) -> DriverResult<()> {
        if self.handle.is_some() {
            return Err(DriverError::AlreadyRunning(self.driver_id.clone()));
        }
        let explicit_addr = match &self.configured_explicit {
            Some(bind) if !bind.is_empty() && !bind.eq_ignore_ascii_case("off") => {
                Some(parse_bind("explicit_bind", bind).map_err(|error| {
                    self.driver_state = DriverState::Failed;
                    self.last_error = Some(error.to_string());
                    DriverError::Failed(self.driver_id.clone(), error.to_string())
                })?)
            }
            _ => None,
        };
        let io_tcp_addr = match &self.configured_io_tcp {
            Some(bind) if !bind.is_empty() && !bind.eq_ignore_ascii_case("off") => {
                Some(parse_bind("io_tcp_bind", bind).map_err(|error| {
                    self.driver_state = DriverState::Failed;
                    self.last_error = Some(error.to_string());
                    DriverError::Failed(self.driver_id.clone(), error.to_string())
                })?)
            }
            _ => None,
        };
        let io_udp_addr = match &self.configured_io_udp {
            Some(bind) if !bind.is_empty() && !bind.eq_ignore_ascii_case("off") => {
                Some(parse_bind("io_udp_bind", bind).map_err(|error| {
                    self.driver_state = DriverState::Failed;
                    self.last_error = Some(error.to_string());
                    DriverError::Failed(self.driver_id.clone(), error.to_string())
                })?)
            }
            _ => None,
        };
        if let (Some(explicit), Some(io_tcp)) = (explicit_addr, io_tcp_addr) {
            if explicit == io_tcp {
                return Err(DriverError::Failed(
                    self.driver_id.clone(),
                    format!("explicit_bind and io_tcp_bind must differ ({explicit})"),
                ));
            }
        }
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .map_err(|error| {
                self.driver_state = DriverState::Failed;
                self.last_error = Some(error.to_string());
                DriverError::Io(self.driver_id.clone(), error.to_string())
            })?;
        let (tx, rx) = std::sync::mpsc::channel();
        {
            let tags = self.tags.clone();
            let assemblies = self.assemblies.clone();
            let assembly_points = self.assembly_points.clone();
            let run_idle_header = self.run_idle_header;
            let task_driver_id = self.driver_id.clone();
            runtime.spawn(async move {
                let result = async {
                    let tag_registry = TagRegistry::new();
                    for tag in tags.iter() {
                        tag_registry
                            .add_atomic(&tag.tag, tag.ty.cip_type())
                            .map_err(|error| anyhow::anyhow!("eip tag {:?}: {error}", tag.tag))?;
                    }
                    let assembly_registry = AssemblyRegistry::new();
                    for asm in assemblies.iter() {
                        assembly_registry
                            .insert(Assembly::new(
                                asm.instance,
                                asm.kind.assembly_kind(),
                                asm.size,
                            ))
                            .map_err(|error| {
                                anyhow::anyhow!("eip assembly {}: {error}", asm.instance)
                            })?;
                    }
                    let image = EipImage::new_with_driver_id(
                        ctx.state.clone(),
                        (*tags).clone(),
                        tag_registry.clone(),
                        (*assemblies).clone(),
                        (*assembly_points).clone(),
                        assembly_registry.clone(),
                        task_driver_id.clone(),
                    );
                    image.sync_once();
                    let explicit = if let Some(addr) = explicit_addr {
                        let server =
                            start_tag_server(TagServerConfig::new(tag_registry).tcp_bind(addr))
                                .await
                                .map_err(|error| {
                                    anyhow::anyhow!("eip explicit bind {addr}: {error}")
                                })?;
                        tracing::info!(
                            target: "simulator::driver",
                            driver_id = task_driver_id.as_str(),
                            protocol = "eip",
                            event = "server_start",
                            bind = %server.tcp_addr,
                            tags = tags.len(),
                            "eip explicit tag server started"
                        );
                        Some(server)
                    } else {
                        None
                    };
                    let io = if let (Some(tcp), Some(udp)) = (io_tcp_addr, io_udp_addr) {
                        let adapter = start_adapter(
                            AdapterConfig::new(assembly_registry)
                                .tcp_bind(tcp)
                                .udp_bind(udp)
                                .run_idle_header(run_idle_header),
                        )
                        .await
                        .map_err(|error| {
                            anyhow::anyhow!("eip Class 1 bind {tcp}/{udp}: {error}")
                        })?;
                        tracing::info!(
                            target: "simulator::driver",
                            driver_id = task_driver_id.as_str(),
                            protocol = "eip",
                            event = "server_start",
                            bind = %format!("{}/{}", adapter.tcp_addr, adapter.udp_addr),
                            assemblies = assemblies.len(),
                            "eip Class 1 adapter started"
                        );
                        Some(adapter)
                    } else {
                        None
                    };
                    let sync = tokio::spawn(sync_loop(image));
                    Ok::<_, anyhow::Error>((explicit, io, sync))
                }
                .await;
                let _ = tx.send(result);
            });
        }
        let (explicit, io, sync) = rx
            .recv()
            .map_err(|_| {
                DriverError::Io(
                    self.driver_id.clone(),
                    "eip setup task died before answering".to_string(),
                )
            })?
            .map_err(|error| {
                self.driver_state = DriverState::Failed;
                self.last_error = Some(error.to_string());
                DriverError::Io(self.driver_id.clone(), error.to_string())
            })?;
        self.explicit_bind = explicit.as_ref().map(|handle| handle.tcp_addr.to_string());
        self.io_tcp_bind = io.as_ref().map(|handle| handle.tcp_addr.to_string());
        self.io_udp_bind = io.as_ref().map(|handle| handle.udp_addr.to_string());
        self.runtime = Some(runtime);
        self.handle = Some(EipHandle { explicit, io, sync });
        self.driver_state = DriverState::Running;
        self.last_error = None;
        Ok(())
    }

    fn stop(&mut self) -> DriverResult<()> {
        if let Some(handle) = self.handle.take() {
            if let Some(runtime) = self.runtime.take() {
                let _ = std::thread::spawn(move || {
                    runtime.block_on(async move { handle.shutdown().await });
                })
                .join();
            }
        } else {
            drop(self.runtime.take());
        }
        self.explicit_bind = None;
        self.io_tcp_bind = None;
        self.io_udp_bind = None;
        self.driver_state = DriverState::Stopped;
        tracing::info!(
            target: "simulator::driver",
            driver_id = self.driver_id.as_str(),
            protocol = "eip",
            event = "server_stop",
            "eip server stopped"
        );
        Ok(())
    }

    fn status(&self) -> DriverStatus {
        let bind = match (&self.explicit_bind, &self.io_tcp_bind, &self.io_udp_bind) {
            (Some(e), Some(t), Some(u)) => Some(format!("explicit={e} io={t}/{u}")),
            (Some(e), None, None) => Some(format!("explicit={e}")),
            (None, Some(t), Some(u)) => Some(format!("io={t}/{u}")),
            _ => None,
        };
        DriverStatus {
            id: self.driver_id.clone(),
            protocol: "eip",
            enabled: true,
            state: self.driver_state,
            bind,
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

async fn sync_loop(image: EipImage) {
    let period = Duration::from_millis(100);
    let mut tick = tokio::time::interval(period);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tick.tick().await;
        image.sync_once();
    }
}
