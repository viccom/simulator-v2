//! DL/T 645-2007 slave driver: configuration binding, TCP accept loop and the
//! serial worker.
//!
//! Like every simulator-v2 face this server owns no value image: a read
//! projects the current snapshot through the DI's format, and a write is
//! submitted through [`SimulationState::write`] with [`WriteSource::Protocol`]
//! so the model remains the single truth. Only requests addressed to the
//! configured station are answered; a wrong station or an unsupported control
//! code is ignored silently on the shared bus.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use serialport::SerialPort;
use sim_core::config::Protocol;
use sim_core::model::Model;
use sim_core::transport::{parse_transport, validate_serial_bind, SerialLink, Transport};
use sim_core::value::Value;
use sim_core::write::{WriteError, WriteSource};

use crate::driver::{
    DriverCtx, DriverError, DriverResult, DriverState, DriverStatus, ProtocolDriver,
};
use crate::observability::{dump, Dir, TraceContext, TraceRegistry};
use crate::serial;
use crate::simulation::SimulationState;

use super::config::{parse_code4, parse_station, resolve_maps, Dlt645Map, ResolvedMap};
use super::di::{decode_value, encode_value, DataId};
use super::frame::{
    self, exception_control, normal_control, Frame, FrameDecoder, MeterAddr, CTL_READ, CTL_WRITE,
    ERR_NO_DATA, ERR_OTHER, ERR_PASSWORD,
};

pub struct Dlt645Server {
    driver_id: String,
    /// The primary bind: `host:port` for TCP (updated to the actual address
    /// after `start`, so `:0` is observable) or the serial device path.
    bind: String,
    transport: Transport,
    link: SerialLink,
    station: MeterAddr,
    password: [u8; 4],
    max_connections: usize,
    maps: Arc<BTreeMap<DataId, ResolvedMap>>,
    /// The points this instance actually projects (selected *and* enabled
    /// devices, D93), so `status()` reports the live projection rather than the
    /// DI table length and disabling a meter stays a switch, not a config edit.
    projected: BTreeSet<String>,
    warned: Arc<Mutex<HashSet<String>>>,
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
    active: Arc<AtomicUsize>,
    driver_state: DriverState,
    last_error: Option<String>,
    model_version: u64,
}

impl Dlt645Server {
    /// Resolve configuration only; sockets and serial devices open in
    /// [`ProtocolDriver::start`], so `simulator check` never touches a port.
    pub fn bind(model: &Model, driver_id: &str) -> anyhow::Result<Self> {
        let cfg = model
            .drivers
            .get(driver_id)
            .ok_or_else(|| anyhow::anyhow!("unknown driver {driver_id:?}"))?;
        if cfg.protocol != Protocol::Dlt645 {
            anyhow::bail!("driver {driver_id:?} is not dlt645");
        }
        let pointer = format!("/drivers/{driver_id}/options");
        let (transport, link) = parse_transport(&cfg.options, &pointer, cfg.protocol)?;
        let bind = cfg
            .bind
            .clone()
            .ok_or_else(|| anyhow::anyhow!("dlt645 driver {driver_id:?} has no bind"))?;
        match transport {
            Transport::Tcp => {
                bind.parse::<SocketAddr>().map_err(|error| {
                    anyhow::anyhow!("/drivers/{driver_id}/bind {bind:?}: {error}")
                })?;
            }
            Transport::Serial => {
                validate_serial_bind(&bind, &format!("/drivers/{driver_id}/bind"))?
            }
        }
        let station = parse_station(cfg.options.get("station"))
            .map_err(|error| anyhow::anyhow!("{pointer}/station: {error}"))?;
        let password = parse_code4(cfg.options.get("password"), "password")
            .map_err(|error| anyhow::anyhow!("{pointer}/password: {error}"))?;
        let max_connections = cfg
            .options
            .get("max_connections")
            .and_then(serde_yaml::Value::as_u64)
            .unwrap_or(50)
            .max(1) as usize;
        let raw_maps: Vec<Dlt645Map> = cfg
            .options
            .get("mappings")
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("{pointer}/mappings is required"))
            .and_then(|value| {
                serde_yaml::from_value(value)
                    .map_err(|error| anyhow::anyhow!("{pointer}/mappings: {error}"))
            })?;
        let maps = resolve_maps(&raw_maps)
            .map_err(|error| anyhow::anyhow!("{pointer}/mappings: {error}"))?;
        // D93: a 645 meter answers the DI table it is given, so the mapping has
        // to stay inside the devices this driver actually selects.
        let refs: Vec<sim_core::validate::DriverPointRef> = raw_maps
            .iter()
            .enumerate()
            .map(|(index, map)| {
                sim_core::validate::DriverPointRef::new(
                    format!("{pointer}/mappings/{index}/point"),
                    map.point.clone(),
                )
            })
            .collect();
        let projected = sim_core::validate::driver_point_scope(model, driver_id, cfg, &refs)
            .map_err(|error| anyhow::anyhow!("{error}"))?;
        Ok(Self {
            driver_id: driver_id.to_string(),
            bind,
            transport,
            link,
            station,
            password,
            max_connections,
            maps: Arc::new(maps),
            projected,
            warned: Arc::new(Mutex::new(HashSet::new())),
            stop: Arc::new(AtomicBool::new(false)),
            join: None,
            active: Arc::new(AtomicUsize::new(0)),
            driver_state: DriverState::Stopped,
            last_error: None,
            model_version: model.model_version,
        })
    }

    /// The address currently bound (actual TCP address after `start`).
    #[must_use]
    pub fn bind_addr(&self) -> &str {
        &self.bind
    }

    #[must_use]
    pub fn station(&self) -> MeterAddr {
        self.station
    }

    #[must_use]
    pub fn link(&self) -> SerialLink {
        self.link
    }

    fn fail(&mut self, message: String) -> DriverError {
        self.driver_state = DriverState::Failed;
        self.last_error = Some(message.clone());
        DriverError::Io(self.driver_id.clone(), message)
    }
}

impl ProtocolDriver for Dlt645Server {
    fn id(&self) -> &str {
        &self.driver_id
    }

    fn protocol(&self) -> &'static str {
        "dlt645"
    }

    fn validate(&self, _model: &Model) -> DriverResult<()> {
        Ok(())
    }

    fn start(&mut self, ctx: DriverCtx) -> DriverResult<()> {
        if self.join.is_some() {
            return Err(DriverError::AlreadyRunning(self.driver_id.clone()));
        }
        self.stop = Arc::new(AtomicBool::new(false));
        self.last_error = None;
        let trace = ctx.state.trace();
        let handler = Arc::new(Handler {
            station: self.station,
            password: self.password,
            maps: self.maps.clone(),
            warned: self.warned.clone(),
            state: ctx.state,
            trace,
            driver_id: self.driver_id.clone(),
        });
        let stop = self.stop.clone();
        let driver_id = self.driver_id.clone();
        match self.transport {
            Transport::Tcp => {
                let listener = TcpListener::bind(&self.bind).map_err(|error| {
                    self.fail(format!("bind dlt645 tcp {}: {error}", self.bind))
                })?;
                let local = listener
                    .local_addr()
                    .map_err(|error| self.fail(format!("dlt645 local_addr: {error}")))?;
                listener
                    .set_nonblocking(true)
                    .map_err(|error| self.fail(format!("dlt645 nonblocking: {error}")))?;
                self.bind = local.to_string();
                let active = self.active.clone();
                let max_connections = self.max_connections;
                let join = thread::Builder::new()
                    .name(format!("dlt645-{driver_id}"))
                    .spawn(move || accept_loop(listener, handler, stop, active, max_connections))
                    .map_err(|error| self.fail(format!("dlt645 worker spawn: {error}")))?;
                self.join = Some(join);
                self.driver_state = DriverState::Running;
                eprintln!("[dlt645] slave on {} station={}", self.bind, self.station);
                tracing::info!(
                    target: "simulator::driver",
                    driver_id = self.driver_id.as_str(),
                    protocol = "dlt645",
                    event = "server_start",
                    bind = %self.bind,
                    station = %self.station,
                    "dlt645 server started"
                );
            }
            Transport::Serial => {
                let port = serial::open(&self.bind, &self.link)
                    .map_err(|error| self.fail(format!("dlt645 serial open: {error}")))?;
                let path = self.bind.clone();
                let link = self.link;
                let serial_peer = path.clone();
                let join = thread::Builder::new()
                    .name(format!("dlt645-{driver_id}"))
                    .spawn(move || run_serial(port, handler, stop, serial_peer))
                    .map_err(|error| self.fail(format!("dlt645 worker spawn: {error}")))?;
                self.join = Some(join);
                self.driver_state = DriverState::Running;
                eprintln!(
                    "[dlt645] slave on {} at {} station={}",
                    path,
                    link.describe(),
                    self.station
                );
                tracing::info!(
                    target: "simulator::driver",
                    driver_id = self.driver_id.as_str(),
                    protocol = "dlt645",
                    event = "server_start",
                    bind = %format!("{} {}", path, link.describe()),
                    station = %self.station,
                    "dlt645 server started"
                );
            }
        }
        Ok(())
    }

    fn stop(&mut self) -> DriverResult<()> {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(join) = self.join.take() {
            join.join().map_err(|_| {
                DriverError::Io(self.driver_id.clone(), "worker panicked".to_string())
            })?;
        }
        self.driver_state = DriverState::Stopped;
        tracing::info!(
            target: "simulator::driver",
            driver_id = self.driver_id.as_str(),
            protocol = "dlt645",
            event = "server_stop",
            "dlt645 server stopped"
        );
        Ok(())
    }

    fn status(&self) -> DriverStatus {
        let devices = self
            .projected
            .iter()
            .filter_map(|point| point.split('.').next())
            .collect::<BTreeSet<_>>()
            .len();
        let bind = match self.transport {
            Transport::Tcp => self.bind.clone(),
            Transport::Serial => format!(
                "{} {} station={}",
                self.bind,
                self.link.describe(),
                self.station
            ),
        };
        DriverStatus {
            id: self.driver_id.clone(),
            protocol: "dlt645",
            enabled: true,
            state: self.driver_state,
            bind: Some(bind),
            devices,
            points: self.projected.len(),
            model_version: self.model_version,
            trace_kind: crate::observability::TraceKind::Raw,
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

struct Handler {
    station: MeterAddr,
    password: [u8; 4],
    maps: Arc<BTreeMap<DataId, ResolvedMap>>,
    warned: Arc<Mutex<HashSet<String>>>,
    state: Arc<SimulationState>,
    trace: Option<TraceRegistry>,
    driver_id: String,
}

impl Handler {
    fn handle(&self, frame: Frame, raw: &[u8], peer: Option<&str>) -> Option<Vec<u8>> {
        let mut context = TraceContext::new("dlt645");
        if let Some(peer) = peer {
            context = context.with_peer(peer).with_conn_id(peer);
        }
        if let Some(trace) = &self.trace {
            let shown = if frame.control == CTL_WRITE {
                frame::redact_write_frame(raw)
            } else {
                raw.to_vec()
            };
            dump(trace, &self.driver_id, Dir::Rx, &shown, &context);
        }
        if frame.addr != self.station {
            return None;
        }
        let (control, data) = match frame.control {
            CTL_READ => self.read(&frame.data),
            CTL_WRITE => self.write(&frame.data),
            _ => return None,
        };
        let response = frame::encode(self.station, control, &data).ok();
        if let (Some(trace), Some(response)) = (&self.trace, &response) {
            dump(trace, &self.driver_id, Dir::Tx, response, &context);
        }
        response
    }

    fn read(&self, data: &[u8]) -> (u8, Vec<u8>) {
        let reject = |code| (exception_control(CTL_READ), vec![code]);
        if data.len() != 4 {
            return reject(ERR_NO_DATA);
        }
        let di = DataId::from_wire([data[0], data[1], data[2], data[3]]);
        let Some(map) = self.maps.get(&di) else {
            return reject(ERR_NO_DATA);
        };
        let Some(projected) = self.state.project("dlt645", &map.device, &map.variable) else {
            self.warn_absent(&map.point);
            return reject(ERR_NO_DATA);
        };
        if matches!(projected.value, Value::Null) {
            self.warn_once("read", &map.point, "model point has no value");
            return reject(ERR_NO_DATA);
        }
        match encode_value(map.format, &projected.value) {
            Ok(payload) => {
                let mut out = Vec::with_capacity(4 + payload.len());
                out.extend_from_slice(&di.wire());
                out.extend_from_slice(&payload);
                (normal_control(CTL_READ), out)
            }
            Err(error) => {
                self.warn_once("encode", &map.point, &error);
                reject(ERR_OTHER)
            }
        }
    }

    fn write(&self, data: &[u8]) -> (u8, Vec<u8>) {
        let reject = |code| (exception_control(CTL_WRITE), vec![code]);
        if data.len() < 12 {
            return reject(ERR_NO_DATA);
        }
        let di = DataId::from_wire([data[0], data[1], data[2], data[3]]);
        let Some(map) = self.maps.get(&di) else {
            return reject(ERR_NO_DATA);
        };
        let password = [data[4], data[5], data[6], data[7]];
        if password != self.password {
            return reject(ERR_PASSWORD);
        }
        if !map.writable {
            return reject(ERR_PASSWORD);
        }
        let payload = &data[12..];
        if payload.len() != map.format.width() {
            return reject(ERR_NO_DATA);
        }
        let value = match decode_value(map.format, payload) {
            Ok(value) => value,
            Err(_) => return reject(ERR_NO_DATA),
        };
        match self
            .state
            .write(&map.device, &map.variable, value, WriteSource::Protocol)
        {
            Ok(()) => (normal_control(CTL_WRITE), Vec::new()),
            Err(error) => {
                let detail = error.to_string();
                self.warn_once("write", &map.point, &detail);
                let code = match error {
                    WriteError::UnknownDevice(_)
                    | WriteError::UnknownVariable(_)
                    | WriteError::DeviceDisabled(_) => ERR_NO_DATA,
                    WriteError::NotWritable(_, _)
                    | WriteError::Rejected(_)
                    | WriteError::TypeMismatch(_)
                    | WriteError::Disconnected => ERR_PASSWORD,
                };
                reject(code)
            }
        }
    }

    fn warn_once(&self, kind: &str, point: &str, detail: &str) {
        let key = format!("{kind}:{point}");
        let mut warned = self
            .warned
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if warned.insert(key) {
            eprintln!("[dlt645] mapped point {point} {kind} failed: {detail}");
        }
    }

    fn warn_absent(&self, point: &str) {
        let key = format!("missing:{point}");
        let mut warned = self
            .warned
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if warned.insert(key) {
            let reason = self.state.absence_reason(point);
            eprintln!(
                "[dlt645] mapped point {point} is not projected ({reason}); reads 0 until it is"
            );
        }
    }
}

fn accept_loop(
    listener: TcpListener,
    handler: Arc<Handler>,
    stop: Arc<AtomicBool>,
    active: Arc<AtomicUsize>,
    max_connections: usize,
) {
    while !stop.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((stream, peer)) => {
                if active.fetch_add(1, Ordering::SeqCst) >= max_connections {
                    active.fetch_sub(1, Ordering::SeqCst);
                    drop(stream);
                    continue;
                }
                let handler = handler.clone();
                let stop = stop.clone();
                let active = active.clone();
                let _ = thread::Builder::new()
                    .name("dlt645-conn".to_string())
                    .spawn(move || {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_millis(200)));
                        serve_tcp(stream, &handler, &stop, peer);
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

fn serve_tcp(mut stream: TcpStream, handler: &Handler, stop: &AtomicBool, peer: SocketAddr) {
    let mut decoder = FrameDecoder::default();
    let mut chunk = [0u8; 512];
    while !stop.load(Ordering::SeqCst) {
        match stream.read(&mut chunk) {
            Ok(0) => return,
            Ok(read) => {
                decoder.feed(&chunk[..read]);
                let mut wrote = false;
                while let Some((frame, raw)) = decoder.next_frame_raw() {
                    if let Some(response) = handler.handle(frame, &raw, Some(&peer.to_string())) {
                        if stream.write_all(&response).is_err() {
                            return;
                        }
                        wrote = true;
                    }
                }
                if wrote && stream.flush().is_err() {
                    return;
                }
            }
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock
                        | std::io::ErrorKind::TimedOut
                        | std::io::ErrorKind::Interrupted
                ) =>
            {
                continue
            }
            Err(_) => return,
        }
    }
}

fn run_serial(
    mut port: Box<dyn SerialPort>,
    handler: Arc<Handler>,
    stop: Arc<AtomicBool>,
    peer: String,
) {
    let mut decoder = FrameDecoder::default();
    let mut chunk = [0u8; 512];
    while !stop.load(Ordering::SeqCst) {
        match serial::read(port.as_mut(), &mut chunk) {
            Err(_) => break,
            Ok(serial::LineRead::Idle) => {}
            Ok(serial::LineRead::Bytes(read)) => {
                decoder.feed(&chunk[..read]);
                let mut wrote = false;
                while let Some((frame, raw)) = decoder.next_frame_raw() {
                    if let Some(response) = handler.handle(frame, &raw, Some(peer.as_str())) {
                        if port.write_all(&response).is_err() {
                            return;
                        }
                        wrote = true;
                    }
                }
                if wrote && port.flush().is_err() {
                    return;
                }
            }
        }
    }
}
