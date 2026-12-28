//! S7-200 PPI slave lifecycle: the serial worker and the [`ProtocolDriver`]
//! adapter.
//!
//! Thread discipline is the IEC 101 face's, unchanged: the worker owns the port,
//! reads with [`crate::serial::READ_TIMEOUT`] so it keeps seeing the stop flag,
//! and drops the port itself on the way out — `stop` joins the worker, which is
//! what frees the device handle for the next start.
//!
//! Unlike [`crate::s7`], there is no vendor server to mount: PPI is a serial
//! link, so the whole dialogue (frames, PDUs, image) lives in this module and the
//! only thing borrowed from the rest of the tree is the shared
//! [`SimulationState`] read/write path. Values come from the model projection and
//! writes go back through `WriteSource::Protocol`, so this face holds no truth of
//! its own.

use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use sim_core::config::Protocol;
use sim_core::model::Model;
use sim_core::transport::{parse_transport, validate_serial_bind, SerialLink, Transport};

use crate::driver::{
    DriverCtx, DriverError, DriverResult, DriverState, DriverStatus, ProtocolDriver,
};
use crate::serial;
use crate::simulation::SimulationState;

use super::config::{validate_maps, PpiMap};
use super::session::{Reply, Session};
use super::store::Store;

/// Station address the slave answers when the config names none. The S7-200
/// factory default is 2, and every PPI client this project cross-checks against
/// assumes it.
const DEFAULT_STATION: u8 = 2;

pub struct S7PpiServer {
    driver_id: String,
    port_path: String,
    link: SerialLink,
    station: u8,
    scan: Duration,
    maps: Vec<PpiMap>,
    /// The mappings this instance actually projects (selected *and* enabled
    /// devices, D93). Kept beside the table so `status()` reports the live
    /// projection and disabling a device stays a switch, not a config rewrite.
    projected: std::collections::BTreeSet<String>,
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
    driver_state: DriverState,
    last_error: Option<String>,
    model_version: u64,
}

impl S7PpiServer {
    /// Resolve configuration only. The line opens in [`ProtocolDriver::start`], so
    /// `simulator check` never touches a serial device and a stopped driver
    /// cannot hold one.
    pub fn bind(model: &Model, driver_id: &str) -> anyhow::Result<Self> {
        let cfg = model
            .drivers
            .get(driver_id)
            .ok_or_else(|| anyhow::anyhow!("unknown driver {driver_id:?}"))?;
        if cfg.protocol != Protocol::S7Ppi {
            anyhow::bail!("driver {driver_id:?} is not s7ppi");
        }
        let (transport, link) = parse_transport(
            &cfg.options,
            &format!("/drivers/{driver_id}/options"),
            cfg.protocol,
        )?;
        if transport != Transport::Serial {
            anyhow::bail!("driver {driver_id:?} is not an s7ppi serial instance");
        }
        let port_path = cfg
            .bind
            .clone()
            .ok_or_else(|| anyhow::anyhow!("s7ppi driver {driver_id:?} has no bind"))?;
        validate_serial_bind(&port_path, &format!("/drivers/{driver_id}/bind"))?;
        let station = cfg
            .options
            .get("station")
            .map(|value| {
                value
                    .as_u64()
                    .and_then(|raw| u8::try_from(raw).ok())
                    .filter(|station| *station <= super::ppi::MAX_STATION)
                    .ok_or_else(|| {
                        anyhow::anyhow!(
                            "/drivers/{driver_id}/options/station must be 0..={}",
                            super::ppi::MAX_STATION
                        )
                    })
            })
            .transpose()?
            .unwrap_or(DEFAULT_STATION);
        let scan_ms = cfg
            .options
            .get("push_ms")
            .and_then(serde_yaml::Value::as_u64)
            .unwrap_or(200)
            .max(10);
        let maps: Vec<PpiMap> = cfg
            .options
            .get("mappings")
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("/drivers/{driver_id}/options/mappings is required"))
            .and_then(|value| {
                serde_yaml::from_value(value).map_err(|error| {
                    anyhow::anyhow!("/drivers/{driver_id}/options/mappings: {error}")
                })
            })?;
        validate_maps(&maps)
            .map_err(|error| anyhow::anyhow!("/drivers/{driver_id}/options/mappings: {error}"))?;
        // D93: this face never consulted the driver's device selection at all,
        // so a PPI slave could be made to serve any point in the plant.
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
        let projected = sim_core::validate::driver_point_scope(model, driver_id, cfg, &refs)
            .map_err(|error| anyhow::anyhow!("{error}"))?;
        Ok(Self {
            driver_id: driver_id.to_string(),
            port_path,
            link,
            station,
            scan: Duration::from_millis(scan_ms),
            maps,
            projected,
            stop: Arc::new(AtomicBool::new(false)),
            join: None,
            driver_state: DriverState::Stopped,
            last_error: None,
            model_version: model.model_version,
        })
    }

    /// The serial device path, which is what this driver reports as its address.
    #[must_use]
    pub fn bind_addr(&self) -> &str {
        &self.port_path
    }

    #[must_use]
    pub fn station(&self) -> u8 {
        self.station
    }

    #[must_use]
    pub fn link(&self) -> SerialLink {
        self.link
    }
}

impl ProtocolDriver for S7PpiServer {
    fn id(&self) -> &str {
        &self.driver_id
    }

    fn protocol(&self) -> &'static str {
        "s7ppi"
    }

    fn validate(&self, _model: &Model) -> DriverResult<()> {
        // Mappings were validated at bind time; PPI addresses do not depend on
        // the model version (same ruling as the s7 face).
        Ok(())
    }

    fn start(&mut self, ctx: DriverCtx) -> DriverResult<()> {
        if self.join.is_some() {
            return Err(DriverError::AlreadyRunning(self.driver_id.clone()));
        }
        let port = serial::open(&self.port_path, &self.link).map_err(|error| {
            tracing::error!(
                target: "simulator::driver",
                driver_id = self.driver_id.as_str(),
                protocol = "s7ppi",
                event = "server_error",
                error = %error,
                "s7ppi serial open failed"
            );
            self.driver_state = DriverState::Failed;
            self.last_error = Some(error.to_string());
            DriverError::Io(self.driver_id.clone(), error.to_string())
        })?;
        self.stop = Arc::new(AtomicBool::new(false));
        self.driver_state = DriverState::Running;
        self.last_error = None;
        let stop = self.stop.clone();
        let state = ctx.state;
        let session = Session::new(self.station);
        let mut store = Store::new(self.maps.clone(), state.clone());
        store.sync_once();
        let scan = self.scan;
        let driver_id = self.driver_id.clone();
        tracing::info!(
            target: "simulator::driver",
            driver_id = self.driver_id.as_str(),
            protocol = "s7ppi",
            event = "server_start",
            bind = %format!("{} {}", self.port_path, self.link.describe()),
            station = self.station,
            "s7ppi server started"
        );
        self.join = Some(
            thread::Builder::new()
                .name(format!("s7ppi-{driver_id}"))
                .spawn(move || run(port, session, store, state, stop, scan))
                .map_err(|error| DriverError::Io(driver_id, error.to_string()))?,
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
            protocol = "s7ppi",
            event = "server_stop",
            "s7ppi server stopped"
        );
        Ok(())
    }

    fn status(&self) -> DriverStatus {
        let devices = self
            .projected
            .iter()
            .filter_map(|point| point.split('.').next())
            .collect::<std::collections::BTreeSet<_>>()
            .len();
        DriverStatus {
            id: self.driver_id.clone(),
            protocol: "s7ppi",
            enabled: true,
            state: self.driver_state,
            bind: Some(format!(
                "{} {} station={}",
                self.port_path,
                self.link.describe(),
                self.station
            )),
            devices,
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

/// The worker: read the line, decode frames, hand each to the session, and write
/// whatever the session asks for. The model → image scan rides the same loop,
/// which is also what gives the stop flag a bounded check.
fn run(
    mut port: Box<dyn serialport::SerialPort>,
    mut session: Session,
    mut store: Store,
    state: Arc<SimulationState>,
    stop: Arc<AtomicBool>,
    scan: Duration,
) {
    let mut buffer: Vec<u8> = Vec::with_capacity(256);
    let mut chunk = [0u8; 512];
    let mut next_scan = Instant::now();
    loop {
        if stop.load(Ordering::SeqCst) {
            break;
        }
        match serial::read(port.as_mut(), &mut chunk) {
            Err(_) => break,
            Ok(serial::LineRead::Bytes(read)) => {
                buffer.extend_from_slice(&chunk[..read]);
                let mut wrote = false;
                // Drain every complete frame now buffered. Each one's `E5` or
                // reply goes out before the next frame is decoded, so the
                // slave's answers stay ordered relative to the master's requests.
                loop {
                    let frame = match super::ppi::take_next_frame(&mut buffer) {
                        super::ppi::Take::Frame(frame) => frame,
                        super::ppi::Take::Resync => continue,
                        super::ppi::Take::Incomplete => break,
                    };
                    let bytes = match session.handle(frame, &mut store) {
                        (Reply::Ack, _) => vec![super::ppi::SC],
                        (Reply::Frame(frame), _) => frame,
                        // Not for us, or a poll with nothing buffered: real PPI
                        // slaves stay quiet and let the master time out.
                        (Reply::Silent, _) => continue,
                    };
                    if port.write_all(&bytes).is_err() {
                        return;
                    }
                    wrote = true;
                }
                if wrote && port.flush().is_err() {
                    return;
                }
            }
            Ok(serial::LineRead::Idle) => {}
        }
        let now = Instant::now();
        if now >= next_scan {
            store.sync_once();
            store.set_last_sync_model_version(state.model_version());
            next_scan = now + scan;
        }
    }
    // Dropping the port here is what releases the device for the next start.
}
