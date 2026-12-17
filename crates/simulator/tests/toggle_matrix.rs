//! Cold-start toggle matrix.
//!
//! The console's driver switch is `PATCH /api/v1/config/drivers/{id}`. It used
//! to run `save_plant`, which stops and rebinds **every** enabled face, so
//! switching OPC UA off could fail on the IEC104 port and leave the whole plant
//! `failed`. It is now a single-face lifecycle (D96), and an OPC UA `stop()`
//! waits for the server's first poll to finish before cancelling it (D95
//! residual), so the switch works during the cold window too.
//!
//! Every case here runs against a freshly started plant, because the failure was
//! specific to the first OPC UA instance in a process.

use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use sim_core::config::PlantFile;
use sim_core::model::Model;
use simulator::manager::DriverManager;
use simulator::rest::RestServer;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// The first OPC UA instance in a process pays the standard-address-space build.
/// Serialising these tests keeps that cost in one place and stops parallel
/// plants from competing for the same CPU during the cold window.
static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[derive(Clone, Copy, PartialEq, Eq)]
enum Face {
    Modbus,
    Opcua,
    Iec104,
}

impl Face {
    fn id(self) -> &'static str {
        match self {
            Self::Modbus => "mb1",
            Self::Opcua => "ua1",
            Self::Iec104 => "i104",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Modbus => "modbus",
            Self::Opcua => "opcua",
            Self::Iec104 => "iec104",
        }
    }
}

const FACES: [Face; 3] = [Face::Modbus, Face::Opcua, Face::Iec104];

struct Harness {
    manager: Arc<Mutex<DriverManager>>,
    rest: RestServer,
    addr: String,
    dir: PathBuf,
    path: PathBuf,
}

impl Harness {
    async fn new(name: &str, opcua_enabled: bool) -> Self {
        let dir =
            std::env::temp_dir().join(format!("simulator-v2-toggle-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("scripts")).unwrap();
        let mb_port = free_port();
        let ua_port = free_port();
        let i104_port = free_port();
        let path = dir.join("plant.yaml");
        fs::write(&path, fixture(mb_port, ua_port, i104_port, opcua_enabled)).unwrap();

        let model = Arc::new(Model::load(&path).unwrap());
        let manager = Arc::new(Mutex::new(DriverManager::start(model.clone()).unwrap()));
        let mut rest = RestServer::bind(&model).unwrap();
        let addr = rest.bind_addr().to_string();
        rest.start(manager.clone()).unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        Self {
            manager,
            rest,
            addr,
            dir,
            path,
        }
    }

    fn etag(&self) -> String {
        self.manager
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .current_etag()
    }

    fn bind_of(&self, id: &str) -> String {
        self.manager
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .driver(id)
            .unwrap_or_else(|| panic!("driver {id:?} has no status"))
            .bind
            .expect("driver has a bind")
    }

    async fn request(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        if_match: Option<&str>,
    ) -> Reply {
        let body = body.map(ToString::to_string).unwrap_or_default();
        // Async I/O on purpose: a blocking std socket here would park one of the
        // two test workers, and `stop()` parks the other while it waits for the
        // OPC UA task — leaving that task no worker to finish on.
        let mut stream = tokio::net::TcpStream::connect(&self.addr).await.unwrap();
        let if_match = if_match
            .map(|etag| format!("If-Match: \"{etag}\"\r\n"))
            .unwrap_or_default();
        let request = format!(
            "{method} {path} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nContent-Type: application/json\r\n{}Content-Length: {}\r\n\r\n{body}",
            self.addr,
            if_match,
            body.len()
        );
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut response = Vec::new();
        // The cold OPC UA stop legitimately takes seconds while it waits for the
        // server's first poll to finish.
        tokio::time::timeout(Duration::from_secs(60), stream.read_to_end(&mut response))
            .await
            .expect("request timed out")
            .unwrap();
        let response = String::from_utf8(response).unwrap();
        let status = response
            .lines()
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .and_then(|status| status.parse().ok())
            .unwrap_or(0);
        let body = response
            .split_once("\r\n\r\n")
            .map(|(_, body)| body.to_string())
            .unwrap_or_default();
        Reply { status, body }
    }

    async fn get(&self, path: &str) -> Reply {
        self.request("GET", path, None, None).await
    }

    async fn post(&self, path: &str) -> Reply {
        self.request("POST", path, None, None).await
    }

    /// PATCH the switch with the current ETag, the way the console does.
    async fn toggle(&self, id: &str, enabled: bool) -> Reply {
        let etag = self.etag();
        self.request(
            "PATCH",
            &format!("/api/v1/config/drivers/{id}"),
            Some(&json!({ "enabled": enabled })),
            Some(&etag),
        )
        .await
    }

    fn plant(&self) -> PlantFile {
        serde_yaml::from_str(&fs::read_to_string(&self.path).unwrap()).unwrap()
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.rest.stop();
        self.manager
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .stop();
        let _ = fs::remove_dir_all(&self.dir);
    }
}

struct Reply {
    status: u16,
    body: String,
}

impl Reply {
    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or(Value::Null)
    }
}

fn free_port() -> u16 {
    let scratch = TcpListener::bind("127.0.0.1:0").expect("pick a port");
    scratch.local_addr().unwrap().port()
}

fn fixture(mb_port: u16, ua_port: u16, i104_port: u16, opcua_enabled: bool) -> String {
    format!(
        r#"
version: 1
plant: {{ id: toggle-matrix }}
simulation: {{ tick_ms: 10, clock: virtual, epoch_ms: 0 }}
scripts_root: scripts
rest: {{ enabled: true, bind: "127.0.0.1:0", enable_web: false }}
log: {{ level: error }}
device_types:
  bench:
    variables:
      - {{ id: value, type: u16, kind: measurement, access: R, owner: source, default: 7,
          source: {{ constant: {{ value: 7 }} }},
          bindings: {{ modbus: {{ kind: holding_register, address: 0 }}, opcua: {{}}, iec104: {{}} }} }}
devices:
  - {{ id: dev1, type: bench, bindings: {{ modbus: {{ unit_id: 1 }}, iec104: {{ ca: 1, ioa_base: 1 }} }} }}
drivers:
  mb1:
    protocol: modbus
    bind: "127.0.0.1:{mb_port}"
    devices: [dev1]
  ua1:
    protocol: opcua
    bind: "127.0.0.1:{ua_port}"
    devices: [dev1]
    enabled: {opcua_enabled}
  i104:
    protocol: iec104
    bind: "127.0.0.1:{i104_port}"
    devices: [dev1]
"#
    )
}

/// One plain FC3 read; `None` means the face did not answer.
fn read_holding(bind: &str, unit: u8, address: u16) -> Option<u16> {
    let mut stream = TcpStream::connect(bind).ok()?;
    stream.set_read_timeout(Some(Duration::from_secs(3))).ok()?;
    let mut request = 1u16.to_be_bytes().to_vec();
    request.extend([0, 0]);
    // MBAP length covers the unit id plus the PDU: 1 + (1 + 2 + 2) = 6.
    request.extend(6u16.to_be_bytes());
    request.extend([unit, 3]);
    request.extend(address.to_be_bytes());
    request.extend(1u16.to_be_bytes());
    stream.write_all(&request).ok()?;
    stream.flush().ok()?;
    let mut header = [0u8; 7];
    stream.read_exact(&mut header).ok()?;
    let len = u16::from_be_bytes([header[4], header[5]]) as usize;
    let mut body = vec![0u8; len - 1];
    stream.read_exact(&mut body).ok()?;
    if body.len() < 4 || body[0] != 3 {
        return None;
    }
    Some(u16::from_be_bytes([body[2], body[3]]))
}

fn parse_bind(bind: &str) -> SocketAddr {
    bind.parse()
        .unwrap_or_else(|error| panic!("bad bind {bind:?}: {error}"))
}

/// Prove the face is accepting again. Modbus answers a real read; the async
/// faces only need a completed TCP connect, which is enough to show the listener
/// came back on the exact address.
fn assert_serving(face: Face, bind: &str, stage: &str) {
    match face {
        Face::Modbus => assert_eq!(
            read_holding(bind, 1, 0),
            Some(7),
            "{stage}: {} did not answer a read on {bind}",
            face.label()
        ),
        Face::Opcua | Face::Iec104 => {
            let stream = TcpStream::connect_timeout(&parse_bind(bind), Duration::from_secs(2))
                .unwrap_or_else(|error| {
                    panic!("{stage}: {} {bind} is not accepting: {error}", face.label())
                });
            drop(stream);
        }
    }
}

/// Prove the port was really released: bind it ourselves, then give it back.
fn assert_released(bind: &str, stage: &str) {
    let addr = parse_bind(bind);
    for _ in 0..100 {
        match TcpListener::bind(addr) {
            Ok(listener) => {
                drop(listener);
                return;
            }
            Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(error) => panic!("{stage}: cannot probe {bind}: {error}"),
        }
    }
    panic!("{stage}: {bind} is still bound");
}

fn assert_neighbours_serving(h: &Harness, except: Face, stage: &str) {
    for face in FACES {
        if face == except {
            continue;
        }
        assert_serving(face, &h.bind_of(face.id()), stage);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cold_boot_toggle_matrix_leaves_neighbours_untouched() {
    let _serial = SERIAL.lock().await;
    let h = Harness::new("matrix", true).await;
    let binds = FACES.map(|face| (face, h.bind_of(face.id())));

    // Three full rounds per face, in a fresh process: this is the window in
    // which the old full-model rebuild failed on a neighbour's port.
    for round in 1..=3 {
        for (face, bind) in &binds {
            let stage = format!("round {round} {} off", face.label());
            let disabled = h.toggle(face.id(), false).await;
            assert_eq!(disabled.status, 200, "{stage}: {}", disabled.body);
            let body = disabled.json();
            assert_eq!(body["driver"]["enabled"], false, "{stage}");
            assert_eq!(body["apply"]["mode"], "driver-toggle", "{stage}");
            assert_released(bind, &stage);
            assert_neighbours_serving(&h, *face, &stage);
            assert!(
                !h.plant().drivers[face.id()].enabled,
                "{stage}: flag not persisted"
            );

            // A config-disabled face has no instance to start, exactly like a
            // face that boots disabled.
            let start = h
                .post(&format!("/api/v1/drivers/{}/start", face.id()))
                .await;
            assert_eq!(start.status, 409, "{stage}: start after disable");
            assert_eq!(start.json()["code"], "driver_disabled", "{stage}");

            let stage = format!("round {round} {} on", face.label());
            let enabled = h.toggle(face.id(), true).await;
            assert_eq!(enabled.status, 200, "{stage}: {}", enabled.body);
            assert_eq!(enabled.json()["driver"]["enabled"], true, "{stage}");
            assert_serving(*face, bind, &stage);
            assert_neighbours_serving(&h, *face, &stage);
            assert!(
                h.plant().drivers[face.id()].enabled,
                "{stage}: flag not persisted"
            );
        }
    }

    let ready = h.get("/readyz").await;
    assert_eq!(ready.status, 200, "plant must be ready after the matrix");
    let drivers = h.get("/api/v1/drivers").await.json();
    for (face, _) in &binds {
        let row = drivers["drivers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|driver| driver["id"] == face.id())
            .unwrap_or_else(|| panic!("{} is listed", face.label()));
        assert_eq!(row["state"], "running", "{}", face.label());
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cold_enable_then_immediate_disable_does_not_time_out() {
    let _serial = SERIAL.lock().await;
    // OPC UA boots disabled: the first enable is the real cold path the console
    // hit, and the disable right behind it is the one that used to return 409.
    let h = Harness::new("cold-enable", false).await;
    let bind = h.bind_of("ua1");

    let enable_started = Instant::now();
    let enabled = h.toggle("ua1", true).await;
    assert_eq!(enabled.status, 200, "cold enable: {}", enabled.body);
    assert_eq!(enabled.json()["driver"]["enabled"], true);
    assert_serving(Face::Opcua, &bind, "cold enable");
    assert!(
        enable_started.elapsed() < Duration::from_secs(30),
        "cold enable took {:?}",
        enable_started.elapsed()
    );

    let disable_started = Instant::now();
    let disabled = h.toggle("ua1", false).await;
    assert_eq!(
        disabled.status, 200,
        "disable immediately after a cold enable must not be a 409 timeout: {}",
        disabled.body
    );
    assert_eq!(disabled.json()["driver"]["enabled"], false);
    assert_released(&bind, "disable after cold enable");
    assert!(
        disable_started.elapsed() < Duration::from_secs(30),
        "disable waited for the cold init but took {:?}",
        disable_started.elapsed()
    );

    let enabled_again = h.toggle("ua1", true).await;
    assert_eq!(enabled_again.status, 200, "{}", enabled_again.body);
    assert_serving(Face::Opcua, &bind, "second enable");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cold_boot_lifecycle_endpoints_are_prompt() {
    let _serial = SERIAL.lock().await;
    let h = Harness::new("lifecycle", true).await;
    for face in FACES {
        let bind = h.bind_of(face.id());
        let stage = format!("{} stop", face.label());

        // The first stop of a cold OPC UA face waits for the server's first
        // poll; the point is that it succeeds and does not take the port with it.
        let stop_started = Instant::now();
        let stopped = h.post(&format!("/api/v1/drivers/{}/stop", face.id())).await;
        assert_eq!(stopped.status, 200, "{stage}: {}", stopped.body);
        assert!(
            stop_started.elapsed() < Duration::from_secs(30),
            "{stage} waited for the cold init but took {:?}",
            stop_started.elapsed()
        );
        assert_released(&bind, &stage);

        let started = h
            .post(&format!("/api/v1/drivers/{}/start", face.id()))
            .await;
        assert_eq!(
            started.status,
            200,
            "{} start: {}",
            face.label(),
            started.body
        );
        assert_serving(face, &bind, &format!("{} start", face.label()));

        // A stop of a warm face must not pay the init wait again.
        let warm_stop = Instant::now();
        let stopped_again = h.post(&format!("/api/v1/drivers/{}/stop", face.id())).await;
        assert_eq!(stopped_again.status, 200, "{}", stopped_again.body);
        assert!(
            warm_stop.elapsed() < Duration::from_secs(2),
            "{} warm stop took {:?}",
            face.label(),
            warm_stop.elapsed()
        );
        let restarted = h
            .post(&format!("/api/v1/drivers/{}/start", face.id()))
            .await;
        assert_eq!(restarted.status, 200, "{}", restarted.body);

        let reloaded = h
            .post(&format!("/api/v1/drivers/{}/reload", face.id()))
            .await;
        assert_eq!(
            reloaded.status,
            200,
            "{} reload: {}",
            face.label(),
            reloaded.body
        );
        assert_serving(face, &bind, &format!("{} reload", face.label()));
    }
    assert_eq!(h.get("/readyz").await.status, 200);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_toggle_rolls_back_and_leaves_neighbours_alone() {
    let _serial = SERIAL.lock().await;
    let h = Harness::new("refused", true).await;
    let bind = h.bind_of("ua1");
    let etag_before = h.etag();

    // Stop the face at runtime (still enabled in config) and steal its port, so
    // the toggle's rebind must fail. This is the single-face equivalent of the
    // old "apply_failed ... rollback failed" pair.
    let stopped = h.post("/api/v1/drivers/ua1/stop").await;
    assert_eq!(stopped.status, 200, "{}", stopped.body);
    let scratch = TcpListener::bind(parse_bind(&bind)).expect("steal the opcua port");

    let refused = h.toggle("ua1", true).await;
    assert_eq!(refused.status, 500, "refused toggle: {}", refused.body);
    let body = refused.json();
    assert_eq!(body["code"], "apply_failed", "{body}");
    assert_eq!(body["rollback"], "restored", "{body}");

    // The file, the ETag and the neighbours are exactly where they were.
    assert!(
        h.plant().drivers["ua1"].enabled,
        "refused toggle must restore the flag"
    );
    assert_eq!(
        h.etag(),
        etag_before,
        "a refused toggle must not bump the model"
    );
    assert_neighbours_serving(&h, Face::Opcua, "after refused toggle");
    let failed = h.get("/api/v1/drivers").await;
    let failed = failed.json()["drivers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|driver| driver["id"] == "ua1")
        .cloned()
        .expect("ua1 is listed");
    assert_eq!(failed["state"], "failed", "{}", failed);

    drop(scratch);
    let recovered = h.toggle("ua1", true).await;
    assert_eq!(
        recovered.status, 200,
        "retry after the port is free: {}",
        recovered.body
    );
    assert_serving(Face::Opcua, &bind, "recovered toggle");
    assert_neighbours_serving(&h, Face::Opcua, "after recovered toggle");
    assert_eq!(h.get("/readyz").await.status, 200);
}
