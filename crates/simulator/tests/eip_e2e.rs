//! EtherNet/IP e2e (T5.4): explicit Logix tags via the third-party
//! `rust-ethernet-ip` client, Class 1 implicit I/O via the library's own
//! scanner, dynamic ports, and write-back through the unified path.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use ethernetip_connections::{
    open_scanner_connection, Assembly, AssemblyKind, AssemblyRegistry, ScannerConfig,
};
use rust_ethernet_ip::{EipClient, PlcValue};

use sim_core::model::Model;
use sim_core::value::Value;
use simulator::driver::{DriverCtx, ProtocolDriver};
use simulator::eip::EipServer;
use simulator::simulation::SimulationHandle;

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("simulator-v2-eip-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

use std::fs;

fn write_project(dir: &Path, explicit: u16, io_tcp: u16, io_udp: u16) -> PathBuf {
    let path = dir.join("plant.yaml");
    fs::write(
        &path,
        format!(
            r#"
version: 1
plant: {{ id: eip-bench }}
simulation: {{ tick_ms: 20, clock: virtual, epoch_ms: 0 }}
rest: {{ enabled: false }}
device_types:
  bench:
    variables:
      - {{ id: temp, type: f32, kind: measurement, access: R, owner: source, default: 1.5,
          source: {{ constant: {{ value: 1.5 }} }} }}
      - {{ id: word, type: u16, kind: measurement, access: R, owner: source, default: 4660,
          source: {{ constant: {{ value: 4660 }} }} }}
      - {{ id: pump, type: bool, kind: control, access: RW, owner: client, default: true }}
      - {{ id: setpoint, type: f32, kind: control, access: RW, owner: client, default: 0 }}
      - {{ id: pump_cmd, type: bool, kind: control, access: RW, owner: client, default: false }}
      - {{ id: word_cmd, type: u16, kind: control, access: RW, owner: client, default: 0 }}
devices:
  - {{ id: dev1, type: bench }}
drivers:
  eip1:
    protocol: eip
    bind: "127.0.0.1:{explicit}"
    devices: [dev1]
    options:
      io_tcp_bind: "127.0.0.1:{io_tcp}"
      io_udp_bind: "127.0.0.1:{io_udp}"
      run_idle_header: true
      tags:
        - {{ point: dev1.temp, tag: Temp, type: real }}
        - {{ point: dev1.word, tag: Word, type: uint }}
        - {{ point: dev1.pump, tag: Pump, type: bool }}
        - {{ point: dev1.setpoint, tag: Setpoint, type: real }}
        - {{ point: dev1.pump_cmd, tag: PumpCmd, type: bool }}
        - {{ point: dev1.word_cmd, tag: WordCmd, type: uint }}
      assemblies:
        - {{ instance: 100, kind: input, size: 16 }}
        - {{ instance: 101, kind: output, size: 16 }}
      assembly_points:
        - {{ point: dev1.temp, assembly: 100, offset: 0, type: real }}
        - {{ point: dev1.pump, assembly: 100, offset: 4, bit: 0, type: bool }}
        - {{ point: dev1.word, assembly: 100, offset: 6, type: uint }}
        - {{ point: dev1.setpoint, assembly: 101, offset: 0, type: real }}
        - {{ point: dev1.pump_cmd, assembly: 101, offset: 4, bit: 0, type: bool }}
        - {{ point: dev1.word_cmd, assembly: 101, offset: 6, type: uint }}
"#
        ),
    )
    .unwrap();
    path
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn eip_explicit_and_class1_serve_the_model() {
    let dir = temp_dir("e2e");
    // Dynamic ports: pick two free TCP ports and one free UDP port.
    let pick = || {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let explicit = pick();
    let io_tcp = pick();
    let io_udp = std::net::UdpSocket::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let path = write_project(&dir, explicit, io_tcp, io_udp);

    let model = Arc::new(Model::load(&path).expect("load"));
    let mut sim = SimulationHandle::new(model.clone()).expect("sim");
    let mut slave = EipServer::bind(&model, "eip1").expect("bind eip");
    assert_eq!(slave.protocol(), "eip");
    slave
        .start(DriverCtx { state: sim.state() })
        .expect("start eip");
    let status = slave.status();
    let bind = status.bind.expect("status bind");
    assert!(
        bind.contains(&format!("explicit=127.0.0.1:{explicit}"))
            && bind.contains(&format!("io=127.0.0.1:{io_tcp}/127.0.0.1:{io_udp}")),
        "status must name both faces: {bind}"
    );

    // --- Explicit messaging: reads, then writes through the unified path ---
    let mut client = EipClient::connect(&format!("127.0.0.1:{explicit}"))
        .await
        .expect("eip explicit connect");
    assert_eq!(
        client.read_tag("Temp").await.expect("read Temp"),
        PlcValue::Real(1.5)
    );
    assert_eq!(
        client.read_tag("Word").await.expect("read Word"),
        PlcValue::Uint(4660)
    );
    assert_eq!(
        client.read_tag("Pump").await.expect("read Pump"),
        PlcValue::Bool(true)
    );

    client
        .write_tag("Setpoint", PlcValue::Real(12.5))
        .await
        .expect("write Setpoint");
    // Tags are poll-synced; wait for the model to observe the write.
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        if sim
            .state()
            .value("dev1", "setpoint")
            .map(|v| v.value)
            .as_ref()
            == Some(&Value::Float(12.5))
        {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "Setpoint never reached the model"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    client
        .write_tag("PumpCmd", PlcValue::Bool(true))
        .await
        .expect("write PumpCmd");
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        if sim
            .state()
            .value("dev1", "pump_cmd")
            .map(|v| v.value)
            .as_ref()
            == Some(&Value::Bool(true))
        {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "PumpCmd never reached the model"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    client
        .write_tag("WordCmd", PlcValue::Uint(0x1234))
        .await
        .expect("write WordCmd");
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        if sim
            .state()
            .value("dev1", "word_cmd")
            .map(|v| v.value)
            .as_ref()
            == Some(&Value::UInt(0x1234))
        {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "WordCmd never reached the model"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // --- Class 1 implicit I/O via the library's own scanner --------------
    let scanner_assemblies = AssemblyRegistry::new();
    scanner_assemblies
        .insert(Assembly::new(100, AssemblyKind::Input, 16))
        .unwrap();
    scanner_assemblies
        .insert(Assembly::new(101, AssemblyKind::Output, 16))
        .unwrap();
    let scanner_cfg = ScannerConfig::new(
        SocketAddr::from(([127, 0, 0, 1], io_tcp)),
        scanner_assemblies.clone(),
        0,
        101,
        100,
        16,
        16,
    )
    .rpi(10_000, 10_000)
    .run_idle_header(true);
    let scanner = open_scanner_connection(scanner_cfg)
        .await
        .expect("Forward_Open to EIP adapter");

    // T→O: input assembly projected from the model.
    let start = std::time::Instant::now();
    loop {
        let input = scanner_assemblies.read(100).unwrap();
        let temp = f32::from_le_bytes([input[0], input[1], input[2], input[3]]);
        let word = u16::from_le_bytes([input[6], input[7]]);
        if (temp - 1.5).abs() < 1e-6 && word == 4660 && input[4] & 1 == 1 {
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "T→O assembly never reflected the model: {input:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // O→T: scanner output assembly flows back into the model.
    let mut output = vec![0u8; 16];
    output[..4].copy_from_slice(&7.5f32.to_le_bytes());
    output[4] |= 1;
    output[6..8].copy_from_slice(&0x4321u16.to_le_bytes());
    scanner_assemblies.update(101, &output).unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        let setpoint = sim.state().value("dev1", "setpoint").map(|v| v.value);
        let word_cmd = sim.state().value("dev1", "word_cmd").map(|v| v.value);
        if setpoint == Some(Value::Float(7.5)) && word_cmd == Some(Value::UInt(0x4321)) {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "O→T assembly never reached the model: setpoint={setpoint:?} word_cmd={word_cmd:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    scanner.close().await.unwrap();

    // --- stop releases both faces; restart reopens them ------------------
    slave.stop().expect("stop eip");
    assert_eq!(
        slave.status().state,
        simulator::driver::DriverState::Stopped
    );
    drop(client);
    slave
        .start(DriverCtx { state: sim.state() })
        .expect("restart reopens the faces");
    let mut client2 = EipClient::connect(&format!("127.0.0.1:{explicit}"))
        .await
        .expect("reconnect after restart");
    assert_eq!(
        client2.read_tag("Temp").await.expect("read Temp again"),
        PlcValue::Real(1.5)
    );

    slave.stop().expect("stop eip again");
    sim.stop();
    let _ = fs::remove_dir_all(dir);
    let _ = u16::MAX;
}
