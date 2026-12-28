// Adapted from the simulator v1 project (MIT OR Apache-2.0) Copyright (c) 2026 viccom — /home/ncpe/iot-git/simulator

//! DLMS/COSEM TCP wrapper server.
//!
//! `dlms-cosem-kit` is sans-I/O: its `Server` turns APDUs into replies
//! and leaves sockets, framing and timeouts to the caller. This module
//! owns those: one tokio task per listener, one `Server` per TCP
//! connection, wrapper-header reassembly from a stream, and an idle
//! timeout. The object store resolves values from the live point table.
//!
//! Transport scope is the eight-byte TCP wrapper only. HDLC, P1 and
//! short-name referencing are deliberately out of scope for this POC.

use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::Result;
use dlms_cosem_kit::acse::AuthMechanism;
use dlms_cosem_kit::codec::Encode;
use dlms_cosem_kit::obis::Obis;
use dlms_cosem_kit::security::{
    KeyRing, OsRandom, RustCryptoProvider, Secret, SecurityPolicy, SecuritySuite, SystemTitle,
};
use dlms_cosem_kit::server::{Server, ServerConfig};
use dlms_cosem_kit::transport::wrapper::{StreamReassembler, Wpdu};
use dlms_cosem_kit::xdlms::Conformance;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Semaphore;

use sim_core::config::Protocol;
use sim_core::model::Model;
use sim_core::transport::{parse_transport, Transport};

use crate::driver::{
    DriverCtx, DriverError, DriverResult, DriverState, DriverStatus, ProtocolDriver,
};
use crate::simulation::SimulationState;

use super::config::{
    build_objects, parse_key16, parse_system_title, validate_objects, DlmsAuth, DlmsObject,
    DlmsObjectCfg, DlmsSecurity,
};
use super::store::DlmsStore;

/// Largest attribute value the store may produce. A static text/octet
/// value (4 KiB) plus A-XDR overhead fits comfortably.
const VALUE_CAP: usize = 8192;
/// Reply buffer per connection. Must hold any single non-block reply the
/// server may build; `value_cap` plus headers/protection is well under.
const OUT_CAP: usize = 16 * 1024;
/// Invocation counters reserved per association on a ciphered listener.
/// One association would have to exchange a million protected APDUs to
/// exhaust it, and concurrent associations can never share a nonce range.
const COUNTER_BLOCK: u32 = 1 << 20;
/// When fewer than this many blocks of counter space remain (ciphered
/// listeners only), the operator gets a one-shot `error` so a restart
/// can be scheduled before associations start being refused.
const COUNTER_WARN_BLOCKS: u32 = 16;

type DlmsServer = Server<DlmsStore, RustCryptoProvider<OsRandom>, VALUE_CAP>;

/// Everything a connection needs, shared across the accept loop.
struct DlmsRuntime {
    max_pdu_size: u16,
    device_sap: u16,
    state: Arc<SimulationState>,
    objects: Arc<HashMap<(u16, Obis), DlmsObject>>,
    warned: Arc<Mutex<HashSet<String>>>,
    security: SecuritySetup,
    counter: AtomicU32,
    /// One-shot latch for the near-exhaustion error (ciphered only).
    exhaust_warned: AtomicBool,
}

#[derive(Clone)]
struct SecuritySetup {
    mechanism: AuthMechanism,
    policy: SecurityPolicy,
    password: Option<Secret>,
    title: Option<SystemTitle>,
    keys: KeyRing,
}

impl DlmsRuntime {
    fn new(state: Arc<SimulationState>, security_cfg: SecurityCfg) -> Result<Self> {
        let objects: HashMap<(u16, Obis), DlmsObject> = build_objects(&security_cfg.objects)?
            .into_iter()
            .map(|o| ((o.class_id, o.obis), o))
            .collect();
        let security = SecuritySetup::from_cfg(&security_cfg)?;
        Ok(Self {
            max_pdu_size: security_cfg.max_pdu_size,
            device_sap: security_cfg.device_sap,
            state,
            objects: Arc::new(objects),
            warned: Arc::new(Mutex::new(HashSet::new())),
            security,
            // The server's own invocation counter is a GCM nonce input.
            // Starting at zero on every restart would repeat nonces under
            // an unchanged key; seeding from wall-clock seconds and
            // reserving a block per connection keeps different processes
            // and overlapping associations apart. Demo-grade persistence:
            // a clock moved backwards can still collide, so do not reuse
            // these keys outside a lab.
            counter: AtomicU32::new(counter_seed()),
            exhaust_warned: AtomicBool::new(false),
        })
    }

    fn next_counter(&self) -> Option<u32> {
        let mut cur = self.counter.load(Ordering::Relaxed);
        loop {
            if cur > u32::MAX - COUNTER_BLOCK {
                return None;
            }
            match self.counter.compare_exchange_weak(
                cur,
                cur + COUNTER_BLOCK,
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => {
                    let blocks_left = (u32::MAX - (cur + COUNTER_BLOCK)) / COUNTER_BLOCK;
                    if blocks_left < COUNTER_WARN_BLOCKS
                        && !self.exhaust_warned.swap(true, Ordering::Relaxed)
                    {
                        eprintln!(
                            "[dlms] invocation counter space almost exhausted ({blocks_left} blocks left); \
                             restart the process before associations start failing"
                        );
                    }
                    return Some(cur);
                }
                Err(actual) => cur = actual,
            }
        }
    }

    fn new_server(&self) -> Option<DlmsServer> {
        // Plain and low-password associations never protect an APDU, so
        // the invocation counter is never read: reserving a block per
        // connection would burn the u32 space (~2.4k blocks from an
        // epoch-seconds seed) and, once exhausted, silently turn the
        // listener into a permanent refusal machine. Only a ciphered
        // (suite 0) listener spends counter space — one block per
        // association, which is also the per-process association budget
        // documented in docs/protocol-coverage.md.
        let invocation_counter = if self.security.policy.is_none() {
            0
        } else {
            self.next_counter()?
        };
        let store = DlmsStore::new(
            self.state.clone(),
            self.objects.clone(),
            self.warned.clone(),
        );
        // We do not implement GET of attribute 0, so do not advertise it.
        let conformance = Conformance::from_bits_truncate(
            Conformance::SERVER_DEFAULT.bits() & !Conformance::ATTRIBUTE0_SUPPORTED_WITH_GET.bits(),
        );
        let config = ServerConfig {
            system_title: self.security.title,
            mechanism: self.security.mechanism,
            password: self.security.password.clone(),
            security: self.security.policy,
            max_pdu_size: self.max_pdu_size,
            conformance,
            invocation_counter,
            ..Default::default()
        };
        Some(Server::new(
            config,
            store,
            RustCryptoProvider::os(self.security.keys.clone()),
        ))
    }
}

/// Security-related driver options (the v1 `DlmsCfg` minus transport).
#[derive(Debug, Clone)]
pub struct SecurityCfg {
    pub max_pdu_size: u16,
    pub device_sap: u16,
    pub authentication: DlmsAuth,
    pub security: DlmsSecurity,
    pub system_title: Option<String>,
    pub password: Option<String>,
    pub encryption_key: Option<String>,
    pub authentication_key: Option<String>,
    pub objects: Vec<DlmsObjectCfg>,
}

impl SecuritySetup {
    fn from_cfg(cfg: &SecurityCfg) -> Result<Self> {
        let mechanism = match cfg.authentication {
            DlmsAuth::None => AuthMechanism::None,
            DlmsAuth::Low => AuthMechanism::Low,
            DlmsAuth::HighGmac => AuthMechanism::HighGmac,
        };
        let policy = match cfg.security {
            DlmsSecurity::None => SecurityPolicy::NONE,
            DlmsSecurity::Encrypted => {
                SecurityPolicy::authenticated_encrypted(SecuritySuite::Suite0)
            }
        };
        let title = cfg
            .system_title
            .as_deref()
            .map(parse_system_title)
            .transpose()?
            .map(SystemTitle::new);
        let password = cfg
            .password
            .as_ref()
            .map(|p| {
                Secret::new(p.as_bytes())
                    .map_err(|_| anyhow::anyhow!("dlms.password exceeds the 64-byte limit"))
            })
            .transpose()?;
        let keys = match (&cfg.encryption_key, &cfg.authentication_key) {
            (Some(enc), Some(auth)) => KeyRing::new(
                parse_key16("dlms.encryption_key", enc)?,
                parse_key16("dlms.authentication_key", auth)?,
            ),
            _ => KeyRing::default(),
        };
        Ok(Self {
            mechanism,
            policy,
            password,
            title,
            keys,
        })
    }
}

fn counter_seed() -> u32 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as u32)
        .unwrap_or(0)
}

pub struct DlmsServer2;

pub struct DlmsDriver {
    driver_id: String,
    configured_bind: String,
    bind: String,
    max_connections: usize,
    idle_timeout_s: u64,
    security_cfg: Arc<SecurityCfg>,
    /// The point-backed objects this instance actually projects (selected *and*
    /// enabled devices, D93), so `status()` reports the live projection instead
    /// of the table length. Static objects (`text`/`octets`) carry no point and
    /// are counted separately because they are always served.
    projected: std::collections::BTreeSet<String>,
    runtime: Option<tokio::runtime::Runtime>,
    handle: Option<tokio::task::JoinHandle<()>>,
    driver_state: DriverState,
    last_error: Option<String>,
    model_version: u64,
}

impl DlmsDriver {
    /// Resolve configuration only; the socket opens in
    /// [`ProtocolDriver::start`], so `simulator check` never binds.
    pub fn bind(model: &Model, driver_id: &str) -> anyhow::Result<Self> {
        let cfg_driver = model
            .drivers
            .get(driver_id)
            .ok_or_else(|| anyhow::anyhow!("unknown driver {driver_id:?}"))?;
        if cfg_driver.protocol != Protocol::Dlms {
            anyhow::bail!("driver {driver_id:?} is not dlms");
        }
        let (transport, _) = parse_transport(
            &cfg_driver.options,
            &format!("/drivers/{driver_id}/options"),
            cfg_driver.protocol,
        )?;
        if transport != Transport::Tcp {
            anyhow::bail!("driver {driver_id:?} is not a dlms tcp instance");
        }
        let configured_bind = cfg_driver
            .bind
            .clone()
            .ok_or_else(|| anyhow::anyhow!("dlms driver {driver_id:?} has no bind"))?;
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
        let auth = match cfg_driver
            .options
            .get("authentication")
            .and_then(serde_yaml::Value::as_str)
        {
            None => DlmsAuth::default(),
            Some(value) => match value {
                "low" => DlmsAuth::Low,
                "high_gmac" => DlmsAuth::HighGmac,
                "none" => DlmsAuth::None,
                other => {
                    return Err(anyhow::anyhow!(
                        "/drivers/{driver_id}/options/authentication must be none, low or high_gmac (got {other:?})"
                    ))
                }
            },
        };
        let security = match cfg_driver
            .options
            .get("security")
            .and_then(serde_yaml::Value::as_str)
        {
            None => DlmsSecurity::default(),
            Some(value) => match value {
                "encrypted" => DlmsSecurity::Encrypted,
                "none" => DlmsSecurity::None,
                other => {
                    return Err(anyhow::anyhow!(
                        "/drivers/{driver_id}/options/security must be none or encrypted (got {other:?})"
                    ))
                }
            },
        };
        let opt_str = |key: &str| -> Option<String> {
            cfg_driver
                .options
                .get(key)
                .and_then(serde_yaml::Value::as_str)
                .map(str::to_string)
        };
        let objects: Vec<DlmsObjectCfg> = cfg_driver
            .options
            .get("objects")
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("/drivers/{driver_id}/options/objects is required"))
            .and_then(|value| {
                serde_yaml::from_value(value).map_err(|error| {
                    anyhow::anyhow!("/drivers/{driver_id}/options/objects: {error}")
                })
            })?;
        validate_objects(&objects)
            .map_err(|error| anyhow::anyhow!("/drivers/{driver_id}/options/objects: {error}"))?;
        let security_cfg = SecurityCfg {
            max_pdu_size: number("max_pdu_size", 1024).clamp(64, u16::MAX as u64) as u16,
            device_sap: number("device_sap", 1).clamp(1, u16::MAX as u64) as u16,
            authentication: auth,
            security,
            system_title: opt_str("system_title"),
            password: opt_str("password"),
            encryption_key: opt_str("encryption_key"),
            authentication_key: opt_str("authentication_key"),
            objects,
        };
        // Security cross-checks (ported from v1's DlmsCfg::validate).
        if security_cfg.security == DlmsSecurity::Encrypted {
            if security_cfg.authentication != DlmsAuth::HighGmac {
                return Err(anyhow::anyhow!(
                    "/drivers/{driver_id}/options: security encrypted requires authentication high_gmac"
                ));
            }
            if security_cfg.system_title.is_none() {
                return Err(anyhow::anyhow!(
                    "/drivers/{driver_id}/options: security encrypted requires system_title"
                ));
            }
            if security_cfg.encryption_key.is_none() || security_cfg.authentication_key.is_none() {
                return Err(anyhow::anyhow!(
                    "/drivers/{driver_id}/options: security encrypted requires encryption_key and authentication_key"
                ));
            }
        } else if security_cfg.authentication == DlmsAuth::HighGmac {
            return Err(anyhow::anyhow!(
                "/drivers/{driver_id}/options: authentication high_gmac requires security encrypted"
            ));
        }
        if security_cfg.authentication == DlmsAuth::Low
            && !security_cfg
                .password
                .as_deref()
                .is_some_and(|p| !p.is_empty())
        {
            return Err(anyhow::anyhow!(
                "/drivers/{driver_id}/options: authentication low requires a non-empty password"
            ));
        }
        // D93: a point-backed COSEM object must refer to a device this driver
        // selects. Static objects (`text`/`octets`) carry no point and stay out
        // of the check.
        let refs: Vec<sim_core::validate::DriverPointRef> = security_cfg
            .objects
            .iter()
            .enumerate()
            .filter_map(|(index, object)| {
                object.point.as_ref().map(|point| {
                    sim_core::validate::DriverPointRef::new(
                        format!("/drivers/{driver_id}/options/objects/{index}/point"),
                        point.clone(),
                    )
                })
            })
            .collect();
        let projected =
            sim_core::validate::driver_point_scope(model, driver_id, cfg_driver, &refs)?;
        Ok(Self {
            driver_id: driver_id.to_string(),
            configured_bind,
            bind: bind_addr.to_string(),
            max_connections: number("max_connections", 16).clamp(1, 4096) as usize,
            idle_timeout_s: number("idle_timeout_s", 300).clamp(1, 86_400),
            security_cfg: Arc::new(security_cfg),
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

impl ProtocolDriver for DlmsDriver {
    fn id(&self) -> &str {
        &self.driver_id
    }

    fn protocol(&self) -> &'static str {
        "dlms"
    }

    fn validate(&self, _model: &Model) -> DriverResult<()> {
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
        let (tx, rx) = std::sync::mpsc::channel();
        {
            let runtime_cfg = self.security_cfg.clone();
            let max_connections = self.max_connections;
            let idle = Duration::from_secs(self.idle_timeout_s);
            let task_driver_id = self.driver_id.clone();
            runtime.spawn(async move {
                let result = async {
                    let listener = TcpListener::bind(bind_addr)
                        .await
                        .map_err(|error| anyhow::anyhow!("dlms bind {bind_addr}: {error}"))?;
                    let local = listener
                        .local_addr()
                        .map_err(|error| anyhow::anyhow!("dlms local_addr: {error}"))?;
                    let rt = Arc::new(DlmsRuntime::new(ctx.state, (*runtime_cfg).clone())?);
                    tracing::info!(
                        target: "simulator::driver",
                        driver_id = task_driver_id.as_str(),
                        protocol = "dlms",
                        event = "server_start",
                        bind = %local,
                        objects = rt.objects.len(),
                        policy = ?rt.security.policy,
                        "dlms server started"
                    );
                    let semaphore = Arc::new(Semaphore::new(max_connections));
                    let server = tokio::spawn(accept_loop(listener, rt, semaphore, idle));
                    Ok::<_, anyhow::Error>(server)
                }
                .await;
                let _ = tx.send(result);
            });
        }
        let handle = rx
            .recv()
            .map_err(|_| {
                DriverError::Io(
                    self.driver_id.clone(),
                    "dlms setup task died before answering".to_string(),
                )
            })?
            .map_err(|error| {
                tracing::error!(
                    target: "simulator::driver",
                    driver_id = self.driver_id.as_str(),
                    protocol = "dlms",
                    event = "server_error",
                    error = %error,
                    "dlms setup failed"
                );
                self.driver_state = DriverState::Failed;
                self.last_error = Some(error.to_string());
                DriverError::Io(self.driver_id.clone(), error.to_string())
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
            protocol = "dlms",
            event = "server_stop",
            "dlms server stopped"
        );
        Ok(())
    }

    fn status(&self) -> DriverStatus {
        DriverStatus {
            id: self.driver_id.clone(),
            protocol: "dlms",
            enabled: true,
            state: self.driver_state,
            bind: Some(format!(
                "{} sap={}",
                self.bind, self.security_cfg.device_sap
            )),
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

async fn accept_loop(
    listener: TcpListener,
    runtime: Arc<DlmsRuntime>,
    semaphore: Arc<Semaphore>,
    idle: Duration,
) {
    loop {
        let (stream, peer) = match listener.accept().await {
            Ok(v) => v,
            Err(err) => {
                eprintln!("[dlms] accept error: {err}");
                continue;
            }
        };
        let permit = match Arc::clone(&semaphore).try_acquire_owned() {
            Ok(p) => p,
            Err(_) => {
                eprintln!("[dlms] connection limit reached, refusing {peer}");
                drop(stream);
                continue;
            }
        };
        let runtime = runtime.clone();
        tokio::spawn(async move {
            let _permit = permit;
            if let Err(_err) = serve_connection(stream, runtime, idle).await {}
        });
    }
}

async fn serve_connection(
    mut stream: TcpStream,
    runtime: Arc<DlmsRuntime>,
    idle: Duration,
) -> Result<()> {
    stream.set_nodelay(true).ok();
    let Some(mut server) = runtime.new_server() else {
        eprintln!("[dlms] invocation counter space exhausted; refusing connection");
        return Ok(());
    };
    let result = session_loop(&mut stream, &mut server, &runtime, idle).await;
    // EOF, idle timeout or error: the sans-I/O engine cannot see the
    // socket, so the caller clears the association — this also emits
    // the Abandoned audit for links that never released. After a clean
    // release the state is already Closed and reset() is a no-op.
    server.reset();
    result
}

async fn session_loop(
    stream: &mut TcpStream,
    server: &mut DlmsServer,
    runtime: &Arc<DlmsRuntime>,
    idle: Duration,
) -> Result<()> {
    let reassembler = StreamReassembler::new(runtime.max_pdu_size);
    let mut buffered: Vec<u8> = Vec::with_capacity(2048);
    let mut chunk = [0u8; 4096];
    let mut out = vec![0u8; OUT_CAP];

    loop {
        let n = match tokio::time::timeout(idle, stream.read(&mut chunk)).await {
            Err(_) => return Ok(()),
            Ok(Ok(0)) => return Ok(()),
            Ok(Ok(n)) => n,
            Ok(Err(err)) => return Err(err.into()),
        };
        buffered.extend_from_slice(&chunk[..n]);

        while let Some((wpdu, used)) = reassembler.next_pdu(&buffered)? {
            // This simulator hosts exactly one logical device; a wrapper
            // PDU addressed to another SAP is not ours to answer, and
            // impersonating the addressed device would be worse than
            // dropping the link.
            if wpdu.header.destination != runtime.device_sap {
                eprintln!(
                    "[dlms] wrapper PDU for a foreign logical device ({}), closing",
                    wpdu.header.destination
                );
                return Ok(());
            }
            let (from, to) = (wpdu.header.destination, wpdu.header.source);
            let mut reply = server.handle(wpdu.apdu, &mut out)?;
            buffered.drain(..used);
            loop {
                if reply > 0 {
                    let mut framed = Vec::with_capacity(8 + reply);
                    Wpdu::new(from, to, &out[..reply])?.encode(&mut framed)?;
                    // The same deadline bounds writes: a client that
                    // stops reading would otherwise pin a connection
                    // slot (and its permit) forever.
                    match tokio::time::timeout(idle, stream.write_all(&framed)).await {
                        Ok(r) => r?,
                        Err(_) => anyhow::bail!("dlms: write timed out after {idle:?}"),
                    }
                }
                match server.poll_block(&mut out)? {
                    Some(n) => reply = n,
                    None => break,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dlms::config::DlmsObjectCfg;

    fn test_state() -> Arc<SimulationState> {
        let dir = std::env::temp_dir().join(format!(
            "dlms-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("plant.yaml");
        std::fs::write(
            &path,
            r#"
version: 1
plant: { id: dlms-test }
simulation: { tick_ms: 10, clock: virtual, epoch_ms: 0 }
rest: { enabled: false }
device_types:
  bench:
    variables:
      - { id: energy, type: u32, kind: measurement, access: R, owner: source, default: 1,
          source: { constant: { value: 1 } } }
devices:
  - { id: dev1, type: bench }
"#,
        )
        .unwrap();
        let model = Arc::new(sim_core::model::Model::load(&path).expect("load"));
        let sim: &'static mut crate::simulation::SimulationHandle = Box::leak(Box::new(
            crate::simulation::SimulationHandle::new(model).expect("sim"),
        ));
        let _ = std::fs::remove_dir_all(dir);
        sim.state()
    }

    fn runtime(security: SecurityPolicy) -> DlmsRuntime {
        DlmsRuntime {
            max_pdu_size: 1024,
            device_sap: 1,
            state: test_state(),
            objects: Arc::new(HashMap::new()),
            warned: Arc::new(Mutex::new(HashSet::new())),
            security: SecuritySetup {
                mechanism: AuthMechanism::None,
                policy: security,
                password: None,
                title: None,
                keys: KeyRing::default(),
            },
            counter: AtomicU32::new(u32::MAX - COUNTER_BLOCK + 1),
            exhaust_warned: AtomicBool::new(false),
        }
    }

    #[test]
    fn counter_blocks_never_wrap() {
        let rt = runtime(SecurityPolicy::authenticated_encrypted(
            SecuritySuite::Suite0,
        ));
        assert!(rt.next_counter().is_none());
        assert!(rt.next_counter().is_none());
    }

    /// A plain (unciphered) listener never touches the shared counter:
    /// `new_server` must succeed regardless of the counter state, or a
    /// long-running deployment would silently run out of connections.
    #[test]
    fn plain_listener_ignores_the_counter_space() {
        let rt = runtime(SecurityPolicy::NONE);
        assert!(
            rt.new_server().is_some(),
            "plain associations reserve nothing"
        );
    }

    #[test]
    fn object_table_validates_and_builds() {
        let objects: Vec<DlmsObjectCfg> = serde_yaml::from_str(
            r#"
- { obis: "1-0:1.8.0*255", class_id: 3, point: dev1.energy, access: read_write, scaler: 1, unit: 27 }
- { obis: "0-0:42.0.0*255", text: "SIMMETER01" }
"#,
        )
        .expect("objects");
        super::super::config::validate_objects(&objects).expect("valid objects");
        let built = super::super::config::build_objects(&objects).expect("build");
        assert_eq!(built.len(), 2);
        assert!(built[0].writable);
        assert!(!built[1].writable);
    }
}
