//! T6.12 (part 1): the S7 type and element semantics the mapping table promises.
//!
//! `s7_e2e.rs` proves the happy path for f32/u16/u32/bool. What was missing is
//! everything a real engineer trips over: the 8-bit types (which only exist as
//! *mapping* types, since the model has no u8/i8), what `length` means per
//! transport, a write touching several items in one PDU, the RTC, and the
//! element-indexed TIMER/COUNTER areas.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use snap7_client::proto::s7::clock::PlcDateTime;
use snap7_client::proto::s7::header::{Area, TransportSize};
use snap7_client::transport::TcpTransport;
use snap7_client::types::ConnectParams;
use snap7_client::{MultiReadItem, MultiWriteItem, S7Client};

use sim_core::model::Model;
use sim_core::value::Value;
use simulator::driver::{DriverCtx, ProtocolDriver};
use simulator::s7::S7Server;
use simulator::simulation::SimulationHandle;

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "simulator-v2-s7-types-{}-{name}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn free_port() -> u16 {
    let scratch = std::net::TcpListener::bind("127.0.0.1:0").expect("pick a port");
    scratch.local_addr().unwrap().port()
}

/// `bench` carries one point per model width the S7 mapping can address.
/// The u8/i8 points are deliberately model-side u16/i16: the model has no
/// 8-bit type, so the *mapping* is what narrows the value.
fn write_project(dir: &Path, bind: &str, options: &str, mappings: &str) -> PathBuf {
    let path = dir.join("plant.yaml");
    std::fs::write(
        &path,
        format!(
            r#"
version: 1
plant: {{ id: s7-types }}
simulation: {{ tick_ms: 20, clock: virtual, epoch_ms: 0 }}
rest: {{ enabled: false }}
device_types:
  bench:
    variables:
      - {{ id: small, type: u16, kind: measurement, access: R, owner: source, default: 200,
          source: {{ constant: {{ value: 200 }} }} }}
      - {{ id: signed, type: i16, kind: measurement, access: R, owner: source, default: -100,
          source: {{ constant: {{ value: -100 }} }} }}
      - {{ id: word, type: u16, kind: measurement, access: R, owner: source, default: 4660,
          source: {{ constant: {{ value: 4660 }} }} }}
      - {{ id: sp, type: f32, kind: control, access: RW, owner: client, default: 0 }}
      - {{ id: count, type: u32, kind: control, access: RW, owner: client, default: 0 }}
      - {{ id: u8_cmd, type: u16, kind: control, access: RW, owner: client, default: 0 }}
      - {{ id: i8_cmd, type: i16, kind: control, access: RW, owner: client, default: 0 }}
      - {{ id: bank0, type: u16, kind: control, access: RW, owner: client, default: 1 }}
      - {{ id: bank1, type: u16, kind: control, access: RW, owner: client, default: 2 }}
      - {{ id: bank2, type: u16, kind: control, access: RW, owner: client, default: 3 }}
      - {{ id: bank3, type: u16, kind: control, access: RW, owner: client, default: 4 }}
devices:
  - {{ id: dev1, type: bench }}
drivers:
  s7_1:
    protocol: s7
    bind: "{bind}"
    devices: [dev1]
    options:
{options}
      mappings:
{mappings}
"#
        ),
    )
    .unwrap();
    path
}

struct Slave {
    dir: PathBuf,
    sim: SimulationHandle,
    server: S7Server,
    addr: std::net::SocketAddr,
}

impl Slave {
    async fn start(name: &str, options: &str, mappings: &str) -> Self {
        let dir = temp_dir(name);
        let port = free_port();
        let path = write_project(&dir, &format!("127.0.0.1:{port}"), options, mappings);
        let model = Arc::new(
            Model::load(&path).unwrap_or_else(|error| panic!("fixture must load: {error}")),
        );
        let sim = SimulationHandle::new(model.clone()).expect("sim");
        let mut server = S7Server::bind(&model, "s7_1")
            .unwrap_or_else(|error| panic!("bind must succeed: {error}"));
        server
            .start(DriverCtx { state: sim.state() })
            .expect("start s7");
        let addr = server.bind_addr().parse().expect("bind addr");
        tokio::time::sleep(Duration::from_millis(120)).await;
        Self {
            dir,
            sim,
            server,
            addr,
        }
    }

    async fn client(&self) -> S7Client<TcpTransport> {
        S7Client::connect(self.addr, ConnectParams::default())
            .await
            .expect("snap7-client connect")
    }

    fn model(&self, variable: &str) -> Option<Value> {
        self.sim.state().value("dev1", variable).map(|v| v.value)
    }
}

impl Drop for Slave {
    fn drop(&mut self) {
        let _ = self.server.stop();
        self.sim.stop();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// The 8-bit cells sit on their own addresses (12, 16) rather than back to
/// back. Were `u8`/`i8` ever widened to two bytes again, adjacent cells would
/// overlap and the fixture would be **rejected at load**, burying the reason
/// under a mapping error. Spaced apart, only the 8-bit assertion goes red.
const BASE_MAPPINGS: &str = r#"        - { point: dev1.small, area: mk, byte: 20, type: u8 }
        - { point: dev1.signed, area: mk, byte: 22, type: i8 }
        - { point: dev1.word, area: mk, byte: 10, type: u16 }
        - { point: dev1.sp, area: db, db: 1, byte: 0, type: f32 }
        - { point: dev1.count, area: db, db: 1, byte: 4, type: u32 }
        - { point: dev1.u8_cmd, area: db, db: 1, byte: 12, type: u8 }
        - { point: dev1.i8_cmd, area: db, db: 1, byte: 16, type: i8 }"#;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_8_bit_mapping_types_round_trip() {
    let slave = Slave::start("widths", "      push_ms: 50", BASE_MAPPINGS).await;
    let client = slave.client().await;

    // The mapping type, not the model type, decides the wire width: `small` is
    // a u16 in the model and one byte (200) on the wire.
    let small = client
        .read_area(Area::Marker, 0, 20, 1, TransportSize::Byte)
        .await
        .expect("read u8");
    assert_eq!(small.as_ref(), [200], "u8 mapping is one byte");

    // -100 as i8 is 0x9C two's complement.
    let signed = client
        .read_area(Area::Marker, 0, 22, 1, TransportSize::Byte)
        .await
        .expect("read i8");
    assert_eq!(signed.as_ref(), [0x9C], "i8 maps -100 to its two's byte");

    // Writes come back the same way, through the model rather than the mirror.
    client
        .write_area(Area::DataBlock, 1, 12, TransportSize::Byte, &[0x2A])
        .await
        .expect("write u8 cmd");
    client
        .write_area(Area::DataBlock, 1, 16, TransportSize::Byte, &[0x9C])
        .await
        .expect("write i8 cmd");
    // The model owns the width: `u8_cmd`/`i8_cmd` are u16/i16 points, so the
    // 8-bit wire value lands as the model's own integer kind.
    assert_eq!(slave.model("u8_cmd"), Some(Value::UInt(42)));
    assert_eq!(
        slave.model("i8_cmd"),
        Some(Value::Int(-100)),
        "an i8 write must sign-extend in the model, not land as 156"
    );

    // Each 8-bit cell keeps its own byte: reading them back individually must
    // return what was written to that one.
    let u8_back = client
        .read_area(Area::DataBlock, 1, 12, 1, TransportSize::Byte)
        .await
        .expect("read back u8");
    let i8_back = client
        .read_area(Area::DataBlock, 1, 16, 1, TransportSize::Byte)
        .await
        .expect("read back i8");
    assert_eq!(u8_back.as_ref(), [0x2A]);
    assert_eq!(i8_back.as_ref(), [0x9C]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn length_is_an_element_count_per_transport() {
    let slave = Slave::start("length", "      push_ms: 50", BASE_MAPPINGS).await;
    let client = slave.client().await;

    // MW10 holds 0x1234. The same address read as four transports must yield
    // the four documented element widths (WORD/INT 2, DWORD/REAL 4).
    let word = client
        .read_area(Area::Marker, 0, 10, 1, TransportSize::Word)
        .await
        .expect("word");
    assert_eq!(word.as_ref(), [0x12, 0x34], "WORD is 2 bytes");
    let int = client
        .read_area(Area::Marker, 0, 10, 1, TransportSize::Int)
        .await
        .expect("int");
    assert_eq!(int.as_ref(), [0x12, 0x34], "INT is 2 bytes");
    assert_eq!(
        i16::from_be_bytes([int[0], int[1]]),
        4660,
        "INT decodes as signed"
    );

    // The neighbouring marker bytes are unassigned, so they read as zero: the
    // point is that DWORD returned 4 bytes, not that the tail is interesting.
    let dword = client
        .read_area(Area::Marker, 0, 10, 1, TransportSize::DWord)
        .await
        .expect("dword");
    assert_eq!(dword.as_ref(), [0x12, 0x34, 0x00, 0x00], "DWORD is 4 bytes");

    let real = client
        .read_area(Area::DataBlock, 1, 0, 1, TransportSize::Real)
        .await
        .expect("real");
    assert_eq!(real.as_ref(), 0.0f32.to_be_bytes(), "REAL is 4 bytes");

    // length > 1 counts elements, so 2 words is 4 bytes.
    let pair = client
        .read_area(Area::Marker, 0, 10, 2, TransportSize::Word)
        .await
        .expect("two words");
    assert_eq!(pair.as_ref().len(), 4, "length counts elements");
    assert_eq!(&pair.as_ref()[..2], [0x12, 0x34]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_pdu_can_write_several_items() {
    let slave = Slave::start("multi-write", "      push_ms: 50", BASE_MAPPINGS).await;
    let client = slave.client().await;

    client
        .write_multi_vars(&[
            MultiWriteItem::db(1, 0, 7.5f32.to_be_bytes().to_vec()),
            MultiWriteItem::db(1, 4, 999_999u32.to_be_bytes().to_vec()),
        ])
        .await
        .expect("multi-item write");

    assert_eq!(slave.model("sp"), Some(Value::Float(7.5)));
    assert_eq!(slave.model("count"), Some(Value::UInt(999_999)));

    let read_back = client
        .read_multi_vars(&[MultiReadItem::db(1, 0, 4), MultiReadItem::db(1, 4, 4)])
        .await
        .expect("multi-item read");
    assert_eq!(read_back[0].as_ref(), 7.5f32.to_be_bytes());
    assert_eq!(read_back[1].as_ref(), 999_999u32.to_be_bytes());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_read_beyond_the_pdu_item_limit_is_batched_not_dropped() {
    // 25 items exceeds Siemens' 20-items-per-PDU cap, so snap7-client splits the
    // request into batches. The server must answer every batch and every item
    // must come back with its own value — a server that answered only the first
    // PDU would leave items 20..=24 as zeros.
    let variables = (0..25)
        .map(|i| {
            format!(
                "      - {{ id: m{i}, type: u16, kind: measurement, access: R, owner: source, \
default: {i}, source: {{ constant: {{ value: {i} }} }} }}"
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    let mappings = (0..25)
        .map(|i| {
            format!(
                "        - {{ point: dev1.m{i}, area: mk, byte: {}, type: u16 }}",
                i * 2
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    let dir = temp_dir("batching");
    let bind = format!("127.0.0.1:{}", free_port());
    let path = dir.join("plant.yaml");
    std::fs::write(
        &path,
        format!(
            r#"
version: 1
plant: {{ id: s7-batching }}
simulation: {{ tick_ms: 20, clock: virtual, epoch_ms: 0 }}
rest: {{ enabled: false }}
device_types:
  bench:
    variables:
{variables}
devices:
  - {{ id: dev1, type: bench }}
drivers:
  s7_1:
    protocol: s7
    bind: "{bind}"
    devices: [dev1]
    options:
      mappings:
{mappings}
"#
        ),
    )
    .unwrap();

    let model = Arc::new(Model::load(&path).expect("25-point fixture must load"));
    let mut sim = SimulationHandle::new(model.clone()).expect("sim");
    let mut server = S7Server::bind(&model, "s7_1").expect("bind");
    server
        .start(DriverCtx { state: sim.state() })
        .expect("start");
    let addr = server.bind_addr().parse().expect("addr");
    tokio::time::sleep(Duration::from_millis(120)).await;

    let client = S7Client::connect(addr, ConnectParams::default())
        .await
        .expect("connect");
    let items: Vec<MultiReadItem> = (0..25)
        .map(|i| MultiReadItem {
            area: Area::Marker,
            db_number: 0,
            start: i * 2,
            length: 2,
            transport: TransportSize::Word,
        })
        .collect();
    let read = client.read_multi_vars(&items).await.expect("25-item read");

    assert_eq!(read.len(), 25, "every item must be answered");
    for (index, bytes) in read.iter().enumerate() {
        assert_eq!(bytes.len(), 2, "item {index} lost its width");
        assert_eq!(
            u16::from_be_bytes([bytes[0], bytes[1]]),
            index as u16,
            "item {index} is not its own point's value"
        );
    }

    let _ = server.stop();
    sim.stop();
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_real_time_clock_round_trips() {
    let slave = Slave::start("clock", "      push_ms: 50", BASE_MAPPINGS).await;
    let client = slave.client().await;

    let wanted = PlcDateTime {
        year: 2026,
        month: 12,
        day: 15,
        hour: 20,
        minute: 4,
        second: 6,
        millisecond: 700,
        weekday: 2,
    };
    client.set_clock(&wanted).await.expect("set clock");
    let got = client.read_clock().await.expect("read clock");

    assert_eq!(got.year, wanted.year);
    assert_eq!(got.month, wanted.month);
    assert_eq!(got.day, wanted.day);
    assert_eq!(got.hour, wanted.hour);
    assert_eq!(got.minute, wanted.minute);
    assert_eq!(got.second, wanted.second);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn timer_and_counter_addresses_are_element_indices() {
    // TIMER/COUNTER are not in the model mapping table (v1 excludes them too,
    // and their wire form is an element index, not a byte/bit pair), but the
    // server must not alias them: T5 has to be reachable without also being
    // T0, which is the exact bug an 8-bit-shifted encoder produces.
    let slave = Slave::start("tc", "      push_ms: 50", BASE_MAPPINGS).await;
    let client = slave.client().await;

    client
        .write_area(Area::Timer, 0, 5, TransportSize::Timer, &[0xAA, 0xBB])
        .await
        .expect("write T5");
    assert_eq!(
        client
            .read_area(Area::Timer, 0, 5, 1, TransportSize::Timer)
            .await
            .expect("read T5")
            .as_ref(),
        [0xAA, 0xBB],
        "T5 must hold what was written to T5"
    );
    assert_eq!(
        client
            .read_area(Area::Timer, 0, 0, 1, TransportSize::Timer)
            .await
            .expect("read T0")
            .as_ref(),
        [0x00, 0x00],
        "writing T5 must not alias T0"
    );

    client
        .write_area(Area::Counter, 0, 3, TransportSize::Counter, &[0x12, 0x34])
        .await
        .expect("write C3");
    assert_eq!(
        client
            .read_area(Area::Counter, 0, 3, 1, TransportSize::Counter)
            .await
            .expect("read C3")
            .as_ref(),
        [0x12, 0x34]
    );
}
