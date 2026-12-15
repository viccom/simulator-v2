use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use sim_core::model::Model;
use simulator::driver::{DriverCtx, ProtocolDriver};
use simulator::iec104::Iec104Server;
use simulator::iec104::{asdu, link};
use simulator::SimulationHandle;

fn temp_dir(name: &str) -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("simulator-v2-iec104-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_project(dir: &Path) -> PathBuf {
    fs::write(
        dir.join("bench.lua"),
        r#"
function on_tick(ctx, dt)
  ctx:set("quality", 1.0)
  ctx:set_quality("quality", "uncertain", "test")
end
"#,
    )
    .unwrap();
    let path = dir.join("plant.yaml");
    fs::write(
        &path,
        r#"
version: 1
plant: { id: iec104-bench }
simulation: { tick_ms: 20, clock: real, epoch_ms: 0 }
scripts_root: "."
rest: { enabled: false }
device_types:
  bench:
    default_script: bench.lua
    variables:
      - { id: toggle, type: bool, kind: measurement, access: R, owner: source, default: false,
          source: { step: { values: [true, false], hold_s: 0.04 } },
          bindings: { iec104: { ioa: 1, asdu_type: m_sp_na_1 } } }
      - { id: locked, type: f32, kind: measurement, access: R, owner: source, default: 1234.0,
          source: { constant: { value: 1234.0 } },
          bindings: { iec104: { ioa: 100, asdu_type: m_me_nc_1 } } }
      - { id: quality, type: f32, kind: measurement, access: R, owner: script,
          bindings: { iec104: { ioa: 400, asdu_type: m_me_nc_1 } } }
      - { id: cmd, type: bool, kind: control, access: RW, owner: client, default: false,
          bindings: { iec104: { ioa: 300, asdu_type: m_sp_na_1, access: read_write } } }
      - { id: setpoint, type: f32, kind: control, access: RW, owner: client, default: 0,
          bindings: { iec104: { ioa: 301, asdu_type: m_me_nc_1, access: read_write } } }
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
    async fn new(name: &str) -> Self {
        let dir = temp_dir(name);
        let path = write_project(&dir);
        let model = Arc::new(Model::load(&path).unwrap());
        let sim = SimulationHandle::new(model.clone()).unwrap();
        let mut server = Iec104Server::bind(&model, "iec1").unwrap();
        let addr = server.bind_addr().to_string();
        server.start(DriverCtx { state: sim.state() }).unwrap();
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

/// Read one APDU and keep the slave's k-window open the way a compliant master
/// must (T6.3): every I-frame we take in advances our receive counter, which we
/// push straight back with an S-frame.
///
/// Before the slave enforced the send window this was invisible — a master that
/// never acknowledges used to be served regardless, which is exactly what the
/// window exists to prevent.
fn recv(stream: &mut TcpStream, sequence: &mut link::SeqState) -> Vec<u8> {
    let mut head = [0u8; 2];
    stream.read_exact(&mut head).unwrap();
    let len = usize::from(head[1]) + 2;
    let mut frame = vec![0u8; len];
    frame[..2].copy_from_slice(&head);
    stream.read_exact(&mut frame[2..]).unwrap();
    if let Ok(link::FrameType::I { send_seq, .. }) = link::parse_apci(&frame) {
        // N(R) is the next N(S) we expect, in shifted (wire) form.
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

fn command_frame(sequence: &mut link::SeqState, ti: u8, ca: u16, body: &[u8]) -> Vec<u8> {
    let mut frame = vec![0x68, 0, 0, 0, 0, 0, ti, 1, asdu::COT_ACTIVATION, 0];
    frame.extend_from_slice(&ca.to_le_bytes());
    frame.extend_from_slice(body);
    frame[1] = (frame.len() - 2) as u8;
    link::stamp_and_finish(sequence, frame)
}

fn gi_frame(sequence: &mut link::SeqState, ca: u16) -> Vec<u8> {
    command_frame(sequence, asdu::TI_C_IC, ca, &[0, 0, 0, 20])
}

fn control_single(sequence: &mut link::SeqState, ioa: u32, on: bool) -> Vec<u8> {
    let ioa = ioa.to_le_bytes();
    command_frame(
        sequence,
        asdu::TI_C_SC,
        1,
        &[ioa[0], ioa[1], ioa[2], u8::from(on)],
    )
}

/// `C_SC_NA_1` with the S/E bit (SCO bit 7) set: select only, no effect yet.
fn control_select(sequence: &mut link::SeqState, ioa: u32, on: bool) -> Vec<u8> {
    let ioa = ioa.to_le_bytes();
    command_frame(
        sequence,
        asdu::TI_C_SC,
        1,
        &[ioa[0], ioa[1], ioa[2], 0b1000_0000 | u8::from(on)],
    )
}

fn control_setpoint(sequence: &mut link::SeqState, ioa: u32, value: f32) -> Vec<u8> {
    let ioa = ioa.to_le_bytes();
    let mut body = vec![ioa[0], ioa[1], ioa[2]];
    body.extend(value.to_le_bytes());
    body.push(0);
    command_frame(sequence, asdu::TI_C_SE_NC, 1, &body)
}

fn clock_sync_frame(sequence: &mut link::SeqState) -> Vec<u8> {
    let mut body = vec![0, 0, 0];
    body.extend(asdu::encode_cp56(0, false));
    command_frame(sequence, asdu::TI_C_CS, 1, &body)
}

fn peel_i(frame: &[u8]) -> Option<asdu::CmdPeel> {
    match link::parse_apci(frame) {
        Ok(link::FrameType::I { .. }) => asdu::peel(frame).ok(),
        _ => None,
    }
}

fn wait_for<F>(
    stream: &mut TcpStream,
    sequence: &mut link::SeqState,
    mut predicate: F,
) -> asdu::CmdPeel
where
    F: FnMut(&asdu::CmdPeel) -> bool,
{
    let mut seen = Vec::new();
    for _ in 0..100 {
        let frame = recv(stream, sequence);
        let Some(peeled) = peel_i(&frame) else {
            continue;
        };
        if predicate(&peeled) {
            return peeled;
        }
        if seen.len() < 12 {
            seen.push(format!(
                "ti={} cot={} neg={}",
                peeled.ti, peeled.cot, peeled.neg
            ));
        }
    }
    panic!("expected IEC104 ASDU was not received; saw: {seen:?}");
}

/// Next control echo for `ti` carrying `cot` (P/N masked off in [`CmdPeel`]).
fn wait_for_echo(
    stream: &mut TcpStream,
    sequence: &mut link::SeqState,
    stage: &str,
    ti: u8,
    cot: u8,
    neg: bool,
) -> asdu::CmdPeel {
    let mut seen = Vec::new();
    for _ in 0..400 {
        let frame = recv(stream, sequence);
        let Some(peeled) = peel_i(&frame) else {
            continue;
        };
        if peeled.ti == ti && peeled.cot == cot && peeled.neg == neg {
            return peeled;
        }
        if seen.len() < 8 {
            seen.push(format!(
                "ti={} cot={} neg={}",
                peeled.ti, peeled.cot, peeled.neg
            ));
        }
    }
    panic!("[{stage}] no echo ti={ti} cot={cot} neg={neg}; saw: {seen:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn iec104_select_execute_matrix_and_negative_confirms() {
    let harness = Harness::new("controls").await;
    let mut stream = connect(&harness.addr);
    // IOA 300 (`cmd`, M_SP_NA_1 monitor) is read_write; IOA 301 (`setpoint`) is
    // a float setpoint; IOA 1 (`toggle`) and IOA 100 (`locked`) are read-only.
    let mut seq = link::SeqState::default();
    start_dt(&mut stream, &mut seq);

    // 1) select must be acknowledged without moving the value.
    send(&mut stream, &control_select(&mut seq, 300, true));
    let echo = wait_for_echo(
        &mut stream,
        &mut seq,
        "select-actcon",
        asdu::TI_C_SC,
        asdu::COT_ACTCON,
        false,
    );
    assert_eq!(echo.body[3] & 0b1000_0000, 0b1000_0000, "select bit echoed");
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert_eq!(
        harness.sim.state().value("dev1", "cmd").unwrap().value,
        sim_core::value::Value::Bool(false),
        "select alone must not actuate"
    );

    // 2) execute after select applies the value and answers ACTCON + ACTTERM.
    send(&mut stream, &control_single(&mut seq, 300, true));
    let actcon = wait_for_echo(
        &mut stream,
        &mut seq,
        "execute-actcon",
        asdu::TI_C_SC,
        asdu::COT_ACTCON,
        false,
    );
    assert_eq!(
        actcon.body[3] & 0b1000_0000,
        0,
        "execute clears the select bit"
    );
    wait_for_echo(
        &mut stream,
        &mut seq,
        "execute-actterm",
        asdu::TI_C_SC,
        asdu::COT_ACTTERM,
        false,
    );
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert_eq!(
        harness.sim.state().value("dev1", "cmd").unwrap().value,
        sim_core::value::Value::Bool(true),
        "select-then-execute actuates"
    );

    // 3) a setpoint write lands on the model through the same unified path.
    send(&mut stream, &control_setpoint(&mut seq, 301, 33.25));
    wait_for_echo(
        &mut stream,
        &mut seq,
        "setpoint-actcon",
        asdu::TI_C_SE_NC,
        asdu::COT_ACTCON,
        false,
    );
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert_eq!(
        harness.sim.state().value("dev1", "setpoint").unwrap().value,
        sim_core::value::Value::Float(33.25)
    );

    // 4) commanding a read-only IOA is negatively confirmed and never written.
    //    IOA 100 (`locked`) is an M_ME_NC_1 measurement without `access: read_write`;
    //    its constant source keeps the "untouched" check stable.
    send(&mut stream, &control_setpoint(&mut seq, 100, 99.0));
    let denied = wait_for_echo(
        &mut stream,
        &mut seq,
        "readonly-denied",
        asdu::TI_C_SE_NC,
        asdu::COT_ACTCON,
        true,
    );
    assert!(denied.neg, "read-only IOA must answer P/N=1");
    tokio::time::sleep(Duration::from_millis(80)).await;
    let locked = harness.sim.state().value("dev1", "locked").unwrap().value;
    assert!(
        (locked.as_f64().unwrap() - 1234.0).abs() < 0.01,
        "rejected control must not write the model, got {locked:?}"
    );

    // 5) execute without a prior select still actuates but yields no ACTTERM.
    //    IOA 301 is a float; drive it with a fresh select-cleared command.
    send(&mut stream, &control_setpoint(&mut seq, 301, 44.5));
    let plain = wait_for_echo(
        &mut stream,
        &mut seq,
        "plain-execute",
        asdu::TI_C_SE_NC,
        asdu::COT_ACTCON,
        false,
    );
    assert!(!plain.neg);
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert_eq!(
        harness.sim.state().value("dev1", "setpoint").unwrap().value,
        sim_core::value::Value::Float(44.5)
    );

    // 6) a control type id outside the supported 45..=51 matrix is refused with
    //    a negative activation confirm instead of being silently dropped.
    //    N(S) keeps advancing on the shared sequence state: the link layer drops
    //    out-of-order I-frames, so a fresh SeqState here would be a test bug.
    send(&mut stream, &command_frame(&mut seq, 52, 1, &[1, 0, 0, 1]));
    let unknown = wait_for_echo(&mut stream, &mut seq, "unknown-ti-denied", 52, 44, true);
    assert!(
        unknown.neg,
        "unsupported control TI must be negatively confirmed"
    );

    // 7) a wrong CA is not mapped to any point, so it is negatively confirmed.
    let ioa = 300u32.to_le_bytes();
    send(
        &mut stream,
        &command_frame(&mut seq, asdu::TI_C_SC, 7, &[ioa[0], ioa[1], ioa[2], 0]),
    );
    let other_ca = wait_for(&mut stream, &mut seq, |peeled: &asdu::CmdPeel| {
        peeled.ti == asdu::TI_C_SC && peeled.ca == 7 && peeled.neg
    });
    assert_eq!(other_ca.cot, 46);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn iec104_gi_cot3_quality_control_clock_and_reconnect() {
    let harness = Harness::new("main").await;
    let mut stream = connect(&harness.addr);
    let mut sequence = link::SeqState::default();
    start_dt(&mut stream, &mut sequence);
    send(&mut stream, &gi_frame(&mut sequence, 1));
    let mut seen_actcon = false;
    let mut seen_locked = false;
    let mut seen_quality = false;
    for _ in 0..20 {
        let peeled = match peel_i(&recv(&mut stream, &mut sequence)) {
            Some(peeled) => peeled,
            None => continue,
        };
        if peeled.cot == asdu::COT_ACTCON {
            seen_actcon = true;
        }
        if peeled.ti == asdu::TI_M_ME_NC && peeled.body.len() >= 8 {
            let ioa = u32::from(peeled.body[0])
                | u32::from(peeled.body[1]) << 8
                | u32::from(peeled.body[2]) << 16;
            let value = f32::from_le_bytes([
                peeled.body[3],
                peeled.body[4],
                peeled.body[5],
                peeled.body[6],
            ]);
            let qds = peeled.body[7];
            if ioa == 100 {
                assert!((value - 1234.0).abs() < 0.01);
                seen_locked = true;
            }
            if ioa == 400 {
                assert_eq!(qds & 0x40, 0x40);
                seen_quality = true;
            }
        }
        if seen_actcon && seen_locked && seen_quality {
            break;
        }
    }
    assert!(seen_actcon && seen_locked && seen_quality);

    let spontaneous = wait_for(&mut stream, &mut sequence, |peeled| {
        peeled.cot == asdu::COT_SPONTANEOUS
    });
    assert!([asdu::TI_M_SP_NA, asdu::TI_M_ME_NC].contains(&spontaneous.ti));

    send(&mut stream, &control_single(&mut sequence, 300, true));
    let control_echo = wait_for(&mut stream, &mut sequence, |peeled| {
        peeled.ti == asdu::TI_C_SC
    });
    assert_eq!(control_echo.cot, asdu::COT_ACTCON);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        harness.sim.state().value("dev1", "cmd").unwrap().value,
        sim_core::value::Value::Bool(true)
    );

    send(&mut stream, &control_setpoint(&mut sequence, 301, 12.5));
    let setpoint_echo = wait_for(&mut stream, &mut sequence, |peeled| {
        peeled.ti == asdu::TI_C_SE_NC
    });
    assert_eq!(setpoint_echo.cot, asdu::COT_ACTCON);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        harness.sim.state().value("dev1", "setpoint").unwrap().value,
        sim_core::value::Value::Float(12.5)
    );

    send(&mut stream, &clock_sync_frame(&mut sequence));
    let clock_echo = wait_for(&mut stream, &mut sequence, |peeled| {
        peeled.ti == asdu::TI_C_CS
    });
    assert_eq!(clock_echo.cot, asdu::COT_ACTCON);

    drop(stream);
    let mut second = connect(&harness.addr);
    let mut second_sequence = link::SeqState::default();
    start_dt(&mut second, &mut second_sequence);
    send(&mut second, &gi_frame(&mut second_sequence, 1));
    let gi_data = wait_for(&mut second, &mut second_sequence, |peeled| {
        peeled.ti == asdu::TI_M_ME_NC && peeled.cot == asdu::COT_INTERROGATED
    });
    assert!(gi_data.body.len() >= 8);
}

/// Writes a second project into the same directory (so `scripts_root` still
/// resolves) with a different IOA layout, then reloads it as the candidate model.
fn write_replacement(dir: &Path) -> PathBuf {
    let path = dir.join("plant-v2.yaml");
    fs::write(
        &path,
        r#"
version: 1
plant: { id: iec104-bench }
simulation: { tick_ms: 20, clock: real, epoch_ms: 0 }
scripts_root: "."
rest: { enabled: false }
device_types:
  bench:
    default_script: bench.lua
    variables:
      - { id: toggle, type: bool, kind: measurement, access: R, owner: source, default: false,
          source: { step: { values: [true, false], hold_s: 0.04 } },
          bindings: { iec104: { ioa: 501, asdu_type: m_sp_na_1 } } }
      - { id: locked, type: f32, kind: measurement, access: R, owner: source, default: 1234.0,
          source: { constant: { value: 1234.0 } },
          bindings: { iec104: { ioa: 777, asdu_type: m_me_nc_1 } } }
devices:
  - { id: dev1, type: bench, bindings: { iec104: { ca: 1, ioa_base: 500 } } }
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn iec104_rebuild_replaces_projection_and_reports_new_model_version() {
    let mut harness = Harness::new("rebuild").await;
    let old_addr = harness.addr.clone();

    let mut candidate = Model::load(write_replacement(&harness.dir)).unwrap();
    candidate.model_version = 2;
    harness
        .server
        .rebuild(&candidate, harness.sim.state())
        .expect("rebuild iec104 projection");

    let status = harness.server.status();
    assert_eq!(status.model_version, 2);
    assert_eq!(status.state, simulator::driver::DriverState::Running);
    assert_eq!(status.points, 2, "replaced projection exposes 2 points");
    assert_ne!(
        harness.server.bind_addr(),
        old_addr,
        "rebuild re-binds, so the listener address must be refreshed"
    );

    // GI on the new listener must serve the replacement layout: IOA 777 present
    // with the constant value, IOA 100 gone because no point maps to it anymore.
    let mut stream = connect(harness.server.bind_addr());
    let mut seq = link::SeqState::default();
    start_dt(&mut stream, &mut seq);
    send(&mut stream, &gi_frame(&mut seq, 1));

    let mut seen_new = None;
    let mut seen_old = false;
    for _ in 0..40 {
        let Some(peeled) = peel_i(&recv(&mut stream, &mut seq)) else {
            continue;
        };
        if peeled.cot != asdu::COT_INTERROGATED || peeled.ti != asdu::TI_M_ME_NC {
            continue;
        }
        let ioa = u32::from(peeled.body[0])
            | u32::from(peeled.body[1]) << 8
            | u32::from(peeled.body[2]) << 16;
        if ioa == 777 {
            let value = f32::from_le_bytes([
                peeled.body[3],
                peeled.body[4],
                peeled.body[5],
                peeled.body[6],
            ]);
            seen_new = Some(value);
        }
        if ioa == 100 {
            seen_old = true;
        }
        if seen_new.is_some() {
            break;
        }
    }
    let value = seen_new.expect("rebuilt projection must serve IOA 777");
    assert!((value - 1234.0).abs() < 0.01, "IOA 777 value {value}");
    assert!(!seen_old, "stale IOA 100 must not survive the rebuild");

    // The replacement model no longer marks any point writable, so a control that
    // worked before is now negatively confirmed.
    send(&mut stream, &control_setpoint(&mut seq, 777, 5.0));
    let denied = wait_for_echo(
        &mut stream,
        &mut seq,
        "rebuilt-readonly-denied",
        asdu::TI_C_SE_NC,
        asdu::COT_ACTCON,
        true,
    );
    assert!(denied.neg, "rebuilt projection must drop write access");
}
