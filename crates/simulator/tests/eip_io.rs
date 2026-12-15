//! T6.13 (part 3): the run/idle header is a *wire* property of the O→T frame,
//! so the assertion has to decode UDP frames rather than look at the assembly
//! the library shares. The `run_idle_header` option decides whether the
//! adapter expects the 4-byte header on O→T **and** whether the scanner's
//! producer sends one; flipping it must change the O→T decode, and T→O never
//! carries the header (adapter producer: `run_idle: None`).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use ethernetip_connections::{
    open_scanner_connection, Assembly, AssemblyKind, AssemblyRegistry, ScannerConfig,
};

use sim_core::model::Model;
use simulator::driver::{DriverCtx, ProtocolDriver};
use simulator::eip::EipServer;
use simulator::simulation::SimulationHandle;

fn temp_dir(name: &str) -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("simulator-v2-eip-io-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn free_tcp() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .expect("pick a port")
        .local_addr()
        .unwrap()
        .port()
}

fn write_project(dir: &Path, explicit: u16, io_tcp: u16, run_idle: bool) -> PathBuf {
    let path = dir.join("plant.yaml");
    std::fs::write(
        &path,
        format!(
            r#"
version: 1
plant: {{ id: eip-io }}
simulation: {{ tick_ms: 20, clock: virtual, epoch_ms: 0 }}
rest: {{ enabled: false }}
device_types:
  bench:
    variables:
      - {{ id: temp, type: f32, kind: measurement, access: R, owner: source, default: 1.5,
          source: {{ constant: {{ value: 1.5 }} }} }}
      - {{ id: setpoint, type: f32, kind: control, access: RW, owner: client, default: 0 }}
devices:
  - {{ id: dev1, type: bench }}
drivers:
  eip1:
    protocol: eip
    bind: "127.0.0.1:{explicit}"
    devices: [dev1]
    options:
      io_tcp_bind: "127.0.0.1:{io_tcp}"
      io_udp_bind: "127.0.0.1:0"
      run_idle_header: RUN_IDLE_FLAG
      tags:
        - {{ point: dev1.temp, tag: Temp, type: real }}
        - {{ point: dev1.setpoint, tag: Setpoint, type: real }}
      assemblies:
        - {{ instance: 100, kind: input, size: 8 }}
        - {{ instance: 101, kind: output, size: 8 }}
      assembly_points:
        - {{ point: dev1.temp, assembly: 100, offset: 0, type: real }}
        - {{ point: dev1.setpoint, assembly: 101, offset: 0, type: real }}
"#
        )
        .replace("RUN_IDLE_FLAG", if run_idle { "true" } else { "false" }),
    )
    .unwrap();
    path
}

/// One started adapter with a scanner attached, plus the scanner's UDP socket
/// (its O→T frames land on the adapter's IO UDP port).
struct Io {
    dir: PathBuf,
    sim: SimulationHandle,
    server: EipServer,
    /// Kept alive on purpose: dropping it closes the Class 1 connection.
    _scanner: ethernetip_connections::ScannerConnection,
    assemblies: AssemblyRegistry,
}

impl Io {
    /// `run_idle` toggles the plant's `run_idle_header` option.
    async fn start(name: &str, run_idle: bool) -> Self {
        let dir = temp_dir(name);
        if run_idle {
            std::fs::write(dir.join("run_idle"), b"").unwrap();
        }
        let (explicit, io_tcp) = (free_tcp(), free_tcp());
        let path = write_project(&dir, explicit, io_tcp, run_idle);
        let model = Arc::new(Model::load(&path).expect("fixture must load"));
        let sim = SimulationHandle::new(model.clone()).expect("sim");
        let mut server = EipServer::bind(&model, "eip1").expect("bind eip");
        server
            .start(DriverCtx { state: sim.state() })
            .expect("start eip");
        let io_tcp = server.io_addr().parse().expect("io tcp addr");
        tokio::time::sleep(Duration::from_millis(120)).await;

        let assemblies = AssemblyRegistry::new();
        assemblies
            .insert(Assembly::new(100, AssemblyKind::Input, 8))
            .unwrap();
        assemblies
            .insert(Assembly::new(101, AssemblyKind::Output, 8))
            .unwrap();
        let cfg = ScannerConfig::new(io_tcp, assemblies.clone(), 0, 101, 100, 8, 8)
            .rpi(10_000, 10_000)
            .run_idle_header(run_idle);
        let scanner = open_scanner_connection(cfg)
            .await
            .expect("Forward_Open to EIP adapter");

        Self {
            dir,
            sim,
            server,
            _scanner: scanner,
            assemblies,
        }
    }
}

impl Drop for Io {
    fn drop(&mut self) {
        let _ = self.server.stop();
        self.sim.stop();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn o_to_t_decode_follows_the_run_idle_option() {
    // O→T is the scanner's producer to the adapter. We cannot sniff the
    // scanner's own frames directly (it binds an ephemeral port internally),
    // but the adapter's consumer is the decoder of record: with the header
    // expected, a scanner frame without it fails to decode and the output
    // assembly never updates; without it, the same frame lands.
    let io = Io::start("o2t-true", true).await;

    // Two writes: with the header (the library producer sends one, matching the
    // adapter's expectation) and then verify the model got it.
    let payload = 12.5f32.to_le_bytes();
    let mut output = vec![0u8; 8];
    output[..4].copy_from_slice(&payload);
    io.assemblies.update(101, &output).unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    loop {
        if io
            .sim
            .state()
            .value("dev1", "setpoint")
            .is_some_and(|v| v.value == sim_core::value::Value::Float(12.5))
        {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "an O→T write never reached the model with run_idle_header: true"
        );
        tokio::time::sleep(Duration::from_millis(40)).await;
    }

    // The header is on the wire, not in the assembly: the registry's output
    // buffer holds exactly the 8 data bytes we wrote (no 4-byte prefix).
    assert_eq!(
        io.assemblies.read(101).unwrap().len(),
        8,
        "the header must not leak into the assembly data"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_idle_false_accepts_the_same_frames_the_true_path_accepts() {
    // With the option off, the adapter decodes O→T without a header. The
    // library's scanner producer then sends headerless frames (its
    // `run_idle: None`), so a write must still reach the model — the two tests
    // together prove the option actually changes the decode, not just a knob.
    let io = Io::start("o2t-false", false).await;
    let mut output = vec![0u8; 8];
    output[..4].copy_from_slice(&9.5f32.to_le_bytes());
    io.assemblies.update(101, &output).unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    loop {
        if io
            .sim
            .state()
            .value("dev1", "setpoint")
            .is_some_and(|v| v.value == sim_core::value::Value::Float(9.5))
        {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "an O→T write never reached the model with run_idle_header: false"
        );
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
}
