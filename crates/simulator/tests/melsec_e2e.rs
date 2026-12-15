//! MELSEC MC 3E/4E e2e (T5.5): the third-party `plc-comm-slmp` client drives
//! both profiles (QnU/3E and iQ-R/4E) over a dynamic port, covering the word/
//! bit matrix, packed bit tails, write-back through the unified path, error
//! codes, and malformed-connection isolation.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use plc_comm_slmp::{
    SlmpClient, SlmpConnectionOptions, SlmpPlcProfile, SlmpTargetAddress, SlmpTransportMode,
};

use sim_core::model::Model;
use sim_core::value::Value;
use simulator::driver::{DriverCtx, ProtocolDriver};
use simulator::melsec::MelsecServer;
use simulator::simulation::SimulationHandle;

fn temp_dir(name: &str) -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("simulator-v2-melsec-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

use std::fs;

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .expect("pick a port")
        .local_addr()
        .unwrap()
        .port()
}

fn write_project(dir: &Path, port: u16, word_order: &str) -> PathBuf {
    let path = dir.join("plant.yaml");
    fs::write(
        &path,
        format!(
            r#"
version: 1
plant: {{ id: melsec-bench }}
simulation: {{ tick_ms: 20, clock: virtual, epoch_ms: 0 }}
rest: {{ enabled: false }}
device_types:
  bench:
    variables:
      - {{ id: d_u16, type: u16, kind: measurement, access: R, owner: source, default: 4660,
          source: {{ constant: {{ value: 4660 }} }} }}
      - {{ id: d_i16, type: i16, kind: measurement, access: R, owner: source, default: -123,
          source: {{ constant: {{ value: -123 }} }} }}
      - {{ id: d_f32, type: f32, kind: measurement, access: R, owner: source, default: 1.5,
          source: {{ constant: {{ value: 1.5 }} }} }}
      - {{ id: d_u32, type: u32, kind: measurement, access: R, owner: source, default: 4000000000,
          source: {{ constant: {{ value: 4000000000 }} }} }}
      - {{ id: d_i32, type: i32, kind: measurement, access: R, owner: source, default: -123456,
          source: {{ constant: {{ value: -123456 }} }} }}
      - {{ id: w_u16, type: u16, kind: measurement, access: R, owner: source, default: 777,
          source: {{ constant: {{ value: 777 }} }} }}
      - {{ id: m_on, type: bool, kind: measurement, access: R, owner: source, default: true,
          source: {{ constant: {{ value: true }} }} }}
      - {{ id: m_off, type: bool, kind: measurement, access: R, owner: source, default: false,
          source: {{ constant: {{ value: false }} }} }}
      - {{ id: x_on, type: bool, kind: measurement, access: R, owner: source, default: true,
          source: {{ constant: {{ value: true }} }} }}
      - {{ id: y_off, type: bool, kind: measurement, access: R, owner: source, default: false,
          source: {{ constant: {{ value: false }} }} }}
      - {{ id: b_on, type: bool, kind: measurement, access: R, owner: source, default: true,
          source: {{ constant: {{ value: true }} }} }}
      - {{ id: f_off, type: bool, kind: measurement, access: R, owner: source, default: false,
          source: {{ constant: {{ value: false }} }} }}
      - {{ id: d_set, type: u16, kind: control, access: RW, owner: client, default: 0 }}
      - {{ id: d_fset, type: f32, kind: control, access: RW, owner: client, default: 0 }}
      - {{ id: m_cmd, type: bool, kind: control, access: RW, owner: client, default: false }}
devices:
  - {{ id: dev1, type: bench }}
drivers:
  melsec1:
    protocol: melsec
    bind: "127.0.0.1:{port}"
    devices: [dev1]
    options:
      word_order: {word_order}
      mappings:
        - {{ point: dev1.d_u16, device: D, address: 100, type: u16 }}
        - {{ point: dev1.d_i16, device: D, address: 101, type: i16 }}
        - {{ point: dev1.d_f32, device: D, address: 110, type: f32 }}
        - {{ point: dev1.d_u32, device: D, address: 120, type: u32 }}
        - {{ point: dev1.d_i32, device: D, address: 130, type: i32 }}
        - {{ point: dev1.w_u16, device: W, address: 16, type: u16 }}
        - {{ point: dev1.m_on, device: M, address: 10, type: bool }}
        - {{ point: dev1.m_off, device: M, address: 11, type: bool }}
        - {{ point: dev1.x_on, device: X, address: 0, type: bool }}
        - {{ point: dev1.y_off, device: Y, address: 0, type: bool }}
        - {{ point: dev1.b_on, device: B, address: 0, type: bool }}
        - {{ point: dev1.f_off, device: F, address: 0, type: bool }}
        - {{ point: dev1.d_set, device: D, address: 200, type: u16 }}
        - {{ point: dev1.d_fset, device: D, address: 210, type: f32 }}
        - {{ point: dev1.m_cmd, device: M, address: 30, type: bool }}
"#
        ),
    )
    .unwrap();
    path
}

/// Same bench project, with the word-mapping half switchable so a rebuild can
/// drop it. The port is a parameter (not `:0`) because MELSEC reports the
/// *configured* bind: `rebuild` re-listens, and reusing one port across the
/// handover is the address-reuse race already documented for the PMU face.
fn project_text(port: u16, word_order: &str, with_words: bool) -> String {
    // Dropping `far` shrinks the D device extent from 301 words to 101 while
    // leaving the device itself mapped, so the test observes a real extent
    // change rather than the disappearance of the whole store.
    let far = if with_words {
        r#"
        - { point: dev1.d_far, device: D, address: 300, type: u16 }"#
    } else {
        ""
    };
    let word_mappings = format!(
        r#"
        - {{ point: dev1.d_u16, device: D, address: 100, type: u16 }}
        - {{ point: dev1.d_i16, device: D, address: 101, type: i16 }}
        - {{ point: dev1.w_u16, device: W, address: 16, type: u16 }}{far}"#
    );
    format!(
        r#"
version: 1
plant: {{ id: melsec-bench }}
simulation: {{ tick_ms: 20, clock: virtual, epoch_ms: 0 }}
rest: {{ enabled: false }}
device_types:
  bench:
    variables:
      - {{ id: d_u16, type: u16, kind: measurement, access: R, owner: source, default: 4660,
          source: {{ constant: {{ value: 4660 }} }} }}
      - {{ id: d_i16, type: i16, kind: measurement, access: R, owner: source, default: -123,
          source: {{ constant: {{ value: -123 }} }} }}
      - {{ id: w_u16, type: u16, kind: measurement, access: R, owner: source, default: 777,
          source: {{ constant: {{ value: 777 }} }} }}
      - {{ id: d_far, type: u16, kind: measurement, access: R, owner: source, default: 5150,
          source: {{ constant: {{ value: 5150 }} }} }}
      - {{ id: m_cmd, type: bool, kind: control, access: RW, owner: client, default: false }}
devices:
  - {{ id: dev1, type: bench }}
drivers:
  melsec1:
    protocol: melsec
    bind: "127.0.0.1:{port}"
    devices: [dev1]
    options:
      word_order: {word_order}
      mappings:
        - {{ point: dev1.m_cmd, device: M, address: 30, type: bool }}{word_mappings}
"#
    )
}

async fn connect(profile: SlmpPlcProfile, port: u16) -> SlmpClient {
    let options = SlmpConnectionOptions::new(
        "127.0.0.1",
        port,
        SlmpTransportMode::Tcp,
        SlmpTargetAddress::default(),
        profile,
    )
    .expect("slmp options");
    SlmpClient::connect(options).await.expect("slmp connect")
}

fn addr(text: &str, profile: SlmpPlcProfile) -> plc_comm_slmp::SlmpDeviceAddress {
    plc_comm_slmp::SlmpAddress::parse(text, profile).expect("slmp address")
}

async fn wait_value(
    state: &Arc<simulator::simulation::SimulationState>,
    variable: &str,
    expected: Value,
) {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        let current = state.value("dev1", variable).map(|v| v.value);
        if current == Some(expected.clone()) {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "point {variable} never became {expected:?} (last {current:?})"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn melsec_3e_4e_words_bits_and_writeback() {
    let dir = temp_dir("e2e");
    let scratch = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = scratch.local_addr().unwrap().port();
    drop(scratch);
    let path = write_project(&dir, port, "low_high");

    let model = Arc::new(Model::load(&path).expect("load"));
    let mut sim = SimulationHandle::new(model.clone()).expect("sim");
    let mut slave = MelsecServer::bind(&model, "melsec1").expect("bind melsec");
    assert_eq!(slave.protocol(), "melsec");
    slave
        .start(DriverCtx { state: sim.state() })
        .expect("start melsec");
    let status = slave.status();
    let bind = status.bind.expect("status bind");
    assert!(
        bind.contains(&format!("127.0.0.1:{port}")),
        "status must name the bind: {bind}"
    );

    let c3 = connect(SlmpPlcProfile::QnU, port).await;
    let c4 = connect(SlmpPlcProfile::IqR, port).await;

    // 3E word matrix across all numeric types. W first: isolates the word-device
    // read from the D-block reads (a 0x0002 here means the W mapping/extent).
    assert_eq!(
        c3.read_words(addr("W10", SlmpPlcProfile::QnU), 1)
            .await
            .unwrap(),
        [777]
    );
    assert_eq!(
        c3.read_words(addr("D100", SlmpPlcProfile::QnU), 1)
            .await
            .unwrap(),
        [4660]
    );
    assert_eq!(
        c3.read_words(addr("D101", SlmpPlcProfile::QnU), 1)
            .await
            .unwrap(),
        [(-123i16) as u16]
    );
    assert_eq!(
        c3.read_float32s(addr("D110", SlmpPlcProfile::QnU), 1)
            .await
            .unwrap(),
        [1.5]
    );
    assert_eq!(
        c3.read_dwords(addr("D120", SlmpPlcProfile::QnU), 1)
            .await
            .unwrap(),
        [4_000_000_000]
    );
    assert_eq!(
        c3.read_dwords(addr("D130", SlmpPlcProfile::QnU), 1)
            .await
            .unwrap(),
        [(-123_456i32) as u32]
    );

    // Bit devices and packing (odd count exercises the tail).
    assert_eq!(
        c3.read_bits(addr("M10", SlmpPlcProfile::QnU), 2)
            .await
            .unwrap(),
        [true, false]
    );
    assert_eq!(
        c3.read_bits(addr("M10", SlmpPlcProfile::QnU), 3)
            .await
            .unwrap(),
        [true, false, false]
    );
    for (tag, expected) in [("X0", true), ("Y0", false), ("B0", true), ("F0", false)] {
        assert_eq!(
            c3.read_bits(addr(tag, SlmpPlcProfile::QnU), 1)
                .await
                .unwrap(),
            [expected],
            "{tag}"
        );
    }

    // Writes flow back to the model (image poll → unified write path).
    c3.write_words(addr("D200", SlmpPlcProfile::QnU), &[1234])
        .await
        .unwrap();
    wait_value(&sim.state(), "d_set", Value::UInt(1234)).await;
    c3.write_float32s(addr("D210", SlmpPlcProfile::QnU), &[7.5])
        .await
        .unwrap();
    wait_value(&sim.state(), "d_fset", Value::Float(7.5)).await;
    c3.write_bits(addr("M30", SlmpPlcProfile::QnU), &[true])
        .await
        .unwrap();
    wait_value(&sim.state(), "m_cmd", Value::Bool(true)).await;

    // 4E/iQ-R client reads the same image and writes independently.
    assert_eq!(
        c4.read_words(addr("D100", SlmpPlcProfile::IqR), 1)
            .await
            .unwrap(),
        [4660]
    );
    assert_eq!(
        c4.read_bits(addr("M10", SlmpPlcProfile::IqR), 2)
            .await
            .unwrap(),
        [true, false]
    );
    c4.write_words(addr("D200", SlmpPlcProfile::IqR), &[4321])
        .await
        .unwrap();
    wait_value(&sim.state(), "d_set", Value::UInt(4321)).await;

    // A malformed TCP connection must not affect an established client.
    {
        let mut bad = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        bad.write_all(&[0xDE, 0xAD, 0xBE, 0xEF]).unwrap();
    }
    // A partial 3E header followed by EOF is also isolated.
    {
        let mut partial = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        partial.write_all(&[0x50, 0x00, 0x00, 0xFF]).unwrap();
    }
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(
        c3.read_words(addr("D100", SlmpPlcProfile::QnU), 1)
            .await
            .unwrap(),
        [4660]
    );

    // stop releases the port; restart reopens it.
    slave.stop().expect("stop melsec");
    assert_eq!(
        slave.status().state,
        simulator::driver::DriverState::Stopped
    );
    slave
        .start(DriverCtx { state: sim.state() })
        .expect("restart reopens the port");
    let c3b = connect(SlmpPlcProfile::QnU, port).await;
    assert_eq!(
        c3b.read_words(addr("D100", SlmpPlcProfile::QnU), 1)
            .await
            .unwrap(),
        [4660]
    );

    slave.stop().expect("stop melsec again");
    sim.stop();
    let _ = fs::remove_dir_all(dir);
}

/// T5.12: the same point table served with `word_order: high_low` must place
/// the high word at the lower address, and must reassemble a client's raw
/// two-word write the same way. The main e2e pins `low_high`; the HighLow
/// branch previously had no assertion anywhere in the repository.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn melsec_high_low_word_order_reverses_32bit_values() {
    let dir = temp_dir("high-low");
    let scratch = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = scratch.local_addr().unwrap().port();
    drop(scratch);
    let path = write_project(&dir, port, "high_low");

    let model = Arc::new(Model::load(&path).expect("load"));
    let mut sim = SimulationHandle::new(model.clone()).expect("sim");
    let mut slave = MelsecServer::bind(&model, "melsec1").expect("bind melsec");
    slave
        .start(DriverCtx { state: sim.state() })
        .expect("start melsec");

    let client = connect(SlmpPlcProfile::QnU, port).await;

    // dev1.d_u32 = 4_000_000_000 = 0xEE6B_2800 → high word first, the exact
    // inverse of the [0x2800, 0xEE6B] the low_high e2e asserts.
    assert_eq!(
        client
            .read_words(addr("D120", SlmpPlcProfile::QnU), 2)
            .await
            .unwrap(),
        [0xEE6B, 0x2800],
        "high_low must emit the high word first"
    );
    // dev1.d_i32 = -123_456 → 0xFFFE_1DC0.
    assert_eq!(
        client
            .read_words(addr("D130", SlmpPlcProfile::QnU), 2)
            .await
            .unwrap(),
        [0xFFFE, 0x1DC0]
    );
    // dev1.d_f32 = 1.5 → 0x3FC0_0000.
    assert_eq!(
        client
            .read_words(addr("D110", SlmpPlcProfile::QnU), 2)
            .await
            .unwrap(),
        [0x3FC0, 0x0000]
    );
    // A single-word mapping is unaffected by the order.
    assert_eq!(
        client
            .read_words(addr("D100", SlmpPlcProfile::QnU), 1)
            .await
            .unwrap(),
        [4660]
    );

    // Writes must be reassembled under the same rule: [0x4000, 0x0000] is
    // 0x40000000 = 2.0f32 only when the first word is the high one.
    client
        .write_words(addr("D210", SlmpPlcProfile::QnU), &[0x4000, 0x0000])
        .await
        .expect("write D210 raw words");
    wait_value(&sim.state(), "d_fset", Value::Float(2.0)).await;

    slave.stop().expect("stop melsec");
    sim.stop();
    let _ = fs::remove_dir_all(dir);
}

/// T6.14: the MC image is a projection of the mapping table, so a rebuild has
/// to rebuild the device extents as well as the values. v1 asserted per-point
/// runtime add/remove against a live server; v2 reaches the same states with a
/// whole-model reload, and the claim here is the one that matters on the wire:
/// after the table changes, an address that no longer maps anything must be
/// **refused**, not quietly served as zero from the previous projection.
///
/// That is the behaviour the extent model implies: `MelsecImage::new` sizes each
/// device store from its mappings, and a read past the extent fails with the
/// standard address error. The rebuild therefore drops one mapping from a device
/// that stays present (D300 out of D100/D101/D300), which is the case where a
/// stale extent would actually leak: if the extent were kept from the previous
/// projection, D300 would answer `[0]` and a client could not tell "this PLC has
/// no D300" from "D300 is genuinely zero".
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn melsec_rebuild_removes_points_and_shrinks_the_device_extent() {
    let dir = temp_dir("rebuild");

    // Rev 1: D100 is mapped, D300 is not. Both are inside the extent the D100
    // group creates only for the mapped one, so the distinction is observable.
    let port1 = free_port();
    let path = dir.join("rev1.yaml");
    fs::write(&path, project_text(port1, "low_high", true)).unwrap();
    let model = Arc::new(Model::load(&path).expect("load rev 1"));
    let mut sim = SimulationHandle::new(model.clone()).expect("sim");
    let mut slave = MelsecServer::bind(&model, "melsec1").expect("bind melsec");
    slave
        .start(DriverCtx { state: sim.state() })
        .expect("start melsec");
    let before = slave.status().points;

    let client = connect(SlmpPlcProfile::QnU, port1).await;
    assert_eq!(
        client
            .read_words(addr("D100", SlmpPlcProfile::QnU), 1)
            .await
            .unwrap(),
        [4660],
        "the low D mapping must be served before the rebuild"
    );
    assert_eq!(
        client
            .read_words(addr("D300", SlmpPlcProfile::QnU), 1)
            .await
            .unwrap(),
        [5150],
        "the high D mapping defines the extent and must be served too"
    );

    // Rev 2: drop D300. D stays mapped (D100/D101/W16/M30 remain), so this is a
    // genuine extent shrink from 301 words to 101.
    let port2 = free_port();
    let candidate_path = dir.join("rev2.yaml");
    fs::write(&candidate_path, project_text(port2, "low_high", false)).unwrap();
    let mut candidate = Model::load(&candidate_path).expect("load rev 2");
    candidate.model_version = 2;
    slave
        .rebuild(&candidate, sim.state())
        .expect("rebuild melsec projection");

    assert_eq!(slave.status().model_version, 2);
    assert_eq!(
        slave.status().state,
        simulator::driver::DriverState::Running,
        "the rebuilt face must be serving"
    );
    assert!(
        slave.status().points < before,
        "the rebuilt table must map fewer points: {} -> {}",
        before,
        slave.status().points
    );

    // Past the new extent the address is refused. Serving `[0]` here would make
    // "this PLC has no D300" indistinguishable from "D300 is genuinely zero".
    let client2 = connect(SlmpPlcProfile::QnU, port2).await;
    let beyond = client2
        .read_words(addr("D300", SlmpPlcProfile::QnU), 1)
        .await;
    assert!(
        beyond.is_err(),
        "D300 must be refused once its mapping is gone, got {beyond:?}"
    );

    // Inside the new extent everything still projects, including the word next
    // to the boundary, and writes still reach the model.
    assert_eq!(
        client2
            .read_words(addr("D100", SlmpPlcProfile::QnU), 2)
            .await
            .unwrap(),
        [4660, (-123i16) as u16],
        "the surviving D group must still be served"
    );
    assert_eq!(
        client2
            .read_words(addr("D100", SlmpPlcProfile::QnU), 1)
            .await
            .unwrap(),
        [4660]
    );
    assert_eq!(
        client2
            .read_bits(addr("M30", SlmpPlcProfile::QnU), 1)
            .await
            .unwrap(),
        [false],
        "the surviving bit mapping must still project the model"
    );
    client2
        .write_bits(addr("M30", SlmpPlcProfile::QnU), &[true])
        .await
        .expect("write M30");
    wait_value(&sim.state(), "m_cmd", Value::Bool(true)).await;
    let _ = client;

    slave.stop().expect("stop melsec");
    sim.stop();
    let _ = fs::remove_dir_all(dir);
}
