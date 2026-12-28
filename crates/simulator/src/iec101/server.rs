//! IEC 60870-5-101 unbalanced slave lifecycle: the serial worker and the
//! [`ProtocolDriver`] adapter.
//!
//! All protocol decisions live in [`crate::iec101::session`]; this file only
//! opens the line, moves bytes, and reports status. Values come from the shared
//! snapshot and writes go through `SimulationState::write` with a
//! `WriteSource::Protocol` ack, so the 101 face holds no truth of its own.
//!
//! Thread discipline matches the Modbus RTU face: the worker owns the port,
//! reads with a 50 ms timeout so it keeps seeing the stop flag, and drops the
//! port itself on the way out. `stop` joins the worker, which is what releases
//! the device handle — a leaked handle makes the next start fail to open it.
//!
//! Unlike 104, an unbalanced slave is never idle-timeout driven: link timeouts
//! are the master's job, so the only cadence here is the change scan.

use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serialport::SerialPort;
use sim_core::config::Protocol;
use sim_core::iec101_map::Iec101Map;
use sim_core::model::Model;
use sim_core::transport::{parse_transport, validate_serial_bind, SerialLink, Transport};

use crate::driver::{
    DriverCtx, DriverError, DriverResult, DriverState, DriverStatus, ProtocolDriver,
};
use crate::iec101::ft12;
use crate::iec101::session::Session;
use crate::serial;
use crate::simulation::SimulationState;

/// FT1.2 link address used when the driver does not name one.
const DEFAULT_LINK_ADDR: u8 = 1;
/// The 101 broadcast link address. A slave answering *as* 0xFF would reply to
/// every broadcast frame on the wire, so configuring it is refused (same ruling
/// as v1).
const BROADCAST_LINK_ADDR: u8 = 0xFF;

pub struct Iec101Server {
    driver_id: String,
    port_path: String,
    link: SerialLink,
    link_addr: u8,
    scan: Duration,
    map: Arc<Iec101Map>,
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
    driver_state: DriverState,
    last_error: Option<String>,
    model_version: u64,
}

impl Iec101Server {
    /// Resolve configuration only. The line is opened in [`ProtocolDriver::start`],
    /// so a driver that never runs cannot hold a serial device, and
    /// `simulator check` never touches anything outside the project.
    pub fn bind(model: &Model, driver_id: &str) -> anyhow::Result<Self> {
        let cfg = model
            .drivers
            .get(driver_id)
            .ok_or_else(|| anyhow::anyhow!("unknown driver {driver_id:?}"))?;
        if cfg.protocol != Protocol::Iec101 {
            anyhow::bail!("driver {driver_id:?} is not iec101");
        }
        let (transport, link) = parse_transport(
            &cfg.options,
            &format!("/drivers/{driver_id}/options"),
            cfg.protocol,
        )?;
        if transport != Transport::Serial {
            anyhow::bail!("driver {driver_id:?} is not an iec101 serial instance");
        }
        let port_path = cfg
            .bind
            .clone()
            .ok_or_else(|| anyhow::anyhow!("iec101 driver {driver_id:?} has no bind"))?;
        validate_serial_bind(&port_path, &format!("/drivers/{driver_id}/bind"))?;
        let link_addr = cfg
            .options
            .get("link_addr")
            .map(|value| {
                value
                    .as_u64()
                    .and_then(|raw| u8::try_from(raw).ok())
                    .ok_or_else(|| {
                        anyhow::anyhow!("/drivers/{driver_id}/options/link_addr must be 0..=254")
                    })
            })
            .transpose()?
            .unwrap_or(DEFAULT_LINK_ADDR);
        if link_addr == BROADCAST_LINK_ADDR {
            anyhow::bail!(
                "/drivers/{driver_id}/options/link_addr must not be 255 \
                 (the FT1.2 broadcast address; a slave cannot be the broadcast)"
            );
        }
        let scan_ms = cfg
            .options
            .get("push_ms")
            .and_then(serde_yaml::Value::as_u64)
            .unwrap_or(200)
            .max(10);
        let map = Arc::new(
            model
                .iec101_map(driver_id)
                .ok_or_else(|| anyhow::anyhow!("iec101 projection {driver_id:?} missing"))?
                .clone(),
        );
        Ok(Self {
            driver_id: driver_id.to_string(),
            port_path,
            link,
            link_addr,
            scan: Duration::from_millis(scan_ms),
            map,
            stop: Arc::new(AtomicBool::new(false)),
            join: None,
            driver_state: DriverState::Stopped,
            last_error: None,
            model_version: model.model_version,
        })
    }

    /// The serial device path, which is what this driver reports as its address.
    pub fn bind_addr(&self) -> &str {
        &self.port_path
    }

    pub fn configured_bind(&self) -> &str {
        &self.port_path
    }

    pub fn link(&self) -> SerialLink {
        self.link
    }

    pub fn link_addr(&self) -> u8 {
        self.link_addr
    }
}

impl ProtocolDriver for Iec101Server {
    fn id(&self) -> &str {
        &self.driver_id
    }

    fn protocol(&self) -> &'static str {
        "iec101"
    }

    fn validate(&self, model: &Model) -> DriverResult<()> {
        model
            .iec101_map(&self.driver_id)
            .map(|_| ())
            .ok_or_else(|| {
                DriverError::Invalid(
                    self.driver_id.clone(),
                    "iec101 projection missing".to_string(),
                )
            })
    }

    fn start(&mut self, ctx: DriverCtx) -> DriverResult<()> {
        if self.join.is_some() {
            return Err(DriverError::AlreadyRunning(self.driver_id.clone()));
        }
        let port = serial::open(&self.port_path, &self.link).map_err(|error| {
            tracing::error!(
                target: "simulator::driver",
                driver_id = self.driver_id.as_str(),
                protocol = "iec101",
                event = "server_error",
                error = %error,
                "iec101 serial open failed"
            );
            self.driver_state = DriverState::Failed;
            self.last_error = Some(error.to_string());
            DriverError::Io(self.driver_id.clone(), error.to_string())
        })?;
        self.stop = Arc::new(AtomicBool::new(false));
        self.driver_state = DriverState::Running;
        self.last_error = None;
        let map = self.map.clone();
        let stop = self.stop.clone();
        let state = ctx.state;
        let session = Session::new(self.link_addr, &map);
        let scan = self.scan;
        let driver_id = self.driver_id.clone();
        self.join = Some(
            thread::Builder::new()
                .name(format!("iec101-{driver_id}"))
                .spawn(move || run(port, map, session, state, stop, scan))
                .map_err(|error| DriverError::Io(driver_id, error.to_string()))?,
        );
        tracing::info!(
            target: "simulator::driver",
            driver_id = self.driver_id.as_str(),
            protocol = "iec101",
            event = "server_start",
            bind = %format!("{} {}", self.port_path, self.link.describe()),
            "iec101 server started"
        );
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
            protocol = "iec101",
            event = "server_stop",
            "iec101 server stopped"
        );
        Ok(())
    }

    fn status(&self) -> DriverStatus {
        let devices = self
            .map
            .points
            .iter()
            .map(|point| point.device.as_str())
            .collect::<std::collections::BTreeSet<_>>()
            .len();
        DriverStatus {
            id: self.driver_id.clone(),
            protocol: "iec101",
            enabled: true,
            state: self.driver_state,
            bind: Some(format!(
                "{} {} link_addr={}",
                self.port_path,
                self.link.describe(),
                self.link_addr
            )),
            devices,
            points: self.map.points.len(),
            model_version: self.model_version,
            trace_kind: crate::observability::TraceKind::None,
            last_error: self.last_error.clone(),
        }
    }

    fn rebuild(&mut self, model: &Model, state: Arc<SimulationState>) -> DriverResult<()> {
        self.stop()?;
        self.map = Arc::new(
            model
                .iec101_map(&self.driver_id)
                .ok_or_else(|| {
                    DriverError::Invalid(
                        self.driver_id.clone(),
                        "iec101 projection missing".to_string(),
                    )
                })?
                .clone(),
        );
        self.model_version = model.model_version;
        self.driver_state = DriverState::Stopped;
        self.start(DriverCtx { state })
    }
}

fn run(
    mut port: Box<dyn SerialPort>,
    map: Arc<Iec101Map>,
    mut session: Session,
    state: Arc<SimulationState>,
    stop: Arc<AtomicBool>,
    scan: Duration,
) {
    let mut buffer: Vec<u8> = Vec::with_capacity(256);
    let mut chunk = [0u8; 256];
    let mut next_scan = Instant::now();
    loop {
        if stop.load(Ordering::SeqCst) {
            break;
        }
        match serial::read(port.as_mut(), &mut chunk) {
            Err(_) => break,
            Ok(serial::LineRead::Bytes(read)) => {
                buffer.extend_from_slice(&chunk[..read]);
                // Drain every complete frame now buffered; each frame's replies
                // go out before the next frame is decoded.
                let mut wrote = false;
                while let Some(frame) = ft12::take_next_frame(&mut buffer) {
                    for reply in session.handle_frame(frame, &map, &state) {
                        if port.write_all(&reply).is_err() {
                            return;
                        }
                        wrote = true;
                    }
                }
                if wrote && port.flush().is_err() {
                    return;
                }
            }
            Ok(serial::LineRead::Idle) => {}
        }
        let now = Instant::now();
        if now >= next_scan {
            session.scan_changes(&map, &state, state.model_version());
            next_scan = now + scan;
        }
    }
    // The worker drops the port on its way out, so by the time `stop` joins it
    // the device handle is free for the next start.
}
