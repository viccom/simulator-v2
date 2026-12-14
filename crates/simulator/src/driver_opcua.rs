//! OPC UA server exposing the model as Device objects and Variable nodes.
//!
//! The address space is rebuilt from the immutable model; values are read
//! from the shared snapshot and writes go through the same write queue as
//! Modbus and REST. Node ids are stable strings, so reconnecting clients
//! see the same identity before and after a projection rebuild.

use std::collections::BTreeSet;
use std::net::TcpListener;
use std::sync::Arc;

use opcua::crypto::SecurityPolicy;
use opcua::server::address_space::{AddressSpace, ObjectBuilder, VariableBuilder};
use opcua::server::diagnostics::NamespaceMetadata;
use opcua::server::node_manager::memory::{
    InMemoryNodeManagerBuilder, InMemoryNodeManagerImplBuilder, SimpleNodeManagerBuilder,
    SimpleNodeManagerImpl,
};
use opcua::server::node_manager::{NodeManagerBuilder, ServerContext};
use opcua::server::{ServerBuilder, ServerHandle, ANONYMOUS_USER_TOKEN_ID};
use opcua::types::{
    DataTypeId, DataValue as UaDataValue, DateTime, EUInformation, ExtensionObject, LocalizedText,
    MessageSecurityMode, NodeId, ObjectId, QualifiedName, Range, StatusCode, TimestampsToReturn,
    Variant,
};

use sim_core::config::{Access, Protocol};
use sim_core::data::DataValue;
use sim_core::model::{Model, VariableDef};
use sim_core::quality::Quality;
use sim_core::value::{DataType, Value};
use sim_core::write::{WriteError, WriteSource};

use crate::driver::{
    DriverCtx, DriverError, DriverResult, DriverState, DriverStatus, ProtocolDriver,
};
use crate::simulation::SimulationState;

const NAMESPACE_URI: &str = "urn:simulator-v2:model";

pub struct OpcuaServer {
    driver_id: String,
    configured_bind: String,
    bind: String,
    listener: Option<TcpListener>,
    state: Option<Arc<SimulationState>>,
    server_handle: Option<ServerHandle>,
    task: Option<tokio::task::JoinHandle<()>>,
    driver_state: DriverState,
    last_error: Option<String>,
    selected: BTreeSet<String>,
    point_count: usize,
    model_version: u64,
}

impl OpcuaServer {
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
        Ok(Self {
            driver_id: driver_id.to_string(),
            configured_bind,
            bind: actual.to_string(),
            listener: Some(listener),
            state: None,
            server_handle: None,
            task: None,
            driver_state: DriverState::Stopped,
            last_error: None,
            selected,
            point_count,
            model_version: model.model_version,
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
        let pki_dir = std::env::temp_dir().join(format!(
            "simulator-v2-pki-{}-{}",
            std::process::id(),
            safe_name(&self.driver_id)
        ));
        std::fs::create_dir_all(&pki_dir)?;
        let application_uri = format!("urn:simulator-v2:{}", safe_name(&self.driver_id));
        let (server, handle) = ServerBuilder::new()
            .application_name(format!("simulator-v2 {}", self.driver_id))
            .application_uri(application_uri)
            .product_uri("urn:simulator-v2")
            .pki_dir(pki_dir)
            .host(advertise_host.clone())
            .port(actual_port)
            .with_node_manager(sim_node_manager(state, model, self.selected.clone()))
            .create_sample_keypair(true)
            .add_endpoint(
                "none",
                (
                    endpoint_path,
                    SecurityPolicy::None,
                    MessageSecurityMode::None,
                    &[ANONYMOUS_USER_TOKEN_ID] as &[&str],
                ),
            )
            .default_endpoint("none")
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
        self.state = Some(ctx.state);
        self.server_handle = Some(handle);
        self.driver_state = DriverState::Running;
        self.last_error = None;
        self.task = Some(tokio::spawn(async move {
            if let Err(error) = server.run_with(listener).await {
                eprintln!("[opcua] server stopped: {error}");
            }
        }));
        Ok(())
    }

    fn stop(&mut self) -> DriverResult<()> {
        if let Some(handle) = self.server_handle.take() {
            handle.cancel();
        }
        if let Some(task) = self.task.take() {
            task.abort();
        }
        self.driver_state = DriverState::Stopped;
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
}

fn sim_node_manager(
    state: Arc<SimulationState>,
    model: Arc<Model>,
    selected: BTreeSet<String>,
) -> impl NodeManagerBuilder {
    InMemoryNodeManagerBuilder::new(SimNodeManager {
        state,
        model,
        selected,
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

        let mut nodes = Vec::new();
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
            for variable in &device.variables {
                let node_id = NodeId::new(ns, format!("Devices/{device_id}/{}", variable.id));
                let current = self
                    .state
                    .value(device_id, &variable.id)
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
                nodes.push((node_id, device_id.clone(), variable.clone()));
            }
            address_space.add_variables(variables, &device_node);
        }

        let implementation =
            SimpleNodeManagerBuilder::new(ns_meta, "simulator-v2").build(context, address_space);

        for (node_id, device_id, variable) in nodes {
            add_properties(address_space, ns, &node_id, &device_id, &variable);
            let state = self.state.clone();
            let data_type = variable.data_type;
            let read_device = device_id.clone();
            let read_variable = variable.id.clone();
            implementation.add_read_callback(node_id.clone(), move |_range, timestamps, _age| {
                let Some(value) = state.value(&read_device, &read_variable) else {
                    return Err(StatusCode::BadNodeIdUnknown);
                };
                Ok(data_value_for_opcua(&value, data_type, timestamps))
            });
            let state = self.state.clone();
            let write_device = device_id;
            let write_variable = variable.id;
            let data_type = variable.data_type;
            implementation.add_write_callback(node_id, move |value, _range| {
                let Some(variant) = value.value else {
                    return StatusCode::BadNothingToDo;
                };
                let Some(value) = variant_to_value(&variant, data_type) else {
                    return StatusCode::BadTypeMismatch;
                };
                match state.write(&write_device, &write_variable, value, WriteSource::Protocol) {
                    Ok(()) => StatusCode::Good,
                    Err(error) => map_write_error(error),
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
