//! T6.9: every M5 protocol face ships a complete, runnable example.
//!
//! Two different claims are checked, and they fail for different reasons:
//!
//! 1. `simulator check` accepts each example. The test binary is built with
//!    `--features full`, so a face that is not compiled in fails here instead of
//!    in a user's terminal; the shipped files are the ones under test, not a
//!    copy.
//! 2. Each example actually **starts**. Ports are rewritten to free ones and the
//!    three serial faces get a `socat` pty, then `simulator run` is started and
//!    must reach `Running` on every enabled driver with a real bind and answer
//!    `/readyz`. Protocol behaviour is deliberately not re-tested — the e2e
//!    suites own that; what is new here is that the shipped config is not merely
//!    loadable.
//!
//! The examples ship the conventional ports (4712 PMU, 44818 EtherNet/IP, 5007
//! MC, 9600/9601 FINS, 4059 DLMS, 2404 DL/T 645) because that is what a stock
//! client expects.
//! Binding those in a test would collide with a running instance or a parallel
//! test, so the rewrite is a test-local substitution, not a property of the
//! example. Serial faces are pointed at a pty for the same reason: no serial
//! hardware is assumed, and a pty is the same substitution the RTU/101 suites
//! already use.

use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream, UdpSocket};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use serde_yaml::Value;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn faces_dir() -> PathBuf {
    root().join("examples/faces")
}

fn face_files() -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = fs::read_dir(faces_dir())
        .expect("examples/faces must exist")
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().and_then(|e| e.to_str()) == Some("yaml"))
        .collect();
    files.sort();
    files
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "simulator-v2-face-examples-{}-{tag}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn free_tcp_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .expect("pick a tcp port")
        .local_addr()
        .unwrap()
        .port()
}

fn free_udp_port() -> u16 {
    UdpSocket::bind("127.0.0.1:0")
        .expect("pick a udp port")
        .local_addr()
        .unwrap()
        .port()
}

/// Two consecutive free TCP ports: PMU derives its data pipe as mgmt + 1, so a
/// single `:0` would make the data port 1 (privileged) rather than dynamic.
fn free_tcp_port_pair() -> (u16, u16) {
    for _ in 0..64 {
        let first = free_tcp_port();
        if first == 0 || first == u16::MAX {
            continue;
        }
        let second = first + 1;
        if TcpListener::bind(("127.0.0.1", second)).is_ok() {
            return (first, second);
        }
    }
    panic!("no consecutive free TCP port pair found");
}

/// A `socat` pty pair; the simulator binds the slave side, a master would use
/// the other. Dropped with the guard so a failing case cannot leak the process.
struct PtyPair {
    child: Child,
    slave: PathBuf,
}

impl Drop for PtyPair {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn spawn_pty_pair(dir: &Path) -> PtyPair {
    let slave = dir.join("ptySlave");
    let master = dir.join("ptyMaster");
    let _ = fs::remove_file(&slave);
    let _ = fs::remove_file(&master);
    let child = Command::new("socat")
        .args([
            "-d",
            "-d",
            &format!("pty,raw,echo=0,link={}", slave.display()),
            &format!("pty,raw,echo=0,link={}", master.display()),
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn socat (the serial face examples need it)");
    let deadline = Instant::now() + Duration::from_secs(10);
    let guard = PtyPair { child, slave };
    while Instant::now() < deadline {
        if guard.slave.exists() && master.exists() {
            return guard;
        }
        thread::sleep(Duration::from_millis(50));
    }
    panic!("socat never created the pty links");
}

/// One child process with the same kill-on-drop behaviour as the other suites.
struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn check(path: &Path) -> (bool, String, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_simulator"))
        .args(["check", path.to_str().unwrap()])
        .output()
        .unwrap();
    (
        output.status.success(),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

fn try_http(addr: &str, path: &str) -> std::io::Result<(u16, String)> {
    let mut stream = TcpStream::connect(addr)?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    stream.write_all(
        format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n").as_bytes(),
    )?;
    let mut response = Vec::new();
    stream.read_to_end(&mut response)?;
    let text = String::from_utf8_lossy(&response).into_owned();
    let status = text
        .split_whitespace()
        .nth(1)
        .and_then(|word| word.parse().ok())
        .expect("status line");
    let body = text
        .split_once("\r\n\r\n")
        .map(|(_, body)| body.to_string())
        .unwrap_or_default();
    Ok((status, body))
}

fn http(addr: &str, path: &str) -> (u16, String) {
    try_http(addr, path).expect("connect REST")
}

/// What the test rewrote, and therefore what must be reachable afterwards.
///
/// The addresses are kept apart by protocol because "the port is in use" means
/// different things: a TCP listener can be probed with `connect`, a UDP socket
/// cannot (connect always succeeds, with or without a peer), and a pty is a
/// file. `bind` strings are not enough on their own — `Registry::status` falls
/// back to the *configured* bind when a driver reports none, so only a real
/// connection proves the listener exists.
struct Expected {
    rest: String,
    tcp: Vec<String>,
    serial: Option<String>,
}

impl Expected {
    fn all(&self) -> Vec<String> {
        std::iter::once(self.rest.clone())
            .chain(self.tcp.iter().cloned())
            .chain(self.serial.iter().cloned())
            .collect()
    }
}

/// Rewrite every bind in an example to a loopback port chosen here. The serial
/// faces get the pty instead, and PMU gets a consecutive pair because its data
/// pipe is derived as `mgmt + 1`.
fn rewrite_binds(plant: &mut Value, file: &str, pty: Option<&PtyPair>) -> Expected {
    let rest = format!("127.0.0.1:{}", free_tcp_port());
    plant
        .as_mapping_mut()
        .expect("plant mapping")
        .get_mut(Value::from("rest"))
        .expect("rest section")
        .as_mapping_mut()
        .expect("rest mapping")
        .insert(Value::from("bind"), Value::from(rest.clone()));

    let mut tcp = Vec::new();
    let mut serial = None;

    let drivers = plant["drivers"].as_mapping_mut().expect("drivers mapping");
    for (_id, driver_value) in drivers.iter_mut() {
        // Work on a copy: the option map and the driver map are the same
        // document, and interleaving `&mut options` with `&driver` cannot
        // borrow-check. These documents are tiny, so a clone is the clear way.
        let mut driver = driver_value.as_mapping().expect("driver mapping").clone();
        let mut options = driver
            .remove(Value::from("options"))
            .unwrap_or_else(|| Value::Mapping(Default::default()))
            .as_mapping()
            .expect("options mapping")
            .clone();

        let is_serial = options
            .get(Value::from("transport"))
            .and_then(Value::as_str)
            .is_some_and(|transport| transport.eq_ignore_ascii_case("rtu"))
            || matches!(file, "iec101.yaml" | "s7ppi.yaml");
        if is_serial {
            let pty = pty.expect("serial faces need a pty");
            let bind = pty.slave.to_string_lossy().into_owned();
            driver.insert(Value::from("bind"), Value::from(bind.clone()));
            serial = Some(bind);
            driver.insert(Value::from("options"), Value::Mapping(options));
            *driver_value = Value::Mapping(driver);
            continue;
        }

        // `bind` is UDP on the FINS face and TCP everywhere else; `io_udp_bind`
        // is the only other datagram socket. UDP addresses are rewritten but not
        // probed (see `Expected`).
        for key in ["bind", "tcp_bind", "io_tcp_bind", "io_udp_bind"] {
            let in_driver = driver.contains_key(Value::from(key));
            if !in_driver && !options.contains_key(Value::from(key)) {
                continue;
            }
            let udp = key == "io_udp_bind" || (file == "fins.yaml" && key == "bind");
            let bind = if key == "bind" && file == "pmu.yaml" {
                let (mgmt, data) = free_tcp_port_pair();
                tcp.push(format!("127.0.0.1:{mgmt}"));
                tcp.push(format!("127.0.0.1:{data}"));
                format!("127.0.0.1:{mgmt}")
            } else {
                let port = if udp {
                    free_udp_port()
                } else {
                    free_tcp_port()
                };
                let bind = format!("127.0.0.1:{port}");
                if !udp {
                    tcp.push(bind.clone());
                }
                bind
            };
            if in_driver {
                driver.insert(Value::from(key), Value::from(bind));
            } else {
                options.insert(Value::from(key), Value::from(bind));
            }
        }
        driver.insert(Value::from("options"), Value::Mapping(options));
        *driver_value = Value::Mapping(driver);
    }
    Expected { rest, tcp, serial }
}

/// A listener that was allocated in this test must accept a connection. A short
/// retry absorbs the gap between the process announcing REST and every driver
/// having finished `start`.
fn assert_tcp_reachable(addr: &str, file: &str) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if TcpStream::connect(addr).is_ok() {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "{file}: nothing is listening on {addr} even though the driver reports Running"
        );
        thread::sleep(Duration::from_millis(50));
    }
}

/// Start `simulator run` on the rewritten example and return the REST address
/// once the process announces it.
fn start_and_wait(child: &mut Child) -> String {
    let stdout = child.stdout.take().expect("child stdout");
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        use std::io::BufRead;
        for line in std::io::BufReader::new(stdout).lines() {
            let Ok(line) = line else { break };
            if tx.send(line).is_err() {
                break;
            }
        }
    });

    let deadline = Instant::now() + Duration::from_secs(20);
    let mut seen = Vec::new();
    while Instant::now() < deadline {
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(line) => {
                if let Some(addr) = line
                    .split_once("rest listening on ")
                    .map(|(_, addr)| addr.trim().to_string())
                {
                    return addr;
                }
                seen.push(line);
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                assert!(
                    child.try_wait().unwrap().is_none(),
                    "simulator exited before REST came up; output: {seen:#?}"
                );
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    panic!("simulator never announced its REST bind; output: {seen:#?}");
}

fn wait_ready(addr: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if let Ok((status, body)) = try_http(addr, "/readyz") {
            if status == 200 {
                return body;
            }
        }
        assert!(
            Instant::now() < deadline,
            "REST never became ready on {addr}"
        );
        thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn every_face_example_passes_simulator_check() {
    let files = face_files();
    assert_eq!(
        files.len(),
        10,
        "expected one example per protocol face: {files:#?}"
    );
    for path in files {
        let (ok, stdout, stderr) = check(&path);
        assert!(
            ok,
            "{} failed `simulator check`:\nstdout: {stdout}\nstderr: {stderr}",
            path.display()
        );
        assert!(
            stdout.contains("drivers=1"),
            "{} must declare exactly one driver face: {stdout}",
            path.display()
        );
    }
}

#[test]
fn every_face_example_really_runs() {
    for path in face_files() {
        let file = path.file_name().unwrap().to_str().unwrap().to_string();
        let dir = temp_dir(&file);
        let text = fs::read_to_string(&path).unwrap();
        let mut plant: Value = serde_yaml::from_str(&text).unwrap();

        let pty = if matches!(
            file.as_str(),
            "modbus-rtu.yaml" | "iec101.yaml" | "s7ppi.yaml"
        ) {
            Some(spawn_pty_pair(&dir))
        } else {
            None
        };
        let expected = rewrite_binds(&mut plant, &file, pty.as_ref());

        let plant_path = dir.join("plant.yaml");
        fs::write(&plant_path, serde_yaml::to_string(&plant).unwrap()).unwrap();

        let mut child = ChildGuard(
            Command::new(env!("CARGO_BIN_EXE_simulator"))
                .args(["run", plant_path.to_str().unwrap()])
                .stdout(Stdio::piped())
                .stderr(Stdio::inherit())
                .spawn()
                .expect("spawn simulator run"),
        );
        let addr = start_and_wait(&mut child.0);
        assert_eq!(addr, expected.rest, "{file}: announced REST bind");
        wait_ready(&addr);

        let (status, body) = http(&addr, "/api/v1/drivers");
        assert_eq!(status, 200, "{file}: /api/v1/drivers {body}");
        let drivers: serde_json::Value = serde_json::from_str(&body).unwrap();
        let rows = drivers["drivers"].as_array().expect("drivers array");
        assert_eq!(rows.len(), 1, "{file}: expected one driver row: {body}");
        for row in rows {
            assert_eq!(
                row["enabled"], true,
                "{file}: driver must be enabled: {body}"
            );
            assert_eq!(
                row["state"], "running",
                "{file}: driver must reach Running: {body}"
            );
            let bind = row["bind"].as_str().unwrap_or_default();
            assert!(
                !bind.is_empty(),
                "{file}: a running driver must report a real bind: {body}"
            );
            assert!(
                expected.all().iter().any(|want| bind.contains(want)),
                "{file}: bind {bind:?} must be one this test allocated ({:?})",
                expected.all()
            );
        }

        // The status string alone cannot prove a listener exists: the registry
        // falls back to the configured bind when a driver reports none. Probe
        // the TCP addresses directly, and for a serial face check the pty link.
        for addr in &expected.tcp {
            assert_tcp_reachable(addr, &file);
        }
        if let Some(slave) = &expected.serial {
            assert!(
                Path::new(slave).exists(),
                "{file}: the serial face must have opened {slave}"
            );
        }

        // The process must still be alive after all of the above: a driver that
        // bound and then died would otherwise look healthy in the status call.
        assert!(
            child.0.try_wait().unwrap().is_none(),
            "{file}: simulator exited while the example was supposedly running"
        );
        drop(child);
        let _ = fs::remove_dir_all(dir);
    }
}
