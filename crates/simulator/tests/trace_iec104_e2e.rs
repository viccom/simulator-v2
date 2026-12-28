//! LTM-8: IEC104 raw trace at the reader/writer boundary.

use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use sim_core::model::Model;
use simulator::driver::{DriverCtx, ProtocolDriver};
use simulator::iec104::{link, Iec104Server};
use simulator::observability::{LogQuery, Observability, TraceRegistry};
use simulator::SimulationHandle;

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "simulator-v2-trace-iec104-{}-{name}",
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
plant: { id: trace-iec104 }
simulation: { tick_ms: 20, clock: virtual, epoch_ms: 0 }
rest: { enabled: false }
device_types:
  bench:
    variables:
      - { id: toggle, type: bool, kind: measurement, access: R, owner: source, default: true,
          source: { constant: { value: true } },
          bindings: { iec104: { ioa: 1, asdu_type: m_sp_na_1 } } }
devices:
  - { id: dev1, type: bench, bindings: { iec104: { ca: 1, ioa_base: 1 } } }
drivers:
  iec1:
    protocol: iec104
    bind: "127.0.0.1:0"
    devices: [dev1]
    options: { push_ms: 1000, max_connections: 2 }
"#,
    )
    .unwrap();
    path
}

struct Harness {
    sim: SimulationHandle,
    server: Iec104Server,
    observability: Observability,
    trace: TraceRegistry,
    dir: PathBuf,
}

impl Harness {
    async fn new(name: &str, active: bool) -> Self {
        let dir = temp_dir(name);
        let path = project(&dir);
        let model = Arc::new(Model::load(&path).unwrap());
        let sim = SimulationHandle::new(model.clone()).unwrap();
        let observability = Observability::new(64);
        let trace = TraceRegistry::new(observability.clone());
        sim.state().set_trace(trace.clone());
        if active {
            trace.activate_for("iec1", 60_000);
        }
        let mut server = Iec104Server::bind(&model, "iec1").unwrap();
        server.start(DriverCtx { state: sim.state() }).unwrap();
        tokio::time::sleep(Duration::from_millis(120)).await;
        Self {
            sim,
            server,
            observability,
            trace,
            dir,
        }
    }

    fn startdt(&self) -> ([u8; 6], Vec<u8>) {
        let request = link::build_u(link::UKind::StartDtAct);
        let mut stream = TcpStream::connect(self.server.bind_addr()).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        stream.write_all(&request).unwrap();
        let mut head = [0u8; 2];
        stream.read_exact(&mut head).unwrap();
        let len = usize::from(head[1]) + 2;
        let mut response = vec![0u8; len];
        response[..2].copy_from_slice(&head);
        stream.read_exact(&mut response[2..]).unwrap();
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ltm_iec104_trace_captures_startdt_and_i_frame() {
    let h = Harness::new("active", true).await;
    let (request, response) = h.startdt();
    tokio::time::sleep(Duration::from_millis(80)).await;
    let packets = h.packets();
    assert!(
        packets.iter().any(|entry| {
            entry.fields.get("dir").map(String::as_str) == Some("rx")
                && entry.fields.get("hex").map(String::as_str)
                    == Some(
                        &link::build_u(link::UKind::StartDtAct)
                            .iter()
                            .map(|b| format!("{b:02X}"))
                            .collect::<Vec<_>>()
                            .join(" "),
                    )
        }),
        "{packets:#?}"
    );
    assert!(
        packets.iter().any(|entry| {
            entry.fields.get("dir").map(String::as_str) == Some("tx")
                && entry.fields.get("total_len").map(String::as_str)
                    == Some(&response.len().to_string())
        }),
        "{packets:#?}"
    );
    assert_eq!(request.len(), 6);
    assert_eq!(response.len(), 6);
    assert!(packets
        .iter()
        .all(|entry| { entry.fields.get("driver_id").map(String::as_str) == Some("iec1") }));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ltm_iec104_trace_off_emits_no_packet() {
    let h = Harness::new("off", false).await;
    let _ = h.startdt();
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert!(h.packets().is_empty());
}
