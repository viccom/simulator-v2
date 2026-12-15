//! T6.4: non-numeric projection and SQ packing on the IEC104 face.
//!
//! The master side here speaks raw APDUs on purpose: SQ is a wire-shape
//! property (`VSQ` bit 7 + one IOA for N elements), so the assertion has to
//! look at the bytes rather than at a client library's decoded objects.

use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use sim_core::model::Model;
use sim_core::value::Value;
use sim_core::write::WriteSource;
use simulator::driver::{DriverCtx, ProtocolDriver};
use simulator::iec104::Iec104Server;
use simulator::iec104::{asdu, link};
use simulator::SimulationHandle;

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "simulator-v2-iec104-types-{}-{name}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_project(dir: &Path) -> PathBuf {
    fs::write(
        dir.join("types.lua"),
        r#"
function on_tick(ctx, dt)
  ctx:set("p1", 1.0)
  ctx:set("p2", 2.0)
  ctx:set("p3", 3.0)
  ctx:set("p4", 4.0)
  ctx:set("gap", 15.0)
  ctx:set("far", 20.0)
end
"#,
    )
    .unwrap();
    let path = dir.join("plant.yaml");
    fs::write(
        &path,
        r#"
version: 1
plant: { id: iec104-types }
simulation: { tick_ms: 20, clock: real, epoch_ms: 0 }
scripts_root: "."
rest: { enabled: false }
device_types:
  bench:
    default_script: types.lua
    variables:
      - { id: p1, type: f32, kind: measurement, access: R, owner: script,
          bindings: { iec104: { ioa: 10, asdu_type: m_me_nc_1 } } }
      - { id: p2, type: f32, kind: measurement, access: R, owner: script,
          bindings: { iec104: { ioa: 11, asdu_type: m_me_nc_1 } } }
      - { id: p3, type: f32, kind: measurement, access: R, owner: script,
          bindings: { iec104: { ioa: 12, asdu_type: m_me_nc_1 } } }
      - { id: p4, type: f32, kind: measurement, access: R, owner: script,
          bindings: { iec104: { ioa: 13, asdu_type: m_me_nc_1 } } }
      - { id: gap, type: f32, kind: measurement, access: R, owner: script,
          bindings: { iec104: { ioa: 15, asdu_type: m_me_nc_1 } } }
      - { id: far, type: f32, kind: measurement, access: R, owner: script,
          bindings: { iec104: { ioa: 20, asdu_type: m_me_nc_1 } } }
      - { id: blob, type: bytes, kind: measurement, access: RW, owner: client,
          bindings: { iec104: { ioa: 40 } } }
devices:
  - { id: dev1, type: bench, bindings: { iec104: { ca: 1, ioa_base: 1 } } }
drivers:
  iec1:
    protocol: iec104
    bind: "127.0.0.1:0"
    devices: [dev1]
    options: { push_ms: 40, max_connections: 4 }
"#,
    )
    .unwrap();
    path
}

struct Harness {
    sim: SimulationHandle,
    server: Iec104Server,
    addr: String,
    dir: PathBuf,
}

impl Harness {
    async fn new(name: &str, blob: Option<Vec<u8>>) -> Self {
        let dir = temp_dir(name);
        let path = write_project(&dir);
        let model = Arc::new(Model::load(&path).unwrap());
        let sim = SimulationHandle::new(model.clone()).unwrap();
        let mut server = Iec104Server::bind(&model, "iec1").unwrap();
        let addr = server.bind_addr().to_string();
        server.start(DriverCtx { state: sim.state() }).unwrap();
        if let Some(bytes) = blob {
            sim.state()
                .write("dev1", "blob", Value::Bytes(bytes), WriteSource::Rest)
                .expect("client-owned bytes accept a write");
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
        Self {
            sim,
            server,
            addr,
            dir,
        }
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        let _ = self.server.stop();
        self.sim.stop();
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn connect(addr: &str) -> TcpStream {
    let stream = TcpStream::connect(addr).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    stream
}

fn send(stream: &mut TcpStream, frame: &[u8]) {
    stream.write_all(frame).unwrap();
}

/// Read one APDU and acknowledge every I-frame, keeping the k window open.
fn recv(stream: &mut TcpStream, sequence: &mut link::SeqState) -> Vec<u8> {
    let mut head = [0u8; 2];
    stream.read_exact(&mut head).unwrap();
    let len = usize::from(head[1]) + 2;
    let mut frame = vec![0u8; len];
    frame[..2].copy_from_slice(&head);
    stream.read_exact(&mut frame[2..]).unwrap();
    if let Ok(link::FrameType::I { send_seq, .. }) = link::parse_apci(&frame) {
        sequence.rsn = send_seq.wrapping_mul(2).wrapping_add(2);
        send(stream, &link::build_s(sequence.rsn));
    }
    frame
}

fn start_dt(stream: &mut TcpStream, sequence: &mut link::SeqState) {
    send(stream, &link::build_u(link::UKind::StartDtAct));
    let response = recv(stream, sequence);
    assert_eq!(
        link::parse_apci(&response),
        Ok(link::FrameType::U(link::UKind::StartDtCon))
    );
}

fn gi_frame(sequence: &mut link::SeqState, ca: u16) -> Vec<u8> {
    let mut frame = vec![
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
    frame.extend_from_slice(&ca.to_le_bytes());
    frame.extend_from_slice(&[0, 0, 0, 20]);
    frame[1] = (frame.len() - 2) as u8;
    link::stamp_and_finish(sequence, frame)
}

fn peeled(frame: &[u8]) -> Option<asdu::CmdPeel> {
    match link::parse_apci(frame) {
        Ok(link::FrameType::I { .. }) => asdu::peel(frame).ok(),
        _ => None,
    }
}

fn ioa_of(peeled: &asdu::CmdPeel) -> Option<u32> {
    (peeled.body.len() >= 3)
        .then(|| u32::from_le_bytes([peeled.body[0], peeled.body[1], peeled.body[2], 0]))
}

fn object_count(peeled: &asdu::CmdPeel) -> usize {
    usize::from(peeled.vsq & 0x7F)
}

fn is_sequence(peeled: &asdu::CmdPeel) -> bool {
    peeled.vsq & 0x80 != 0
}

/// Decode N short-float elements (4-byte R32 + QDS) that follow the first IOA.
fn floats_after_ioa(peeled: &asdu::CmdPeel) -> Vec<(f32, u8)> {
    let body = &peeled.body[3..];
    body.chunks_exact(5)
        .map(|chunk| {
            (
                f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]),
                chunk[4],
            )
        })
        .collect()
}

/// Collect I-frames until `done` says the interesting shape was seen, or the
/// frame budget/read timeout runs out.
fn collect(
    stream: &mut TcpStream,
    sequence: &mut link::SeqState,
    budget: usize,
    mut done: impl FnMut(&[asdu::CmdPeel]) -> bool,
) -> Vec<asdu::CmdPeel> {
    let mut seen = Vec::new();
    for _ in 0..budget {
        let Some(frame) = peeled(&recv(stream, sequence)) else {
            continue;
        };
        seen.push(frame);
        if done(&seen) {
            return seen;
        }
    }
    seen
}

#[tokio::test(flavor = "multi_thread")]
async fn consecutive_ioas_share_one_sequence_frame() {
    let harness = Harness::new("pack", Some(vec![0x01, 0x02, 0x03, 0x04])).await;
    let mut stream = connect(&harness.addr);
    let mut sequence = link::SeqState::default();
    start_dt(&mut stream, &mut sequence);

    let seen = collect(&mut stream, &mut sequence, 40, |seen| {
        seen.iter().any(|p| p.ti == 13 && is_sequence(p))
            && seen.iter().any(|p| p.ti == 7 && ioa_of(p) == Some(40))
            && seen.iter().any(|p| p.ti == 13 && ioa_of(p) == Some(20))
    });

    let packed = seen
        .iter()
        .find(|p| p.ti == 13 && is_sequence(p))
        .expect("a sequence frame for the consecutive run");
    assert_eq!(object_count(packed), 4, "IOAs 10..=13 pack together");
    assert_eq!(
        ioa_of(packed),
        Some(10),
        "only the first IOA is on the wire"
    );
    assert_eq!(
        floats_after_ioa(packed),
        vec![(1.0, 0), (2.0, 0), (3.0, 0), (4.0, 0)],
        "elements are in ascending IOA order"
    );

    // IOA 14 is unbound: 15 must not be folded into the 10..=13 sequence.
    assert!(
        !seen.iter().any(|p| is_sequence(p)
            && ioa_of(p).is_some_and(|ioa| ioa <= 15 && ioa + object_count(p) as u32 > 15)),
        "a gap in the IOAs splits the run: {:?}",
        seen.iter()
            .filter(|p| is_sequence(p))
            .map(|p| (p.ti, ioa_of(p), object_count(p)))
            .collect::<Vec<_>>()
    );

    for ioa in [15, 20] {
        let single = seen
            .iter()
            .find(|p| p.ti == 13 && ioa_of(p) == Some(ioa))
            .unwrap_or_else(|| panic!("single frame for IOA {ioa}"));
        assert_eq!(object_count(single), 1);
        assert!(!is_sequence(single), "single objects keep SQ=0");
    }

    let blob = seen
        .iter()
        .find(|p| p.ti == 7 && ioa_of(p) == Some(40))
        .expect("bytes are projected as M_BO_NA_1");
    assert_eq!(&blob.body[3..8], &[0x01, 0x02, 0x03, 0x04, 0x00]);
    assert_eq!(
        ioa_of(blob),
        Some(40),
        "blob IOA 40 must stay out of the numeric run"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn general_interrogation_uses_the_same_packing() {
    let harness = Harness::new("gi", Some(vec![0xDE, 0xAD, 0xBE, 0xEF])).await;
    let mut stream = connect(&harness.addr);
    let mut sequence = link::SeqState::default();
    start_dt(&mut stream, &mut sequence);
    send(&mut stream, &gi_frame(&mut sequence, 1));

    let seen = collect(&mut stream, &mut sequence, 80, |seen| {
        seen.iter()
            .any(|p| p.ti == asdu::TI_C_IC && p.cot == asdu::COT_ACTTERM)
    });

    let interrogated: Vec<_> = seen
        .iter()
        .filter(|p| p.cot == asdu::COT_INTERROGATED)
        .collect();
    let packed = interrogated
        .iter()
        .find(|p| p.ti == 13 && is_sequence(p))
        .expect("GI packs the consecutive run");
    assert_eq!(object_count(packed), 4);
    assert_eq!(ioa_of(packed), Some(10));
    assert_eq!(
        floats_after_ioa(packed),
        vec![(1.0, 0), (2.0, 0), (3.0, 0), (4.0, 0)]
    );

    let blob = interrogated
        .iter()
        .find(|p| p.ti == 7 && ioa_of(p) == Some(40))
        .expect("GI carries the bytes point");
    assert_eq!(&blob.body[3..8], &[0xDE, 0xAD, 0xBE, 0xEF, 0x00]);
}

#[tokio::test(flavor = "multi_thread")]
async fn oversized_bytes_are_marked_invalid_instead_of_truncated() {
    let harness = Harness::new("oversize", Some(vec![0x01, 0x02, 0x03, 0x04, 0x05, 0x06])).await;
    let mut stream = connect(&harness.addr);
    let mut sequence = link::SeqState::default();
    start_dt(&mut stream, &mut sequence);

    let seen = collect(&mut stream, &mut sequence, 40, |seen| {
        seen.iter().any(|p| p.ti == 7)
    });
    let blob = seen
        .iter()
        .find(|p| p.ti == 7)
        .expect("the oversize point is still reported");
    assert_eq!(
        &blob.body[3..8],
        &[0x00, 0x00, 0x00, 0x00, 0x80],
        "BSI is zero and QDS carries IV (0x80); no silent truncation"
    );
}
