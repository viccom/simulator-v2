//! LTM-8: IEC104 raw trace at the reader/writer boundary.

use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use sim_core::model::Model;
use simulator::driver::{DriverCtx, ProtocolDriver};
use simulator::iec104::{asdu, link, Iec104Server};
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

/// Pop one APDU, or `None` when the link is quiet (read timeout) or closed.
fn read_apdu_or_quiet(stream: &mut TcpStream) -> Option<Vec<u8>> {
    let mut head = [0u8; 2];
    if stream.read_exact(&mut head).is_err() {
        return None;
    }
    let len = usize::from(head[1]) + 2;
    let mut frame = vec![0u8; len];
    frame[..2].copy_from_slice(&head);
    if stream.read_exact(&mut frame[2..]).is_err() {
        return None;
    }
    Some(frame)
}

fn connect(addr: &str) -> TcpStream {
    let stream = TcpStream::connect(addr).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    stream
}

/// Open the link on `stream` with STARTDT act/con and return both APDUs.
fn handshake(stream: &mut TcpStream) -> ([u8; 6], Vec<u8>) {
    let request = link::build_u(link::UKind::StartDtAct);
    stream.write_all(&request).unwrap();
    let response = read_apdu_or_quiet(stream).expect("the slave must answer STARTDT");
    (request, response)
}

/// Split a traced byte stream back into APDUs. The trace dumps at the socket
/// read/write boundary, so one dump can carry several APDUs (coalesced writes)
/// and re-splitting is the only way to compare against the wire honestly.
fn split_apdus(bytes: &[u8]) -> Vec<Vec<u8>> {
    let mut buf = bytes.to_vec();
    let mut out = Vec::new();
    while let Some(apdu) = link::take_next_apdu(&mut buf) {
        out.push(apdu);
    }
    out
}

fn hex_of(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|byte| format!("{byte:02X}"))
        .collect::<Vec<_>>()
        .join(" ")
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

    /// One connection carrying a full session: STARTDT handshake, then a general
    /// interrogation I-frame, then the slave's answer stream. The GI is what
    /// makes this an *I-frame* trace case — a bare STARTDT only exercises the
    /// U-frame path — and both halves must share the connection because the
    /// slave ignores I-frames until the link is started.
    ///
    /// Returns the interrogation APDU and every APDU the slave sent back.
    fn interrogate(&self) -> (Vec<u8>, Vec<Vec<u8>>) {
        let mut stream = connect(self.server.bind_addr());
        let (_, confirm) = handshake(&mut stream);
        assert_eq!(
            link::parse_apci(&confirm),
            Ok(link::FrameType::U(link::UKind::StartDtCon)),
            "STARTDT must be confirmed before the interrogation: {confirm:02X?}"
        );
        // C_IC_NA_1 (100) / QOI=20 (station interrogation), COT=activation.
        let mut gi = vec![
            0x68,
            0,
            0,
            0,
            0,
            0,
            asdu::TI_C_IC,
            1,
            asdu::COT_ACTIVATION,
            0,
        ];
        gi.extend_from_slice(&1u16.to_le_bytes());
        gi.push(20);
        gi[1] = (gi.len() - 2) as u8;
        let gi = link::stamp_and_finish(&mut link::SeqState::default(), gi);
        stream.write_all(&gi).unwrap();
        // Drain until quiet: ActCon, the monitor stream and ACTTERM all follow.
        // The STARTDT confirm is part of the session's TX stream, so it counts
        // towards "everything the slave sent on this connection".
        let mut responses = vec![confirm];
        while let Some(frame) = read_apdu_or_quiet(&mut stream) {
            responses.push(frame);
        }
        (gi, responses)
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
    let (gi, responses) = h.interrogate();
    tokio::time::sleep(Duration::from_millis(80)).await;
    let packets = h.packets();

    // The ring answers newest-first; the wire is oldest-first, so restore
    // capture order before reassembling the byte stream.
    let stream_of = |dir: &str| -> Vec<u8> {
        packets
            .iter()
            .rev()
            .filter(|entry| entry.fields.get("dir").map(String::as_str) == Some(dir))
            .flat_map(|entry| {
                entry
                    .fields
                    .get("hex")
                    .map(|hex| {
                        hex.split_whitespace()
                            .map(|byte| u8::from_str_radix(byte, 16).unwrap())
                            .collect::<Vec<u8>>()
                    })
                    .unwrap_or_default()
            })
            .collect()
    };

    // RX: the master sent exactly two APDUs on this connection — the STARTDT
    // U-frame and the interrogation I-frame. Asserting the reassembled stream
    // (not per-dump equality) is what keeps this honest about write coalescing.
    let startdt = link::build_u(link::UKind::StartDtAct).to_vec();
    assert_eq!(
        split_apdus(&stream_of("rx")),
        vec![startdt.clone(), gi.clone()],
        "the trace must capture the U-frame *and* the I-frame the master sent"
    );

    // TX: the slave's answer stream, byte-for-byte. This is the part the old
    // STARTDT-only case never covered — numbered I-frames leaving the slave.
    let traced_tx = split_apdus(&stream_of("tx"));
    assert_eq!(
        traced_tx, responses,
        "every APDU the slave sent must be traced, and only what it sent"
    );
    let i_frames = traced_tx
        .iter()
        .filter(|apdu| matches!(link::parse_apci(apdu), Ok(link::FrameType::I { .. })))
        .count();
    assert!(
        i_frames > 0,
        "the trace must capture numbered I-frames, not only U/S frames: {}",
        traced_tx
            .iter()
            .map(|apdu| hex_of(apdu))
            .collect::<Vec<_>>()
            .join(" | ")
    );
    assert!(packets.iter().all(|entry| {
        entry.fields.get("driver_id").map(String::as_str) == Some("iec1")
            && entry.fields.contains_key("peer")
    }));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ltm_iec104_trace_off_emits_no_packet() {
    let h = Harness::new("off", false).await;
    let _ = h.interrogate();
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert!(h.packets().is_empty());
}
