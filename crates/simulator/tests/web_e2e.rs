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
}

fn write_project(name: &str) -> (PathBuf, PathBuf) {
    let dir = std::env::temp_dir().join(format!("simulator-v2-web-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("plant.yaml");
    fs::write(
        &path,
        r#"
version: 1
plant: { id: web-bench }
simulation: { tick_ms: 10, clock: virtual, epoch_ms: 0 }
rest: { enabled: true, bind: "127.0.0.1:0", enable_web: true }
log: { level: error }
device_types:
  bench:
    variables:
      - { id: value, type: u16, kind: measurement, access: R, owner: source, default: 1,
          source: { constant: { value: 1 } } }
devices:
  - { id: dev1, type: bench }
drivers: {}
"#,
    )
    .unwrap();
    (dir, path)
}

impl Harness {
    async fn new(name: &str) -> Self {
        let (dir, path) = write_project(name);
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
async fn the_console_is_embedded_without_external_resources() {
    let h = Harness::new("assets").await;
    let (status, headers, body) = h.get("/");
    assert_eq!(status, 200);
    assert!(body.contains("simulator-v2"));
    assert!(body.contains("href=\"/assets/app.css\""));
    assert!(body.contains("src=\"/assets/app.js\""));
    for needle in [
        "data-nav=\"overview\"",
        "data-nav=\"logs\"",
        "id=\"view\"",
        "id=\"drawer\"",
        "id=\"modal\"",
        "id=\"link-hmi\"",
        "href=\"/hmi/\"",
    ] {
        assert!(body.contains(needle), "index.html must contain {needle}");
    }
    assert!(
        !body.contains("style="),
        "index.html must not use CSP-blocked inline styles"
    );
    let lower_headers = headers.to_ascii_lowercase();
    assert!(lower_headers.contains("content-security-policy"));
    assert!(lower_headers.contains("style-src 'self'"));
    assert!(
        !lower_headers.contains("unsafe-inline"),
        "CSP must stay strict (no unsafe-inline)"
    );
    assert!(headers.contains("text/html"));

    // The generation tracker is its own ES module so its ordering rule can be
    // unit-tested directly (`just web-test`); the console must actually load it
    // through the same origin, and the server must serve it under the same CSP.
    let (status, headers, tracker) = h.get("/assets/generation.js");
    assert_eq!(
        status, 200,
        "the tracker must be served like the other assets"
    );
    assert!(headers.contains("application/javascript"));
    assert!(tracker.contains("createGeneration"));
    assert!(tracker.contains("adoptServer"), "{tracker}");

    let (status, headers, js) = h.get("/assets/app.js");
    assert_eq!(status, 200, "{js}");
    assert!(headers.contains("application/javascript"));
    for needle in [
        "If-Match",
        "assets/generation.js",
        "createGeneration",
        "applyGeneration",
        "runWrite",
        "EventSource",
        "config/protocols",
        "config/device-types",
        "config/drivers",
        "scriptOptions",
        "scriptsForType",
        "data-script-warning",
        "脚本与本类型无关联",
        "mapping-point-options",
        "data-mapping-field",
        "data-width",
        "openCloneDeviceModal",
        "configuration",
        "timestamp",
        "allocated_bindings",
        // The live page updates its cells in place from the SSE frame, and one
        // rewrite dropped those two definitions silently - the stream kept
        // arriving while the table froze. Pinning the names turns that class of
        // regression into a red gate.
        "function updateValueCells",
        "function updateDeviceValueCells",
        "LIVE_PAGE_SIZE",
        "live-device-item",
        "live-pager",
        "liveSelectedDevice",
        // Overview: the quick-links panel was dropped and the quality/event
        // cards became a stretched two-column pair, so the row stays flush
        // instead of leaving a gap where the removed card used to be.
        "overview-pair",
        "syncDemoNavLinks",
        "startsWith('/simulator/')",
        "/hmi/",
        "renderLogs",
        "logs/recent",
        "observability/stream",
        "trace-start",
        "trace-stop",
        // The packet list is a snapshot render, so the panel needs its own
        // refresh; dropping the button would silently leave the operator with a
        // list that only updates on a full navigation.
        "trace-refresh",
        "trace_kind",
    ] {
        assert!(js.contains(needle), "app.js must contain {needle}");
    }
    assert!(
        !js.contains("style="),
        "app.js must not emit CSP-blocked inline style attributes"
    );
    assert!(
        !js.contains("http://") && !js.contains("https://"),
        "no CDN/external calls"
    );

    assert!(
        !js.contains("快捷入口"),
        "app.js must not resurrect the overview quick-links panel"
    );

    let (status, headers, css) = h.get("/assets/app.css");
    assert_eq!(status, 200);
    assert!(headers.contains("text/css"));
    assert!(css.contains("--accent"));
    for needle in [
        ".kpi-grid",
        ".mapping-editor",
        ".icon-defs",
        ".proto-modbus",
        "[data-width]",
        // Live page: the device rail and the table body scroll on their own
        // and the header sticks, so a 250-point device stays readable.
        ".live-device-list",
        ".live-table-wrap",
        ".pager",
        ".overview-pair",
        ".log-row",
        ".trace-panel",
        // `active` is what the real-browser acceptance asserts on, so the
        // styling hook has to exist or the panel would never light up.
        ".trace-panel.active",
        ".chip.link",
    ] {
        assert!(css.contains(needle), "app.css must contain {needle}");
    }
}
