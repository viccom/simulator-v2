//! End-to-end checks for the unified demo-host web entry:
//! `/hmi/` stays local, `/simulator/` reverse-proxies the embedded
//! simulator-v2 console, and the demo login route is not shadowed by the
//! simulator API proxy.

use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use sim_core::model::Model;
use simulator::manager::DriverManager;
use simulator::rest::RestServer;

struct Harness {
    addr: String,
    child: Child,
    rest: RestServer,
    manager: Arc<Mutex<DriverManager>>,
    temp: PathBuf,
}

impl Harness {
    fn new() -> Self {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let temp = std::env::temp_dir().join(format!(
            "demo-host-console-proxy-{}-{nonce}",
            std::process::id()
        ));
        fs::create_dir_all(temp.join("hmi/assets")).unwrap();
        fs::create_dir_all(temp.join("seed")).unwrap();
        fs::write(
            temp.join("hmi/index.html"),
            "<!doctype html><html><head><title>HMI</title></head><body>HMI_PROBE</body></html>",
        )
        .unwrap();
        fs::write(temp.join("hmi/assets/probe.txt"), "hmi-asset-ok").unwrap();

        let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut model = Model::load(repo_root.join("examples/plant-demo.yaml")).unwrap();
        model.rest.bind = "127.0.0.1:0".to_string();
        model.rest.enable_web = true;
        let model = Arc::new(model);
        let manager = Arc::new(Mutex::new(DriverManager::start(model.clone()).unwrap()));
        let mut rest = RestServer::bind(model.as_ref()).unwrap();
        let simulator_addr = rest.bind_addr().to_string();
        rest.start(manager.clone()).unwrap();
        assert!(
            wait_tcp(&simulator_addr, Duration::from_secs(5)),
            "simulator REST did not start at {simulator_addr}"
        );

        let port = {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            listener.local_addr().unwrap().port()
        };
        let addr = format!("127.0.0.1:{port}");
        let stdout = temp.join("demo-host.out");
        let stderr = temp.join("demo-host.err");
        let child = Command::new(env!("CARGO_BIN_EXE_demo-host"))
            .arg("--bind")
            .arg(&addr)
            .arg("--hmi-dir")
            .arg(temp.join("hmi"))
            .arg("--seed-dir")
            .arg(temp.join("seed"))
            .arg("--sim")
            .arg(format!("http://{simulator_addr}"))
            .stdin(Stdio::null())
            .stdout(Stdio::from(fs::File::create(&stdout).unwrap()))
            .stderr(Stdio::from(fs::File::create(&stderr).unwrap()))
            .spawn()
            .unwrap();

        if !wait_tcp(&addr, Duration::from_secs(10)) {
            let out = fs::read_to_string(&stdout).unwrap_or_default();
            let err = fs::read_to_string(&stderr).unwrap_or_default();
            panic!("demo-host did not start at {addr}\nstdout:\n{out}\nstderr:\n{err}");
        }

        Self {
            addr,
            child,
            rest,
            manager,
            temp,
        }
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        self.rest.stop();
        self.manager
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .stop();
        let _ = fs::remove_dir_all(&self.temp);
    }
}

fn wait_tcp(addr: &str, timeout: Duration) -> bool {
    let Ok(addr) = addr.parse::<SocketAddr>() else {
        return false;
    };
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if TcpStream::connect_timeout(&addr, Duration::from_millis(200)).is_ok() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

fn http(addr: &str, method: &str, path: &str, body: Option<&str>) -> (u16, String) {
    http_with_content_type(addr, method, path, body, Some("application/json"))
}

fn http_without_content_type(addr: &str, method: &str, path: &str) -> (u16, String) {
    http_with_content_type(addr, method, path, None, None)
}

fn http_with_content_type(
    addr: &str,
    method: &str,
    path: &str,
    body: Option<&str>,
    content_type: Option<&str>,
) -> (u16, String) {
    let mut stream = TcpStream::connect(addr).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let body = body.unwrap_or("");
    let content_type = content_type
        .map(|value| format!("Content-Type: {value}\r\n"))
        .unwrap_or_default();
    let request = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n{content_type}Content-Length: {}\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes()).unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    let status = response
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|status| status.parse().ok())
        .unwrap_or(0);
    (status, response)
}

fn sse_first_event(addr: &str, path: &str) -> (u16, String) {
    let mut stream = TcpStream::connect(addr).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let request = format!(
        "GET {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nAccept: text/event-stream\r\n\r\n"
    );
    stream.write_all(request.as_bytes()).unwrap();
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 4096];
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                bytes.extend_from_slice(&chunk[..n]);
                let text = String::from_utf8_lossy(&bytes);
                if text.contains("event: values") && text.contains("data:") {
                    break;
                }
            }
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                break;
            }
            Err(error) => panic!("SSE read failed: {error}"),
        }
    }
    let response = String::from_utf8_lossy(&bytes).to_string();
    let status = response
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|status| status.parse().ok())
        .unwrap_or(0);
    (status, response)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hmi_and_simulator_console_are_served_from_one_host() {
    let harness = Harness::new();

    let (status, body) = http(&harness.addr, "GET", "/", None);
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("/hmi/"), "{body}");
    assert!(body.contains("/simulator/"), "{body}");

    let (status, body) = http(&harness.addr, "GET", "/hmi/", None);
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("HMI_PROBE"), "{body}");
    assert!(
        body.contains("name=\"simulator-console-url\" content=\"/simulator/\""),
        "demo-host must inject the simulator console meta for the HMI top nav: {body}"
    );

    let (status, body) = http(&harness.addr, "GET", "/hmi/assets/probe.txt", None);
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("hmi-asset-ok"), "{body}");

    let (status, body) = http(&harness.addr, "GET", "/simulator", None);
    assert!(
        matches!(status, 301 | 302 | 303 | 307 | 308),
        "unexpected redirect status {status}: {body}"
    );
    assert!(
        body.to_ascii_lowercase().contains("location: /simulator/"),
        "{body}"
    );

    let (status, body) = http(&harness.addr, "GET", "/simulator/", None);
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("simulator-v2 console"), "{body}");

    let (status, body) = http(&harness.addr, "GET", "/assets/app.js", None);
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("createGeneration"), "{body}");

    let (status, body) = http(&harness.addr, "GET", "/api/v1/model", None);
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("hmi-causal-demo"), "{body}");

    let (status, body) = http(&harness.addr, "GET", "/api/v1/config/plant", None);
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("hmi-causal-demo"), "{body}");

    let (status, body) = sse_first_event(&harness.addr, "/api/v1/values/stream");
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("event: values"), "{body}");
    assert!(body.contains("data:"), "{body}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn demo_login_and_hmi_adapter_are_not_shadowed_by_simulator_proxy() {
    let harness = Harness::new();

    let (status, body) = http(
        &harness.addr,
        "POST",
        "/api/v1/user/login",
        Some(r#"{"user_id":"admin","pass":"admin"}"#),
    );
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("demo-token"), "{body}");

    let (status, body) = http(&harness.addr, "POST", "/api/v1/user/login", Some(r#"{}"#));
    assert_eq!(status, 401, "{body}");
    assert!(body.contains("invalid user or password"), "{body}");

    let (status, body) = http(&harness.addr, "POST", "/api/v1/user/login", Some(""));
    assert_eq!(status, 400, "{body}");

    // Missing Content-Type is rejected by the Json extractor (415) before the handler runs.
    for path in ["/api/v1/user/login", "/api/gw/login"] {
        let (status, body) = http_without_content_type(&harness.addr, "POST", path);
        assert_eq!(status, 415, "{path}: {body}");
    }

    let (status, body) = http(&harness.addr, "POST", "/api/v1/user/logout", None);
    assert_eq!(status, 200, "{body}");

    let (status, body) = http(&harness.addr, "GET", "/api/rsiot/api/v1/devices", None);
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("plant_demo"), "{body}");
}
