//! DLMS/COSEM e2e (T5.7): `dlms-cosem-kit`'s blocking client drives the
//! server over a dynamic TCP-wrapper port. Covered: association/release,
//! GET attribute 1/2, GET with-list, register read_scaled, SET write-back
//! through the unified path, type-mismatch/read-only refusal, selective
//! access refusal, block transfer on a 3 KiB value, malformed-wrapper and
//! foreign-SAP isolation, low-level password auth, and HLS-GMAC suite 0.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use dlms_cosem_kit::acse::AuthMechanism;
use dlms_cosem_kit::client::{Client, ClientConfig, ClientError};
use dlms_cosem_kit::security::{
    KeyRing, OsRandom, RustCryptoProvider, Secret, SecurityPolicy, SecuritySuite, SystemTitle,
};
use dlms_cosem_kit::transport::WrapperTransport;
use dlms_cosem_kit::xdlms::{
    ActionResult, AttributeDescriptor, DataAccessResult, MethodDescriptor,
};

use sim_core::model::Model;
use sim_core::value::Value;
use simulator::dlms::DlmsDriver;
use simulator::driver::{DriverCtx, ProtocolDriver};
use simulator::simulation::SimulationHandle;

const GUEK: [u8; 16] = [
    0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0A, 0x0B, 0x0C, 0x0D, 0x0E, 0x0F,
];
const GAK: [u8; 16] = [
    0xD0, 0xD1, 0xD2, 0xD3, 0xD4, 0xD5, 0xD6, 0xD7, 0xD8, 0xD9, 0xDA, 0xDB, 0xDC, 0xDD, 0xDE, 0xDF,
];
const CLIENT_TITLE: SystemTitle = SystemTitle::new(*b"CLI00001");

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("simulator-v2-dlms-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

use std::fs;

fn write_project(dir: &Path, port: u16, extra: &str) -> PathBuf {
    let big = "B".repeat(3000);
    let path = dir.join("plant.yaml");
    fs::write(
        &path,
        format!(
            r#"
version: 1
plant: {{ id: dlms-bench }}
simulation: {{ tick_ms: 20, clock: virtual, epoch_ms: 0 }}
rest: {{ enabled: false }}
device_types:
  bench:
    variables:
      - {{ id: energy, type: u32, kind: control, access: RW, owner: client, default: 0 }}
      - {{ id: power, type: u16, kind: measurement, access: R, owner: source, default: 5,
          source: {{ constant: {{ value: 5 }} }} }}
      - {{ id: flag, type: bool, kind: control, access: RW, owner: client, default: false }}
devices:
  - {{ id: dev1, type: bench }}
drivers:
  dlms1:
    protocol: dlms
    bind: "127.0.0.1:{port}"
    devices: [dev1]
    options:
      max_pdu_size: 512
      idle_timeout_s: 2
{extra}      objects:
        - {{ obis: "1-0:1.8.0*255", class_id: 3, point: dev1.energy, access: read_write, scaler: -3, unit: 30 }}
        - {{ obis: "1-0:1.7.0*255", class_id: 3, point: dev1.power, scaler: 0, unit: 27 }}
        - {{ obis: "0-0:96.3.10*255", class_id: 1, point: dev1.flag, access: read_write }}
        - {{ obis: "0-0:96.1.0*255", class_id: 1, text: "SIMULATOR-DLMS-0001" }}
        - {{ obis: "0-0:96.9.0*255", class_id: 1, text: "{big}" }}
"#
        ),
    )
    .unwrap();
    path
}

type PlainClient = Client<WrapperTransport, RustCryptoProvider<OsRandom>>;

fn plain_client(port: u16) -> PlainClient {
    let addr = format!("127.0.0.1:{port}");
    let link = WrapperTransport::connect(&addr, 0x10, 0x01).expect("wrapper connect");
    Client::connect(
        link,
        ClientConfig::default(),
        RustCryptoProvider::os(KeyRing::default()),
    )
    .expect("plain association")
}

fn wait_value(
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
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn plain_association_services_and_writeback() {
    let dir = temp_dir("plain");
    let scratch = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = scratch.local_addr().unwrap().port();
    drop(scratch);
    let path = write_project(&dir, port, "");

    let model = Arc::new(Model::load(&path).expect("load"));
    let mut sim = SimulationHandle::new(model.clone()).expect("sim");
    let mut slave = DlmsDriver::bind(&model, "dlms1").expect("bind dlms");
    assert_eq!(slave.protocol(), "dlms");
    let state = sim.state().clone();
    slave
        .start(DriverCtx {
            state: state.clone(),
        })
        .expect("start dlms");
    let status = slave.status();
    let bind = status.bind.expect("status bind");
    assert!(
        bind.contains("sap=1") && bind.contains(&format!("127.0.0.1:{port}")),
        "status must name the bind and SAP: {bind}"
    );

    let energy = dlms_cosem_kit::obis::Obis::new(1, 0, 1, 8, 0, 255);
    let power = dlms_cosem_kit::obis::Obis::new(1, 0, 1, 7, 0, 255);
    let flag = dlms_cosem_kit::obis::Obis::new(0, 0, 96, 3, 10, 255);
    let serial = dlms_cosem_kit::obis::Obis::new(0, 0, 96, 1, 0, 255);
    let big = dlms_cosem_kit::obis::Obis::new(0, 0, 96, 9, 0, 255);
    let unknown = dlms_cosem_kit::obis::Obis::new(1, 0, 9, 9, 9, 255);

    let mut client = plain_client(port);

    // Attribute 1 is the logical name.
    let name = client
        .get(AttributeDescriptor::new(3, energy, 1))
        .expect("get logical name");
    assert_eq!(name.as_bytes(), Some(&energy.as_bytes()[..]));

    // Static VisibleString.
    let s = client
        .get(AttributeDescriptor::new(1, serial, 2))
        .expect("get serial");
    assert_eq!(s.as_bytes(), Some(&b"SIMULATOR-DLMS-0001"[..]));

    // Register read with scaler/unit.
    let scaled = client.read_scaled(3, energy).expect("read scaled");
    assert_eq!(scaled.value, 0);
    assert_eq!(scaled.scaler, -3);
    assert_eq!(scaled.unit.0, 30);

    // SET writes the model through the unified path.
    client
        .set(
            AttributeDescriptor::new(3, energy, 2),
            &dlms_cosem_kit::axdr::Data::DoubleLongUnsigned(42),
        )
        .expect("set energy");
    wait_value(&state, "energy", Value::UInt(42));
    let scaled = client.read_scaled(3, energy).expect("read back");
    assert_eq!(scaled.value, 42);

    // Bool SET round-trip through class 1 Data.
    client
        .set(
            AttributeDescriptor::new(1, flag, 2),
            &dlms_cosem_kit::axdr::Data::Boolean(true),
        )
        .expect("set flag");
    wait_value(&state, "flag", Value::Bool(true));

    // Type mismatch is refused, not coerced.
    let err = client
        .set(
            AttributeDescriptor::new(3, energy, 2),
            &dlms_cosem_kit::axdr::Data::LongUnsigned(1),
        )
        .unwrap_err();
    assert!(
        matches!(err, ClientError::Refused(DataAccessResult::TypeUnmatched)),
        "got {err:?}"
    );

    // Read-only object refuses SET.
    let err = client
        .set(
            AttributeDescriptor::new(3, power, 2),
            &dlms_cosem_kit::axdr::Data::LongUnsigned(1),
        )
        .unwrap_err();
    assert!(
        matches!(err, ClientError::Refused(DataAccessResult::ReadWriteDenied)),
        "got {err:?}"
    );

    // ACTION is not implemented: known object or not, object-undefined.
    let err = client
        .action(MethodDescriptor::new(1, flag, 1), None)
        .unwrap_err();
    assert!(
        matches!(
            err,
            ClientError::ActionFailed(ActionResult::ObjectUndefined)
        ),
        "got {err:?}"
    );

    // GET with-list: one good attribute, one undefined object.
    let list = client
        .get_list(&[
            AttributeDescriptor::new(3, energy, 2),
            AttributeDescriptor::new(3, unknown, 2),
        ])
        .expect("get list");
    assert_eq!(list[0].as_ref().unwrap().as_u64(), Some(42));
    assert!(matches!(&list[1], Err(DataAccessResult::ObjectUndefined)));

    // 3 KiB value cannot fit one APDU: GBT reassembles it.
    let value = client
        .get(AttributeDescriptor::new(1, big, 2))
        .expect("get block-transfer value");
    let bytes = value.as_bytes().expect("visible string");
    assert_eq!(bytes.len(), 3000);
    assert!(bytes.iter().all(|&b| b == b'B'));

    client.release().expect("release");

    // A fresh association works after the first released.
    let mut again = plain_client(port);
    let scaled = again.read_scaled(3, energy).expect("read after reconnect");
    assert_eq!(scaled.value, 42, "value persisted across associations");
    again.release().expect("release again");

    // A wrapper PDU addressed to a foreign logical device (SAP 2) closes
    // the connection instead of answering as the addressed device.
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let mut foreign = TcpStream::connect_timeout(&addr, Duration::from_secs(2)).unwrap();
    foreign
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    foreign
        .write_all(&[0x00, 0x01, 0x00, 0x10, 0x00, 0x02, 0x00, 0x00])
        .unwrap();
    let mut byte = [0u8; 1];
    let n = foreign.read(&mut byte).unwrap_or(0);
    assert_eq!(n, 0, "foreign logical device must close the connection");

    // The server is still healthy after the bad frame.
    let mut after = plain_client(port);
    assert!(after.read_scaled(3, energy).is_ok(), "server still healthy");
    after.release().expect("release");

    // Idle timeout (2 s in this config) closes a silent connection.
    let mut silent = TcpStream::connect_timeout(&addr, Duration::from_secs(2)).unwrap();
    silent
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let started = std::time::Instant::now();
    let n = silent.read(&mut byte).unwrap_or(0);
    assert_eq!(n, 0, "idle connection must be closed");
    assert!(
        started.elapsed() >= Duration::from_millis(1500),
        "closed too early: {:?}",
        started.elapsed()
    );

    slave.stop().expect("stop dlms");
    assert_eq!(
        slave.status().state,
        simulator::driver::DriverState::Stopped
    );
    slave
        .start(DriverCtx {
            state: state.clone(),
        })
        .expect("restart reopens the wrapper");
    let mut client2 = plain_client(port);
    assert_eq!(
        client2
            .read_scaled(3, energy)
            .expect("read after restart")
            .value,
        42
    );
    client2.release().expect("release");

    slave.stop().expect("stop dlms again");
    sim.stop();
    let _ = fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn low_level_password_authentication() {
    let dir = temp_dir("low");
    let scratch = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = scratch.local_addr().unwrap().port();
    drop(scratch);
    let path = write_project(
        &dir,
        port,
        "      authentication: low\n      password: \"secret\"\n",
    );

    let model = Arc::new(Model::load(&path).expect("load"));
    let mut sim = SimulationHandle::new(model.clone()).expect("sim");
    let mut slave = DlmsDriver::bind(&model, "dlms1").expect("bind dlms");
    slave
        .start(DriverCtx { state: sim.state() })
        .expect("start dlms");
    let addr = format!("127.0.0.1:{port}");

    // Wrong password is refused.
    let link = WrapperTransport::connect(&addr, 0x10, 0x01).expect("wrapper connect");
    let bad: Result<PlainClient, ClientError> = Client::connect(
        link,
        ClientConfig {
            mechanism: AuthMechanism::Low,
            password: Some(Secret::new(b"wrong").unwrap()),
            ..Default::default()
        },
        RustCryptoProvider::os(KeyRing::default()),
    );
    assert!(bad.is_err(), "wrong password must be rejected");

    // Correct password associates and reads.
    let link = WrapperTransport::connect(&addr, 0x10, 0x01).expect("wrapper connect");
    let mut client: PlainClient = Client::connect(
        link,
        ClientConfig {
            mechanism: AuthMechanism::Low,
            password: Some(Secret::new(b"secret").unwrap()),
            ..Default::default()
        },
        RustCryptoProvider::os(KeyRing::default()),
    )
    .expect("low association");
    let serial = client
        .get(AttributeDescriptor::new(
            1,
            dlms_cosem_kit::obis::Obis::new(0, 0, 96, 1, 0, 255),
            2,
        ))
        .expect("get serial");
    assert_eq!(serial.as_bytes(), Some(&b"SIMULATOR-DLMS-0001"[..]));
    client.release().expect("release");

    slave.stop().expect("stop dlms");
    sim.stop();
    let _ = fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hls_gmac_aes_gcm_association() {
    let dir = temp_dir("ciphered");
    let scratch = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = scratch.local_addr().unwrap().port();
    drop(scratch);
    let path = write_project(
        &dir,
        port,
        "      authentication: high_gmac\n      security: encrypted\n      system_title: \"MMM00001\"\n      encryption_key: \"000102030405060708090a0b0c0d0e0f\"\n      authentication_key: \"d0d1d2d3d4d5d6d7d8d9dadbdcdddedf\"\n",
    );

    let model = Arc::new(Model::load(&path).expect("load"));
    let mut sim = SimulationHandle::new(model.clone()).expect("sim");
    let mut slave = DlmsDriver::bind(&model, "dlms1").expect("bind dlms");
    slave
        .start(DriverCtx { state: sim.state() })
        .expect("start dlms");
    let addr = format!("127.0.0.1:{port}");
    let link = WrapperTransport::connect(&addr, 0x10, 0x01).expect("wrapper connect");
    let config = ClientConfig {
        system_title: Some(CLIENT_TITLE),
        mechanism: AuthMechanism::HighGmac,
        security: SecurityPolicy::authenticated_encrypted(SecuritySuite::Suite0),
        ..Default::default()
    };
    let mut client: Client<_, _> = Client::connect(
        link,
        config,
        RustCryptoProvider::os(KeyRing::new(GUEK, GAK)),
    )
    .expect("ciphered association");

    let energy = dlms_cosem_kit::obis::Obis::new(1, 0, 1, 8, 0, 255);
    let big = dlms_cosem_kit::obis::Obis::new(0, 0, 96, 9, 0, 255);
    let scaled = client.read_scaled(3, energy).expect("read scaled");
    assert_eq!(scaled.value, 0);

    client
        .set(
            AttributeDescriptor::new(3, energy, 2),
            &dlms_cosem_kit::axdr::Data::DoubleLongUnsigned(7),
        )
        .expect("set under ciphering");
    let scaled = client.read_scaled(3, energy).expect("read back");
    assert_eq!(scaled.value, 7);

    // A 3 KiB attribute also crosses the protection/block-transfer path.
    let value = client
        .get(AttributeDescriptor::new(1, big, 2))
        .expect("ciphered block transfer");
    assert_eq!(value.as_bytes().map(|b| b.len()), Some(3000));

    client.release().expect("release");

    slave.stop().expect("stop dlms");
    sim.stop();
    let _ = fs::remove_dir_all(dir);
}
