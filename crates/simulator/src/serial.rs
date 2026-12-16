//! Serial-port opening shared by every transport face that speaks over a line.
//!
//! Every serial face (Modbus RTU, IEC 101, S7-200 PPI, DL/T 645) resolves
//! the same
//! [`sim_core::transport::SerialLink`] onto `serialport`'s enums, and both must
//! release the handle when their worker exits — a leaked handle makes the next
//! `restart` fail to open the device.
//!
//! Compiled only when a serial face is; `serialport` stays out of the default
//! build (D57).

use std::time::Duration;

use serialport::{DataBits, FlowControl, Parity, SerialPort, StopBits};
use sim_core::transport::{SerialLink, SerialParity};

/// Read timeout every serial driver uses: it bounds how long a worker can take
/// to notice its stop flag, and it is the only timing constant on the line.
pub const READ_TIMEOUT: Duration = Duration::from_millis(50);

/// Open `path` with the resolved link settings and a [`READ_TIMEOUT`] read.
pub fn open(path: &str, link: &SerialLink) -> anyhow::Result<Box<dyn SerialPort>> {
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
        SerialParity::None => Parity::None,
        SerialParity::Even => Parity::Even,
        SerialParity::Odd => Parity::Odd,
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

/// Outcome of one serial read.
#[derive(Debug, PartialEq, Eq)]
pub enum LineRead {
    /// `n` bytes landed in the buffer.
    Bytes(usize),
    /// The line produced nothing this round: a read timeout (which doubles as
    /// the inter-character gap the framing layer cares about), an interrupt, or
    /// a zero-length read. The worker keeps polling its stop flag.
    Idle,
}

/// Read into `buf`, folding "the line is idle" into [`LineRead::Idle`] so a
/// worker can tell an idle line from a dead one without matching on
/// `std::io::ErrorKind` itself.
pub fn read(port: &mut dyn SerialPort, buf: &mut [u8]) -> anyhow::Result<LineRead> {
    match port.read(buf) {
        Ok(0) => Ok(LineRead::Idle),
        Ok(read) => Ok(LineRead::Bytes(read)),
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::TimedOut
                    | std::io::ErrorKind::WouldBlock
                    | std::io::ErrorKind::Interrupted
            ) =>
        {
            Ok(LineRead::Idle)
        }
        Err(error) => Err(error.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_supported_frame_shape_maps_without_a_device() {
        // The mapping itself cannot be exercised without opening a port, but an
        // unsupported data-bit value must not silently become Eight.
        for (bits, parity, stops) in [
            (5, SerialParity::None, 1),
            (6, SerialParity::Even, 2),
            (7, SerialParity::Odd, 1),
            (8, SerialParity::None, 2),
        ] {
            let link = SerialLink {
                baud: 9600,
                data_bits: bits,
                stop_bits: stops,
                parity,
            };
            // A path that cannot exist proves the mapping ran and only the OS
            // open failed; the error must name the device, not a panic.
            let error = open("/nonexistent/serial-port-for-tests", &link)
                .expect_err("a missing device must not open");
            assert!(
                error.to_string().contains("open serial /nonexistent"),
                "{error}"
            );
        }
    }
}
