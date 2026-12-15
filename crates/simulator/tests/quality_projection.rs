//! T5.13 (D37/D63): quality projection on faces without a quality field.
//!
//! These protocols cannot carry quality, so the wire value must stay exactly as
//! it is — but a degraded point must not be silently indistinguishable from a
//! healthy one. This test drives the real fault path (a Lua device that starts
//! failing and goes degraded, which marks its values Bad and freezes them) and
//! asserts both halves of the contract over a live Modbus TCP server.

use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use sim_core::model::Model;
use simulator::driver::{DriverCtx, ProtocolDriver};
use simulator::driver_modbus::ModbusServer;
use simulator::SimulationHandle;

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "simulator-v2-quality-{}-{name}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("scripts")).unwrap();
    dir
}

/// A device that reports a good value, then a script that fails on every tick.
/// `fail_threshold` (default 3, D34) turns the second device degraded, which
/// marks its values Bad and freezes the last good value (D35).
fn write_project(dir: &Path) -> PathBuf {
    fs::write(
        dir.join("scripts/good.lua"),
        "function on_tick(ctx, dt) ctx:set('value', 42.0) end\n",
    )
    .unwrap();
    // Publishes a good value first, then fails every tick. Without the initial
    // success the frozen "last value" would be the model's zero default and the
    // read-back assertion could not tell "served the frozen value" apart from
    // "served 0 because nothing was ever written".
    fs::write(
        dir.join("scripts/fail.lua"),
        r#"
local ticks = 0
function on_tick(ctx, dt)
  ticks = ticks + 1
  if ticks <= 3 then
    ctx:set('value', 33.0)
    return
  end
  error('sensor lost')
end
"#,
    )
    .unwrap();
    let path = dir.join("plant.yaml");
    fs::write(
        &path,
        r#"
version: 1
plant: { id: quality-bench }
simulation: { tick_ms: 10, clock: real, epoch_ms: 0 }
scripts_root: scripts
log: { level: error }
rest: { enabled: false }
device_types:
  good:
    default_script: good.lua
    variables:
      - { id: value, type: f32, kind: measurement, access: R, owner: script,
          bindings: { modbus: { kind: holding_register, address: 0, type: f32, byte_order: ab_cd } } }
  failing:
    default_script: fail.lua
    variables:
      - { id: value, type: f32, kind: measurement, access: R, owner: script,
          bindings: { modbus: { kind: holding_register, address: 2, type: f32, byte_order: ab_cd } } }
devices:
  - { id: ok1, type: good }
  - { id: bad1, type: failing }
drivers:
  mb1:
    protocol: modbus
    bind: "127.0.0.1:0"
    devices: [ok1, bad1]
"#,
    )
    .unwrap();
    path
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

fn read_holding(stream: &mut TcpStream, unit: u8, address: u16) -> Vec<u16> {
    let response = roundtrip(stream, &request(1, unit, 3, address, &2u16.to_be_bytes()));
    assert_eq!(response[1], 3, "expected FC3, got {response:?}");
    response[3..]
        .chunks_exact(2)
        .map(|bytes| u16::from_be_bytes([bytes[0], bytes[1]]))
        .collect()
}

fn f32_from_words(words: &[u16]) -> f32 {
    f32::from_bits((u32::from(words[0]) << 16) | u32::from(words[1]))
}

#[test]
fn degraded_points_are_still_served_but_reported_once() {
    let dir = temp_dir("degraded");
    let path = write_project(&dir);
    let model = Arc::new(Model::load(&path).expect("load"));
    let mut sim = SimulationHandle::new(model.clone()).expect("sim");
    let mut server = ModbusServer::bind(&model, "mb1").expect("bind modbus");
    let bind = server.bind_addr().to_string();
    server
        .start(DriverCtx { state: sim.state() })
        .expect("start modbus");
    let state = sim.state();

    let stream = TcpStream::connect(&bind).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    let mut stream = stream;

    // The fault is real: wait until the failing device has degraded and the
    // projection layer has recorded it (driven by a protocol read, not a tick).
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let _ = read_holding(&mut stream, 1, 2);
        if state.degraded_points().contains(&"bad1.value".to_string()) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the failing device never surfaced as a degraded projection"
        );
        std::thread::sleep(Duration::from_millis(20));
    }

    // Half 1 of D37: the wire value is unchanged — the last value the script
    // published before it started failing, not an invented error code. Modbus
    // has no quality field, so this is the only honest option (the alternative
    // would be fabricating a quality nibble on a protocol that has none).
    let degraded_words = read_holding(&mut stream, 1, 2);
    assert_eq!(
        f32_from_words(&degraded_words),
        33.0,
        "a degraded point must still serve its frozen last value, not 0"
    );

    // A healthy point on the same server is unaffected.
    let healthy_words = read_holding(&mut stream, 1, 0);
    assert!(
        (f32_from_words(&healthy_words) - 42.0).abs() < 0.01,
        "the good device must keep projecting its live value"
    );

    // Half 2: one episode, not one warning per read. Polling a degraded point at
    // Modbus speed would otherwise flood stderr (D63).
    for _ in 0..20 {
        let _ = read_holding(&mut stream, 1, 2);
    }
    assert_eq!(
        state.degraded_points(),
        vec!["bad1.value".to_string()],
        "sustained degradation stays a single reported episode"
    );

    server.stop().expect("stop modbus");
    sim.stop();
    let _ = fs::remove_dir_all(dir);
}
