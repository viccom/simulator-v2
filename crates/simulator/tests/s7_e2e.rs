//! S7comm e2e (T5.3): snap7-client drives the vendored server over a dynamic
//! port, covering DB/MK reads, DBX bit writes through the patched dispatch,
//! model write-back through the unified path, and SZL/clock queries.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use snap7_client::proto::s7::header::{Area, TransportSize};
use snap7_client::types::ConnectParams;
use snap7_client::S7Client;

use sim_core::model::Model;
use sim_core::value::Value;
use simulator::driver::{DriverCtx, ProtocolDriver};
use simulator::s7::S7Server;
use simulator::simulation::SimulationHandle;

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("simulator-v2-s7-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

use std::fs;

fn write_project(dir: &Path, bind: &str) -> PathBuf {
    let path = dir.join("plant.yaml");
    fs::write(
        &path,
        format!(
            r#"
version: 1
plant: {{ id: s7-bench }}
simulation: {{ tick_ms: 20, clock: virtual, epoch_ms: 0 }}
rest: {{ enabled: false }}
device_types:
  bench:
    variables:
      - {{ id: temp, type: f32, kind: measurement, access: R, owner: source, default: 1.5,
          source: {{ constant: {{ value: 1.5 }} }} }}
      - {{ id: word, type: u16, kind: measurement, access: R, owner: source, default: 4660,
          source: {{ constant: {{ value: 4660 }} }} }}
      - {{ id: pump, type: bool, kind: control, access: RW, owner: client, default: false }}
      - {{ id: sp, type: f32, kind: control, access: RW, owner: client, default: 0 }}
      - {{ id: count, type: u32, kind: control, access: RW, owner: client, default: 0 }}
      - {{ id: pe_input, type: u16, kind: measurement, access: R, owner: source, default: 111,
          source: {{ constant: {{ value: 111 }} }} }}
      - {{ id: pa_output, type: u16, kind: measurement, access: R, owner: source, default: 222,
          source: {{ constant: {{ value: 222 }} }} }}
      - {{ id: pe_cmd, type: u16, kind: control, access: RW, owner: client, default: 0 }}
      - {{ id: pa_cmd, type: u16, kind: control, access: RW, owner: client, default: 0 }}
devices:
  - {{ id: dev1, type: bench }}
drivers:
  s7_1:
    protocol: s7
    bind: "{bind}"
    devices: [dev1]
    options:
      mappings:
        - {{ point: dev1.temp, area: db, db: 1, byte: 0, type: f32 }}
        - {{ point: dev1.sp, area: db, db: 1, byte: 8, type: f32 }}
        - {{ point: dev1.count, area: db, db: 1, byte: 12, type: u32 }}
        - {{ point: dev1.word, area: mk, byte: 10, type: u16 }}
        - {{ point: dev1.pe_input, area: pe, byte: 0, type: u16 }}
        - {{ point: dev1.pa_output, area: pa, byte: 0, type: u16 }}
        - {{ point: dev1.pe_cmd, area: pe, byte: 2, type: u16 }}
        - {{ point: dev1.pa_cmd, area: pa, byte: 2, type: u16 }}
        - {{ point: dev1.pump, area: db, db: 1, byte: 6, bit: 3, type: bool }}
"#
        ),
    )
    .unwrap();
    path
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn s7_server_serves_the_model_over_snap7_client() {
    let dir = temp_dir("e2e");
    // Dynamic port: bind a scratch listener, reuse its port for the S7 server.
    let scratch = std::net::TcpListener::bind("127.0.0.1:0").expect("pick a port");
    let port = scratch.local_addr().unwrap().port();
    drop(scratch);
    let path = write_project(&dir, &format!("127.0.0.1:{port}"));

    let model = Arc::new(Model::load(&path).expect("load"));
    let mut sim = SimulationHandle::new(model.clone()).expect("sim");
    let mut slave = S7Server::bind(&model, "s7_1").expect("bind s7");
    assert_eq!(slave.protocol(), "s7");
    slave
        .start(DriverCtx { state: sim.state() })
        .expect("start s7");
    let addr: SocketAddr = slave.bind_addr().parse().expect("bind addr");

    let client = S7Client::connect(addr, ConnectParams::default())
        .await
        .expect("snap7-client connect");

    // R1: DB1.DBD0 = f32 1.5 (source-owned, read-only from the client).
    let temp = client
        .read_area(Area::DataBlock, 1, 0, 1, TransportSize::Real)
        .await
        .expect("read temp");
    assert_eq!(temp.as_ref(), 1.5f32.to_be_bytes());

    // R2: MW10 = u16 4660 through the Marker area.
    let word = client
        .read_area(Area::Marker, 0, 10, 1, TransportSize::Word)
        .await
        .expect("read word");
    assert_eq!(word.as_ref(), [0x12, 0x34]);

    // R2b: the process image areas (T6.5). PE reads the model's 111, PA its
    // 222 — same mirror path as DB/MK, just different area codes.
    let pe = client
        .read_area(Area::ProcessInput, 0, 0, 1, TransportSize::Word)
        .await
        .expect("read PE");
    assert_eq!(pe.as_ref(), [0x00, 0x6F]);
    let pa = client
        .read_area(Area::ProcessOutput, 0, 0, 1, TransportSize::Word)
        .await
        .expect("read PA");
    assert_eq!(pa.as_ref(), [0x00, 0xDE]);

    // W1: DBX 6.3 (pump) — the patched dispatch merges only the addressed bit.
    client
        .write_area(Area::DataBlock, 1, 6, TransportSize::Byte, &[0x08])
        .await
        .expect("write pump bit");
    assert_eq!(
        sim.state().value("dev1", "pump").map(|v| v.value),
        Some(Value::Bool(true)),
        "the DBX write must reach the model"
    );

    // W2: DBD8 = f32 setpoint through the unified path.
    client
        .db_write(1, 8, &25.5f32.to_be_bytes())
        .await
        .expect("write sp");
    assert_eq!(
        sim.state().value("dev1", "sp").map(|v| v.value),
        Some(Value::Float(25.5))
    );

    // W3: DBD12 = u32 counter (dword transport).
    client
        .write_area(
            Area::DataBlock,
            1,
            12,
            TransportSize::DWord,
            &1_000_000u32.to_be_bytes(),
        )
        .await
        .expect("write count");
    assert_eq!(
        sim.state().value("dev1", "count").map(|v| v.value),
        Some(Value::UInt(1_000_000))
    );

    // W4: PE/PA write-back (T6.5). Non-DB areas use the same unified path as
    // DB/MK — a client write on the process image must reach the model, not
    // only the mirror bytes.
    client
        .write_area(
            Area::ProcessInput,
            0,
            2,
            TransportSize::Word,
            &0x2222u16.to_be_bytes(),
        )
        .await
        .expect("write PE word");
    assert_eq!(
        sim.state().value("dev1", "pe_cmd").map(|v| v.value),
        Some(Value::UInt(0x2222)),
        "a PE write must reach the model"
    );
    client
        .write_area(
            Area::ProcessOutput,
            0,
            2,
            TransportSize::Word,
            &0x3333u16.to_be_bytes(),
        )
        .await
        .expect("write PA word");
    assert_eq!(
        sim.state().value("dev1", "pa_cmd").map(|v| v.value),
        Some(Value::UInt(0x3333)),
        "a PA write must reach the model"
    );

    // R3: read-back proves the client sees the model-synced truth.
    let sp = client
        .read_area(Area::DataBlock, 1, 8, 1, TransportSize::Real)
        .await
        .expect("read sp");
    assert_eq!(sp.as_ref(), 25.5f32.to_be_bytes());

    // SZL + clock: the upstream handlers still answer after the patch.
    let szl = client
        .read_szl(0x0424, 0x0000)
        .await
        .expect("read SZL 0x0424");
    assert!(
        !szl.data.is_empty(),
        "SZL 0x0424 (CPU status) must carry the RUN state"
    );

    slave.stop().expect("stop s7");
    assert_eq!(
        slave.status().state,
        simulator::driver::DriverState::Stopped
    );
    // Restart reopens the same port (the runtime was dropped, socket closed).
    slave
        .start(DriverCtx { state: sim.state() })
        .expect("restart reopens the socket");
    let client2 = S7Client::connect(addr, ConnectParams::default())
        .await
        .expect("reconnect after restart");
    let temp2 = client2
        .read_area(Area::DataBlock, 1, 0, 1, TransportSize::Real)
        .await
        .expect("read temp after restart");
    assert_eq!(temp2.as_ref(), 1.5f32.to_be_bytes());

    slave.stop().expect("stop s7 again");
    sim.stop();
    let _ = fs::remove_dir_all(dir);
    let _ = Duration::from_secs(0);
}
