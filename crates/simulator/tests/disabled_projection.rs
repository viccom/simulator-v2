//! C1 + C5 (D93) across faces: `enabled: false` must mean the same thing on
//! every wire, and the driver list must report what it actually projects.
//!
//! The two faces here are deliberately different *kinds*: Modbus builds its
//! projection from device bindings (so it already skipped disabled devices),
//! while S7 serves a driver-owned mapping table (which did not consult the
//! selection at all). Reading the same disabled point over both, plus REST, is
//! what proves one switch means one thing.

use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use sim_core::model::Model;
use simulator::driver::DriverState;
use simulator::manager::DriverManager;
use simulator::rest::RestServer;

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "simulator-v2-disabled-{}-{name}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// `off1` is disabled; both devices carry the same two variables, one sourced
/// and one client-writable, and each is mapped on both faces.
fn write_project(dir: &Path) -> PathBuf {
    fs::write(
        dir.join("plant.yaml"),
        r#"
version: 1
plant: { id: disabled-bench }
simulation: { tick_ms: 20, clock: real, epoch_ms: 0 }
rest: { enabled: true, bind: "127.0.0.1:0" }
device_types:
  bench:
    variables:
      - { id: counter, type: u16, kind: measurement, access: R, owner: source, default: 7,
          source: { constant: { value: 7 } }, interval_ms: 60000,
          bindings: { modbus: { kind: holding_register, address: 0 } } }
      - { id: setpoint, type: u16, kind: control, access: RW, owner: client, default: 1,
          bindings: { modbus: { kind: holding_register, address: 2 } } }
devices:
  - { id: live1, type: bench, bindings: { modbus: { unit_id: 1 } } }
  - { id: off1, type: bench, enabled: false, bindings: { modbus: { unit_id: 2 } } }
drivers:
  mb1:
    protocol: modbus
    bind: "127.0.0.1:0"
    devices: [live1, off1]
  s71:
    protocol: s7
    bind: "127.0.0.1:0"
    devices: [live1, off1]
    options:
      mappings:
        - { point: live1.counter, area: db, db: 1, byte: 0, type: u16 }
        - { point: off1.counter, area: db, db: 1, byte: 2, type: u16 }
"#,
    )
    .unwrap();
    dir.join("plant.yaml")
}

struct Harness {
    manager: Arc<Mutex<DriverManager>>,
    rest: RestServer,
    addr: String,
    modbus_addr: String,
    dir: PathBuf,
}

impl Harness {
    async fn new(name: &str) -> Self {
        let dir = temp_dir(name);
        let path = write_project(&dir);
        let model = Arc::new(Model::load(&path).expect("the plant must load"));
        let manager = Arc::new(Mutex::new(
            DriverManager::start(model.clone()).expect("start"),
        ));
        let mut rest = RestServer::bind(&model).expect("bind rest");
        let addr = rest.bind_addr().to_string();
        rest.start(manager.clone()).expect("start rest");
        let modbus_addr = manager
            .lock()
            .unwrap()
            .driver("mb1")
            .and_then(|status| status.bind)
            .expect("modbus bind");
        // `RestServer::start` spawns onto the ambient runtime and the faces need
        // a moment before their accept loops are live — same settle window the
        // other REST harnesses use.
        tokio::time::sleep(Duration::from_millis(150)).await;
        Self {
            manager,
            rest,
            addr,
            modbus_addr,
            dir,
        }
    }

    fn get(&self, path: &str) -> (u16, serde_json::Value) {
        let (status, body) = http("GET", &self.addr, path, None).expect(path);
        let json = serde_json::from_str(&body)
            .unwrap_or_else(|error| panic!("{path} is not JSON ({error}): {body}"));
        (status, json)
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.rest.stop();
        if let Ok(mut manager) = self.manager.lock() {
            manager.stop();
        }
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn http(
    method: &str,
    addr: &str,
    path: &str,
    body: Option<&str>,
) -> std::io::Result<(u16, String)> {
    let mut stream = TcpStream::connect(addr)?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    let request = match body {
        Some(payload) => format!(
            "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
            payload.len()
        ),
        None => format!(
            "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"
        ),
    };
    stream.write_all(request.as_bytes())?;
    stream.flush()?;
    let mut raw = String::new();
    stream.read_to_string(&mut raw)?;
    let (head, body) = raw.split_once("\r\n\r\n").unwrap_or((raw.as_str(), ""));
    let status = head
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse::<u16>().ok())
        .unwrap_or(0);
    Ok((status, body.to_string()))
}

/// Modbus FC3 for one holding register.
fn read_holding(addr: &str, unit: u8, register: u16) -> Result<u16, ()> {
    let mut stream = TcpStream::connect(addr).map_err(|_| ())?;
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .map_err(|_| ())?;
    let request: [u8; 12] = [
        0x00,
        0x01,
        0x00,
        0x00,
        0x00,
        0x06,
        unit,
        0x03,
        (register >> 8) as u8,
        (register & 0xff) as u8,
        0x00,
        0x01,
    ];
    stream.write_all(&request).map_err(|_| ())?;
    let mut reply = [0u8; 32];
    let n = stream.read(&mut reply).map_err(|_| ())?;
    // A Modbus exception (function | 0x80) is a refusal, not a value.
    if n >= 3 && (reply[7] & 0x80) != 0 {
        return Err(());
    }
    if n < 11 {
        return Err(());
    }
    Ok(u16::from_be_bytes([reply[9], reply[10]]))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_disabled_device_is_absent_from_values_and_unservable_on_every_face() {
    let h = Harness::new("projection").await;

    // REST: the config view keeps the device (it exists and is addressable for
    // deletion protection), the value view does not.
    let (status, devices) = h.get("/api/v1/devices");
    assert_eq!(status, 200);
    let ids: Vec<&str> = devices["devices"]
        .as_array()
        .unwrap()
        .iter()
        .map(|device| device["id"].as_str().unwrap())
        .collect();
    assert!(ids.contains(&"off1"), "the config list keeps it: {ids:?}");

    let (status, values) = h.get("/api/v1/values");
    assert_eq!(status, 200);
    let value_devices = values["devices"].as_object().unwrap();
    assert!(
        value_devices.contains_key("live1"),
        "the enabled device must have values"
    );
    assert!(
        !value_devices.contains_key("off1"),
        "a disabled device must not appear in the value face at all"
    );

    // A direct read is a declined write/read, not a 404 and not a value.
    let (status, body) = http(
        "PUT",
        &h.addr,
        "/api/v1/values/off1/setpoint",
        Some(r#"{"value": 5}"#),
    )
    .unwrap();
    assert_eq!(
        status, 409,
        "writing a disabled device must be declined, got {status}: {body}"
    );
    assert!(
        body.contains("disabled"),
        "the reason must name the switch: {body}"
    );

    // Modbus: unit 2 is off, so the slave must refuse rather than answer 7.
    let unit2 = read_holding(&h.modbus_addr, 2, 0);
    assert!(
        unit2.is_err(),
        "a disabled device's Modbus unit must not serve values, got {unit2:?}"
    );
    // The neighbour is unaffected — same driver, same map, one unit apart.
    assert_eq!(
        read_holding(&h.modbus_addr, 1, 0),
        Ok(7),
        "the enabled device on the same face must still answer"
    );
}

/// D93: a mapping table may keep a point on a disabled device (that is how
/// `enabled` stays switchable without rewriting config), but the face must not
/// claim it is projecting it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_mapping_face_reports_the_live_projection_not_the_table_length() {
    let h = Harness::new("status").await;
    let (status, drivers) = h.get("/api/v1/drivers");
    assert_eq!(status, 200);
    let s7 = drivers["drivers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|driver| driver["id"] == "s71")
        .expect("s71 in the driver list");
    assert_eq!(s7["state"], DriverState::Running.to_string());
    assert_eq!(
        s7["points"].as_u64(),
        Some(1),
        "two mappings, one on a disabled device: the face projects one point"
    );
    assert_eq!(
        s7["devices"].as_u64(),
        Some(1),
        "the disabled device is not projected, so it is not a projected device"
    );
}

/// Enabling the device again brings the mapping back without touching config:
/// the table is a lazy reference, and `apply_model` rebuilds every face.
#[test]
fn enabling_a_device_brings_its_mapping_back_without_rewriting_config() {
    let dir = temp_dir("reenable");
    let path = write_project(&dir);
    let model = Arc::new(Model::load(&path).expect("load"));
    let mut manager = DriverManager::start(model).expect("start");

    let points = |manager: &DriverManager| {
        manager
            .driver("s71")
            .map(|status| status.points)
            .unwrap_or(usize::MAX)
    };
    assert_eq!(points(&manager), 1, "only live1 is projected at first");

    // Flip the switch in the YAML and reload, exactly as `PATCH
    // /config/devices/{id}` will do in T7.2. The mapping entry is unchanged.
    let text = fs::read_to_string(&path).unwrap();
    fs::write(
        &path,
        text.replace(
            "- { id: off1, type: bench, enabled: false,",
            "- { id: off1, type: bench,",
        ),
    )
    .unwrap();
    manager.reload_config().expect("reload");
    assert_eq!(
        points(&manager),
        2,
        "the same table now projects both devices"
    );

    // And the value face sees it again.
    assert!(
        manager.state().value("off1", "counter").is_some(),
        "a re-enabled device must be simulated again"
    );
    let _ = fs::remove_dir_all(dir);
}
