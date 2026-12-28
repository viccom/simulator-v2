// Adapted from the simulator v1 project (MIT OR Apache-2.0) Copyright (c) 2026 viccom — /home/ncpe/iot-git/simulator

//! MC 3E/4E TCP server: bind, accept, frame accumulation, dispatch.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, Result};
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

use super::codec::{
    build_response, decode_bits, decode_words, encode_bits, encode_words, parse_batch_spec,
    parse_request, Request,
};
use super::config::{MelsecFrame, MelsecMap, MelsecWordOrder};
use super::image::MelsecImage;

const END_OK: u16 = 0x0000;
const END_ADDRESS: u16 = 0x0002;
const END_FORMAT: u16 = 0x0050;
const MAX_BUFFER: usize = 1 << 20;
/// SH-080008 word/bit batch limits for Q/L/iQ-R modules.
const MAX_WORD_POINTS: u16 = 960;
const MAX_BIT_POINTS: u16 = 7168;

fn max_points(bit_unit: bool) -> u16 {
    if bit_unit {
        MAX_BIT_POINTS
    } else {
        MAX_WORD_POINTS
    }
}

pub struct MelsecServer {
    driver_id: String,
    configured_bind: String,
    bind: String,
    max_connections: usize,
    idle_timeout_s: u64,
    frame: MelsecFrame,
    order: MelsecWordOrder,
    maps: Arc<Vec<MelsecMap>>,
    /// The mappings this instance actually projects (selected *and* enabled
    /// devices, D93), so `status()` reports the live projection rather than the
    /// table length and disabling a device stays a switch, not a config rewrite.
    projected: std::collections::BTreeSet<String>,
    runtime: Option<tokio::runtime::Runtime>,
    handle: Option<MelsecHandle>,
    driver_state: DriverState,
    last_error: Option<String>,
    model_version: u64,
}

struct MelsecHandle {
    server: tokio::task::JoinHandle<()>,
    sync: tokio::task::JoinHandle<()>,
}

impl MelsecHandle {
    fn abort(self) {
        self.server.abort();
        self.sync.abort();
    }
}

impl MelsecServer {
    /// Resolve configuration only; the socket opens in
    /// [`ProtocolDriver::start`], so `simulator check` never binds.
    pub fn bind(model: &Model, driver_id: &str) -> anyhow::Result<Self> {
        let cfg_driver = model
            .drivers
            .get(driver_id)
            .ok_or_else(|| anyhow::anyhow!("unknown driver {driver_id:?}"))?;
        if cfg_driver.protocol != Protocol::Melsec {
            anyhow::bail!("driver {driver_id:?} is not melsec");
        }
        let (transport, _) = parse_transport(
            &cfg_driver.options,
            &format!("/drivers/{driver_id}/options"),
            cfg_driver.protocol,
        )?;
        if transport != Transport::Tcp {
            anyhow::bail!("driver {driver_id:?} is not a melsec tcp instance");
        }
        let configured_bind = cfg_driver
            .bind
            .clone()
            .ok_or_else(|| anyhow::anyhow!("melsec driver {driver_id:?} has no bind"))?;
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
        let frame = match cfg_driver
            .options
            .get("frame")
            .and_then(serde_yaml::Value::as_str)
        {
            None => MelsecFrame::default(),
            Some(value) => match value {
                "3e" => MelsecFrame::ThreeE,
                "4e" => MelsecFrame::FourE,
                "auto" => MelsecFrame::Auto,
                other => {
                    return Err(anyhow::anyhow!(
                        "/drivers/{driver_id}/options/frame must be auto, 3e or 4e (got {other:?})"
                    ))
                }
            },
        };
        let order = match cfg_driver
            .options
            .get("word_order")
            .and_then(serde_yaml::Value::as_str)
        {
            None => MelsecWordOrder::default(),
            Some(value) => match value {
                "high_low" => MelsecWordOrder::HighLow,
                "low_high" => MelsecWordOrder::LowHigh,
                other => {
                    return Err(anyhow::anyhow!(
                        "/drivers/{driver_id}/options/word_order must be low_high or high_low (got {other:?})"
                    ))
                }
            },
        };
        let maps: Vec<MelsecMap> = cfg_driver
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
            configured_bind,
            bind: bind_addr.to_string(),
            max_connections: number("max_connections", 16).clamp(1, 4096) as usize,
            idle_timeout_s: number("idle_timeout_s", 300).clamp(1, 86_400),
            frame,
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

    pub fn bind_addr(&self) -> &str {
        &self.bind
    }
}

impl ProtocolDriver for MelsecServer {
    fn id(&self) -> &str {
        &self.driver_id
    }

    fn protocol(&self) -> &'static str {
        "melsec"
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
            let maps = self.maps.clone();
            let order = self.order;
            let frame = self.frame;
            let max_connections = self.max_connections;
            let idle_timeout = Duration::from_secs(self.idle_timeout_s);
            let task_driver_id = self.driver_id.clone();
            runtime.spawn(async move {
                let result = async {
                    let listener = TcpListener::bind(bind_addr)
                        .await
                        .map_err(|error| anyhow::anyhow!("melsec bind {bind_addr}: {error}"))?;
                    let local = listener
                        .local_addr()
                        .map_err(|error| anyhow::anyhow!("melsec local_addr: {error}"))?;
                    let image = MelsecImage::new(ctx.state, (*maps).clone(), order);
                    image.sync_once();
                    let semaphore = std::sync::Arc::new(Semaphore::new(max_connections));
                    let server = tokio::spawn(accept_loop(
                        listener,
                        semaphore,
                        image.clone(),
                        idle_timeout,
                        frame,
                    ));
                    let sync = tokio::spawn(sync_loop(image));
                    tracing::info!(
                        target: "simulator::driver",
                        driver_id = task_driver_id.as_str(),
                        protocol = "melsec",
                        event = "server_start",
                        bind = %local,
                        "melsec server started"
                    );
                    Ok::<_, anyhow::Error>(MelsecHandle { server, sync })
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
                    "melsec setup task died before answering".to_string(),
                )
            })?
            .map_err(|error| {
                tracing::error!(
                    target: "simulator::driver",
                    driver_id = self.driver_id.as_str(),
                    protocol = "melsec",
                    event = "server_error",
                    error = %error,
                    "melsec setup failed"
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
            protocol = "melsec",
            event = "server_stop",
            "melsec server stopped"
        );
        Ok(())
    }

    fn status(&self) -> DriverStatus {
        DriverStatus {
            id: self.driver_id.clone(),
            protocol: "melsec",
            enabled: true,
            state: self.driver_state,
            bind: Some(format!("{} {:?}", self.bind, self.frame)),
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
    semaphore: Arc<Semaphore>,
    image: MelsecImage,
    idle_timeout: Duration,
    frame: MelsecFrame,
) {
    loop {
        let (stream, _peer) = match listener.accept().await {
            Ok(v) => v,
            Err(err) => {
                eprintln!("[melsec] accept error: {err}");
                continue;
            }
        };
        let permit = match semaphore.clone().try_acquire_owned() {
            Ok(permit) => permit,
            Err(_) => {
                drop(stream);
                continue;
            }
        };
        let image = image.clone();
        tokio::spawn(async move {
            let _permit = permit;
            if let Err(err) = serve_connection(stream, image, idle_timeout, frame).await {
                eprintln!("[melsec] session ended: {err}");
            }
        });
    }
}

async fn sync_loop(image: MelsecImage) {
    let period = Duration::from_millis(100);
    let mut tick = tokio::time::interval(period);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tick.tick().await;
        image.sync_once();
    }
}

async fn serve_connection(
    mut stream: TcpStream,
    image: MelsecImage,
    idle_timeout: Duration,
    frame: MelsecFrame,
) -> Result<()> {
    let mut buf = Vec::with_capacity(256);
    let mut scratch = [0u8; 4096];
    loop {
        let n = match tokio::time::timeout(idle_timeout, stream.read(&mut scratch)).await {
            Ok(Ok(0)) | Err(_) => return Ok(()),
            Ok(Ok(n)) => n,
            Ok(Err(err)) => return Err(err.into()),
        };
        buf.extend_from_slice(&scratch[..n]);
        if buf.len() > MAX_BUFFER {
            return Err(anyhow!("melsec: frame buffer too large"));
        }
        loop {
            match parse_request(&buf) {
                Ok(None) => break,
                Err(_) => return Ok(()), // malformed stream: drop this session
                Ok(Some((used, req))) => {
                    buf.drain(..used);
                    let response = handle_request(&image, &req, frame);
                    stream.write_all(&response).await?;
                }
            }
        }
    }
}

fn handle_request(image: &MelsecImage, req: &Request, frame: MelsecFrame) -> Vec<u8> {
    if !frame.allows(req.frame) {
        return build_response(req, END_FORMAT, &[]);
    }
    match req.command {
        0x0401 => handle_read(image, req),
        0x1401 => handle_write(image, req),
        _ => build_response(req, END_FORMAT, &[]),
    }
}

fn handle_read(image: &MelsecImage, req: &Request) -> Vec<u8> {
    let (spec, used) = match parse_batch_spec(req.subcommand, &req.payload) {
        Ok(v) => v,
        Err(_) => return build_response(req, END_FORMAT, &[]),
    };
    if used > req.payload.len() || spec.points > max_points(spec.bit_unit) {
        return build_response(req, END_FORMAT, &[]);
    }
    if spec.bit_unit != spec.device.is_bit() {
        return build_response(req, END_FORMAT, &[]);
    }
    let result = if spec.bit_unit {
        image
            .read_bits(spec.device, spec.address, spec.points)
            .map(|bits| encode_bits(&bits))
    } else {
        image
            .read_words(spec.device, spec.address, spec.points)
            .map(|words| encode_words(&words))
    };
    match result {
        Ok(data) => build_response(req, END_OK, &data),
        Err(_) => build_response(req, END_ADDRESS, &[]),
    }
}

fn handle_write(image: &MelsecImage, req: &Request) -> Vec<u8> {
    let (spec, used) = match parse_batch_spec(req.subcommand, &req.payload) {
        Ok(v) => v,
        Err(_) => return build_response(req, END_FORMAT, &[]),
    };
    if used > req.payload.len() || spec.points > max_points(spec.bit_unit) {
        return build_response(req, END_FORMAT, &[]);
    }
    if spec.bit_unit != spec.device.is_bit() {
        return build_response(req, END_FORMAT, &[]);
    }
    let data = &req.payload[used..];
    let result = if spec.bit_unit {
        let expected = expected_bit_bytes(spec.points);
        if data.len() != expected {
            return build_response(req, END_FORMAT, &[]);
        }
        match decode_bits(data, spec.points as usize) {
            Some(bits) => image.write_bits(spec.device, spec.address, &bits),
            None => return build_response(req, END_FORMAT, &[]),
        }
    } else {
        let expected = spec.points as usize * 2;
        if data.len() != expected {
            return build_response(req, END_FORMAT, &[]);
        }
        match decode_words(data) {
            Some(words) => image.write_words(spec.device, spec.address, &words),
            None => return build_response(req, END_FORMAT, &[]),
        }
    };
    match result {
        Ok(()) => build_response(req, END_OK, &[]),
        Err(_) => build_response(req, END_ADDRESS, &[]),
    }
}

fn expected_bit_bytes(points: u16) -> usize {
    (points as usize).div_ceil(2)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::melsec::codec::WireFrame;
    use crate::melsec::config::{MelsecMap, MelsecWordOrder};
    use sim_core::value::Value;

    /// Plant with one word point, one bool point and a second bool so the
    /// packed-nibble encoding is exercised.
    fn state() -> Arc<SimulationState> {
        let dir = std::env::temp_dir().join(format!(
            "melsec-server-{}-{}",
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
plant: { id: melsec-server }
simulation: { tick_ms: 10, clock: virtual, epoch_ms: 0 }
rest: { enabled: false }
device_types:
  bench:
    variables:
      - { id: d, type: u16, kind: measurement, access: R, owner: source, default: 4660,
          source: { constant: { value: 4660 } } }
      - { id: m, type: bool, kind: control, access: RW, owner: client, default: true }
      - { id: m2, type: bool, kind: control, access: RW, owner: client, default: false }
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

    fn maps() -> Vec<MelsecMap> {
        serde_yaml::from_str(
            r#"
- { point: dev1.d, device: D, address: 100, type: u16 }
- { point: dev1.m, device: M, address: 10, type: bool }
- { point: dev1.m2, device: M, address: 20, type: bool }
"#,
        )
        .expect("maps")
    }

    fn image() -> MelsecImage {
        let image = MelsecImage::new(state(), maps(), MelsecWordOrder::LowHigh);
        image.sync_once();
        image
    }

    fn request(frame: WireFrame, command: u16, subcommand: u16, payload: Vec<u8>) -> Request {
        Request {
            frame,
            route: [0x00, 0xFF, 0xFF, 0x03, 0x00],
            command,
            subcommand,
            payload,
            serial: if frame == WireFrame::FourE { 0x1234 } else { 0 },
        }
    }

    fn end_code(response: &[u8], frame: WireFrame) -> u16 {
        let offset = match frame {
            WireFrame::ThreeE => 9,
            WireFrame::FourE => 13,
        };
        u16::from_le_bytes([response[offset], response[offset + 1]])
    }

    #[test]
    fn word_and_bit_reads() {
        let image = image();
        let req = request(
            WireFrame::ThreeE,
            0x0401,
            0x0000,
            vec![100, 0, 0, 0xA8, 1, 0],
        );
        let response = handle_request(&image, &req, MelsecFrame::Auto);
        assert_eq!(end_code(&response, WireFrame::ThreeE), END_OK);
        assert_eq!(&response[11..], &4660u16.to_le_bytes());

        let req = request(
            WireFrame::ThreeE,
            0x0401,
            0x0001,
            vec![10, 0, 0, 0x90, 3, 0],
        );
        let response = handle_request(&image, &req, MelsecFrame::Auto);
        assert_eq!(end_code(&response, WireFrame::ThreeE), END_OK);
        // M10 on, M11/M12 off: high nibble first, low nibble second.
        assert_eq!(&response[11..], &[0x10, 0x00]);
    }

    #[test]
    fn client_writes_land_in_the_model() {
        let state = state();
        let image = MelsecImage::new(state.clone(), maps(), MelsecWordOrder::LowHigh);
        image.sync_once();

        // Write D100 = 0x1234 and M10 = off.
        let req = request(
            WireFrame::ThreeE,
            0x1401,
            0x0000,
            vec![100, 0, 0, 0xA8, 1, 0, 0x34, 0x12],
        );
        let response = handle_request(&image, &req, MelsecFrame::Auto);
        assert_eq!(end_code(&response, WireFrame::ThreeE), END_OK);
        image.sync_once();
        assert_eq!(
            state.value("dev1", "d").map(|v| v.value),
            Some(Value::UInt(0x1234)),
            "the word write must reach the model"
        );

        let req = request(
            WireFrame::ThreeE,
            0x1401,
            0x0001,
            vec![10, 0, 0, 0x90, 1, 0, 0x00],
        );
        let response = handle_request(&image, &req, MelsecFrame::Auto);
        assert_eq!(end_code(&response, WireFrame::ThreeE), END_OK);
        // The image write-back is a poll: the next sync moves the model.
        image.sync_once();
        assert_eq!(
            state.value("dev1", "m").map(|v| v.value),
            Some(Value::Bool(false)),
            "the bit write must reach the model"
        );
    }

    #[test]
    fn rejects_out_of_range_and_unknown_commands() {
        let image = image();
        let req = request(
            WireFrame::ThreeE,
            0x0401,
            0x0000,
            vec![0xF4, 0x01, 0, 0xA8, 1, 0],
        );
        assert_eq!(
            end_code(
                &handle_request(&image, &req, MelsecFrame::Auto),
                WireFrame::ThreeE
            ),
            END_ADDRESS
        );

        let req = request(WireFrame::ThreeE, 0x0403, 0x0000, Vec::new());
        assert_eq!(
            end_code(
                &handle_request(&image, &req, MelsecFrame::Auto),
                WireFrame::ThreeE
            ),
            END_FORMAT
        );

        // 961 words exceeds the 960-word batch limit.
        let req = request(
            WireFrame::ThreeE,
            0x0401,
            0x0000,
            vec![100, 0, 0, 0xA8, 0xC1, 0x03],
        );
        assert_eq!(
            end_code(
                &handle_request(&image, &req, MelsecFrame::Auto),
                WireFrame::ThreeE
            ),
            END_FORMAT
        );

        // 7169 bits exceeds the 7168-bit batch limit.
        let req = request(
            WireFrame::ThreeE,
            0x0401,
            0x0001,
            vec![10, 0, 0, 0x90, 0x01, 0x1C],
        );
        assert_eq!(
            end_code(
                &handle_request(&image, &req, MelsecFrame::Auto),
                WireFrame::ThreeE
            ),
            END_FORMAT
        );
    }

    #[test]
    fn frame_restriction_applies_to_requests() {
        let image = image();
        let req = request(
            WireFrame::FourE,
            0x0401,
            0x0002,
            vec![100, 0, 0, 0, 0xA8, 0, 1, 0],
        );
        let response = handle_request(&image, &req, MelsecFrame::ThreeE);
        assert_eq!(end_code(&response, WireFrame::FourE), END_FORMAT);
        assert_eq!(response.len(), 15);
    }

    #[test]
    fn mappings_validator_catches_overlap_and_misplacement() {
        use crate::melsec::config::validate_maps;
        let error = validate_maps(&[
            serde_yaml::from_str::<MelsecMap>(
                "{ point: dev1.a, device: D, address: 0, type: u16 }",
            )
            .unwrap(),
            serde_yaml::from_str::<MelsecMap>(
                "{ point: dev1.b, device: D, address: 0, type: u16 }",
            )
            .unwrap(),
        ])
        .expect_err("overlap");
        assert!(error.contains("overlap"), "{error}");

        let error = validate_maps(&[serde_yaml::from_str::<MelsecMap>(
            "{ point: dev1.a, device: D, address: 0, type: bool }",
        )
        .unwrap()])
        .expect_err("bit device with word type");
        assert!(error.contains("is word"), "{error}");
    }
}
