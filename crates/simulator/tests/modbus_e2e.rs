use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use sim_core::config::ClockMode;
use sim_core::model::Model;
use simulator::driver::{DriverCtx, ProtocolDriver};
use simulator::driver_modbus::ModbusServer;
use simulator::SimulationHandle;

fn temp_dir(name: &str) -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("simulator-v2-modbus-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn config(bind: &str, max_connections: u32) -> String {
    format!(
        r#"
version: 1
plant: {{ id: modbus-bench }}
simulation: {{ tick_ms: 10, clock: real, epoch_ms: 0 }}
log: {{ level: error }}
rest: {{ enabled: false }}
device_types:
  bench:
    variables:
      - {{ id: coil_rw, type: bool, kind: control, access: RW, owner: client, default: false,
          bindings: {{ modbus: {{ kind: coil, address: 0 }} }} }}
      - {{ id: coil_rw2, type: bool, kind: control, access: RW, owner: client, default: false,
          bindings: {{ modbus: {{ kind: coil, address: 2 }} }} }}
      - {{ id: coil_rw3, type: bool, kind: control, access: RW, owner: client, default: false,
          bindings: {{ modbus: {{ kind: coil, address: 3 }} }} }}
      - {{ id: coil_ro, type: bool, kind: status, access: R, owner: source, default: true,
          source: {{ constant: {{ value: true }} }},
          bindings: {{ modbus: {{ kind: coil, address: 1 }} }} }}
      - {{ id: discrete, type: bool, kind: status, access: R, owner: source, default: true,
          source: {{ constant: {{ value: true }} }},
          bindings: {{ modbus: {{ kind: discrete_input, address: 0 }} }} }}
      - {{ id: input_u16, type: u16, kind: measurement, access: R, owner: source, default: 7,
          source: {{ constant: {{ value: 7 }} }},
          bindings: {{ modbus: {{ kind: input_register, address: 0 }} }} }}
      - {{ id: holding_u16, type: u16, kind: control, access: RW, owner: client, default: 0,
          bindings: {{ modbus: {{ kind: holding_register, address: 0 }} }} }}
      - {{ id: holding_i16, type: i16, kind: measurement, access: R, owner: source, default: -5,
          source: {{ constant: {{ value: -5 }} }},
          bindings: {{ modbus: {{ kind: holding_register, address: 1 }} }} }}
      - {{ id: float_ab, type: f32, kind: control, access: RW, owner: client, default: 0,
          bindings: {{ modbus: {{ kind: holding_register, address: 2, type: f32, byte_order: ab_cd }} }} }}
      - {{ id: float_cd, type: f32, kind: control, access: RW, owner: client, default: 0,
          bindings: {{ modbus: {{ kind: holding_register, address: 4, type: f32, byte_order: cd_ab }} }} }}
      - {{ id: input_f32, type: f32, kind: measurement, access: R, owner: source, default: 25.0,
          source: {{ constant: {{ value: 25.0 }} }},
          bindings: {{ modbus: {{ kind: input_register, address: 1, type: f32, byte_order: ab_cd }} }} }}
devices:
  - id: bench1
    type: bench
    bindings:
      modbus: {{ unit_id: 1 }}
  - id: bench2
    type: bench
    bindings:
      modbus: {{ unit_id: 2 }}
drivers:
  mb1:
    protocol: modbus
    bind: "{bind}"
    devices: [bench1, bench2]
    options:
      max_connections: {max_connections}
"#
    )
}

struct Harness {
    sim: SimulationHandle,
    server: ModbusServer,
    bind: String,
    dir: PathBuf,
}

impl Harness {
    fn new(name: &str, max_connections: u32) -> Self {
        let dir = temp_dir(name);
        let path = dir.join("plant.yaml");
        fs::write(&path, config("127.0.0.1:0", max_connections)).unwrap();
        let mut model = Model::load(&path).unwrap();
        model.simulation.clock = ClockMode::Real;
        model.simulation.epoch_ms = Some(0);
        let model = Arc::new(model);
        let sim = SimulationHandle::new(model.clone()).unwrap();
        let mut server = ModbusServer::bind(&model, "mb1").unwrap();
        let bind = server.bind_addr().to_string();
        server.start(DriverCtx { state: sim.state() }).unwrap();
        Self {
            sim,
            server,
            bind,
            dir,
        }
    }

    fn connect(&self) -> TcpStream {
        let stream = TcpStream::connect(&self.bind).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        stream
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        let _ = self.server.stop();
        self.sim.stop();
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn request(transaction: u16, unit_id: u8, function: u8, address: u16, payload: &[u8]) -> Vec<u8> {
    let mut frame = transaction.to_be_bytes().to_vec();
    frame.extend([0, 0]);
    frame.extend(((4 + payload.len()) as u16).to_be_bytes());
    frame.extend([unit_id, function]);
    frame.extend(address.to_be_bytes());
    frame.extend(payload);
    frame
}

fn roundtrip(stream: &mut TcpStream, frame: &[u8]) -> Vec<u8> {
    stream.write_all(frame).unwrap();
    let mut header = [0u8; 7];
    stream.read_exact(&mut header).unwrap();
    let len = u16::from_be_bytes([header[4], header[5]]) as usize;
    let mut body = vec![0u8; len - 1];
    stream.read_exact(&mut body).unwrap();
    let mut response = vec![header[6]];
    response.extend(body);
    response
}

fn read_holding(stream: &mut TcpStream, unit: u8, address: u16, quantity: u16) -> Vec<u16> {
    let response = roundtrip(
        stream,
        &request(1, unit, 3, address, &quantity.to_be_bytes()),
    );
    assert_eq!(response[1], 3, "response: {response:?}");
    assert_eq!(response[2] as usize, quantity as usize * 2);
    response[3..]
        .chunks_exact(2)
        .map(|bytes| u16::from_be_bytes([bytes[0], bytes[1]]))
        .collect()
}

fn split_dword(order: &str, value: u32) -> [u16; 2] {
    let [a, b, c, d] = value.to_be_bytes();
    match order {
        "ab_cd" => [u16::from_be_bytes([a, b]), u16::from_be_bytes([c, d])],
        "cd_ab" => [u16::from_be_bytes([c, d]), u16::from_be_bytes([a, b])],
        "ba_dc" => [u16::from_be_bytes([b, a]), u16::from_be_bytes([d, c])],
        "dc_ba" => [u16::from_be_bytes([d, c]), u16::from_be_bytes([b, a])],
        _ => panic!("bad order"),
    }
}

#[test]
fn modbus_reads_all_function_codes_and_multiple_units() {
    let harness = Harness::new("read", 8);
    let mut stream = harness.connect();

    let coils = roundtrip(&mut stream, &request(1, 1, 1, 0, &3u16.to_be_bytes()));
    assert_eq!(coils[1], 1);
    assert_eq!(coils[3], 0b0000_0010);

    let discrete = roundtrip(&mut stream, &request(2, 1, 2, 0, &1u16.to_be_bytes()));
    assert_eq!(discrete[1], 2);
    assert_eq!(discrete[3], 0b0000_0001);

    let holding = read_holding(&mut stream, 1, 0, 2);
    assert_eq!(holding, vec![0, (-5i16) as u16]);

    let input = roundtrip(&mut stream, &request(3, 1, 4, 0, &3u16.to_be_bytes()));
    assert_eq!(input[1], 4);
    assert_eq!(input[2], 6);
    assert_eq!(u16::from_be_bytes([input[3], input[4]]), 7);
    let input_bits = ((input[5] as u32) << 24)
        | ((input[6] as u32) << 16)
        | ((input[7] as u32) << 8)
        | input[8] as u32;
    assert_eq!(f32::from_bits(input_bits), 25.0);

    let unit2 = read_holding(&mut stream, 2, 0, 1);
    assert_eq!(unit2, vec![0]);
}

#[test]
fn modbus_writes_flow_through_the_model_and_32bit_word_order_roundtrips() {
    let harness = Harness::new("write", 8);
    let mut stream = harness.connect();

    let response = roundtrip(&mut stream, &request(10, 1, 5, 0, &0xFF00u16.to_be_bytes()));
    assert_eq!(response[1], 5);
    std::thread::sleep(Duration::from_millis(50));
    let coils = roundtrip(&mut stream, &request(11, 1, 1, 0, &3u16.to_be_bytes()));
    assert_eq!(coils[3], 0b0000_0011);

    let response = roundtrip(&mut stream, &request(12, 1, 6, 0, &321u16.to_be_bytes()));
    assert_eq!(response[1], 6);
    assert_eq!(read_holding(&mut stream, 1, 0, 1), vec![321]);

    // FC16: write two 32-bit values in one request, each with its own word order.
    let first = split_dword("ab_cd", 12.5f32.to_bits());
    let second = split_dword("cd_ab", (-3.25f32).to_bits());
    let mut payload = 4u16.to_be_bytes().to_vec();
    payload.push(8);
    for word in [first[0], first[1], second[0], second[1]] {
        payload.extend(word.to_be_bytes());
    }
    let response = roundtrip(&mut stream, &request(13, 1, 16, 2, &payload));
    assert_eq!(response[1], 16);
    std::thread::sleep(Duration::from_millis(50));

    let words = read_holding(&mut stream, 1, 2, 4);
    let first_bits = ((words[0] as u32) << 16) | words[1] as u32;
    let second_bits = ((words[3] as u32) << 16) | words[2] as u32;
    assert_eq!(f32::from_bits(first_bits), 12.5);
    assert_eq!(f32::from_bits(second_bits), -3.25);

    // FC15 writes two coils in one request.
    let response = roundtrip(&mut stream, &request(14, 1, 15, 2, &[0, 2, 1, 0b0000_0011]));
    assert_eq!(response[1], 15);
    std::thread::sleep(Duration::from_millis(50));
    let coils = roundtrip(&mut stream, &request(15, 1, 1, 0, &4u16.to_be_bytes()));
    assert_eq!(coils[3], 0b0000_1111);
}

#[test]
fn modbus_maps_unknown_address_and_rejected_write_to_exceptions() {
    let harness = Harness::new("errors", 8);
    let mut stream = harness.connect();

    let unknown = roundtrip(&mut stream, &request(20, 1, 3, 1000, &1u16.to_be_bytes()));
    assert_eq!(unknown[1], 0x83);
    assert_eq!(unknown[2], 0x02);

    let bad_function = roundtrip(&mut stream, &request(21, 1, 42, 0, &[]));
    assert_eq!(bad_function[1], 0xAA);
    assert_eq!(bad_function[2], 0x01);

    let rejected = roundtrip(&mut stream, &request(22, 1, 5, 1, &0xFF00u16.to_be_bytes()));
    assert_eq!(rejected[1], 0x85);
    assert_eq!(rejected[2], 0x04);
}

#[test]
fn modbus_connection_limit_closes_extra_connections() {
    let harness = Harness::new("limit", 1);
    let _first = harness.connect();
    std::thread::sleep(Duration::from_millis(100));
    let mut second = TcpStream::connect(&harness.bind).unwrap();
    second
        .set_read_timeout(Some(Duration::from_millis(400)))
        .unwrap();
    let mut byte = [0u8; 1];
    match second.read(&mut byte) {
        Ok(0) => {}
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::UnexpectedEof
            ) => {}
        result => panic!("extra connection was not closed: {result:?}"),
    }
}

#[test]
fn modbus_rebuild_replaces_projection_and_reports_new_model_version() {
    let mut harness = Harness::new("rebuild", 8);
    let mut model = (*harness.sim.state().model).clone();
    model.model_version = 2;
    harness
        .server
        .rebuild(&model, harness.sim.state())
        .expect("rebuild modbus projection");
    harness.bind = harness.server.bind_addr().to_string();
    assert_eq!(harness.server.status().model_version, 2);

    let mut stream = harness.connect();
    assert_eq!(read_holding(&mut stream, 1, 0, 2), vec![0, (-5i16) as u16]);
    assert_eq!(read_holding(&mut stream, 2, 0, 1), vec![0]);
}
