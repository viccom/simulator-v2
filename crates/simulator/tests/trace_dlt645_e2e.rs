//! LTM-10: DLT645 complete-frame trace and write-frame credential redaction.

use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use sim_core::model::Model;
use simulator::dlt645::frame::FrameDecoder;
use simulator::dlt645::Dlt645Server;
use simulator::driver::{DriverCtx, ProtocolDriver};
use simulator::observability::{LogQuery, Observability, TraceRegistry};
use simulator::SimulationHandle;

const START: u8 = 0x68;
const END: u8 = 0x16;
const CTL_WRITE: u8 = 0x14;

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "simulator-v2-trace-dlt645-{}-{name}",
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
plant: { id: trace-dlt645 }
simulation: { tick_ms: 20, clock: virtual, epoch_ms: 0 }
rest: { enabled: false }
device_types:
  meter:
    variables:
      - { id: period, type: u16, kind: control, access: RW, owner: client, default: 1 }
devices:
  - { id: devM, type: meter }
drivers:
  dlt_1:
    protocol: dlt645
    bind: "127.0.0.1:0"
    devices: [devM]
    options:
      station: "111111111111"
      password: "04000000"
      mappings:
        - { point: devM.period, di: "04000103" }
"#,
    )
    .unwrap();
    path
}

fn encode_di(di: &str) -> [u8; 4] {
    let canonical = (0..4)
        .map(|index| u8::from_str_radix(&di[index * 2..index * 2 + 2], 16).unwrap())
        .collect::<Vec<_>>();
    [canonical[3], canonical[2], canonical[1], canonical[0]]
}

fn encode_request(addr: [u8; 6], control: u8, data: &[u8]) -> Vec<u8> {
    let mut out = vec![0xFE; 4];
    out.push(START);
    out.extend_from_slice(&addr);
    out.push(START);
    out.push(control);
    out.push(data.len() as u8);
    for byte in data {
        out.push(byte.wrapping_add(0x33));
    }
    let checksum = out[4..]
        .iter()
        .fold(0u8, |sum, byte| sum.wrapping_add(*byte));
    out.push(checksum);
    out.push(END);
    out
}

fn read_response(stream: &mut TcpStream) -> Vec<u8> {
    let mut head = [0u8; 10];
    stream.read_exact(&mut head).unwrap();
    let len = usize::from(head[9]);
    let total = 10 + len + 2;
    let mut frame = vec![0u8; total];
    frame[..10].copy_from_slice(&head);
    stream.read_exact(&mut frame[10..]).unwrap();
    frame
}

fn packets(observability: &Observability) -> Vec<simulator::observability::LogEntry> {
    observability.logs().query(
        LogQuery {
            target: Some("io_trace"),
            ..LogQuery::default()
        },
        64,
    )
}

#[test]
fn ltm_dlt645_trace_redacts_write_password_and_operator() {
    let dir = temp_dir("redact");
    let path = project(&dir);
    let model = Arc::new(Model::load(&path).unwrap());
    let mut sim = SimulationHandle::new(model.clone()).unwrap();
    let observability = Observability::new(64);
    let trace = TraceRegistry::new(observability.clone());
    sim.state().set_trace(trace.clone());
    trace.activate_for("dlt_1", 60_000);
    let mut server = Dlt645Server::bind(&model, "dlt_1").unwrap();
    server.start(DriverCtx { state: sim.state() }).unwrap();

    let mut stream = TcpStream::connect(server.bind_addr()).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let read_request = encode_request([0x11; 6], 0x11, &encode_di("04000103"));
    stream.write_all(&read_request).unwrap();
    let read_reply = read_response(&mut stream);
    eprintln!("read reply: {read_reply:02X?}");
    let mut data = encode_di("04000103").to_vec();
    data.extend_from_slice(&[0x04, 0, 0, 0]);
    data.extend_from_slice(&[0, 0, 0, 0]);
    data.push(0x15);
    let request = encode_request([0x11; 6], CTL_WRITE, &data);
    let mut decoder = FrameDecoder::default();
    decoder.feed(&request);
    let (decoded, _) = decoder.next_frame_raw().expect("test request must decode");
    assert_eq!(decoded.addr.to_string(), "111111111111");
    assert_eq!(decoded.control, CTL_WRITE);
    assert_eq!(&decoded.data[4..12], &[0x04, 0, 0, 0, 0, 0, 0, 0]);
    stream.write_all(&request).unwrap();
    let _ = read_response(&mut stream);
    std::thread::sleep(Duration::from_millis(80));

    let packets = packets(&observability);
    let rx = packets
        .iter()
        .find(|entry| {
            entry.fields.get("dir").map(String::as_str) == Some("rx")
                && entry.fields.get("total_len").map(String::as_str) == Some("25")
        })
        .expect("rx packet");
    let tx = packets
        .iter()
        .find(|entry| {
            entry.fields.get("dir").map(String::as_str) == Some("tx")
                && entry
                    .fields
                    .get("hex")
                    .map(String::as_str)
                    .is_some_and(|hex| hex.contains("94"))
        })
        .expect("tx packet");
    let rx_bytes = rx
        .fields
        .get("hex")
        .unwrap()
        .split_whitespace()
        .map(|byte| u8::from_str_radix(byte, 16).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(&rx_bytes[14..22], &[0; 8], "password/operator redacted");
    assert!(!rx.fields["hex"].contains("04 00 00 00 00 00 00 00"));
    assert_eq!(
        rx.fields.get("driver_id").map(String::as_str),
        Some("dlt_1")
    );
    assert_eq!(rx.fields.get("total_len").map(String::as_str), Some("25"));
    assert_eq!(tx.fields.get("dir").map(String::as_str), Some("tx"));
    let _ = server.stop();
    trace.clear();
    sim.stop();
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn ltm_dlt645_trace_off_emits_no_packet() {
    let dir = temp_dir("off");
    let path = project(&dir);
    let model = Arc::new(Model::load(&path).unwrap());
    let mut sim = SimulationHandle::new(model.clone()).unwrap();
    let observability = Observability::new(64);
    let mut server = Dlt645Server::bind(&model, "dlt_1").unwrap();
    server.start(DriverCtx { state: sim.state() }).unwrap();
    let mut stream = TcpStream::connect(server.bind_addr()).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let mut data = encode_di("04000103").to_vec();
    data.extend_from_slice(&[0x04, 0, 0, 0, 0, 0, 0, 0, 0x15]);
    stream
        .write_all(&encode_request([0x11; 6], CTL_WRITE, &data))
        .unwrap();
    let _ = read_response(&mut stream);
    std::thread::sleep(Duration::from_millis(80));
    assert!(packets(&observability).is_empty());
    let _ = server.stop();
    sim.stop();
    let _ = fs::remove_dir_all(dir);
}
