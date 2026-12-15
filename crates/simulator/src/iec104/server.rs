//! Minimal IEC 60870-5-104 slave over the v1 link/ASDU codecs.
//!
//! The engine is deliberately narrower than the v1 server: each connection
//! owns its sequence state and reads/writes its own socket in one task. It
//! still supports STARTDT/STOPDT, GI, COT=3 change push, clock sync and the
//! 45..=51 control matrix, while all values come from the shared snapshot and
//! all writes go through `SimulationState::write` with an ack.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::net::{SocketAddr, TcpListener};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::watch;

use sim_core::config::Protocol;
use sim_core::data::DataValue;
use sim_core::iec104_map::{Iec104Map, Iec104Point};
use sim_core::model::Model;
use sim_core::quality::Quality;
use sim_core::value::{DataType, Value};
use sim_core::write::WriteSource;

use crate::driver::{
    DriverCtx, DriverError, DriverResult, DriverState, DriverStatus, ProtocolDriver,
};
use crate::iec104::{asdu, link};
use crate::simulation::SimulationState;

#[derive(Debug, Clone)]
struct Config {
    max_connections: usize,
    push_ms: u64,
    k: u16,
    w: u16,
}

impl Config {
    fn from_model(model: &Model, driver_id: &str) -> Self {
        let options = model.drivers.get(driver_id).map(|driver| &driver.options);
        let number = |key: &str, fallback: u64| {
            options
                .and_then(|options| options.get(key))
                .and_then(serde_yaml::Value::as_u64)
                .unwrap_or(fallback)
        };
        Self {
            max_connections: number("max_connections", 8).max(1) as usize,
            push_ms: number("push_ms", 200).max(10),
            k: number("k", 12).clamp(1, u16::MAX as u64) as u16,
            w: number("w", 8).clamp(1, u16::MAX as u64) as u16,
        }
    }
}

pub struct Iec104Server {
    driver_id: String,
    configured_bind: String,
    bind: String,
    listener: Option<TcpListener>,
    state: Option<Arc<SimulationState>>,
    map: Arc<Iec104Map>,
    selected: BTreeSet<String>,
    push_ms: u64,
    max_connections: usize,
    k: u16,
    w: u16,
    stop: Option<watch::Sender<bool>>,
    task: Option<tokio::task::JoinHandle<()>>,
    driver_state: DriverState,
    last_error: Option<String>,
    model_version: u64,
}

impl Iec104Server {
    pub fn bind(model: &Model, driver_id: &str) -> anyhow::Result<Self> {
        let cfg = model
            .drivers
            .get(driver_id)
            .ok_or_else(|| anyhow::anyhow!("unknown driver {driver_id:?}"))?;
        if cfg.protocol != Protocol::Iec104 {
            anyhow::bail!("driver {driver_id:?} is not iec104");
        }
        let configured_bind = cfg
            .bind
            .clone()
            .ok_or_else(|| anyhow::anyhow!("iec104 driver {driver_id:?} has no bind"))?;
        let (host, port) = parse_host_port(&configured_bind)?;
        let listener = TcpListener::bind((host.as_str(), port))
            .map_err(|error| anyhow::anyhow!("bind iec104 {host}:{port}: {error}"))?;
        let bind = listener.local_addr()?.to_string();
        let map = model
            .iec104_map(driver_id)
            .ok_or_else(|| anyhow::anyhow!("iec104 projection {driver_id:?} missing"))?
            .clone();
        let selected = map
            .points
            .iter()
            .map(|point| point.device.clone())
            .collect();
        let config = Config::from_model(model, driver_id);
        Ok(Self {
            driver_id: driver_id.to_string(),
            configured_bind,
            bind,
            listener: Some(listener),
            state: None,
            map: Arc::new(map),
            selected,
            push_ms: config.push_ms,
            max_connections: config.max_connections,
            k: config.k,
            w: config.w,
            stop: None,
            task: None,
            driver_state: DriverState::Stopped,
            last_error: None,
            model_version: model.model_version,
        })
    }

    pub fn bind_addr(&self) -> &str {
        &self.bind
    }
}

impl ProtocolDriver for Iec104Server {
    fn id(&self) -> &str {
        &self.driver_id
    }

    fn protocol(&self) -> &'static str {
        "iec104"
    }

    fn validate(&self, model: &Model) -> DriverResult<()> {
        model
            .iec104_map(&self.driver_id)
            .map(|_| ())
            .ok_or_else(|| {
                DriverError::Invalid(
                    self.driver_id.clone(),
                    "iec104 projection missing".to_string(),
                )
            })
    }

    fn start(&mut self, ctx: DriverCtx) -> DriverResult<()> {
        if self.task.is_some() {
            return Err(DriverError::AlreadyRunning(self.driver_id.clone()));
        }
        let listener = self
            .listener
            .take()
            .ok_or_else(|| DriverError::NotRunning(self.driver_id.clone()))?;
        listener
            .set_nonblocking(true)
            .map_err(|error| DriverError::Io(self.driver_id.clone(), error.to_string()))?;
        let tokio_listener = tokio::net::TcpListener::from_std(listener)
            .map_err(|error| DriverError::Io(self.driver_id.clone(), error.to_string()))?;
        let (stop_tx, stop_rx) = watch::channel(false);
        self.stop = Some(stop_tx);
        self.state = Some(ctx.state.clone());
        self.driver_state = DriverState::Running;
        self.last_error = None;
        let map = self.map.clone();
        let state = ctx.state;
        let config = Config {
            max_connections: self.max_connections,
            push_ms: self.push_ms,
            k: self.k,
            w: self.w,
        };
        self.task = Some(tokio::spawn(run_server(
            tokio_listener,
            map,
            state,
            config,
            stop_rx,
        )));
        Ok(())
    }

    fn stop(&mut self) -> DriverResult<()> {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(true);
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
            protocol: "iec104",
            enabled: true,
            state: self.driver_state,
            bind: Some(self.bind.clone()),
            devices: self.selected.len(),
            points: self.map.points.len(),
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
        self.map = Arc::new(
            model
                .iec104_map(&self.driver_id)
                .ok_or_else(|| {
                    DriverError::Invalid(
                        self.driver_id.clone(),
                        "iec104 projection missing".to_string(),
                    )
                })?
                .clone(),
        );
        self.selected = self
            .map
            .points
            .iter()
            .map(|point| point.device.clone())
            .collect();
        let config = Config::from_model(model, &self.driver_id);
        self.max_connections = config.max_connections;
        self.push_ms = config.push_ms;
        self.k = config.k;
        self.w = config.w;
        self.model_version = model.model_version;
        self.listener = Some(listener);
        self.driver_state = DriverState::Stopped;
        self.start(DriverCtx { state })
    }
}

fn parse_host_port(endpoint: &str) -> anyhow::Result<(String, u16)> {
    let (host, port) = endpoint
        .rsplit_once(':')
        .ok_or_else(|| anyhow::anyhow!("IEC104 bind must be host:port, got {endpoint:?}"))?;
    let port = port
        .parse::<u16>()
        .map_err(|error| anyhow::anyhow!("invalid IEC104 port: {error}"))?;
    Ok((host.to_string(), port))
}

async fn run_server(
    listener: tokio::net::TcpListener,
    map: Arc<Iec104Map>,
    state: Arc<SimulationState>,
    config: Config,
    mut stop: watch::Receiver<bool>,
) {
    let active = Arc::new(AtomicUsize::new(0));
    while !*stop.borrow() {
        tokio::select! {
            _ = stop.changed() => break,
            accepted = listener.accept() => {
                let Ok((stream, addr)) = accepted else { continue };
                if active.fetch_add(1, Ordering::SeqCst) >= config.max_connections {
                    active.fetch_sub(1, Ordering::SeqCst);
                    drop(stream);
                    continue;
                }
                let guard = ActiveGuard(active.clone());
                let map = map.clone();
                let state = state.clone();
                let config = config.clone();
                let stop = stop.clone();
                tokio::spawn(async move {
                    let _guard = guard;
                    let _ = serve_connection(stream, addr, map, state, config, stop).await;
                });
            }
        }
    }
}

struct ActiveGuard(Arc<AtomicUsize>);

impl Drop for ActiveGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

async fn serve_connection(
    stream: TcpStream,
    _addr: SocketAddr,
    map: Arc<Iec104Map>,
    state: Arc<SimulationState>,
    config: Config,
    mut stop: watch::Receiver<bool>,
) -> anyhow::Result<()> {
    let (mut reader, mut writer) = stream.into_split();
    let mut sequence = link::SeqState::default();
    let mut started = false;
    let mut pending = HashSet::new();
    let mut last_sent: BTreeMap<(u16, u32), (f64, u8)> = BTreeMap::new();
    let mut buffer = Vec::with_capacity(1024);
    let mut chunk = [0u8; 4096];
    let mut push = tokio::time::interval(Duration::from_millis(config.push_ms));
    loop {
        tokio::select! {
            _ = stop.changed() => return Ok(()),
            _ = push.tick() => {
                if started
                    && !push_changes(
                        &mut writer,
                        &mut sequence,
                        &map,
                        &state,
                        &mut last_sent,
                        config.k,
                    )
                    .await
                {
                    return Ok(());
                }
            }
            read = reader.read(&mut chunk) => {
                let read = read?;
                if read == 0 {
                    return Ok(());
                }
                buffer.extend_from_slice(&chunk[..read]);
                while let Some(frame) = link::take_next_apdu(&mut buffer) {
                    if !process_frame(
                        &frame,
                        &mut writer,
                        &mut sequence,
                        &map,
                        &state,
                        &config,
                        &mut started,
                        &mut pending,
                        &mut last_sent,
                    )
                    .await
                    {
                        return Ok(());
                    }
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn process_frame(
    frame: &[u8],
    writer: &mut tokio::net::tcp::OwnedWriteHalf,
    sequence: &mut link::SeqState,
    map: &Iec104Map,
    state: &SimulationState,
    config: &Config,
    started: &mut bool,
    pending: &mut HashSet<(u32, u8)>,
    last_sent: &mut BTreeMap<(u16, u32), (f64, u8)>,
) -> bool {
    let kind = match link::parse_apci(frame) {
        Ok(kind) => kind,
        Err(_) => return false,
    };
    match kind {
        link::FrameType::U(kind) => match kind {
            link::UKind::StartDtAct => {
                *sequence = link::SeqState::default();
                *started = true;
                send_u(writer, link::UKind::StartDtCon).await
            }
            link::UKind::StopDtAct => {
                *started = false;
                send_u(writer, link::UKind::StopDtCon).await
            }
            link::UKind::TestFrAct => send_u(writer, link::UKind::TestFrCon).await,
            _ => true,
        },
        link::FrameType::S { .. } => sequence.observe_recv_sframe(frame),
        link::FrameType::I { .. } => {
            if !*started || !sequence.observe_recv_iframe(frame) {
                return *started;
            }
            if sequence.unacked_recv >= config.w.saturating_mul(2) {
                let ack = sequence.take_s_ack();
                if writer.write_all(&ack).await.is_err() {
                    return false;
                }
            }
            handle_asdu(frame, writer, sequence, map, state, pending, last_sent).await
        }
    }
}

async fn handle_asdu(
    frame: &[u8],
    writer: &mut tokio::net::tcp::OwnedWriteHalf,
    sequence: &mut link::SeqState,
    map: &Iec104Map,
    state: &SimulationState,
    pending: &mut HashSet<(u32, u8)>,
    last_sent: &mut BTreeMap<(u16, u32), (f64, u8)>,
) -> bool {
    let peeled = match asdu::peel(frame) {
        Ok(peeled) => peeled,
        Err(_) => return true,
    };
    match peeled.ti {
        asdu::TI_C_IC => {
            let verdict = asdu::check_gi(&peeled);
            let Some(cot) = verdict.response_cot() else {
                return true;
            };
            if !send_echo(writer, sequence, frame, cot).await {
                return false;
            }
            if verdict != asdu::GiVerdict::Accept {
                return true;
            }
            for point in map.points.iter().filter(|point| point.ca == peeled.ca) {
                let Some(value) = state.value(&point.device, &point.variable) else {
                    continue;
                };
                let template = monitored_template(point, &value, asdu::COT_INTERROGATED);
                if !send_i(writer, sequence, template).await {
                    return false;
                }
            }
            send_echo(writer, sequence, frame, asdu::COT_ACTTERM).await
        }
        asdu::TI_C_CS => {
            let verdict = asdu::check_clock_sync(&peeled);
            match verdict.response_cot() {
                Some(cot) => send_echo(writer, sequence, frame, cot).await,
                None => true,
            }
        }
        ti @ 45..=51 => {
            if peeled.cot != asdu::COT_ACTIVATION {
                return send_echo(writer, sequence, frame, asdu::COT_ACTCON | asdu::pn::NEG).await;
            }
            let Some(control) = asdu::decode_control(&peeled) else {
                return send_echo(writer, sequence, frame, asdu::COT_ACTCON | asdu::pn::NEG).await;
            };
            if control.ti() != ti {
                return send_echo(writer, sequence, frame, asdu::COT_ACTCON | asdu::pn::NEG).await;
            }
            let Some(point) = map
                .get(peeled.ca, control.ioa())
                .filter(|point| point.ti == control.monitor_ti() && point.writable)
            else {
                return send_echo(writer, sequence, frame, asdu::COT_ACTCON | asdu::pn::NEG).await;
            };
            let current = state
                .value(&point.device, &point.variable)
                .map(|value| value_as_f64(&value))
                .unwrap_or(0.0);
            let outcome = asdu::apply_control(control, current);
            let asdu::CommandOutcome::Write(value) = outcome else {
                return send_echo(writer, sequence, frame, asdu::COT_ACTCON | asdu::pn::NEG).await;
            };
            let key = (control.ioa(), control.ti());
            if control.select() {
                pending.insert(key);
                return send_echo(writer, sequence, frame, asdu::COT_ACTCON).await;
            }
            let selected = pending.remove(&key);
            let value = if point.data_type == DataType::Bool {
                Value::Bool(value != 0.0)
            } else {
                Value::Float(value)
            };
            if state
                .write(&point.device, &point.variable, value, WriteSource::Protocol)
                .is_err()
            {
                return send_echo(writer, sequence, frame, asdu::COT_ACTCON | asdu::pn::NEG).await;
            }
            if !send_echo(writer, sequence, frame, asdu::COT_ACTCON).await {
                return false;
            }
            let current = state
                .value(&point.device, &point.variable)
                .map(|value| (value_as_f64(&value), qds(&value)))
                .unwrap_or((0.0, 0));
            last_sent.insert((point.ca, point.ioa), current);
            if selected {
                send_echo(writer, sequence, frame, asdu::COT_ACTTERM).await
            } else {
                true
            }
        }
        _ => send_echo(writer, sequence, frame, asdu::COT_ACTCON | asdu::pn::NEG).await,
    }
}

async fn push_changes(
    writer: &mut tokio::net::tcp::OwnedWriteHalf,
    sequence: &mut link::SeqState,
    map: &Iec104Map,
    state: &SimulationState,
    last_sent: &mut BTreeMap<(u16, u32), (f64, u8)>,
    _k: u16,
) -> bool {
    for point in &map.points {
        let Some(value) = state.value(&point.device, &point.variable) else {
            continue;
        };
        let current = (value_as_f64(&value), qds(&value));
        let key = (point.ca, point.ioa);
        if last_sent.get(&key) == Some(&current) {
            continue;
        }
        let template = monitored_template(point, &value, asdu::COT_SPONTANEOUS);
        if !send_i(writer, sequence, template).await {
            return false;
        }
        last_sent.insert(key, current);
    }
    true
}

fn monitored_template(point: &Iec104Point, value: &DataValue, cot: u8) -> Vec<u8> {
    let element = asdu::encode_element_quality(point.ti, value_as_f64(value), qds(value));
    asdu::assemble_monitored(point.ti, cot, point.ca, point.ioa, &element)
}

/// Project a model value onto the f64 the ASDU element encoders expect.
pub(crate) fn value_as_f64(value: &DataValue) -> f64 {
    match &value.value {
        Value::Bool(value) => f64::from(u8::from(*value)),
        value => value.as_f64().unwrap_or(0.0),
    }
}

/// Model quality -> IEC 60870-5-4 QDS bits. Shared with the 101 face so both
/// companions stamp the same quality onto identical values.
pub(crate) fn qds(value: &DataValue) -> u8 {
    match value.quality {
        Quality::Good => 0,
        Quality::Uncertain => 0x40,
        Quality::Bad => 0x80,
    }
}

async fn send_i(
    writer: &mut tokio::net::tcp::OwnedWriteHalf,
    sequence: &mut link::SeqState,
    template: Vec<u8>,
) -> bool {
    let frame = link::stamp_and_finish(sequence, template);
    writer.write_all(&frame).await.is_ok()
}

async fn send_echo(
    writer: &mut tokio::net::tcp::OwnedWriteHalf,
    sequence: &mut link::SeqState,
    received: &[u8],
    cot: u8,
) -> bool {
    let Some(frame) = asdu::build_response_echo(received, cot, sequence) else {
        return false;
    };
    writer.write_all(&frame).await.is_ok()
}

async fn send_u(writer: &mut tokio::net::tcp::OwnedWriteHalf, kind: link::UKind) -> bool {
    writer.write_all(&link::build_u(kind)).await.is_ok()
}
