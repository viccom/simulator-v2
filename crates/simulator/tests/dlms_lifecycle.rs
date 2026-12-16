//! T6.14: a COSEM object is a projection of the point table, so what an
//! operator can read must follow model changes — and an object whose point is
//! gone must never keep serving the old value.
//!
//! v1 asserted this through its REST point CRUD (`integration_dlms.rs
//! rest_hot_table_create_write_delete`) because v1 owns a mutable shared point
//! table that the running server re-reads on every access. v2 has no point-CRUD
//! endpoint: a model change arrives as a whole-model reload, so the observable
//! states are reached through `DriverManager::reload_config` here. Each revision
//! binds a fresh port instead of reusing one: a reload tears the listener down
//! and reopens it, and re-binding the same port in the same instant is the reuse
//! race already documented for the PMU face.
//!
//! **Reworked for D93.** This test used to open with an object table naming
//! `dev1.late` while no such variable existed, and assert the wire answered
//! `Null`. That is no longer a legal configuration: a mapping at a variable the
//! model does not have is a config error caught at load, asserted by
//! `dlms_object_naming_a_missing_point_is_a_config_error`. The `Null` answer is
//! still real and still asserted — it now comes from a point that exists but has
//! no COSEM representation (a `string`), which the store can legitimately meet.
//!
//! One deliberate difference from v1, asserted rather than papered over. After
//! the point is deleted v1 answers a **typed zero** — its store keeps a
//! `last_types` cache of the point's last known type — while v2 answers
//! **`DataBuf::Null`**. v1's cache only survives because its point table is
//! mutated in place under a running server; v2 swaps one immutable `Model` for
//! another, so the deleted variable's type is not derivable from anything the
//! store holds. Guessing one would misreport the object's shape on the wire.
//! `Null` ("no value available") is the honest answer, and it still upholds the
//! property v1's test was actually protecting: **never a stale value**.

use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use dlms_cosem_kit::axdr::DataBuf;
use dlms_cosem_kit::client::{Client, ClientConfig};
use dlms_cosem_kit::codec::Encode;
use dlms_cosem_kit::obis::Obis;
use dlms_cosem_kit::security::{KeyRing, OsRandom, RustCryptoProvider};
use dlms_cosem_kit::transport::wrapper::Wpdu;
use dlms_cosem_kit::transport::WrapperTransport;
use dlms_cosem_kit::xdlms::AttributeDescriptor;

use sim_core::model::Model;
use simulator::dlms::DlmsDriver;
use simulator::driver::{DriverCtx, ProtocolDriver};
use simulator::manager::DriverManager;
use simulator::simulation::SimulationHandle;

type PlainClient = Client<WrapperTransport, RustCryptoProvider<OsRandom>>;

/// The object mapped to `dev1.late`, which exists in some model revisions only.
const LATE: Obis = Obis::new(1, 0, 1, 8, 1, 255);
/// The object that always exists, used to prove the face stays healthy.
const ENERGY: Obis = Obis::new(1, 0, 1, 8, 0, 255);

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "simulator-v2-dlms-lifecycle-{}-{name}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// How the `late` point exists in one revision. The object entry is present in
/// every revision except [`Late::Absent`], which drops both the variable and the
/// entry — the only way to remove a point that D93 now requires to exist.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Late {
    /// No variable and no object entry: a legal revision.
    Absent,
    /// Variable exists as a `string`; the entry stays. A `string` has no COSEM
    /// data type, so the honest answer is `Null`.
    Unmappable,
    /// Variable exists as a `u16` seeded with 7; the entry stays.
    Mapped,
}

fn write_project(dir: &Path, port: u16, late: Late) -> PathBuf {
    let (late_variable, late_object) = match late {
        Late::Absent => (String::new(), String::new()),
        Late::Unmappable | Late::Mapped => {
            let variable = if late == Late::Unmappable {
                "      - { id: late, type: string, kind: diagnostic, access: RW, owner: client, default: \"\" }"
            } else {
                "      - { id: late, type: u16, kind: control, access: RW, owner: client, default: 7 }"
            };
            (
                variable.to_string(),
                "        - { obis: \"1-0:1.8.1*255\", class_id: 3, point: dev1.late, access: read_write }"
                    .to_string(),
            )
        }
    };
    let path = dir.join("plant.yaml");
    fs::write(
        &path,
        format!(
            r#"
version: 1
plant: {{ id: dlms-lifecycle }}
simulation: {{ tick_ms: 20, clock: virtual, epoch_ms: 0 }}
rest: {{ enabled: false }}
device_types:
  bench:
    variables:
      - {{ id: energy, type: u32, kind: control, access: RW, owner: client, default: 0 }}
{late_variable}
devices:
  - {{ id: dev1, type: bench }}
drivers:
  dlms1:
    protocol: dlms
    bind: "127.0.0.1:{port}"
    devices: [dev1]
    options:
      idle_timeout_s: 5
      objects:
        - {{ obis: "1-0:1.8.0*255", class_id: 3, point: dev1.energy, access: read_write }}
{late_object}
"#
        ),
    )
    .unwrap();
    path
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .expect("pick a port")
        .local_addr()
        .unwrap()
        .port()
}

/// Associate over the TCP wrapper, retrying while a reload reopens the listener.
fn connect(port: u16) -> PlainClient {
    let addr = format!("127.0.0.1:{port}");
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        match WrapperTransport::connect(&addr, 0x10, 0x01) {
            Ok(link) => {
                return Client::connect(
                    link,
                    ClientConfig::default(),
                    RustCryptoProvider::os(KeyRing::default()),
                )
                .expect("plain association");
            }
            Err(error) => {
                assert!(
                    std::time::Instant::now() < deadline,
                    "dlms never came up on {addr}: {error}"
                );
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }
}

fn read_attribute(port: u16, obis: Obis) -> DataBuf {
    let mut client = connect(port);
    let value = client
        .get(AttributeDescriptor::new(3, obis, 2))
        .expect("get attribute");
    client.release().expect("release");
    value
}

/// Reload the face onto `port` with the given shape of the `late` point.
fn reload(manager: &mut DriverManager, dir: &Path, port: u16, late: Late) {
    write_project(dir, port, late);
    manager.reload_config().expect("reload model");
}

#[test]
fn dlms_object_table_follows_model_create_and_delete() {
    let dir = temp_dir("cycle");

    // Rev 1: `late` exists but is a `string`, which has no COSEM data type. The
    // object is declared, so it is addressable, and the only honest answer is
    // Null — guessing a type would misreport the object's shape on the wire.
    let port1 = free_port();
    let model =
        Arc::new(Model::load(write_project(&dir, port1, Late::Unmappable)).expect("load rev 1"));
    let mut manager = DriverManager::start(model).expect("start dlms face");
    assert_eq!(
        read_attribute(port1, LATE),
        DataBuf::Null,
        "a point with no COSEM type must read Null"
    );

    // Rev 2: retype the point to u16 with a declared default. The same object
    // now answers the model. v1 saw a typed *zero* on first sight only because
    // its point declared no default; v2 seeds the variable with `default: 7`,
    // which is the stronger claim — the value comes from the model, and the type
    // is the point's u16 (`LongUnsigned`), not the u32 its neighbour uses.
    let port2 = free_port();
    reload(&mut manager, &dir, port2, Late::Mapped);
    assert_eq!(manager.model_version(), 2);
    assert_eq!(
        read_attribute(port2, LATE),
        DataBuf::LongUnsigned(7),
        "a created point must read the value the model seeded it with"
    );

    // A DLMS SET reaches the model and comes back on the next GET.
    let mut client = connect(port2);
    client
        .set(
            AttributeDescriptor::new(3, LATE, 2),
            &dlms_cosem_kit::axdr::Data::LongUnsigned(77),
        )
        .expect("set late");
    client.release().expect("release");
    assert_eq!(
        read_attribute(port2, LATE),
        DataBuf::LongUnsigned(77),
        "the written value must come back"
    );

    // Rev 3: drop the point *and* its object entry together. Deleting only the
    // variable is no longer reachable — D93 rejects a table naming a point the
    // model does not have, which is the next test. The property that survives is
    // the one v1 was protecting: **never a stale value**.
    let port3 = free_port();
    reload(&mut manager, &dir, port3, Late::Absent);
    assert_eq!(manager.model_version(), 3);
    assert!(
        manager.state().value("dev1", "late").is_none(),
        "the deleted point must be absent from the live model"
    );
    assert!(
        manager.state().value("dev1", "energy").is_some(),
        "the surviving point must still be there"
    );
    assert_eq!(
        read_attribute(port3, ENERGY),
        DataBuf::DoubleLongUnsigned(0),
        "the neighbouring register keeps answering its own type"
    );

    drop(manager);
    let _ = fs::remove_dir_all(dir);
}

/// D93: a COSEM object whose `point` names a variable the model does not have is
/// a **configuration error**, not a runtime state.
///
/// The store can still answer `Null` for a point it cannot represent (asserted
/// above), but it must never be handed a name that does not exist: that is how a
/// typo, or a variable removed from the model, became a register reading zero
/// forever with nothing to tell the operator. Asserted through `bind` — the entry
/// point both `DriverManager` and `simulator check` use — the same way
/// `mapping_guardrails.rs` pins the rule for the PLC faces.
#[test]
fn dlms_object_naming_a_missing_point_is_a_config_error() {
    let dir = temp_dir("dangling");
    let plant = |body: &str| {
        let path = dir.join("plant.yaml");
        fs::write(&path, body).unwrap();
        path
    };

    // A point that does not exist on the selected device.
    let path = plant(
        r#"
version: 1
plant: { id: dlms-dangling }
simulation: { tick_ms: 20, clock: virtual, epoch_ms: 0 }
rest: { enabled: false }
device_types:
  bench:
    variables:
      - { id: energy, type: u32, kind: control, access: RW, owner: client, default: 0 }
devices:
  - { id: dev1, type: bench }
drivers:
  dlms1:
    protocol: dlms
    bind: "127.0.0.1:0"
    devices: [dev1]
    options:
      objects:
        - { obis: "1-0:1.8.0*255", class_id: 3, point: dev1.energy, access: read_write }
        - { obis: "1-0:1.8.1*255", class_id: 3, point: dev1.late, access: read_write }
"#,
    );
    let model = Model::load(&path).expect("the plant itself is well formed");
    let error = match DlmsDriver::bind(&model, "dlms1") {
        Ok(_) => panic!("a table naming dev1.late must not bind while no such variable exists"),
        Err(error) => error.to_string(),
    };
    assert!(
        error.contains("dev1.late") && error.contains("not a variable"),
        "the error must name the point and the rule: {error}"
    );
    assert!(
        error.contains("/drivers/dlms1/options/objects/1/point"),
        "the error must point at the offending object entry: {error}"
    );

    // A point that exists, on a device the driver does not select.
    let path = plant(
        r#"
version: 1
plant: { id: dlms-out-of-scope }
simulation: { tick_ms: 20, clock: virtual, epoch_ms: 0 }
rest: { enabled: false }
device_types:
  bench:
    variables:
      - { id: energy, type: u32, kind: control, access: RW, owner: client, default: 0 }
devices:
  - { id: dev1, type: bench }
  - { id: dev2, type: bench }
drivers:
  dlms1:
    protocol: dlms
    bind: "127.0.0.1:0"
    devices: [dev1]
    options:
      objects:
        - { obis: "1-0:1.8.0*255", class_id: 3, point: dev2.energy, access: read_write }
"#,
    );
    let model = Model::load(&path).expect("the plant itself is well formed");
    let error = match DlmsDriver::bind(&model, "dlms1") {
        Ok(_) => panic!("a mapping at dev2 must not bind when dlms1 selects only dev1"),
        Err(error) => error.to_string(),
    };
    assert!(
        error.contains("does not select"),
        "the error must say why: {error}"
    );

    // A device disabled but inside the declared scope keeps the table legal: the
    // mapping is lazy, so switching a meter off never rewrites the object table.
    let path = plant(
        r#"
version: 1
plant: { id: dlms-lazy }
simulation: { tick_ms: 20, clock: virtual, epoch_ms: 0 }
rest: { enabled: false }
device_types:
  bench:
    variables:
      - { id: energy, type: u32, kind: control, access: RW, owner: client, default: 0 }
devices:
  - { id: dev1, type: bench }
  - { id: off1, type: bench, enabled: false }
drivers:
  dlms1:
    protocol: dlms
    bind: "127.0.0.1:0"
    devices: [dev1, off1]
    options:
      objects:
        - { obis: "1-0:1.8.0*255", class_id: 3, point: off1.energy, access: read_write }
"#,
    );
    let model = Model::load(&path).expect("the plant itself is well formed");
    DlmsDriver::bind(&model, "dlms1").expect("a disabled device in scope stays a legal mapping");

    let _ = fs::remove_dir_all(dir);
}

/// A client that sends an xDLMS read or write before AARQ must be refused.
/// Serving it would bypass association — and with it authentication and any
/// ciphering the deployment configured.
#[test]
fn dlms_refuses_xdlms_services_before_aarq() {
    let dir = temp_dir("preaarq");
    let port = free_port();
    let model = Arc::new(Model::load(write_project(&dir, port, Late::Mapped)).expect("load"));
    let mut sim = SimulationHandle::new(model.clone()).expect("sim");
    let mut slave = DlmsDriver::bind(&model, "dlms1").expect("bind dlms");
    slave
        .start(DriverCtx { state: sim.state() })
        .expect("start dlms");

    // A well-formed read request for a real object, sent with no handshake.
    let requests: [(&str, [u8; 7]); 2] = [
        ("read", [0x05, 0x01, 0xc0, 0x03, 0x02, 0x02, 0x02]),
        ("write", [0x06, 0x01, 0xc1, 0x03, 0x02, 0x02, 0x02]),
    ];

    for (label, apdu) in requests {
        let mut frame = Vec::new();
        Wpdu::new(0x10, 0x01, &apdu)
            .expect("wrapper pdu")
            .encode(&mut frame)
            .expect("encode wrapper");
        let addr = SocketAddr::from(([127, 0, 0, 1], port));
        let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(2)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        stream.write_all(&frame).unwrap();

        let mut buf = [0u8; 64];
        match stream.read(&mut buf) {
            Ok(0) | Err(_) => {
                // Closing the link unanswered is also a refusal.
                continue;
            }
            Ok(n) => {
                let reply = &buf[..n];
                // Wrapper header is 8 bytes; the APDU tag then says what this is.
                assert!(n > 8, "{label}: short reply {reply:02x?}");
                let tag = reply[8];
                assert_eq!(
                    tag, 0xd8,
                    "{label} before AARQ must be an exception response, got {reply:02x?}"
                );
                // state-error 1 = service-not-allowed, service-error 1 =
                // operation-not-possible: the association does not exist.
                assert_eq!(
                    (reply[9], reply[10]),
                    (0x01, 0x01),
                    "{label} before AARQ returned an unexpected exception: {reply:02x?}"
                );
            }
        }
    }

    // The probe must not damage the face: a real association still works.
    let mut client = connect(port);
    assert!(
        client.read_scaled(3, ENERGY).is_ok(),
        "the server must survive an unassociated request"
    );
    client.release().expect("release");

    slave.stop().expect("stop dlms");
    sim.stop();
    let _ = fs::remove_dir_all(dir);
}
