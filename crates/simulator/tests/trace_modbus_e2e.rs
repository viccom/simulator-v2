//! LTM-7: Modbus TCP raw RX/TX trace at the actual socket boundary.

use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use sim_core::model::Model;
use simulator::driver::{DriverCtx, ProtocolDriver};
use simulator::driver_modbus::ModbusServer;
use simulator::observability::{LogQuery, Observability, TraceRegistry};
use simulator::simulation::SimulationHandle;

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "simulator-v2-trace-modbus-{}-{name}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn project(dir: &Path) -> PathBuf {
    let path = dir.join("plant.yaml");
    fs::write(
        &path,
        r#"
version: 1
plant: { id: trace-modbus }
simulation: { tick_ms: 10, clock: virtual, epoch_ms: 0 }
rest: { enabled: false }
device_types:
  bench:
    variables:
      - { id: value, type: u16, kind: measurement, access: R, owner: source, default: 7,
          source: { constant: { value: 7 } },
          bindings: { modbus: { kind: holding_register, address: 0 } } }
devices:
  - { id: dev1, type: bench, bindings: { modbus: { unit_id: 1 } } }
drivers:
  mb1:
    protocol: modbus
    bind: "127.0.0.1:0"
    devices: [dev1]
"#,
    )
    .unwrap();
    path
}

struct Harness {
    sim: SimulationHandle,
    server: ModbusServer,
    observability: Observability,
    trace: TraceRegistry,
    dir: PathBuf,
}

impl Harness {
    fn new(name: &str, active: bool) -> Self {
        let dir = temp_dir(name);
        let path = project(&dir);
        let model = Arc::new(Model::load(&path).unwrap());
        let sim = SimulationHandle::new(model.clone()).unwrap();
        let observability = Observability::new(64);
        let trace = TraceRegistry::new(observability.clone());
        sim.state().set_trace(trace.clone());
        if active {
            trace.activate_for("mb1", 60_000);
        }
        let mut server = ModbusServer::bind(&model, "mb1").unwrap();
        server.start(DriverCtx { state: sim.state() }).unwrap();
        Self {
            sim,
            server,
            observability,
            trace,
            dir,
        }
    }

    fn request(&self) -> ([u8; 12], Vec<u8>) {
        let request = [
            0x00, 0x01, 0x00, 0x00, 0x00, 0x06, 0x01, 0x03, 0x00, 0x00, 0x00, 0x01,
        ];
        let mut stream = TcpStream::connect(self.server.bind_addr()).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        stream.write_all(&request).unwrap();
        let mut header = [0u8; 7];
        stream.read_exact(&mut header).unwrap();
        let len = u16::from_be_bytes([header[4], header[5]]) as usize;
        let mut body = vec![0u8; len - 1];
        stream.read_exact(&mut body).unwrap();
        let mut response = header.to_vec();
        response.extend(body);
        (request, response)
    }

    fn packets(&self) -> Vec<simulator::observability::LogEntry> {
        self.observability.logs().query(
            LogQuery {
                target: Some("io_trace"),
                ..LogQuery::default()
            },
            64,
        )
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        let _ = self.server.stop();
        self.trace.clear();
        self.sim.stop();
        let _ = fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn ltm_modbus_trace_captures_fc3_rx_tx_exact_bytes() {
    let h = Harness::new("active", true);
    let (request, response) = h.request();
    std::thread::sleep(Duration::from_millis(80));
    let packets = h.packets();
    assert_eq!(packets.len(), 2, "{packets:#?}");
    let rx = packets
        .iter()
        .find(|entry| entry.fields.get("dir").map(String::as_str) == Some("rx"))
        .expect("rx packet");
    let tx = packets
        .iter()
        .find(|entry| entry.fields.get("dir").map(String::as_str) == Some("tx"))
        .expect("tx packet");
    assert_eq!(
        rx.fields.get("hex").map(String::as_str),
        Some("00 01 00 00 00 06 01 03 00 00 00 01")
    );
    assert_eq!(
        tx.fields.get("hex").map(String::as_str),
        Some("00 01 00 00 00 05 01 03 02 00 07")
    );
    assert_eq!(
        rx.fields.get("hex").unwrap().split_whitespace().count(),
        request.len()
    );
    assert_eq!(
        tx.fields.get("hex").unwrap().split_whitespace().count(),
        response.len()
    );
    assert_eq!(rx.fields.get("total_len").map(String::as_str), Some("12"));
    assert_eq!(
        tx.fields.get("total_len").map(String::as_str),
        Some(response.len().to_string().as_str())
    );
    assert_eq!(rx.fields.get("driver_id").map(String::as_str), Some("mb1"));
    assert!(rx.fields.get("peer").is_some());
    assert!(rx.fields.get("conn_id").is_some());
}

#[test]
fn ltm_modbus_trace_off_emits_no_packet() {
    let h = Harness::new("off", false);
    let _ = h.request();
    std::thread::sleep(Duration::from_millis(80));
    assert!(h.packets().is_empty(), "{:#?}", h.packets());
}
