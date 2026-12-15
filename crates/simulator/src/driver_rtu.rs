//! Modbus RTU slave over a serial line (T5.8).
//!
//! The RTU face is the same projection as the TCP face: it reads the shared
//! snapshot, routes writes through `SimulationState::write` with a
//! `WriteSource::Protocol` ack, and keeps no image of its own. Only framing
//! differs — address byte + PDU + CRC16 instead of MBAP + PDU — so function
//! codes are dispatched through `driver_modbus::dispatch_pdu` (D57).

use std::collections::BTreeSet;
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use serialport::{DataBits, FlowControl, Parity, SerialPort, StopBits};
use sim_core::modbus_map::ModbusMap;
use sim_core::model::Model;
use sim_core::transport::{parse_transport, validate_serial_bind, SerialLink, Transport};

use crate::driver::{
    DriverCtx, DriverError, DriverResult, DriverState, DriverStatus, ProtocolDriver,
};
use crate::driver_modbus::dispatch_pdu;
use crate::simulation::SimulationState;

/// Read timeout that doubles as the end-of-frame marker. 50 ms carries a full
/// RTU frame at 9600 baud or faster, and keeps back-to-back master requests
/// from being merged into one read.
const READ_TIMEOUT: Duration = Duration::from_millis(50);

/// CRC-16/Modbus: polynomial 0xA001 (reflected 0x8005), initial value 0xFFFF,
/// no final XOR, appended little-endian.
pub(crate) fn crc16(data: &[u8]) -> u16 {
    let mut crc: u16 = 0xFFFF;
    for &byte in data {
        crc ^= u16::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xA001
            } else {
                crc >> 1
            };
        }
    }
    crc
}

/// Wrap a PDU into an RTU frame: `[unit, pdu..., crc_lo, crc_hi]`.
fn frame(unit_id: u8, pdu: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(pdu.len() + 3);
    out.push(unit_id);
    out.extend_from_slice(pdu);
    out.extend_from_slice(&crc16(&out).to_le_bytes());
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Probe {
    Ready(usize),
    Incomplete,
    Invalid,
}

/// RTU frame length is a function of the function code: requests 1–6 are a
/// fixed 8 bytes (unit, func, 4 data, crc 2); bulk writes 15/16 carry a byte
/// count at offset 6. Any other function code cannot be a supported request,
/// and an over-long buffer that matches none of these shapes is unrecoverable
/// byte-stream drift, so the caller clears it and resynchronises.
fn probe(buffer: &[u8]) -> Probe {
    let Some(&function) = buffer.get(1) else {
        return Probe::Incomplete;
    };
    match function {
        1..=6 if buffer.len() < 8 => Probe::Incomplete,
        1..=6 => Probe::Ready(8),
        15 | 16 => {
            if buffer.len() < 7 {
                Probe::Incomplete
            } else {
                let total = 9 + usize::from(buffer[6]);
                if buffer.len() < total {
                    Probe::Incomplete
                } else {
                    Probe::Ready(total)
                }
            }
        }
        _ => Probe::Invalid,
    }
}

pub struct ModbusRtuServer {
    driver_id: String,
    port_path: String,
    link: SerialLink,
    map: Arc<ModbusMap>,
    units: BTreeSet<u8>,
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
    driver_state: DriverState,
    last_error: Option<String>,
    model_version: u64,
}

impl ModbusRtuServer {
    /// Resolve configuration only. The port is opened in `start`, so a driver
    /// that never runs cannot hold a serial device hostage, and `check` never
    /// touches the filesystem outside the project.
    pub fn bind(model: &Model, driver_id: &str) -> anyhow::Result<Self> {
        let cfg = model
            .drivers
            .get(driver_id)
            .ok_or_else(|| anyhow::anyhow!("unknown driver {driver_id:?}"))?;
        let (transport, link) =
            parse_transport(&cfg.options, &format!("/drivers/{driver_id}/options"))?;
        if transport != Transport::Rtu {
            anyhow::bail!("driver {driver_id:?} is not a modbus rtu instance");
        }
        let port_path = cfg
            .bind
            .clone()
            .ok_or_else(|| anyhow::anyhow!("modbus rtu driver {driver_id:?} has no bind"))?;
        validate_serial_bind(&port_path, &format!("/drivers/{driver_id}/bind"))?;
        let map = Arc::new(
            model
                .modbus_map(driver_id)
                .ok_or_else(|| anyhow::anyhow!("modbus projection {driver_id:?} missing"))?
                .clone(),
        );
        let units = map.points.iter().map(|point| point.unit_id).collect();
        Ok(Self {
            driver_id: driver_id.to_string(),
            port_path,
            link,
            map,
            units,
            stop: Arc::new(AtomicBool::new(false)),
            join: None,
            driver_state: DriverState::Stopped,
            last_error: None,
            model_version: model.model_version,
        })
    }

    /// The serial device path, which is what the driver reports as its address.
    pub fn bind_addr(&self) -> &str {
        &self.port_path
    }

    pub fn configured_bind(&self) -> &str {
        &self.port_path
    }

    pub fn link(&self) -> SerialLink {
        self.link
    }
}

impl ProtocolDriver for ModbusRtuServer {
    fn id(&self) -> &str {
        &self.driver_id
    }

    fn protocol(&self) -> &'static str {
        "modbus-rtu"
    }

    fn validate(&self, model: &Model) -> DriverResult<()> {
        model
            .modbus_map(&self.driver_id)
            .map(|_| ())
            .ok_or_else(|| {
                DriverError::Invalid(
                    self.driver_id.clone(),
                    "modbus projection missing".to_string(),
                )
            })
    }

    fn start(&mut self, ctx: DriverCtx) -> DriverResult<()> {
        if self.join.is_some() {
            return Err(DriverError::AlreadyRunning(self.driver_id.clone()));
        }
        let port = open_port(&self.port_path, &self.link).map_err(|error| {
            self.driver_state = DriverState::Failed;
            self.last_error = Some(error.to_string());
            DriverError::Io(self.driver_id.clone(), error.to_string())
        })?;
        self.stop = Arc::new(AtomicBool::new(false));
        self.driver_state = DriverState::Running;
        self.last_error = None;
        let map = self.map.clone();
        let units = self.units.clone();
        let stop = self.stop.clone();
        let driver_id = self.driver_id.clone();
        let state = ctx.state;
        self.join = Some(
            thread::Builder::new()
                .name(format!("modbus-rtu-{driver_id}"))
                .spawn(move || run(port, map, units, state, stop))
                .map_err(|error| DriverError::Io(driver_id, error.to_string()))?,
        );
        Ok(())
    }

    fn stop(&mut self) -> DriverResult<()> {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(join) = self.join.take() {
            // The worker owns the port, so joining is what releases the device
            // handle; a restart would otherwise fail to open it again.
            join.join().map_err(|_| {
                DriverError::Io(self.driver_id.clone(), "worker panicked".to_string())
            })?;
        }
        self.driver_state = DriverState::Stopped;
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
            id: self.driver_id.clone(),
            protocol: "modbus-rtu",
            enabled: true,
            state: self.driver_state,
            bind: Some(format!("{} {}", self.port_path, self.link.describe())),
            devices,
            points: self.map.points.len(),
            model_version: self.model_version,
            last_error: self.last_error.clone(),
        }
    }

    fn rebuild(&mut self, model: &Model, state: Arc<SimulationState>) -> DriverResult<()> {
        self.stop()?;
        self.map = Arc::new(
            model
                .modbus_map(&self.driver_id)
                .ok_or_else(|| {
                    DriverError::Invalid(
                        self.driver_id.clone(),
                        "modbus projection missing".to_string(),
                    )
                })?
                .clone(),
        );
        self.units = self.map.points.iter().map(|point| point.unit_id).collect();
        self.model_version = model.model_version;
        self.driver_state = DriverState::Stopped;
        self.start(DriverCtx { state })
    }
}

fn open_port(path: &str, link: &SerialLink) -> anyhow::Result<Box<dyn SerialPort>> {
    let mut port = serialport::new(path, link.baud)
        .timeout(READ_TIMEOUT)
        .open()
        .map_err(|error| anyhow::anyhow!("open serial {path}: {error}"))?;
    port.set_data_bits(match link.data_bits {
        5 => DataBits::Five,
        6 => DataBits::Six,
        7 => DataBits::Seven,
        _ => DataBits::Eight,
    })
    .map_err(|error| anyhow::anyhow!("set data_bits on {path}: {error}"))?;
    port.set_parity(match link.parity {
        sim_core::transport::SerialParity::None => Parity::None,
        sim_core::transport::SerialParity::Even => Parity::Even,
        sim_core::transport::SerialParity::Odd => Parity::Odd,
    })
    .map_err(|error| anyhow::anyhow!("set parity on {path}: {error}"))?;
    port.set_stop_bits(match link.stop_bits {
        2 => StopBits::Two,
        _ => StopBits::One,
    })
    .map_err(|error| anyhow::anyhow!("set stop_bits on {path}: {error}"))?;
    port.set_flow_control(FlowControl::None)
        .map_err(|error| anyhow::anyhow!("set flow control on {path}: {error}"))?;
    Ok(port)
}

fn run(
    mut port: Box<dyn SerialPort>,
    map: Arc<ModbusMap>,
    units: BTreeSet<u8>,
    state: Arc<SimulationState>,
    stop: Arc<AtomicBool>,
) {
    let mut buffer: Vec<u8> = Vec::with_capacity(256);
    let mut chunk = [0u8; 64];
    while !stop.load(Ordering::SeqCst) {
        match port.read(&mut chunk) {
            Ok(0) => {}
            Ok(read) => {
                buffer.extend_from_slice(&chunk[..read]);
                loop {
                    match probe(&buffer) {
                        Probe::Incomplete => break,
                        Probe::Invalid => {
                            buffer.clear();
                            break;
                        }
                        Probe::Ready(length) => {
                            let raw = split(&mut buffer, length);
                            // A bad CRC is dropped in silence: RTU has no
                            // negative acknowledgement for a frame the slave
                            // cannot trust, so the master simply times out.
                            let Some((unit_id, pdu)) = decode_rtu(&raw) else {
                                continue;
                            };
                            if !units.contains(&unit_id) {
                                continue;
                            }
                            let function = pdu.first().copied().unwrap_or(0);
                            let response = match dispatch_pdu(pdu, unit_id, &map, &state) {
                                Ok(pdu) => frame(unit_id, &pdu),
                                Err(code) => frame(unit_id, &[function | 0x80, code]),
                            };
                            if port.write_all(&response).is_err() || port.flush().is_err() {
                                return;
                            }
                        }
                    }
                }
                if buffer.len() > 512 {
                    buffer.clear();
                }
            }
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                ) =>
            {
                // The read timeout is also the inter-frame gap: a partial frame
                // left behind would desynchronise every later request.
                if !buffer.is_empty() && matches!(probe(&buffer), Probe::Incomplete) {
                    buffer.clear();
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return,
        }
    }
}

fn split(buffer: &mut Vec<u8>, length: usize) -> Vec<u8> {
    let frame = buffer[..length].to_vec();
    buffer.drain(..length);
    frame
}

fn decode_rtu(frame: &[u8]) -> Option<(u8, &[u8])> {
    if frame.len() < 4 {
        return None;
    }
    let (body, crc) = frame.split_at(frame.len() - 2);
    if u16::from_le_bytes([crc[0], crc[1]]) != crc16(body) {
        return None;
    }
    Some((body[0], &body[1..]))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Cross-checked against the independent `crc16` crate (State::<MODBUS>) on
    /// seven frames before being pinned here; the second vector is the example
    /// from the Modbus specification (MBAP-free request 11 03 00 6B 00 03 76 87).
    #[test]
    fn crc16_matches_the_modbus_check_vectors() {
        assert_eq!(crc16(&[0x01, 0x03, 0x00, 0x00, 0x00, 0x0A]), 0xCDC5);
        assert_eq!(crc16(&[0x11, 0x03, 0x00, 0x6B, 0x00, 0x03]), 0x8776);
        // Appended little-endian, which is what puts 76 87 on the wire.
        assert_eq!(
            crc16(&[0x11, 0x03, 0x00, 0x6B, 0x00, 0x03]).to_le_bytes(),
            [0x76, 0x87]
        );
    }

    #[test]
    fn frames_round_trip_through_crc() {
        let bytes = frame(0x01, &[0x03, 0x02, 0x00, 0x2A]);
        let (unit, pdu) = decode_rtu(&bytes).expect("valid frame");
        assert_eq!(unit, 0x01);
        assert_eq!(pdu, &[0x03, 0x02, 0x00, 0x2A]);

        let mut corrupted = bytes.clone();
        let last = corrupted.len() - 1;
        corrupted[last] ^= 0xFF;
        assert!(decode_rtu(&corrupted).is_none(), "bad CRC must be dropped");
    }

    #[test]
    fn probe_uses_function_code_lengths() {
        assert_eq!(probe(&[0x01, 0x03]), Probe::Incomplete);
        assert_eq!(
            probe(&[0x01, 0x03, 0x00, 0x00, 0x00, 0x0A, 0x00, 0x00]),
            Probe::Ready(8)
        );
        // FC16: 9 + byte count (4) = 13.
        let bulk = [1, 16, 0, 100, 0, 2, 4, 0, 1, 0, 2, 0, 0];
        assert_eq!(probe(&bulk), Probe::Ready(13));
        assert_eq!(probe(&bulk[..10]), Probe::Incomplete);
        // The function code sits at offset 1, so an unsupported one is decided
        // as soon as it is readable.
        assert_eq!(probe(&[1, 0x63]), Probe::Invalid);
    }
}
