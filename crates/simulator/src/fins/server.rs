// Adapted from the simulator v1 project (MIT OR Apache-2.0) Copyright (c) 2026 viccom — /home/ncpe/iot-git/simulator

//! FINS/UDP and FINS/TCP server wiring.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, Result};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::Semaphore;

use sim_core::config::Protocol;
use sim_core::model::Model;
use sim_core::transport::{parse_transport, Transport};

use crate::driver::{
    DriverCtx, DriverError, DriverResult, DriverState, DriverStatus, ProtocolDriver,
};
use crate::simulation::SimulationState;

use super::codec::{
    build_response, decode_multi_spec, decode_words, encode_words, parse_request, Request,
    MRC_MEMORY_READ, SRC_MEMORY_READ, SRC_MULTIPLE_READ,
};
use super::config::{FinsArea, FinsMap, FinsWordOrder};
use super::image::{FinsImage, ImageError};

const SUCCESS: (u8, u8) = (0x00, 0x00);
/// FINS end codes (W342 / Omron FINS error table).
const ERR_UNDEFINED_COMMAND: (u8, u8) = (0x04, 0x01);
const ERR_COMMAND_TOO_LONG: (u8, u8) = (0x10, 0x01);
const ERR_DATA_COUNT: (u8, u8) = (0x10, 0x03);
const ERR_FORMAT: (u8, u8) = (0x10, 0x04);
const ERR_AREA: (u8, u8) = (0x11, 0x01);
const ERR_ACCESS_SIZE: (u8, u8) = (0x11, 0x02);
const ERR_ADDRESS: (u8, u8) = (0x11, 0x03);
const ERR_ADDRESS_END: (u8, u8) = (0x11, 0x04);
const ERR_RESPONSE_TOO_LONG: (u8, u8) = (0x11, 0x0B);
const MAX_TCP_FRAME: usize = 1 << 20;
/// W342 Ethernet limits: 999 read / 997 write elements per 0101/0102.
const MAX_READ_ITEMS: u16 = 999;
const MAX_WRITE_ITEMS: u16 = 997;
/// W342 Ethernet limit for 0104 read specifications.
const MAX_MULTI_ITEMS: usize = 167;

pub struct FinsServer {
    driver_id: String,
    configured_udp: Option<String>,
    configured_tcp: Option<String>,
    udp_bind: Option<String>,
    tcp_bind: Option<String>,
    node: u8,
    max_connections: usize,
    idle_timeout_s: u64,
    order: FinsWordOrder,
    maps: Arc<Vec<FinsMap>>,
    /// The mappings this instance actually projects (selected *and* enabled
    /// devices, D93), so `status()` reports the live projection rather than the
    /// table length and disabling a device stays a switch, not a config rewrite.
    projected: std::collections::BTreeSet<String>,
    runtime: Option<tokio::runtime::Runtime>,
    handle: Option<FinsHandle>,
    driver_state: DriverState,
    last_error: Option<String>,
    model_version: u64,
}

struct FinsHandle {
    udp: Option<tokio::task::JoinHandle<()>>,
    tcp: Option<tokio::task::JoinHandle<()>>,
    sync: tokio::task::JoinHandle<()>,
}

impl FinsHandle {
    fn abort(self) {
        if let Some(h) = self.udp {
            h.abort();
        }
        if let Some(h) = self.tcp {
            h.abort();
        }
        self.sync.abort();
    }
}

impl FinsServer {
    /// Resolve configuration only; the sockets open in
    /// [`ProtocolDriver::start`], so `simulator check` never binds.
    pub fn bind(model: &Model, driver_id: &str) -> anyhow::Result<Self> {
        let cfg_driver = model
            .drivers
            .get(driver_id)
            .ok_or_else(|| anyhow::anyhow!("unknown driver {driver_id:?}"))?;
        if cfg_driver.protocol != Protocol::Fins {
            anyhow::bail!("driver {driver_id:?} is not fins");
        }
        let (transport, _) = parse_transport(
            &cfg_driver.options,
            &format!("/drivers/{driver_id}/options"),
            cfg_driver.protocol,
        )?;
        if transport != Transport::Tcp {
            anyhow::bail!("driver {driver_id:?} is not a fins tcp/udp instance");
        }
        let option_str = |key: &str| -> Option<String> {
            cfg_driver
                .options
                .get(key)
                .and_then(serde_yaml::Value::as_str)
                .map(str::to_string)
        };
        let configured_udp = option_str("udp_bind").or_else(|| cfg_driver.bind.clone());
        let configured_tcp = option_str("tcp_bind");
        if configured_udp.is_none() && configured_tcp.is_none() {
            return Err(anyhow::anyhow!(
                "/drivers/{driver_id}/options: fins needs udp_bind or tcp_bind"
            ));
        }
        let node = cfg_driver
            .options
            .get("node")
            .and_then(serde_yaml::Value::as_u64)
            .unwrap_or(1);
        if !(1..=254).contains(&node) {
            return Err(anyhow::anyhow!(
                "/drivers/{driver_id}/options/node must be 1..=254 (got {node})"
            ));
        }
        let order = match cfg_driver
            .options
            .get("word_order")
            .and_then(serde_yaml::Value::as_str)
        {
            None => FinsWordOrder::default(),
            Some(value) => match value {
                "high_low" => FinsWordOrder::HighLow,
                "low_high" => FinsWordOrder::LowHigh,
                other => {
                    return Err(anyhow::anyhow!(
                        "/drivers/{driver_id}/options/word_order must be low_high or high_low (got {other:?})"
                    ))
                }
            },
        };
        let maps: Vec<FinsMap> = cfg_driver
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
        // D93: every mapping must name a point of a device this driver selects.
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
            configured_udp,
            configured_tcp,
            udp_bind: None,
            tcp_bind: None,
            node: node as u8,
            max_connections: cfg_driver
                .options
                .get("max_connections")
                .and_then(serde_yaml::Value::as_u64)
                .unwrap_or(16)
                .clamp(1, 4096) as usize,
            idle_timeout_s: cfg_driver
                .options
                .get("idle_timeout_s")
                .and_then(serde_yaml::Value::as_u64)
                .unwrap_or(300)
                .clamp(1, 86_400),
            order,
            maps: Arc::new(maps),
            projected,
            runtime: None,
            handle: None,
            driver_state: DriverState::Stopped,
            last_error: None,
            model_version: model.model_version,
        })
    }

    pub fn udp_addr(&self) -> Option<&str> {
        self.udp_bind.as_deref()
    }

    pub fn tcp_addr(&self) -> Option<&str> {
        self.tcp_bind.as_deref()
    }
}

fn enabled_bind(bind: Option<&str>) -> bool {
    bind.is_some_and(|b| !b.trim().is_empty() && !b.eq_ignore_ascii_case("off"))
}

impl ProtocolDriver for FinsServer {
    fn id(&self) -> &str {
        &self.driver_id
    }

    fn protocol(&self) -> &'static str {
        "fins"
    }

    fn validate(&self, _model: &Model) -> DriverResult<()> {
        Ok(())
    }

    fn start(&mut self, ctx: DriverCtx) -> DriverResult<()> {
        if self.handle.is_some() {
            return Err(DriverError::AlreadyRunning(self.driver_id.clone()));
        }
        let udp_addr = match self.configured_udp.as_deref() {
            bind if enabled_bind(bind) => {
                Some(bind.unwrap().parse::<SocketAddr>().map_err(|error| {
                    DriverError::Failed(self.driver_id.clone(), format!("udp_bind: {error}"))
                })?)
            }
            _ => None,
        };
        let tcp_addr = match self.configured_tcp.as_deref() {
            bind if enabled_bind(bind) => {
                Some(bind.unwrap().parse::<SocketAddr>().map_err(|error| {
                    DriverError::Failed(self.driver_id.clone(), format!("tcp_bind: {error}"))
                })?)
            }
            _ => None,
        };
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
            let maps = self.maps.clone();
            let order = self.order;
            let node = self.node;
            let max_connections = self.max_connections;
            let idle = Duration::from_secs(self.idle_timeout_s);
            let task_driver_id = self.driver_id.clone();
            runtime.spawn(async move {
                let result = async {
                    let image = FinsImage::new(ctx.state, (*maps).clone(), order);
                    image.sync_once();
                    let udp = if let Some(addr) = udp_addr {
                        let socket = UdpSocket::bind(addr)
                            .await
                            .map_err(|error| anyhow::anyhow!("fins udp bind {addr}: {error}"))?;
                        let local = socket
                            .local_addr()
                            .map_err(|error| anyhow::anyhow!("fins udp local_addr: {error}"))?;
                        tracing::info!(
                            target: "simulator::driver",
                            driver_id = task_driver_id.as_str(),
                            protocol = "fins",
                            event = "server_start",
                            pipe = "udp",
                            bind = %local,
                            "fins UDP server started"
                        );
                        (socket, local)
                    } else {
                        (
                            UdpSocket::bind("127.0.0.1:0").await.unwrap(),
                            "127.0.0.1:0".parse().unwrap(),
                        )
                    };
                    let udp_handle = if udp_addr.is_some() {
                        Some(tokio::spawn(udp_loop(udp.0, image.clone())))
                    } else {
                        None
                    };
                    let tcp = if let Some(addr) = tcp_addr {
                        let listener = TcpListener::bind(addr)
                            .await
                            .map_err(|error| anyhow::anyhow!("fins tcp bind {addr}: {error}"))?;
                        let local = listener
                            .local_addr()
                            .map_err(|error| anyhow::anyhow!("fins tcp local_addr: {error}"))?;
                        tracing::info!(
                            target: "simulator::driver",
                            driver_id = task_driver_id.as_str(),
                            protocol = "fins",
                            event = "server_start",
                            pipe = "tcp",
                            bind = %local,
                            node = node,
                            "fins TCP server started"
                        );
                        Some((listener, local))
                    } else {
                        None
                    };
                    let tcp_handle = if let Some((listener, _)) = tcp {
                        Some(tokio::spawn(tcp_accept_loop(
                            listener,
                            image.clone(),
                            node,
                            max_connections,
                            idle,
                        )))
                    } else {
                        None
                    };
                    let sync = tokio::spawn(sync_loop(image));
                    Ok::<_, anyhow::Error>(FinsHandle {
                        udp: udp_handle,
                        tcp: tcp_handle,
                        sync,
                    })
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
                    "fins setup task died before answering".to_string(),
                )
            })?
            .map_err(|error| {
                tracing::error!(
                    target: "simulator::driver",
                    driver_id = self.driver_id.as_str(),
                    protocol = "fins",
                    event = "server_error",
                    error = %error,
                    "fins setup failed"
                );
                self.driver_state = DriverState::Failed;
                self.last_error = Some(error.to_string());
                DriverError::Io(self.driver_id.clone(), error.to_string())
            })?;
        self.udp_bind = self.configured_udp.clone().filter(|_| handle.udp.is_some());
        self.tcp_bind = self.configured_tcp.clone().filter(|_| handle.tcp.is_some());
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
        self.udp_bind = None;
        self.tcp_bind = None;
        self.driver_state = DriverState::Stopped;
        tracing::info!(
            target: "simulator::driver",
            driver_id = self.driver_id.as_str(),
            protocol = "fins",
            event = "server_stop",
            "fins server stopped"
        );
        Ok(())
    }

    fn status(&self) -> DriverStatus {
        let mut bind = String::new();
        if let Some(udp) = &self.udp_bind {
            bind.push_str(&format!("udp={udp}"));
        }
        if let Some(tcp) = &self.tcp_bind {
            if !bind.is_empty() {
                bind.push(' ');
            }
            bind.push_str(&format!("tcp={tcp} node={}", self.node));
        }
        DriverStatus {
            id: self.driver_id.clone(),
            protocol: "fins",
            enabled: true,
            state: self.driver_state,
            bind: (!bind.is_empty()).then_some(bind),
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

async fn udp_loop(socket: UdpSocket, image: FinsImage) {
    let mut buf = vec![0u8; 65535];
    loop {
        let (n, peer) = match socket.recv_from(&mut buf).await {
            Ok(v) => v,
            Err(err) => {
                eprintln!("[fins] udp recv error: {err}");
                continue;
            }
        };
        if let Some(response) = handle_datagram(&image, &buf[..n]) {
            if let Err(err) = socket.send_to(&response, peer).await {
                eprintln!("[fins] udp send failed: {err}");
            }
        }
    }
}

async fn tcp_accept_loop(
    listener: TcpListener,
    image: FinsImage,
    node: u8,
    max_connections: usize,
    idle: Duration,
) {
    let semaphore = Arc::new(Semaphore::new(max_connections));
    loop {
        let (stream, _peer) = match listener.accept().await {
            Ok(v) => v,
            Err(err) => {
                eprintln!("[fins] tcp accept error: {err}");
                continue;
            }
        };
        let permit = match Arc::clone(&semaphore).try_acquire_owned() {
            Ok(p) => p,
            Err(_) => {
                drop(stream);
                continue;
            }
        };
        let image = image.clone();
        tokio::spawn(async move {
            let _permit = permit;
            if let Err(err) = serve_tcp(stream, image, node, idle).await {
                eprintln!("[fins] tcp session ended: {err}");
            }
        });
    }
}

async fn serve_tcp(
    mut stream: TcpStream,
    image: FinsImage,
    node: u8,
    idle: Duration,
) -> Result<()> {
    loop {
        let mut header = [0u8; 16];
        match tokio::time::timeout(idle, stream.read_exact(&mut header)).await {
            Ok(Ok(_)) => {}
            Ok(Err(_)) | Err(_) => return Ok(()),
        }
        if &header[..4] != b"FINS" {
            return Err(anyhow!("fins/tcp: bad magic"));
        }
        let length = u32::from_be_bytes([header[4], header[5], header[6], header[7]]) as usize;
        let command = u32::from_be_bytes([header[8], header[9], header[10], header[11]]);
        if !(8..=MAX_TCP_FRAME).contains(&length) {
            return Err(anyhow!("fins/tcp: bad length {length}"));
        }
        let mut body = vec![0u8; length - 8];
        if !body.is_empty() {
            match tokio::time::timeout(idle, stream.read_exact(&mut body)).await {
                Ok(Ok(_)) => {}
                Ok(Err(_)) | Err(_) => return Ok(()),
            }
        }
        let response = match command {
            0x0000 => {
                if body.len() != 4 {
                    tcp_reply(0x0001, 0x0002, &[])
                } else {
                    let requested = u32::from_be_bytes([body[0], body[1], body[2], body[3]]);
                    let client = match requested {
                        0 => Some(0xFE),
                        1..=254 => Some(requested as u8),
                        // 255 is the broadcast node; anything larger is not
                        // a node address at all.
                        _ => None,
                    };
                    match client {
                        Some(client) => {
                            let mut out = Vec::with_capacity(8);
                            out.extend_from_slice(&u32::from(client).to_be_bytes());
                            out.extend_from_slice(&u32::from(node).to_be_bytes());
                            tcp_reply(0x0001, 0, &out)
                        }
                        None => tcp_reply(0x0001, 0x0003, &[]),
                    }
                }
            }
            0x0002 => match handle_fins(&image, &body) {
                Some(frame) => tcp_reply(0x0002, 0, &frame),
                None => tcp_reply(0x0002, 0x0003, &[]),
            },
            _ => tcp_reply(command, 0x0003, &[]),
        };
        stream.write_all(&response).await?;
    }
}

fn tcp_reply(command: u32, error: u32, body: &[u8]) -> Vec<u8> {
    let length = 8 + body.len();
    let mut out = Vec::with_capacity(8 + length);
    out.extend_from_slice(b"FINS");
    out.extend_from_slice(&(length as u32).to_be_bytes());
    out.extend_from_slice(&command.to_be_bytes());
    out.extend_from_slice(&error.to_be_bytes());
    out.extend_from_slice(body);
    out
}

fn handle_datagram(image: &FinsImage, data: &[u8]) -> Option<Vec<u8>> {
    handle_fins(image, data)
}

fn handle_fins(image: &FinsImage, frame: &[u8]) -> Option<Vec<u8>> {
    let req = parse_request(frame).ok()?;
    let (main, sub, data) = dispatch(image, &req);
    Some(build_response(&req, main, sub, &data))
}

fn dispatch(image: &FinsImage, req: &Request) -> (u8, u8, Vec<u8>) {
    match (req.mrc, req.src) {
        (MRC_MEMORY_READ, SRC_MEMORY_READ) => read_memory(image, req),
        (0x01, 0x02) => write_memory(image, req),
        (MRC_MEMORY_READ, SRC_MULTIPLE_READ) => multiple_read(image, req),
        (0x04, 0x01) | (0x04, 0x02) => status(SUCCESS),
        _ => status(ERR_UNDEFINED_COMMAND),
    }
}

fn status(code: (u8, u8)) -> (u8, u8, Vec<u8>) {
    (code.0, code.1, Vec::new())
}

fn image_code(err: ImageError) -> (u8, u8) {
    match err {
        ImageError::NotConfigured => ERR_AREA,
        ImageError::InvalidBitAccess | ImageError::AddressOverflow | ImageError::EmptyRange => {
            ERR_ACCESS_SIZE
        }
        ImageError::StartOutOfRange => ERR_ADDRESS,
        ImageError::EndOutOfRange => ERR_ADDRESS_END,
    }
}

fn read_memory(image: &FinsImage, req: &Request) -> (u8, u8, Vec<u8>) {
    let p = &req.payload;
    // 0101 is exactly area + address(2) + bit + count(2).
    if p.len() != 6 {
        return status(ERR_FORMAT);
    }
    let code = p[0];
    let address = u16::from_be_bytes([p[1], p[2]]);
    let bit = p[3];
    let count = u16::from_be_bytes([p[4], p[5]]);
    // W342: a zero element count is a normal completion, not an error.
    if count == 0 {
        return status(SUCCESS);
    }
    if count > MAX_READ_ITEMS {
        return status(ERR_RESPONSE_TOO_LONG);
    }
    if let Some(area) = FinsArea::from_word_code(code) {
        if bit != 0 {
            return status(ERR_FORMAT);
        }
        return match image.read_words(area, address, count) {
            Ok(words) => (SUCCESS.0, SUCCESS.1, encode_words(&words)),
            Err(err) => status(image_code(err)),
        };
    }
    if bit > 15 {
        return status(ERR_ACCESS_SIZE);
    }
    let Some(area) = FinsArea::from_bit_code(code) else {
        return status(ERR_AREA);
    };
    match image.read_bits(area, address, bit, count) {
        Ok(bits) => (
            SUCCESS.0,
            SUCCESS.1,
            bits.into_iter().map(u8::from).collect(),
        ),
        Err(err) => status(image_code(err)),
    }
}

fn write_memory(image: &FinsImage, req: &Request) -> (u8, u8, Vec<u8>) {
    let p = &req.payload;
    if p.len() < 6 {
        return status(ERR_FORMAT);
    }
    let code = p[0];
    let address = u16::from_be_bytes([p[1], p[2]]);
    let bit = p[3];
    let count = u16::from_be_bytes([p[4], p[5]]) as usize;
    let data = &p[6..];
    if count == 0 {
        return if data.is_empty() {
            status(SUCCESS)
        } else {
            status(ERR_DATA_COUNT)
        };
    }
    if count > MAX_WRITE_ITEMS as usize {
        return status(ERR_COMMAND_TOO_LONG);
    }
    if let Some(area) = FinsArea::from_word_code(code) {
        if bit != 0 {
            return status(ERR_FORMAT);
        }
        if data.len() != count * 2 {
            return status(ERR_DATA_COUNT);
        }
        let Some(words) = decode_words(data) else {
            return status(ERR_FORMAT);
        };
        return match image.write_words(area, address, &words) {
            Ok(()) => status(SUCCESS),
            Err(err) => status(image_code(err)),
        };
    }
    if bit > 15 {
        return status(ERR_ACCESS_SIZE);
    }
    let Some(area) = FinsArea::from_bit_code(code) else {
        return status(ERR_AREA);
    };
    if data.len() != count {
        return status(ERR_DATA_COUNT);
    }
    let values: Vec<bool> = data.iter().map(|value| *value != 0).collect();
    let result = if values.len() == 1 {
        image.write_bit(area, address, bit, values[0])
    } else {
        image.write_bits(area, address, bit, &values)
    };
    match result {
        Ok(()) => status(SUCCESS),
        Err(err) => status(image_code(err)),
    }
}

fn multiple_read(image: &FinsImage, req: &Request) -> (u8, u8, Vec<u8>) {
    let p = &req.payload;
    // W342: no specifications is also a normal, empty response.
    if p.is_empty() {
        return status(SUCCESS);
    }
    if p.len() % 4 != 0 {
        return status(ERR_FORMAT);
    }
    if p.len() / 4 > MAX_MULTI_ITEMS {
        return status(ERR_RESPONSE_TOO_LONG);
    }
    let mut out = Vec::with_capacity(p.len() / 2);
    for spec in p.chunks(4) {
        // Keep the same end-code mapping as 0101/0102: unknown area,
        // malformed word spec, or an out-of-range bit position.
        let word_area = FinsArea::from_word_code(spec[0]);
        let bit_area = FinsArea::from_bit_code(spec[0]);
        if word_area.is_none() && bit_area.is_none() {
            return status(ERR_AREA);
        }
        if word_area.is_some() && spec[3] != 0 {
            return status(ERR_FORMAT);
        }
        if bit_area.is_some() && spec[3] > 15 {
            return status(ERR_ACCESS_SIZE);
        }
        let Ok((area, address, bit)) = decode_multi_spec(spec) else {
            return status(ERR_FORMAT);
        };
        // W342 0104 response: each item is the area code followed by its
        // data (1 byte for a bit element, 2 bytes for a word).
        if let Some(bit) = bit {
            match image.read_bit(area, address, bit) {
                Ok(v) => {
                    out.push(spec[0]);
                    out.push(u8::from(v));
                }
                Err(err) => return status(image_code(err)),
            }
        } else {
            match image.read_words(area, address, 1) {
                Ok(words) => {
                    out.push(spec[0]);
                    out.extend_from_slice(&encode_words(&words));
                }
                Err(err) => return status(image_code(err)),
            }
        }
    }
    (SUCCESS.0, SUCCESS.1, out)
}

async fn sync_loop(image: FinsImage) {
    let period = Duration::from_millis(100);
    let mut tick = tokio::time::interval(period);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tick.tick().await;
        image.sync_once();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fins::codec::{MRC_MEMORY_READ, SRC_MEMORY_READ};
    use crate::fins::config::{FinsMap, FinsWordOrder};
    use sim_core::value::Value;

    fn state() -> Arc<SimulationState> {
        let dir = std::env::temp_dir().join(format!(
            "fins-server-{}-{}",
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
plant: { id: fins-server }
simulation: { tick_ms: 10, clock: virtual, epoch_ms: 0 }
rest: { enabled: false }
device_types:
  bench:
    variables:
      - { id: dm, type: u16, kind: control, access: RW, owner: client, default: 4660 }
      - { id: cio, type: bool, kind: control, access: RW, owner: client, default: true }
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

    fn maps() -> Vec<FinsMap> {
        serde_yaml::from_str(
            r#"
- { point: dev1.dm, area: DM, address: 100, type: u16 }
- { point: dev1.cio, area: CIO, address: 10, bit: 0, type: bool }
"#,
        )
        .expect("maps")
    }

    fn image() -> FinsImage {
        let image = FinsImage::new(state(), maps(), FinsWordOrder::LowHigh);
        image.sync_once();
        image
    }

    #[test]
    fn memory_reads_project_the_model() {
        let image = image();
        // 0101 read DM100, 1 word.
        let frame = [
            0x80, // ICF
            0x00, // reserved (RSV)
            0x02, // GCT
            0x00, // DNA
            0x00, // DA1
            0x00, // DA2
            0xFE, // SNA
            0x01, // SA1
            0x00, // SA2
            0x01, // SID
            MRC_MEMORY_READ,
            SRC_MEMORY_READ, // 01 01: memory-area read
            0x82,            // area: DM (word code)
            0x00,
            0x64, // address 100 BE
            0x00, // bit
            0x00,
            0x01, // 1 word
        ];
        let response = handle_fins(&image, &frame).expect("a response");
        // Response tail after 0101: end code (2) + data; find 0x1234 BE.
        assert!(
            response.windows(2).any(|w| w == [0x12, 0x34]),
            "DM100 must carry 4660 (0x1234): {response:02X?}"
        );

        // CIO10 bit 0 is on.
        let frame = [
            0x80,
            0x00,
            0x02,
            0x00,
            0x01,
            0x00,
            0x00,
            0x00,
            0x01,
            0x00, // header
            MRC_MEMORY_READ,
            SRC_MEMORY_READ,
            0x30, // area: CIO (bit code)
            0x00,
            0x0A,
            0x00, // address 10, bit 0
            0x00,
            0x01, // 1 bit
        ];
        let response = handle_fins(&image, &frame).expect("a response");
        assert!(
            response.last().copied().unwrap_or(0) & 0x01 != 0,
            "CIO10.0 must read on: {response:02X?}"
        );
    }

    #[test]
    fn client_writes_reach_the_model_through_the_sync() {
        let state = state();
        let image = FinsImage::new(state.clone(), maps(), FinsWordOrder::LowHigh);
        image.sync_once();

        // Write DM100 = 0x4321 (0102, area 0x82).
        let frame = [
            0x80, 0x00, 0x02, 0x00, 0x00, 0xFE, 0x01, 0x00, 0x01, 0x00, // header
            0x01, 0x02, // MRC/SRC: memory-area write
            0x82, // area: DM (word code)
            0x00, 0x64, // address 100 BE
            0x00, // bit
            0x00, 0x01, // 1 word
            0x43, 0x21, // data
        ];
        let response = handle_fins(&image, &frame).expect("write response");
        assert!(
            response.ends_with(&[0x00, 0x00]),
            "write must succeed (end code 0): {response:02X?}"
        );
        image.sync_once();
        assert_eq!(
            state.value("dev1", "dm").map(|v| v.value),
            Some(Value::UInt(0x4321)),
            "the DM write must reach the model"
        );
    }

    #[test]
    fn mappings_validator_catches_bad_areas_and_overlap() {
        let error = crate::fins::config::validate_maps(&[serde_yaml::from_str::<FinsMap>(
            "{ point: dev1.a, area: DM, address: 5, type: bool }",
        )
        .unwrap()])
        .expect_err("bool into DM");
        assert!(error.contains("DM has no bit access"), "{error}");

        let error = crate::fins::config::validate_maps(&[
            serde_yaml::from_str::<FinsMap>("{ point: dev1.a, area: CIO, address: 5, type: u16 }")
                .unwrap(),
            serde_yaml::from_str::<FinsMap>("{ point: dev1.b, area: CIO, address: 5, type: u16 }")
                .unwrap(),
        ])
        .expect_err("overlap");
        assert!(error.contains("overlap"), "{error}");

        let error = crate::fins::config::validate_maps(&[serde_yaml::from_str::<FinsMap>(
            "{ point: dev1.a, area: CIO, address: 5, bit: 0, type: u16 }",
        )
        .unwrap()])
        .expect_err("bit with word type");
        assert!(error.contains("forbids a bit"), "{error}");
    }
}
