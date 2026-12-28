//! Modbus TCP slave.
//!
//! The server is a pure projection of the current model snapshot. It
//! supports multiple unit ids, all eight common read/write function
//! codes, and 32-bit word order. Client writes are submitted to the
//! simulation thread so Lua `on_write` and owner/access checks are
//! applied before the Modbus response is sent.

use std::collections::BTreeSet;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use sim_core::config::Protocol;
use sim_core::modbus_map::{ByteOrder, ModbusDataType, ModbusMap, ModbusPoint, PointKind};
use sim_core::model::Model;
use sim_core::snapshot::Snapshot;
use sim_core::value::Value;
use sim_core::write::{WriteError, WriteSource};

use crate::driver::{
    DriverCtx, DriverError, DriverResult, DriverState, DriverStatus, ProtocolDriver,
};
use crate::observability::{dump, Dir, TraceContext, TraceRegistry};
use crate::simulation::SimulationState;

#[derive(Debug, Clone)]
pub struct ModbusServerConfig {
    pub driver_id: String,
    pub bind: String,
    pub max_connections: usize,
}

pub struct ModbusServer {
    pub config: ModbusServerConfig,
    configured_bind: String,
    listener: Option<TcpListener>,
    map: Arc<ModbusMap>,
    state: Option<Arc<SimulationState>>,
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
    active: Arc<AtomicUsize>,
    driver_state: DriverState,
    last_error: Option<String>,
    model_version: u64,
}

impl ModbusServer {
    /// Parse and validate the configuration without creating a listener.
    ///
    /// `simulator check` and the config API call this; only `bind` opens the
    /// socket (D92/C3).
    pub fn validate_config(model: &Model, driver_id: &str) -> anyhow::Result<()> {
        let cfg = model
            .drivers
            .get(driver_id)
            .ok_or_else(|| anyhow::anyhow!("unknown driver {driver_id:?}"))?;
        if cfg.protocol != Protocol::Modbus {
            anyhow::bail!("driver {driver_id:?} is not modbus");
        }
        let (transport, _) = sim_core::transport::parse_transport(
            &cfg.options,
            &format!("/drivers/{driver_id}/options"),
            cfg.protocol,
        )?;
        if transport != sim_core::transport::Transport::Tcp {
            anyhow::bail!("driver {driver_id:?} is not a modbus tcp instance");
        }
        let bind = cfg
            .bind
            .as_deref()
            .ok_or_else(|| anyhow::anyhow!("modbus driver {driver_id:?} has no bind"))?;
        sim_core::validate::validate_host_port(bind, &format!("/drivers/{driver_id}/bind"))
            .map_err(|error| anyhow::anyhow!(error.to_string()))?;
        model
            .modbus_map(driver_id)
            .ok_or_else(|| anyhow::anyhow!("modbus projection {driver_id:?} missing"))?;
        Ok(())
    }

    pub fn bind(model: &Model, driver_id: &str) -> anyhow::Result<Self> {
        let cfg = model
            .drivers
            .get(driver_id)
            .ok_or_else(|| anyhow::anyhow!("unknown driver {driver_id:?}"))?;
        if cfg.protocol != Protocol::Modbus {
            anyhow::bail!("driver {driver_id:?} is not modbus");
        }
        let bind = cfg
            .bind
            .clone()
            .ok_or_else(|| anyhow::anyhow!("modbus driver {driver_id:?} has no bind"))?;
        let map = model
            .modbus_map(driver_id)
            .ok_or_else(|| anyhow::anyhow!("modbus projection {driver_id:?} missing"))?
            .clone();
        let listener = TcpListener::bind(&bind)
            .map_err(|error| anyhow::anyhow!("bind modbus tcp {bind}: {error}"))?;
        let bind = listener.local_addr()?.to_string();
        let max_connections = cfg
            .options
            .get("max_connections")
            .and_then(serde_yaml::Value::as_u64)
            .unwrap_or(50)
            .max(1) as usize;
        Ok(Self {
            config: ModbusServerConfig {
                driver_id: driver_id.to_string(),
                bind,
                max_connections,
            },
            configured_bind: cfg
                .bind
                .clone()
                .unwrap_or_else(|| "127.0.0.1:0".to_string()),
            listener: Some(listener),
            map: Arc::new(map),
            state: None,
            stop: Arc::new(AtomicBool::new(false)),
            join: None,
            active: Arc::new(AtomicUsize::new(0)),
            driver_state: DriverState::Stopped,
            last_error: None,
            model_version: model.model_version,
        })
    }

    pub fn bind_addr(&self) -> &str {
        &self.config.bind
    }
}

impl ProtocolDriver for ModbusServer {
    fn id(&self) -> &str {
        &self.config.driver_id
    }

    fn protocol(&self) -> &'static str {
        "modbus"
    }

    fn validate(&self, model: &Model) -> DriverResult<()> {
        model
            .modbus_map(&self.config.driver_id)
            .map(|_| ())
            .ok_or_else(|| {
                DriverError::Invalid(
                    self.config.driver_id.clone(),
                    "modbus projection missing".to_string(),
                )
            })
    }

    fn start(&mut self, ctx: DriverCtx) -> DriverResult<()> {
        if self.join.is_some() {
            return Err(DriverError::AlreadyRunning(self.config.driver_id.clone()));
        }
        let listener = self
            .listener
            .take()
            .ok_or_else(|| DriverError::NotRunning(self.config.driver_id.clone()))?;
        listener
            .set_nonblocking(true)
            .map_err(|error| DriverError::Io(self.config.driver_id.clone(), error.to_string()))?;
        self.state = Some(ctx.state);
        let trace = self.state.as_ref().and_then(|state| state.trace());
        self.stop = Arc::new(AtomicBool::new(false));
        self.driver_state = DriverState::Running;
        self.last_error = None;
        let driver_id = self.config.driver_id.clone();
        let map = self.map.clone();
        let state = self.state.clone().expect("state assigned above");
        let stop = self.stop.clone();
        let active = self.active.clone();
        let max_connections = self.config.max_connections;
        let thread_driver_id = driver_id.clone();
        self.join = Some(
            thread::Builder::new()
                .name(format!("modbus-{driver_id}"))
                .spawn(move || {
                    accept_loop(
                        listener,
                        map,
                        state,
                        stop,
                        active,
                        max_connections,
                        trace,
                        thread_driver_id,
                    )
                })
                .map_err(|error| DriverError::Io(driver_id, error.to_string()))?,
        );
        tracing::info!(
            target: "simulator::driver",
            driver_id = self.config.driver_id.as_str(),
            protocol = "modbus",
            event = "server_start",
            bind = %self.config.bind,
            "modbus server started"
        );
        Ok(())
    }

    fn stop(&mut self) -> DriverResult<()> {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(join) = self.join.take() {
            join.join().map_err(|_| {
                DriverError::Io(self.config.driver_id.clone(), "worker panicked".to_string())
            })?;
        }
        self.driver_state = DriverState::Stopped;
        tracing::info!(
            target: "simulator::driver",
            driver_id = self.config.driver_id.as_str(),
            protocol = "modbus",
            event = "server_stop",
            "modbus server stopped"
        );
        Ok(())
    }

    fn status(&self) -> DriverStatus {
        let devices = self
            .map
            .points
            .iter()
            .map(|point| point.device.as_str())
            .collect::<BTreeSet<_>>()
            .len();
        DriverStatus {
            id: self.config.driver_id.clone(),
            protocol: "modbus",
            enabled: true,
            state: self.driver_state,
            bind: Some(self.config.bind.clone()),
            devices,
            points: self.map.points.len(),
            model_version: self.model_version,
            trace_kind: crate::observability::TraceKind::Raw,
            last_error: self.last_error.clone(),
        }
    }

    fn rebuild(&mut self, model: &Model, state: Arc<SimulationState>) -> DriverResult<()> {
        self.stop()?;
        let listener = TcpListener::bind(&self.configured_bind)
            .map_err(|error| DriverError::Io(self.config.driver_id.clone(), error.to_string()))?;
        self.config.bind = listener
            .local_addr()
            .map_err(|error| DriverError::Io(self.config.driver_id.clone(), error.to_string()))?
            .to_string();
        self.map = Arc::new(
            model
                .modbus_map(&self.config.driver_id)
                .ok_or_else(|| {
                    DriverError::Invalid(
                        self.config.driver_id.clone(),
                        "modbus projection missing".to_string(),
                    )
                })?
                .clone(),
        );
        self.model_version = model.model_version;
        self.listener = Some(listener);
        self.driver_state = DriverState::Stopped;
        self.start(DriverCtx { state })
    }
}

#[allow(clippy::too_many_arguments)]
fn accept_loop(
    listener: TcpListener,
    map: Arc<ModbusMap>,
    state: Arc<SimulationState>,
    stop: Arc<AtomicBool>,
    active: Arc<AtomicUsize>,
    max_connections: usize,
    trace: Option<TraceRegistry>,
    driver_id: String,
) {
    while !stop.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((stream, peer)) => {
                if active.fetch_add(1, Ordering::SeqCst) >= max_connections {
                    active.fetch_sub(1, Ordering::SeqCst);
                    drop(stream);
                    continue;
                }
                let map = map.clone();
                let state = state.clone();
                let stop = stop.clone();
                let active = active.clone();
                let trace = trace.clone();
                let driver_id = driver_id.clone();
                let _ = thread::Builder::new()
                    .name("modbus-conn".to_string())
                    .spawn(move || {
                        serve_connection(stream, map, state, stop, trace, driver_id, peer);
                        active.fetch_sub(1, Ordering::SeqCst);
                    });
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(5));
            }
            Err(_) => thread::sleep(Duration::from_millis(20)),
        }
    }
}

fn serve_connection(
    mut stream: TcpStream,
    map: Arc<ModbusMap>,
    state: Arc<SimulationState>,
    stop: Arc<AtomicBool>,
    trace: Option<TraceRegistry>,
    driver_id: String,
    peer: std::net::SocketAddr,
) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_millis(200)));
    let mut pending = Vec::with_capacity(512);
    let mut chunk = [0u8; 512];
    let context = TraceContext::new("modbus")
        .with_peer(peer.to_string())
        .with_conn_id(peer.to_string());
    while !stop.load(Ordering::SeqCst) {
        match stream.read(&mut chunk) {
            Ok(0) => return,
            Ok(read) => {
                if let Some(trace) = &trace {
                    dump(trace, &driver_id, Dir::Rx, &chunk[..read], &context);
                }
                pending.extend_from_slice(&chunk[..read]);
            }
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                continue;
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return,
        }
        if pending.len() > 4096 {
            return;
        }
        loop {
            let frame_len = match probe_frame(&pending) {
                FrameProbe::Ready(length) => length,
                FrameProbe::Incomplete => break,
                FrameProbe::Invalid => return,
            };
            let frame = pending[..frame_len].to_vec();
            pending.drain(..frame_len);
            let response = respond(&frame, &map, &state);
            if stream.write_all(&response).is_err() {
                return;
            }
            if let Some(trace) = &trace {
                dump(trace, &driver_id, Dir::Tx, &response, &context);
            }
        }
    }
}

enum FrameProbe {
    Ready(usize),
    Incomplete,
    Invalid,
}

fn probe_frame(buffer: &[u8]) -> FrameProbe {
    if buffer.len() < 6 {
        return FrameProbe::Incomplete;
    }
    let protocol = u16::from_be_bytes([buffer[2], buffer[3]]);
    let length = u16::from_be_bytes([buffer[4], buffer[5]]) as usize;
    if protocol != 0 || !(2..=254).contains(&length) {
        return FrameProbe::Invalid;
    }
    let total = 6 + length;
    if buffer.len() < total {
        FrameProbe::Incomplete
    } else {
        FrameProbe::Ready(total)
    }
}

/// Function-code dispatch over the PDU alone, shared by the TCP and RTU faces so
/// both project the same map through the same write-back path (D57).
pub(crate) fn dispatch_pdu(
    pdu: &[u8],
    unit_id: u8,
    map: &ModbusMap,
    state: &SimulationState,
    face: &str,
) -> Result<Vec<u8>, u8> {
    let Some(&function) = pdu.first() else {
        return Err(0x01);
    };
    match function {
        1 | 2 => read_bits(pdu, unit_id, map, state, face),
        3 | 4 => read_registers(pdu, unit_id, map, state, face),
        5 | 6 => write_single(pdu, unit_id, map, state),
        15 | 16 => write_multiple(pdu, unit_id, map, state),
        _ => Err(0x01),
    }
}

fn respond(frame: &[u8], map: &ModbusMap, state: &SimulationState) -> Vec<u8> {
    let transaction = u16::from_be_bytes([frame[0], frame[1]]);
    let unit_id = frame[6];
    let pdu = &frame[7..];
    let function = pdu.first().copied().unwrap_or(0);
    match dispatch_pdu(pdu, unit_id, map, state, "modbus") {
        Ok(response_pdu) => success(transaction, unit_id, &response_pdu),
        Err(code) => exception(transaction, unit_id, function, code),
    }
}

fn success(transaction: u16, unit_id: u8, pdu: &[u8]) -> Vec<u8> {
    let mut frame = transaction.to_be_bytes().to_vec();
    frame.extend([0, 0]);
    frame.extend(((pdu.len() + 1) as u16).to_be_bytes());
    frame.push(unit_id);
    frame.extend_from_slice(pdu);
    frame
}

fn exception(transaction: u16, unit_id: u8, function: u8, code: u8) -> Vec<u8> {
    let mut frame = transaction.to_be_bytes().to_vec();
    frame.extend([0, 0, 0, 3, unit_id, function | 0x80, code]);
    frame
}

fn read_bits(
    pdu: &[u8],
    unit_id: u8,
    map: &ModbusMap,
    state: &SimulationState,
    face: &str,
) -> Result<Vec<u8>, u8> {
    if pdu.len() != 5 {
        return Err(0x03);
    }
    let address = u16::from_be_bytes([pdu[1], pdu[2]]);
    let quantity = u16::from_be_bytes([pdu[3], pdu[4]]);
    if quantity == 0 || quantity > 2000 {
        return Err(0x03);
    }
    if u32::from(address) + u32::from(quantity) > 65536 {
        return Err(0x02);
    }
    let kind = if pdu[0] == 1 {
        PointKind::Coil
    } else {
        PointKind::DiscreteInput
    };
    let snapshot = state.snapshot();
    let bytes = usize::from(quantity).div_ceil(8);
    let mut data = vec![0u8; bytes];
    for offset in 0..quantity {
        let point_address = address.wrapping_add(offset);
        let point = map.get(unit_id, kind, point_address).ok_or(0x02)?;
        let value = snapshot_value(&snapshot, point, state, face).ok_or(0x04)?;
        if value_as_bool(&value) {
            data[usize::from(offset) / 8] |= 1 << (offset % 8);
        }
    }
    let mut response = vec![pdu[0], bytes as u8];
    response.extend(data);
    Ok(response)
}

fn read_registers(
    pdu: &[u8],
    unit_id: u8,
    map: &ModbusMap,
    state: &SimulationState,
    face: &str,
) -> Result<Vec<u8>, u8> {
    if pdu.len() != 5 {
        return Err(0x03);
    }
    let address = u16::from_be_bytes([pdu[1], pdu[2]]);
    let quantity = u16::from_be_bytes([pdu[3], pdu[4]]);
    if quantity == 0 || quantity > 125 {
        return Err(0x03);
    }
    let start = u32::from(address);
    let end = start + u32::from(quantity);
    if end > 65536 {
        return Err(0x02);
    }
    let kind = if pdu[0] == 3 {
        PointKind::HoldingRegister
    } else {
        PointKind::InputRegister
    };
    let snapshot = state.snapshot();
    let mut registers: Vec<Option<u16>> = vec![None; usize::from(quantity)];
    for point in map.overlapping(unit_id, kind, start, end) {
        let point_start = u32::from(point.address);
        let point_end = point_start + u32::from(point_width(point));
        let overlap_start = point_start.max(start);
        let overlap_end = point_end.min(end);
        if overlap_start >= overlap_end {
            continue;
        }
        let value = snapshot_value(&snapshot, point, state, face).ok_or(0x04)?;
        let words = point_words(point, &value);
        for register in overlap_start..overlap_end {
            let point_offset = usize::from((register - point_start) as u16);
            registers[(register - start) as usize] = Some(words[point_offset]);
        }
    }
    if registers.iter().any(Option::is_none) {
        return Err(0x02);
    }
    let mut response = vec![pdu[0], (quantity * 2) as u8];
    for register in registers {
        response.extend_from_slice(&register.expect("validated above").to_be_bytes());
    }
    Ok(response)
}

fn write_single(
    pdu: &[u8],
    unit_id: u8,
    map: &ModbusMap,
    state: &SimulationState,
) -> Result<Vec<u8>, u8> {
    if pdu.len() != 5 {
        return Err(0x03);
    }
    let address = u16::from_be_bytes([pdu[1], pdu[2]]);
    let raw = u16::from_be_bytes([pdu[3], pdu[4]]);
    let (kind, value) = match pdu[0] {
        5 => {
            if raw != 0x0000 && raw != 0xFF00 {
                return Err(0x03);
            }
            (PointKind::Coil, Value::Bool(raw == 0xFF00))
        }
        6 => {
            let point = map
                .get(unit_id, PointKind::HoldingRegister, address)
                .ok_or(0x02)?;
            if point_width(point) != 1 {
                return Err(0x02);
            }
            (
                PointKind::HoldingRegister,
                decode_word(point, raw).ok_or(0x03)?,
            )
        }
        _ => return Err(0x01),
    };
    let point = map.get(unit_id, kind, address).ok_or(0x02)?;
    write_point(state, point, value)?;
    Ok(pdu[..5].to_vec())
}

fn write_multiple(
    pdu: &[u8],
    unit_id: u8,
    map: &ModbusMap,
    state: &SimulationState,
) -> Result<Vec<u8>, u8> {
    if pdu.len() < 6 {
        return Err(0x03);
    }
    let address = u16::from_be_bytes([pdu[1], pdu[2]]);
    let quantity = u16::from_be_bytes([pdu[3], pdu[4]]);
    if quantity == 0 {
        return Err(0x03);
    }
    if pdu[0] == 15 {
        write_coils(pdu, unit_id, address, quantity, map, state)
    } else {
        write_registers(pdu, unit_id, address, quantity, map, state)
    }
}

fn write_coils(
    pdu: &[u8],
    unit_id: u8,
    address: u16,
    quantity: u16,
    map: &ModbusMap,
    state: &SimulationState,
) -> Result<Vec<u8>, u8> {
    if quantity > 1968 {
        return Err(0x03);
    }
    let expected = usize::from(quantity).div_ceil(8);
    if pdu[5] as usize != expected || pdu.len() != 6 + expected {
        return Err(0x03);
    }
    let mut writes = Vec::with_capacity(usize::from(quantity));
    for offset in 0..quantity {
        let point = map
            .get(unit_id, PointKind::Coil, address.wrapping_add(offset))
            .ok_or(0x02)?;
        let on = pdu[6 + usize::from(offset) / 8] & (1 << (offset % 8)) != 0;
        writes.push((point, Value::Bool(on)));
    }
    for (point, value) in writes {
        write_point(state, point, value)?;
    }
    Ok(pdu[..5].to_vec())
}

fn write_registers(
    pdu: &[u8],
    unit_id: u8,
    address: u16,
    quantity: u16,
    map: &ModbusMap,
    state: &SimulationState,
) -> Result<Vec<u8>, u8> {
    if quantity > 123 {
        return Err(0x03);
    }
    let expected = usize::from(quantity) * 2;
    if pdu[5] as usize != expected || pdu.len() != 6 + expected {
        return Err(0x03);
    }
    let start = u32::from(address);
    let end = start + u32::from(quantity);
    if end > 65536 {
        return Err(0x02);
    }
    let mut covered = vec![false; usize::from(quantity)];
    let mut writes: Vec<(&ModbusPoint, Value)> = Vec::new();
    for point in map
        .points
        .iter()
        .filter(|point| point.unit_id == unit_id && point.kind == PointKind::HoldingRegister)
    {
        let point_start = u32::from(point.address);
        let point_end = point_start + u32::from(point_width(point));
        let overlap_start = point_start.max(start);
        let overlap_end = point_end.min(end);
        if overlap_start >= overlap_end {
            continue;
        }
        if point_start < start || point_end > end {
            return Err(0x02);
        }
        let offset = usize::from(point.address.wrapping_sub(address));
        let mut words = Vec::with_capacity(usize::from(point_width(point)));
        for register in 0..point_width(point) {
            let index = 6 + offset * 2 + usize::from(register) * 2;
            words.push(u16::from_be_bytes([pdu[index], pdu[index + 1]]));
        }
        let value = decode_words(point, &words).ok_or(0x03)?;
        writes.push((point, value));
        for register in overlap_start..overlap_end {
            covered[(register - start) as usize] = true;
        }
    }
    if covered.iter().any(|covered| !covered) {
        return Err(0x02);
    }
    for (point, value) in writes {
        write_point(state, point, value)?;
    }
    Ok(pdu[..5].to_vec())
}

fn write_point(state: &SimulationState, point: &ModbusPoint, value: Value) -> Result<(), u8> {
    state
        .write(&point.device, &point.variable, value, WriteSource::Protocol)
        .map_err(map_write_error)
}

fn map_write_error(error: WriteError) -> u8 {
    match error {
        WriteError::UnknownDevice(_)
        | WriteError::UnknownVariable(_)
        | WriteError::DeviceDisabled(_)
        | WriteError::NotWritable(_, _)
        | WriteError::Rejected(_)
        | WriteError::TypeMismatch(_)
        | WriteError::Disconnected => 0x04,
    }
}

/// Project one mapped point out of an already-cloned snapshot.
///
/// Modbus reads a whole register range per request, so it clones the snapshot
/// once and walks it (rather than calling `SimulationState::project` per point).
/// The quality still has to be observed, because the wire format has no quality
/// field: `observe_projected` records the episode exactly like `project` does.
fn snapshot_value(
    snapshot: &Snapshot,
    point: &ModbusPoint,
    state: &SimulationState,
    face: &str,
) -> Option<Value> {
    let value = snapshot
        .device(&point.device)
        .and_then(|device| device.get(&point.variable))?;
    state.observe_projected(face, &point.device, &point.variable, value.quality);
    Some(value.value.clone())
}

fn point_width(point: &ModbusPoint) -> u16 {
    match point.data_type {
        ModbusDataType::Bool | ModbusDataType::I16 | ModbusDataType::U16 => 1,
        ModbusDataType::I32 | ModbusDataType::U32 | ModbusDataType::F32 => 2,
    }
}

fn value_as_bool(value: &Value) -> bool {
    match value {
        Value::Bool(value) => *value,
        value => value.as_f64().is_some_and(|value| value != 0.0),
    }
}

fn point_words(point: &ModbusPoint, value: &Value) -> Vec<u16> {
    let number = value.as_f64().unwrap_or(0.0);
    let scaled = if point.scale == 0.0 {
        0.0
    } else {
        (number - point.offset) / point.scale
    };
    match point.data_type {
        ModbusDataType::Bool => vec![u16::from(value_as_bool(value))],
        ModbusDataType::I16 => vec![(scaled.round() as i16) as u16],
        ModbusDataType::U16 => vec![clamp_u16(scaled.round())],
        ModbusDataType::I32 => {
            split_dword(point.byte_order, (scaled.round() as i32) as u32).to_vec()
        }
        ModbusDataType::U32 => split_dword(
            point.byte_order,
            scaled.round().clamp(0.0, f64::from(u32::MAX)) as u32,
        )
        .to_vec(),
        ModbusDataType::F32 => split_dword(point.byte_order, (scaled as f32).to_bits()).to_vec(),
    }
}

fn decode_word(point: &ModbusPoint, raw: u16) -> Option<Value> {
    decode_words(point, &[raw])
}

fn decode_words(point: &ModbusPoint, words: &[u16]) -> Option<Value> {
    if words.len() < usize::from(point_width(point)) {
        return None;
    }
    let raw = if point_width(point) == 2 {
        join_dword(point.byte_order, [words[0], words[1]])
    } else {
        u32::from(words[0])
    };
    let physical = match point.data_type {
        ModbusDataType::Bool => f64::from(words[0] != 0),
        ModbusDataType::I16 => f64::from(raw as i16),
        ModbusDataType::U16 => f64::from(raw as u16),
        ModbusDataType::I32 => f64::from(raw as i32),
        ModbusDataType::U32 => f64::from(raw),
        ModbusDataType::F32 => f64::from(f32::from_bits(raw)),
    } * point.scale
        + point.offset;
    if point.scale != 1.0 || point.offset != 0.0 {
        return Some(Value::Float(physical));
    }
    Some(match point.data_type {
        ModbusDataType::Bool => Value::Bool(raw != 0),
        ModbusDataType::I16 => Value::Int(i64::from(raw as i16)),
        ModbusDataType::U16 => Value::UInt(u64::from(raw as u16)),
        ModbusDataType::I32 => Value::Int(i64::from(raw as i32)),
        ModbusDataType::U32 => Value::UInt(u64::from(raw)),
        ModbusDataType::F32 => Value::Float(f64::from(f32::from_bits(raw))),
    })
}

fn clamp_u16(value: f64) -> u16 {
    if !value.is_finite() || value <= 0.0 {
        0
    } else if value >= f64::from(u16::MAX) {
        u16::MAX
    } else {
        value as u16
    }
}

fn split_dword(order: ByteOrder, value: u32) -> [u16; 2] {
    let [a, b, c, d] = value.to_be_bytes();
    match order {
        ByteOrder::AbCd => [u16::from_be_bytes([a, b]), u16::from_be_bytes([c, d])],
        ByteOrder::CdAb => [u16::from_be_bytes([c, d]), u16::from_be_bytes([a, b])],
        ByteOrder::BaDc => [u16::from_be_bytes([b, a]), u16::from_be_bytes([d, c])],
        ByteOrder::DcBa => [u16::from_be_bytes([d, c]), u16::from_be_bytes([b, a])],
    }
}

fn join_dword(order: ByteOrder, words: [u16; 2]) -> u32 {
    let first = words[0].to_be_bytes();
    let second = words[1].to_be_bytes();
    let bytes = match order {
        ByteOrder::AbCd => [first[0], first[1], second[0], second[1]],
        ByteOrder::CdAb => [second[0], second[1], first[0], first[1]],
        ByteOrder::BaDc => [first[1], first[0], second[1], second[0]],
        ByteOrder::DcBa => [second[1], second[0], first[1], first[0]],
    };
    u32::from_be_bytes(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_word_orders_split_and_join_roundtrip() {
        for order in [
            ByteOrder::AbCd,
            ByteOrder::CdAb,
            ByteOrder::BaDc,
            ByteOrder::DcBa,
        ] {
            for value in [25.0f32.to_bits(), 123_456u32, (-100_000i32) as u32] {
                let words = split_dword(order, value);
                assert_eq!(join_dword(order, words), value, "order={order:?}");
            }
        }
    }
}
