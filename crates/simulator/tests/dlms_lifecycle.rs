//! T6.14: a COSEM object is a projection of the point table, so what an
//! operator can read must follow model changes — and an object whose point is
//! gone must never keep serving the old value.
//!
//! v1 asserted this through its REST point CRUD (`integration_dlms.rs
//! rest_hot_table_create_write_delete`) because v1 owns a mutable shared point
//! table that the running server re-reads on every access. v2 has no point-CRUD
//! endpoint: a model change arrives as a whole-model reload, so the same three
//! observable states (missing point → created point → deleted point) are reached
//! through `DriverManager::reload_config` here. Each revision binds a fresh
//! port instead of reusing one: a reload tears the listener down and reopens it,
//! and re-binding the same port in the same instant is the reuse race already
//! documented for the PMU face.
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

/// One DLMS face whose object table always declares `dev1.late`; whether the
/// model has that variable is what changes between revisions. `late` is a u16,
/// so a freshly created point must read `LongUnsigned(0)`.
fn write_project(dir: &Path, port: u16, with_late: bool) -> PathBuf {
    let late_variable = if with_late {
        "      - { id: late, type: u16, kind: control, access: RW, owner: client, default: 7 }"
    } else {
        ""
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
        - {{ obis: "1-0:1.8.1*255", class_id: 3, point: dev1.late, access: read_write }}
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

/// Reload the face onto `port` with `with_late` deciding whether the model still
/// declares the point behind the `late` object.
fn reload(manager: &mut DriverManager, dir: &Path, port: u16, with_late: bool) {
    write_project(dir, port, with_late);
    manager.reload_config().expect("reload model");
}

#[test]
fn dlms_object_table_follows_model_create_and_delete() {
    let dir = temp_dir("cycle");

    // Rev 1: the object is declared by the driver, so it is visible even though
    // its point does not exist. It must answer Null, not a value and not an error.
    let port1 = free_port();
    let model = Arc::new(Model::load(write_project(&dir, port1, false)).expect("load rev 1"));
    let mut manager = DriverManager::start(model).expect("start dlms face");
    assert_eq!(
        read_attribute(port1, LATE),
        DataBuf::Null,
        "an object without a point must read Null"
    );

    // Rev 2: create the point. The object stops answering Null and starts
    // answering the model. v1 saw a typed *zero* here only because its v1 point
    // declared no default; v2 seeds a created variable with its declared
    // `default: 7`, which is the stronger claim — the value comes from the model
    // rather than from an uninitialised field, and the type is the point's u16
    // (`LongUnsigned`), not the u32 the neighbouring register uses.
    let port2 = free_port();
    reload(&mut manager, &dir, port2, true);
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

    // Rev 3: delete the point. The object remains (it is driver config) but must
    // not serve the stale 77, and the neighbouring register keeps working.
    let port3 = free_port();
    reload(&mut manager, &dir, port3, false);
    assert_eq!(manager.model_version(), 3);
    let deleted = read_attribute(port3, LATE);
    assert!(
        !matches!(deleted, DataBuf::LongUnsigned(77)),
        "a deleted point must not serve stale data: {deleted:?}"
    );
    assert_eq!(
        deleted,
        DataBuf::Null,
        "v2 has no type memory across a model swap, so the answer is Null"
    );
    // The point really is gone from the live model, and the face still reports
    // the object table that the driver config declares.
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

/// A client that sends an xDLMS read or write before AARQ must be refused.
/// Serving it would bypass association — and with it authentication and any
/// ciphering the deployment configured.
#[test]
fn dlms_refuses_xdlms_services_before_aarq() {
    let dir = temp_dir("preaarq");
    let port = free_port();
    let model = Arc::new(Model::load(write_project(&dir, port, true)).expect("load"));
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
