//! 可选外置控制台目录（`rest.console_dir`）：配置后从磁盘现读（改文件即生效），
//! 未配置时保持 `include_str!` 内嵌（既有 `web_e2e` 覆盖）。

use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use sim_core::model::Model;
use simulator::manager::DriverManager;
use simulator::rest::RestServer;

struct Harness {
    manager: Arc<Mutex<DriverManager>>,
    rest: RestServer,
    addr: String,
    dir: PathBuf,
    console_dir: PathBuf,
}

fn write_project(name: &str) -> (PathBuf, PathBuf, PathBuf) {
    let dir = std::env::temp_dir().join(format!(
        "simulator-v2-console-dir-{}-{name}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    let console_dir = dir.join("console");
    fs::create_dir_all(console_dir.join("assets")).unwrap();
    fs::write(
        console_dir.join("index.html"),
        "<!doctype html><html><head><link rel=\"stylesheet\" href=\"/assets/app.css\"></head><body>EXTERNAL-CONSOLE</body></html>",
    )
    .unwrap();
    fs::write(console_dir.join("assets/app.js"), "// external-app-js\n").unwrap();
    fs::write(
        console_dir.join("assets/app.css"),
        "body { color: #123456; }\n",
    )
    .unwrap();

    let path = dir.join("plant.yaml");
    fs::write(
        &path,
        format!(
            r#"
version: 1
plant: {{ id: console-dir-bench }}
simulation: {{ tick_ms: 10, clock: virtual, epoch_ms: 0 }}
rest:
  enabled: true
  bind: "127.0.0.1:0"
  enable_web: true
  console_dir: "{}"
log: {{ level: error }}
device_types:
  bench:
    variables:
      - {{ id: value, type: u16, kind: measurement, access: R, owner: source, default: 1,
          source: {{ constant: {{ value: 1 }} }} }}
devices:
  - {{ id: dev1, type: bench }}
drivers: {{}}
"#,
            console_dir.display()
        ),
    )
    .unwrap();
    (dir, path, console_dir)
}

impl Harness {
    async fn new(name: &str) -> Self {
        let (dir, path, console_dir) = write_project(name);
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
            console_dir,
        }
    }

    fn get(&self, path: &str) -> (u16, String, String) {
        let mut stream = TcpStream::connect(&self.addr).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(4)))
            .unwrap();
        stream
            .write_all(
                format!(
                    "GET {path} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n",
                    self.addr
                )
                .as_bytes(),
            )
            .unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        let status = response
            .lines()
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .and_then(|status| status.parse().ok())
            .unwrap_or(0);
        let (headers, body) = response
            .split_once("\r\n\r\n")
            .map(|(headers, body)| (headers.to_string(), body.to_string()))
            .unwrap_or_default();
        (status, headers, body)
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn external_console_dir_is_served_and_hot_reloads() {
    let h = Harness::new("external").await;

    let (status, headers, body) = h.get("/");
    assert_eq!(status, 200, "GET / from external console dir: {body}");
    assert!(
        body.contains("EXTERNAL-CONSOLE"),
        "must serve disk index: {body}"
    );
    assert!(body.contains("href=\"/assets/app.css\""));
    assert!(headers
        .to_ascii_lowercase()
        .contains("content-security-policy"));
    assert!(headers.contains("text/html"));

    let (status, headers, js) = h.get("/assets/app.js");
    assert_eq!(status, 200, "GET /assets/app.js: {js}");
    assert!(
        js.contains("external-app-js"),
        "must serve disk app.js: {js}"
    );
    assert!(headers.contains("application/javascript"));

    let (status, _, css) = h.get("/assets/app.css");
    assert_eq!(status, 200);
    assert!(css.contains("#123456"));

    // 配置外置目录后不再回落内嵌：未提供的文件按缺失 404。
    let (status, _, _) = h.get("/assets/generation.js");
    assert_eq!(
        status, 404,
        "external dir missing file must not fall back to embedded"
    );

    // 改盘即生效，无需重启进程。
    fs::write(
        h.console_dir.join("index.html"),
        "<!doctype html><html><body>EXTERNAL-V2</body></html>",
    )
    .unwrap();
    let (status, _, body) = h.get("/");
    assert_eq!(status, 200);
    assert!(body.contains("EXTERNAL-V2"), "hot reload failed: {body}");
    assert!(
        !body.contains("simulator-v2 console"),
        "must not be embedded page"
    );

    // API 不受外置控制台影响。
    let (status, _, features) = h.get("/api/v1/features");
    assert_eq!(status, 200);
    assert!(features.contains("features"));
}
