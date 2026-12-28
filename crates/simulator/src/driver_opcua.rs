//! OPC UA server exposing the model as Device objects and Variable nodes.
//!
//! The address space is rebuilt from the immutable model; values are read
//! from the shared snapshot and writes go through the same write queue as
//! Modbus and REST. Node ids are stable strings, so reconnecting clients
//! see the same identity before and after a projection rebuild.

use std::collections::BTreeSet;
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use opcua::crypto::SecurityPolicy;
use opcua::server::address_space::{AddressSpace, ObjectBuilder, VariableBuilder};
use opcua::server::diagnostics::NamespaceMetadata;
use opcua::server::node_manager::memory::{
    InMemoryNodeManagerBuilder, InMemoryNodeManagerImplBuilder, SimpleNodeManagerBuilder,
    SimpleNodeManagerImpl,
};
use opcua::server::node_manager::{NodeManagerBuilder, ServerContext};
use opcua::server::{ServerBuilder, ServerHandle, ServerUserToken, ANONYMOUS_USER_TOKEN_ID};
use opcua::types::{
    DataTypeId, DataValue as UaDataValue, DateTime, EUInformation, ExtensionObject, LocalizedText,
    MessageSecurityMode, NodeId, ObjectId, QualifiedName, Range, StatusCode, TimestampsToReturn,
    Variant,
};

use sim_core::config::{Access, Protocol};
use sim_core::data::DataValue;
use sim_core::model::{Model, VariableDef};
use sim_core::opcua_security::{OpcuaSecurity, SecurityPolicyKind};
use sim_core::quality::Quality;
use sim_core::value::{DataType, Value};
use sim_core::write::{WriteError, WriteSource};

use crate::driver::{
    DriverCtx, DriverError, DriverResult, DriverState, DriverStatus, ProtocolDriver,
};
use crate::simulation::SimulationState;

/// How long `stop()` waits for the server's first poll to finish before it
/// gives up. The standard-address-space build is one synchronous stretch
/// (seconds in debug, much less in release) and it is **not** cancellable: the
/// only correct move is to wait until the server publishes its actual port,
/// then cancel a task that is already parked in the accept loop.
const INIT_TIMEOUT: Duration = Duration::from_secs(30);
const INIT_POLL_INTERVAL: Duration = Duration::from_millis(10);

const NAMESPACE_URI: &str = "urn:simulator-v2:model";

/// Number of times the OPC UA read callback ran. The subscription sampler
/// calls it once per due monitored item, so during a steady-state subscription
/// this is the sampler's read rate. Exposed for the capacity probe (T8.3) so
/// "the sampler did not read" can be told apart from "the read saw no change".
pub static READ_CALLBACKS: AtomicU64 = AtomicU64::new(0);

/// Snapshot of [`READ_CALLBACKS`].
pub fn read_callback_count() -> u64 {
    READ_CALLBACKS.load(Ordering::Relaxed)
}

pub struct OpcuaServer {
    driver_id: String,
    configured_bind: String,
    bind: String,
    listener: Option<TcpListener>,
    state: Option<Arc<SimulationState>>,
    server_handle: Option<ServerHandle>,
    task: Option<tokio::task::JoinHandle<()>>,
    /// The accept task runs on a **private** runtime, not the process runtime:
    /// `stop()` has to block while it waits, and a task woken onto the queue of
    /// the very worker that is blocking never gets polled (the cold stop used to
    /// hang here and time out). Dropping this runtime is the teardown signal.
    runtime: Option<tokio::runtime::Runtime>,
    driver_state: DriverState,
    last_error: Option<String>,
    selected: BTreeSet<String>,
    point_count: usize,
    model_version: u64,
    /// Endpoint security for this instance: which policies to advertise and
    /// which identities they accept.
    security: OpcuaSecurity,
    /// Distinguishes this instance's pki directory from other instances of the
    /// same driver id in the same process (see [`Self::pki_dir`]).
    instance: u64,
}

/// Sequence assigned to each bound OPC UA instance.
static INSTANCE: AtomicU64 = AtomicU64::new(0);

impl OpcuaServer {
    /// Resolve every option and the selected device set without binding a
    /// socket (D92/C3).
    pub fn validate_config(model: &Model, driver_id: &str) -> anyhow::Result<()> {
        let cfg = model
            .drivers
            .get(driver_id)
            .ok_or_else(|| anyhow::anyhow!("unknown driver {driver_id:?}"))?;
        if cfg.protocol != Protocol::Opcua {
            anyhow::bail!("driver {driver_id:?} is not opcua");
        }
        let bind = cfg
            .bind
            .as_deref()
            .ok_or_else(|| anyhow::anyhow!("opcua driver {driver_id:?} has no bind"))?;
        sim_core::validate::validate_host_port(bind, &format!("/drivers/{driver_id}/bind"))
            .map_err(|error| anyhow::anyhow!(error.to_string()))?;
        parse_host_port(bind)?;
        sim_core::validate::driver_device_set(model, driver_id, cfg)
            .map_err(|error| anyhow::anyhow!(error.to_string()))?;
        OpcuaSecurity::from_options(&cfg.options, &format!("/drivers/{driver_id}/options"))
            .map_err(|error| anyhow::anyhow!(error.to_string()))?;
        Ok(())
    }

    /// The pki directory this instance keeps its own certificate in.
    ///
    /// Public because a test that supplies its own certificate pair has to find the
    /// generated one to copy, and guessing it from the driver id would collide with
    /// every other instance in the process (the bug D74 was about).
    ///
    /// Unique per bound instance, not just per driver id: two servers sharing a
    /// directory race on `own/cert.der`, and a half-written certificate makes
    /// async-opcua start the server with no keypair at all, which hangs every
    /// encrypted handshake. One process legitimately holds several instances
    /// (two `opcua` drivers, or a test suite), so the instance sequence is part
    /// of the name.
    pub fn pki_dir(&self) -> PathBuf {
        std::env::temp_dir().join(format!(
            "simulator-v2-pki-{}-{}-{instance}",
            std::process::id(),
            safe_name(&self.driver_id),
            instance = self.instance
        ))
    }
    pub fn bind(model: &Model, driver_id: &str) -> anyhow::Result<Self> {
        let cfg = model
            .drivers
            .get(driver_id)
            .ok_or_else(|| anyhow::anyhow!("unknown driver {driver_id:?}"))?;
        if cfg.protocol != Protocol::Opcua {
            anyhow::bail!("driver {driver_id:?} is not opcua");
        }
        let configured_bind = cfg
            .bind
            .clone()
            .ok_or_else(|| anyhow::anyhow!("opcua driver {driver_id:?} has no bind"))?;
        let (host, port) = parse_host_port(&configured_bind)?;
        let listener = TcpListener::bind((host.as_str(), port))
            .map_err(|error| anyhow::anyhow!("bind opcua {host}:{port}: {error}"))?;
        let actual = listener.local_addr()?;
        let selected = sim_core::validate::driver_device_set(model, driver_id, cfg)
            .map_err(|error| anyhow::anyhow!(error.to_string()))?;
        let point_count = selected
            .iter()
            .filter_map(|id| model.devices.get(id))
            .map(|device| device.variables.len())
            .sum();
        // `simulator check` already rejects a bad matrix; parsing again here
        // keeps the driver usable when it is bound straight from a Model built
        // in code, which every e2e harness does.
        let security =
            OpcuaSecurity::from_options(&cfg.options, &format!("/drivers/{driver_id}/options"))
                .map_err(|error| anyhow::anyhow!(error.to_string()))?;
        Ok(Self {
            driver_id: driver_id.to_string(),
            configured_bind,
            bind: actual.to_string(),
            listener: Some(listener),
            state: None,
            server_handle: None,
            task: None,
            runtime: None,
            driver_state: DriverState::Stopped,
            last_error: None,
            selected,
            point_count,
            model_version: model.model_version,
            security,
            instance: INSTANCE.fetch_add(1, Ordering::SeqCst),
        })
    }

    pub fn bind_addr(&self) -> &str {
        &self.bind
    }

    pub fn configured_bind(&self) -> &str {
        &self.configured_bind
    }

    fn build_server(
        &self,
        state: Arc<SimulationState>,
        listener: TcpListener,
    ) -> anyhow::Result<(opcua::server::Server, ServerHandle, tokio::net::TcpListener)> {
        let model = state.model.clone();
        let actual = listener.local_addr()?;
        let actual_port = actual.port();
        let advertise_host = match actual.ip() {
            std::net::IpAddr::V4(ip) if ip.is_unspecified() => "127.0.0.1".to_string(),
            std::net::IpAddr::V6(ip) if ip.is_unspecified() => "127.0.0.1".to_string(),
            ip => ip.to_string(),
        };
        let endpoint_path = "/";
        let advertised_url = format!("opc.tcp://{advertise_host}:{actual_port}");
        let application_uri = format!("urn:simulator-v2:{}", safe_name(&self.driver_id));
        let pki_dir = self.pki_dir();
        std::fs::create_dir_all(&pki_dir)?;

        // A simulator projects the whole plant, so a subscription must be able
        // to cover it. async-opcua's stock cap is 1000 monitored items per
        // subscription (x10 subscriptions per session = 10k points), and any
        // larger create call answers BadTooManyMonitoredItems. 0 means
        // unlimited; the per-call batch ceiling (1000) stays as is.
        let mut limits = opcua::server::Limits::default();
        limits.subscriptions.max_monitored_items_per_sub = 0;
        // A client that asks for "no limit" (0) would otherwise receive every
        // changed point in one DataChangeNotification array. async-opcua
        // clients decode arrays with a default max_array_length of 1000, so
        // >1000 notifications in one publish response makes them reject the
        // message (BadDecodingError) and drop the connection. Cap a message at
        // 1000 notifications; larger clients simply receive several messages.
        limits.subscriptions.max_notifications_per_publish = 1000;
        // A 100k-point plant yields 100 messages of 1000 notifications per
        // publish tick. Stock max_queued_notifications is 20, which would drop
        // 80% of a tick before the client can drain it.
        limits.subscriptions.max_queued_notifications = 256;
        let mut builder = ServerBuilder::new()
            .application_name(format!("simulator-v2 {}", self.driver_id))
            .application_uri(application_uri)
            .product_uri("urn:simulator-v2")
            .pki_dir(pki_dir)
            .host(advertise_host.clone())
            .port(actual_port)
            .limits(limits)
            .with_node_manager(sim_node_manager(
                state,
                model,
                self.selected.clone(),
                self.driver_id.clone(),
            ));

        // An explicit pair wins; otherwise keep generating a self-signed sample
        // so a development config needs no certificate management at all.
        builder = match (&self.security.certificate, &self.security.private_key) {
            (Some(cert), Some(key)) => builder
                .create_sample_keypair(false)
                .certificate_path(cert)
                .private_key_path(key),
            _ => builder.create_sample_keypair(true),
        };
        builder = builder.trust_client_certs(self.security.trust_client_certs);

        // Every endpoint shares one identity-token list: anonymous (unless
        // disabled) plus one username/password token per configured account.
        let mut token_ids: Vec<String> = Vec::new();
        if self.security.anonymous {
            token_ids.push(ANONYMOUS_USER_TOKEN_ID.to_string());
        }
        for user in &self.security.users {
            let id = format!("user_{}", safe_name(&user.username));
            builder = builder.add_user_token(
                &id,
                ServerUserToken::user_pass(&user.username, &user.password),
            );
            token_ids.push(id);
        }
        let token_refs: Vec<&str> = token_ids.iter().map(String::as_str).collect();

        // One endpoint per configured policy, in the order written. A secured
        // policy always means SignAndEncrypt: sign-without-encrypt is not a mode
        // anyone should end up with by accident on a simulator.
        let mut default_endpoint = String::new();
        for policy in &self.security.policies {
            let id = policy.as_str().to_string();
            builder = builder.add_endpoint(
                id.clone(),
                (
                    endpoint_path,
                    to_library_policy(*policy),
                    if policy.is_secured() {
                        MessageSecurityMode::SignAndEncrypt
                    } else {
                        MessageSecurityMode::None
                    },
                    &token_refs as &[&str],
                ),
            );
            // First entry wins so `[none, ...]` keeps legacy clients unsecured
            // while still advertising the secured endpoints.
            if default_endpoint.is_empty() {
                default_endpoint = id;
            }
        }

        let (server, handle) = builder
            .default_endpoint(default_endpoint)
            .discovery_urls(vec![format!("{advertised_url}{endpoint_path}")])
            .build()
            .map_err(|error| anyhow::anyhow!("build OPC UA server: {error}"))?;
        listener.set_nonblocking(true)?;
        let tokio_listener = tokio::net::TcpListener::from_std(listener)?;
        Ok((server, handle, tokio_listener))
    }
}

impl ProtocolDriver for OpcuaServer {
    fn id(&self) -> &str {
        &self.driver_id
    }

    fn protocol(&self) -> &'static str {
        "opcua"
    }

    fn validate(&self, model: &Model) -> DriverResult<()> {
        let Some(cfg) = model.drivers.get(&self.driver_id) else {
            return Err(DriverError::Invalid(
                self.driver_id.clone(),
                "driver disappeared from model".to_string(),
            ));
        };
        if cfg.protocol != Protocol::Opcua {
            return Err(DriverError::Invalid(
                self.driver_id.clone(),
                "protocol is not opcua".to_string(),
            ));
        }
        Ok(())
    }

    fn start(&mut self, ctx: DriverCtx) -> DriverResult<()> {
        if self.task.is_some() {
            return Err(DriverError::AlreadyRunning(self.driver_id.clone()));
        }
        let listener = self
            .listener
            .take()
            .ok_or_else(|| DriverError::NotRunning(self.driver_id.clone()))?;
        let (server, handle, listener) = self
            .build_server(ctx.state.clone(), listener)
            .map_err(|error| DriverError::Failed(self.driver_id.clone(), error.to_string()))?;
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .map_err(|error| {
                DriverError::Io(
                    self.driver_id.clone(),
                    format!("build opcua runtime: {error}"),
                )
            })?;
        let task_driver_id = self.driver_id.clone();
        let task = runtime.spawn(async move {
            if let Err(error) = server.run_with(listener).await {
                tracing::error!(
                    target: "simulator::driver",
                    driver_id = task_driver_id.as_str(),
                    protocol = "opcua",
                    event = "server_error",
                    error = %error,
                    "opcua server stopped"
                );
            }
        });
        self.state = Some(ctx.state);
        self.server_handle = Some(handle);
        self.runtime = Some(runtime);
        self.task = Some(task);
        self.driver_state = DriverState::Running;
        self.last_error = None;
        tracing::info!(
            target: "simulator::driver",
            driver_id = self.driver_id.as_str(),
            protocol = "opcua",
            event = "server_start",
            bind = self.bind.as_str(),
            "opcua server started"
        );
        Ok(())
    }

    fn stop(&mut self) -> DriverResult<()> {
        // The first poll builds the standard address space without yielding, so
        // a cancellation issued during that stretch only schedules a drop that
        // cannot happen. `run_with` publishes its actual port **after**
        // `initialize_node_managers` returns, so wait for that — or for the task
        // to have already ended — before cancelling. The accept task runs on its
        // own runtime, so this wait does not stop it from making progress.
        if let Some(handle) = self.server_handle.as_ref() {
            let deadline = std::time::Instant::now() + INIT_TIMEOUT;
            while handle
                .info()
                .port
                .load(std::sync::atomic::Ordering::Relaxed)
                == 0
            {
                if self.task.as_ref().is_some_and(|task| task.is_finished()) {
                    break;
                }
                if std::time::Instant::now() >= deadline {
                    self.driver_state = DriverState::Failed;
                    self.last_error = Some("opcua server did not finish initializing".to_string());
                    return Err(DriverError::Io(
                        self.driver_id.clone(),
                        "timed out waiting for the opcua server to initialize".to_string(),
                    ));
                }
                std::thread::sleep(INIT_POLL_INTERVAL);
            }
        }
        // Cancel so the library closes its connections, then drop the private
        // runtime: that joins the accept task and releases the listener it owns.
        // `abort()` alone only *schedules* cancellation, and a reload rebinds
        // this same port immediately after (D95).
        if let Some(handle) = self.server_handle.take() {
            handle.cancel();
        }
        if let Some(task) = self.task.take() {
            task.abort();
        }
        if let Some(runtime) = self.runtime.take() {
            if !crate::driver_shutdown::drop_runtime_and_wait(runtime) {
                self.driver_state = DriverState::Failed;
                self.last_error = Some("opcua runtime did not release its sockets".to_string());
                return Err(DriverError::Io(
                    self.driver_id.clone(),
                    "timed out releasing the opcua runtime".to_string(),
                ));
            }
        }
        self.driver_state = DriverState::Stopped;
        tracing::info!(
            target: "simulator::driver",
            driver_id = self.driver_id.as_str(),
            protocol = "opcua",
            event = "server_stop",
            "opcua server stopped"
        );
        Ok(())
    }

    fn status(&self) -> DriverStatus {
        DriverStatus {
            id: self.driver_id.clone(),
            protocol: "opcua",
            enabled: true,
            state: self.driver_state,
            bind: Some(self.bind.clone()),
            devices: self.selected.len(),
            points: self.point_count,
            model_version: self.model_version,
            trace_kind: crate::observability::TraceKind::None,
            last_error: self.last_error.clone(),
        }
    }

    fn rebuild(&mut self, model: &Model, state: Arc<SimulationState>) -> DriverResult<()> {
        self.stop()?;
        let (host, port) = parse_host_port(&self.configured_bind)
            .map_err(|error| DriverError::Failed(self.driver_id.clone(), error.to_string()))?;
        let listener = TcpListener::bind((host.as_str(), port))
            .map_err(|error| DriverError::Io(self.driver_id.clone(), error.to_string()))?;
        self.bind = listener
            .local_addr()
            .map_err(|error| DriverError::Io(self.driver_id.clone(), error.to_string()))?
            .to_string();
        let cfg = model.drivers.get(&self.driver_id).ok_or_else(|| {
            DriverError::Invalid(
                self.driver_id.clone(),
                "driver disappeared from model".to_string(),
            )
        })?;
        self.selected = sim_core::validate::driver_device_set(model, &self.driver_id, cfg)
            .map_err(|error| DriverError::Invalid(self.driver_id.clone(), error.to_string()))?;
        self.point_count = self
            .selected
            .iter()
            .filter_map(|id| model.devices.get(id))
            .map(|device| device.variables.len())
            .sum();
        self.model_version = model.model_version;
        self.listener = Some(listener);
        self.driver_state = DriverState::Stopped;
        self.start(DriverCtx { state })
    }
}

/// Map the plant-file policy name onto the library's own enum.
fn to_library_policy(policy: SecurityPolicyKind) -> SecurityPolicy {
    match policy {
        SecurityPolicyKind::None => SecurityPolicy::None,
        SecurityPolicyKind::Basic128Rsa15 => SecurityPolicy::Basic128Rsa15,
        SecurityPolicyKind::Basic256 => SecurityPolicy::Basic256,
        SecurityPolicyKind::Basic256Sha256 => SecurityPolicy::Basic256Sha256,
    }
}

fn parse_host_port(endpoint: &str) -> anyhow::Result<(String, u16)> {
    let without = endpoint.strip_prefix("opc.tcp://").unwrap_or(endpoint);
    let (host_port, _path) = without.split_once('/').unwrap_or((without, ""));
    let (host, port) = host_port
        .rsplit_once(':')
        .ok_or_else(|| anyhow::anyhow!("OPC UA bind must be host:port, got {endpoint:?}"))?;
    let port = port
        .parse::<u16>()
        .map_err(|error| anyhow::anyhow!("invalid OPC UA port: {error}"))?;
    Ok((host.to_string(), port))
}

fn safe_name(value: &str) -> String {
    value
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                ch
            } else {
                '_'
            }
        })
        .collect()
}

struct SimNodeManager {
    state: Arc<SimulationState>,
    model: Arc<Model>,
    selected: BTreeSet<String>,
    driver_id: Arc<str>,
}

fn sim_node_manager(
    state: Arc<SimulationState>,
    model: Arc<Model>,
    selected: BTreeSet<String>,
    driver_id: String,
) -> impl NodeManagerBuilder {
    InMemoryNodeManagerBuilder::new(SimNodeManager {
        state,
        model,
        selected,
        driver_id: Arc::from(driver_id),
    })
}

impl InMemoryNodeManagerImplBuilder for SimNodeManager {
    type Impl = SimpleNodeManagerImpl;

    fn build(self, context: ServerContext, address_space: &mut AddressSpace) -> Self::Impl {
        let ns_meta = {
            let mut type_tree = context.type_tree.write();
            let index = type_tree.namespaces_mut().add_namespace(NAMESPACE_URI);
            NamespaceMetadata {
                namespace_uri: NAMESPACE_URI.into(),
                namespace_index: index,
                ..Default::default()
            }
        };
        address_space.add_namespace(&ns_meta.namespace_uri, ns_meta.namespace_index);
        let ns = ns_meta.namespace_index;
        let devices_folder = NodeId::new(ns, "Devices");
        address_space.add_folder(
            &devices_folder,
            QualifiedName::new(ns, "Devices"),
            LocalizedText::new("", "Devices"),
            &ObjectId::ObjectsFolder.into(),
        );

        // One shared snapshot feeds every initial node value. Calling
        // `state.value()` per variable used to clone the whole plant N times
        // and made address-space build O(N^2).
        let snapshot = self.state.snapshot();
        let mut nodes: Vec<(NodeId, String, usize)> = Vec::new();
        for device_id in &self.selected {
            let Some(device) = self.model.devices.get(device_id) else {
                continue;
            };
            let device_node = NodeId::new(ns, format!("Devices/{device_id}"));
            let _ = ObjectBuilder::new(
                &device_node,
                QualifiedName::new(ns, device_id.as_str()),
                LocalizedText::new("", device_id.as_str()),
            )
            .organized_by(&devices_folder)
            .insert(address_space);

            let mut variables = Vec::new();
            for (var_index, variable) in device.variables.iter().enumerate() {
                let node_id = NodeId::new(ns, format!("Devices/{device_id}/{}", variable.id));
                let current = snapshot
                    .device(device_id)
                    .and_then(|device| device.get(&variable.id))
                    .cloned()
                    .unwrap_or_else(|| {
                        DataValue::good(variable.default.clone().unwrap_or(Value::Null), 0)
                    });
                let mut builder = VariableBuilder::new(
                    &node_id,
                    QualifiedName::new(ns, variable.id.as_str()),
                    LocalizedText::new("", variable.id.as_str()),
                )
                .data_type(data_type_id(variable.data_type))
                .value(value_to_variant(&current.value, variable.data_type));
                if let Some(description) = &variable.description {
                    builder = builder.description(description.as_str());
                }
                if variable.access == Access::Rw {
                    builder = builder.writable();
                }
                variables.push(builder.build());
                nodes.push((node_id, device_id.clone(), var_index));
            }
            address_space.add_variables(variables, &device_node);
        }

        let implementation =
            SimpleNodeManagerBuilder::new(ns_meta, "simulator-v2").build(context, address_space);

        for (node_id, device_id, var_index) in nodes {
            let Some(device) = self.model.devices.get(&device_id) else {
                continue;
            };
            let Some(variable) = device.variables.get(var_index) else {
                continue;
            };
            add_properties(address_space, ns, &node_id, &device_id, variable);
            let state = self.state.clone();
            let data_type = variable.data_type;
            let read_device = device_id.clone();
            let read_variable = variable.id.clone();
            let read_driver_id = self.driver_id.clone();
            implementation.add_read_callback(node_id.clone(), move |_range, timestamps, _age| {
                READ_CALLBACKS.fetch_add(1, Ordering::Relaxed);
                let Some(value) = state.value(&read_device, &read_variable) else {
                    tracing::debug!(
                        target: "simulator::driver",
                        driver_id = read_driver_id.as_ref(),
                        protocol = "opcua",
                        event = "read",
                        device_id = read_device.as_str(),
                        variable = read_variable.as_str(),
                        result = "missing",
                        "opcua read"
                    );
                    return Err(StatusCode::BadNodeIdUnknown);
                };
                tracing::debug!(
                    target: "simulator::driver",
                    driver_id = read_driver_id.as_ref(),
                    protocol = "opcua",
                    event = "read",
                    device_id = read_device.as_str(),
                    variable = read_variable.as_str(),
                    result = "ok",
                    "opcua read"
                );
                Ok(data_value_for_opcua(&value, data_type, timestamps))
            });
            let state = self.state.clone();
            let write_device = device_id;
            let write_variable = variable.id.clone();
            let data_type = variable.data_type;
            let write_driver_id = self.driver_id.clone();
            implementation.add_write_callback(node_id, move |value, _range| {
                let Some(variant) = value.value else {
                    return StatusCode::BadNothingToDo;
                };
                let Some(value) = variant_to_value(&variant, data_type) else {
                    return StatusCode::BadTypeMismatch;
                };
                match state.write(&write_device, &write_variable, value, WriteSource::Protocol) {
                    Ok(()) => {
                        tracing::info!(
                            target: "simulator::driver",
                            driver_id = write_driver_id.as_ref(),
                            protocol = "opcua",
                            event = "write",
                            device_id = write_device.as_str(),
                            variable = write_variable.as_str(),
                            result = "ok",
                            "opcua write"
                        );
                        StatusCode::Good
                    }
                    Err(error) => {
                        let status = map_write_error(error);
                        tracing::warn!(
                            target: "simulator::driver",
                            driver_id = write_driver_id.as_ref(),
                            protocol = "opcua",
                            event = "reject",
                            device_id = write_device.as_str(),
                            variable = write_variable.as_str(),
                            error_class = "write_rejected",
                            result = "rejected",
                            "opcua write rejected"
                        );
                        status
                    }
                }
            });
        }
        implementation
    }
}

fn add_properties(
    address_space: &mut AddressSpace,
    ns: u16,
    node_id: &NodeId,
    device_id: &str,
    variable: &VariableDef,
) {
    if let Some(unit) = &variable.unit {
        let unit_node = NodeId::new(
            ns,
            format!("Devices/{device_id}/{}/EngineeringUnits", variable.id),
        );
        let info = EUInformation {
            namespace_uri: "http://www.opcfoundation.org/UA/units/un/cefact".into(),
            unit_id: 0,
            display_name: LocalizedText::new("", unit.as_str()),
            description: LocalizedText::new("", unit.as_str()),
        };
        let _ = VariableBuilder::new(
            &unit_node,
            QualifiedName::new(ns, "EngineeringUnits"),
            LocalizedText::new("", "EngineeringUnits"),
        )
        .data_type(DataTypeId::EUInformation)
        .value(Variant::from(ExtensionObject::from_message(info)))
        .property_of(node_id)
        .insert(address_space);
    }
    if let Some([low, high]) = variable.range {
        let range_node = NodeId::new(ns, format!("Devices/{device_id}/{}/EURange", variable.id));
        let range = Range { low, high };
        let _ = VariableBuilder::new(
            &range_node,
            QualifiedName::new(ns, "EURange"),
            LocalizedText::new("", "EURange"),
        )
        .data_type(DataTypeId::Range)
        .value(Variant::from(ExtensionObject::from_message(range)))
        .property_of(node_id)
        .insert(address_space);
    }
}

fn data_type_id(data_type: DataType) -> NodeId {
    match data_type {
        DataType::Bool => DataTypeId::Boolean.into(),
        DataType::I16 => DataTypeId::Int16.into(),
        DataType::U16 => DataTypeId::UInt16.into(),
        DataType::I32 => DataTypeId::Int32.into(),
        DataType::U32 => DataTypeId::UInt32.into(),
        DataType::I64 => DataTypeId::Int64.into(),
        DataType::U64 => DataTypeId::UInt64.into(),
        DataType::F32 => DataTypeId::Float.into(),
        DataType::F64 => DataTypeId::Double.into(),
        DataType::String => DataTypeId::String.into(),
        DataType::Bytes => DataTypeId::ByteString.into(),
        DataType::Timestamp => DataTypeId::DateTime.into(),
    }
}

fn value_to_variant(value: &Value, data_type: DataType) -> Variant {
    match (data_type, value) {
        (_, Value::Null) => Variant::Empty,
        (DataType::Bool, Value::Bool(value)) => Variant::Boolean(*value),
        (DataType::Bool, value) => Variant::Boolean(value.as_f64().is_some_and(|v| v != 0.0)),
        (DataType::I16, Value::Int(value)) => Variant::Int16(*value as i16),
        (DataType::I16, value) => Variant::Int16(value.as_f64().unwrap_or(0.0) as i16),
        (DataType::U16, Value::UInt(value)) => Variant::UInt16(*value as u16),
        (DataType::U16, value) => Variant::UInt16(value.as_f64().unwrap_or(0.0) as u16),
        (DataType::I32, Value::Int(value)) => Variant::Int32(*value as i32),
        (DataType::I32, value) => Variant::Int32(value.as_f64().unwrap_or(0.0) as i32),
        (DataType::U32, Value::UInt(value)) => Variant::UInt32(*value as u32),
        (DataType::U32, value) => Variant::UInt32(value.as_f64().unwrap_or(0.0) as u32),
        (DataType::I64, Value::Int(value)) => Variant::Int64(*value),
        (DataType::I64, value) => Variant::Int64(value.as_f64().unwrap_or(0.0) as i64),
        (DataType::U64, Value::UInt(value)) => Variant::UInt64(*value),
        (DataType::U64, value) => Variant::UInt64(value.as_f64().unwrap_or(0.0) as u64),
        (DataType::F32, value) => Variant::Float(value.as_f64().unwrap_or(0.0) as f32),
        (DataType::F64, value) => Variant::Double(value.as_f64().unwrap_or(0.0)),
        (DataType::String, Value::String(value)) => Variant::String(value.as_str().into()),
        (DataType::String, _) => Variant::String("".into()),
        (DataType::Bytes, Value::Bytes(value)) => Variant::ByteString(value.as_slice().into()),
        (DataType::Bytes, _) => Variant::ByteString(Vec::new().into()),
        (DataType::Timestamp, Value::Timestamp(value)) => {
            Variant::DateTime(Box::new(ms_to_datetime(*value)))
        }
        (DataType::Timestamp, value) => Variant::DateTime(Box::new(ms_to_datetime(
            value.as_f64().unwrap_or(0.0) as i64,
        ))),
    }
}

fn variant_to_value(variant: &Variant, data_type: DataType) -> Option<Value> {
    Some(match variant {
        Variant::Boolean(value) if data_type == DataType::Bool => Value::Bool(*value),
        Variant::SByte(value) => Value::Int(i64::from(*value)),
        Variant::Byte(value) => Value::UInt(u64::from(*value)),
        Variant::Int16(value) => Value::Int(i64::from(*value)),
        Variant::UInt16(value) => Value::UInt(u64::from(*value)),
        Variant::Int32(value) => Value::Int(i64::from(*value)),
        Variant::UInt32(value) => Value::UInt(u64::from(*value)),
        Variant::Int64(value) => Value::Int(*value),
        Variant::UInt64(value) => Value::UInt(*value),
        Variant::Float(value) if value.is_finite() => Value::Float(f64::from(*value)),
        Variant::Double(value) if value.is_finite() => Value::Float(*value),
        Variant::String(value) => Value::String(value.value().clone().unwrap_or_default()),
        Variant::ByteString(value) => Value::Bytes(value.value.clone().unwrap_or_default()),
        Variant::DateTime(value) => Value::Timestamp(ticks_to_ms(value.ticks())),
        _ => return None,
    })
}

fn data_value_for_opcua(
    value: &DataValue,
    data_type: DataType,
    timestamps: TimestampsToReturn,
) -> UaDataValue {
    let status = match value.quality {
        Quality::Good => None,
        Quality::Uncertain => Some(StatusCode::Uncertain),
        Quality::Bad => Some(StatusCode::Bad),
    };
    let include_source = matches!(
        timestamps,
        TimestampsToReturn::Source | TimestampsToReturn::Both
    );
    let include_server = matches!(
        timestamps,
        TimestampsToReturn::Server | TimestampsToReturn::Both
    );
    UaDataValue {
        value: Some(value_to_variant(&value.value, data_type)),
        status,
        source_timestamp: include_source.then(|| ms_to_datetime(value.source_ts)),
        source_picoseconds: None,
        server_timestamp: include_server.then(|| ms_to_datetime(value.server_ts)),
        server_picoseconds: None,
    }
}

fn ms_to_datetime(ms: i64) -> DateTime {
    let ticks = ms.saturating_add(11_644_473_600_000).saturating_mul(10_000);
    DateTime::from(ticks)
}

fn ticks_to_ms(ticks: i64) -> i64 {
    ticks / 10_000 - 11_644_473_600_000
}

fn map_write_error(error: WriteError) -> StatusCode {
    match error {
        WriteError::UnknownDevice(_) | WriteError::UnknownVariable(_) => {
            StatusCode::BadNodeIdUnknown
        }
        WriteError::DeviceDisabled(_) => StatusCode::BadOutOfService,
        WriteError::NotWritable(_, _) | WriteError::Rejected(_) => StatusCode::BadNotWritable,
        WriteError::TypeMismatch(_) => StatusCode::BadTypeMismatch,
        WriteError::Disconnected => StatusCode::BadTimeout,
    }
}
