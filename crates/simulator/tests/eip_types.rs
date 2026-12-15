//! T6.13 (part 1): the CIP atomic types the EIP mapping table promises.
//!
//! `eip_e2e.rs` proves the Happy path for Real/Uint/Bool. The table has eleven
//! `EipTagType` variants and the client decodes all of them (`values.rs`
//! SINT..LREAL), so a mapping that silently narrowed LREAL to REAL would not be
//! caught by the existing test.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use rust_ethernet_ip::{EipClient, PlcValue};

use sim_core::model::Model;
use sim_core::value::Value;
use simulator::driver::{DriverCtx, ProtocolDriver};
use simulator::eip::EipServer;
use simulator::simulation::SimulationHandle;

use std::time::Duration;

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "simulator-v2-eip-types-{}-{name}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .expect("pick a port")
        .local_addr()
        .unwrap()
        .port()
}

/// One control point per 8/16/32/64-bit CIP scalar. Model types are the widest
/// integer the model has for the family (i64/u64/f64), so the *mapping* type is
/// what narrows the wire value — the same contract the S7 face asserts.
const VARIABLES: &str = r#"
      - { id: sint_cmd, type: i64, kind: control, access: RW, owner: client, default: 0 }
      - { id: int_cmd, type: i64, kind: control, access: RW, owner: client, default: 0 }
      - { id: dint_cmd, type: i64, kind: control, access: RW, owner: client, default: 0 }
      - { id: lint_cmd, type: i64, kind: control, access: RW, owner: client, default: 0 }
      - { id: usint_cmd, type: u64, kind: control, access: RW, owner: client, default: 0 }
      - { id: uint_cmd, type: u64, kind: control, access: RW, owner: client, default: 0 }
      - { id: udint_cmd, type: u64, kind: control, access: RW, owner: client, default: 0 }
      - { id: ulint_cmd, type: u64, kind: control, access: RW, owner: client, default: 0 }
      - { id: lreal_cmd, type: f64, kind: control, access: RW, owner: client, default: 0 }"#;

const TAGS: &str = r#"
        - { point: dev1.sint_cmd, tag: SintCmd, type: sint }
        - { point: dev1.int_cmd, tag: IntCmd, type: int }
        - { point: dev1.dint_cmd, tag: DintCmd, type: dint }
        - { point: dev1.lint_cmd, tag: LintCmd, type: lint }
        - { point: dev1.usint_cmd, tag: UsintCmd, type: usint }
        - { point: dev1.uint_cmd, tag: UintCmd, type: uint }
        - { point: dev1.udint_cmd, tag: UdintCmd, type: udint }
        - { point: dev1.ulint_cmd, tag: UlintCmd, type: ulint }
        - { point: dev1.lreal_cmd, tag: LrealCmd, type: lreal }"#;

fn write_project(dir: &Path, bind: &str) -> PathBuf {
    let path = dir.join("plant.yaml");
    std::fs::write(
        &path,
        format!(
            r#"
version: 1
plant: {{ id: eip-types }}
simulation: {{ tick_ms: 20, clock: virtual, epoch_ms: 0 }}
rest: {{ enabled: false }}
device_types:
  bench:
    variables:
{VARIABLES}
devices:
  - {{ id: dev1, type: bench }}
drivers:
  eip1:
    protocol: eip
    bind: "{bind}"
    devices: [dev1]
    options:
      tags:
{TAGS}
"#
        ),
    )
    .unwrap();
    path
}

struct Slave {
    dir: PathBuf,
    sim: SimulationHandle,
    server: EipServer,
    addr: String,
}

impl Slave {
    async fn start(name: &str) -> Self {
        let dir = temp_dir(name);
        let path = write_project(&dir, &format!("127.0.0.1:{}", free_port()));
        let model = Arc::new(Model::load(&path).expect("fixture must load"));
        let sim = SimulationHandle::new(model.clone()).expect("sim");
        let mut server = EipServer::bind(&model, "eip1").expect("bind eip");
        server
            .start(DriverCtx { state: sim.state() })
            .expect("start eip");
        let addr = server.bind_addr().to_string();
        tokio::time::sleep(Duration::from_millis(120)).await;
        Self {
            dir,
            sim,
            server,
            addr,
        }
    }

    fn model(&self, variable: &str) -> Option<Value> {
        self.sim.state().value("dev1", variable).map(|v| v.value)
    }

    /// Wait until the model observes `expected` for `variable`.
    async fn wait_model(&self, variable: &'static str, expected: Value) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        loop {
            if self.model(variable) == Some(expected.clone()) {
                return;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "{variable} never reached the model: {:?}",
                self.model(variable)
            );
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    }
}

impl Drop for Slave {
    fn drop(&mut self) {
        let _ = self.server.stop();
        self.sim.stop();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// (tag, written value, model variable, model value).
const CASES: &[(&str, PlcValue, &str, Value)] = &[
    (
        "SintCmd",
        PlcValue::Sint(-128),
        "sint_cmd",
        Value::Int(-128),
    ),
    (
        "IntCmd",
        PlcValue::Int(-30_000),
        "int_cmd",
        Value::Int(-30_000),
    ),
    (
        "DintCmd",
        PlcValue::Dint(-2_000_000_000),
        "dint_cmd",
        Value::Int(-2_000_000_000),
    ),
    (
        "LintCmd",
        PlcValue::Lint(-8_000_000_000_000),
        "lint_cmd",
        Value::Int(-8_000_000_000_000),
    ),
    (
        "UsintCmd",
        PlcValue::Usint(255),
        "usint_cmd",
        Value::UInt(255),
    ),
    (
        "UintCmd",
        PlcValue::Uint(65_000),
        "uint_cmd",
        Value::UInt(65_000),
    ),
    (
        "UdintCmd",
        PlcValue::Udint(4_000_000_000),
        "udint_cmd",
        Value::UInt(4_000_000_000),
    ),
    (
        "UlintCmd",
        PlcValue::Ulint(7_000_000_000_000_000),
        "ulint_cmd",
        Value::UInt(7_000_000_000_000_000),
    ),
    (
        "LrealCmd",
        PlcValue::Lreal(3.25),
        "lreal_cmd",
        Value::Float(3.25),
    ),
];

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_cip_atomic_type_round_trips_through_the_model() {
    let slave = Slave::start("matrix").await;
    let mut client = EipClient::connect(&slave.addr)
        .await
        .expect("eip explicit connect");

    for (tag, value, _variable, _model) in CASES {
        client
            .write_tag(tag, value.clone())
            .await
            .unwrap_or_else(|error| panic!("write {tag}: {error}"));
    }
    for (tag, value, variable, model) in CASES {
        slave.wait_model(variable, model.clone()).await;
        let read_back = client
            .read_tag(tag)
            .await
            .unwrap_or_else(|error| panic!("read {tag}: {error}"));
        assert_eq!(&read_back, value, "tag {tag} did not round-trip");
    }
}
