//! LTM-11 real-browser acceptance for the embedded console.
//!
//! The static guard in `web_e2e` proves the assets exist and mention the right
//! identifiers, but it cannot prove the console *works*: React-free hand-written
//! DOM code only fails when a browser runs it. This case starts the real
//! `simulator run` process, drives Playwright's Chromium over CDP
//! (`web/test/console-cdp.mjs`), and asserts the log page, trace activation,
//! packet list and trace deactivation through the rendered DOM.
//!
//! SKIP (recorded, never silently passed) when no Chromium or Node is present.

use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "simulator-v2-console-cdp-{}-{name}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn plant(dir: &Path) -> PathBuf {
    let path = dir.join("plant.yaml");
    fs::write(
        &path,
        r#"
version: 1
plant: { id: console-cdp }
simulation: { tick_ms: 50, clock: real }
rest: { enabled: true, bind: "127.0.0.1:0", enable_web: true }
log: { level: info, ring_buffer_capacity: 500 }
device_types:
  bench:
    variables:
      - { id: value, type: u16, kind: measurement, access: R, owner: source, default: 7,
          source: { constant: { value: 7 } },
          bindings: { modbus: { kind: input_register, address: 0 } } }
devices:
  - { id: dev1, type: bench }
drivers:
  mb1:
    protocol: modbus
    bind: "127.0.0.1:0"
    devices: [dev1]
"#,
    )
    .unwrap();
    path
}

/// Chromium the CDP script should drive: `$SIM_CHROMIUM`, then the machine's
/// stable wrapper, then `PATH`.
fn chromium() -> Option<String> {
    if let Ok(explicit) = std::env::var("SIM_CHROMIUM") {
        if Path::new(&explicit).is_file() {
            return Some(explicit);
        }
    }
    let local = "/home/ncpe/.local/bin/chromium";
    if Path::new(local).is_file() {
        return Some(local.to_string());
    }
    for dir in std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()) {
        let candidate = dir.join("chromium");
        if candidate.is_file() {
            return Some(candidate.to_string_lossy().into_owned());
        }
    }
    None
}

struct SimProcess(Child);

impl Drop for SimProcess {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn the_console_logs_and_trace_panels_work_in_a_real_browser() {
    let Some(chromium) = chromium() else {
        eprintln!(
            "SKIP: no Chromium found (set SIM_CHROMIUM or install /home/ncpe/.local/bin/chromium)"
        );
        return;
    };
    if Command::new("node").arg("--version").output().is_err() {
        eprintln!("SKIP: node is not on PATH");
        return;
    }

    let dir = temp_dir("run");
    let path = plant(&dir);
    let mut child = Command::new(env!("CARGO_BIN_EXE_simulator"))
        .arg("run")
        .arg(&path)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn the simulator");
    // Drain stderr so a chatty driver cannot fill the pipe and wedge the process.
    if let Some(stderr) = child.stderr.take() {
        std::thread::spawn(move || {
            for _ in BufReader::new(stderr).lines() {
                // discard
            }
        });
    }
    let stdout = child.stdout.take().expect("simulator stdout");
    let mut lines = BufReader::new(stdout).lines();
    let mut rest_addr = None;
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        let Some(Ok(line)) = lines.next() else {
            break;
        };
        if let Some(addr) = line.strip_prefix("[simulator] rest listening on ") {
            rest_addr = Some(addr.trim().to_string());
            break;
        }
    }
    // Keep draining stdout; the simulator keeps logging there.
    std::thread::spawn(move || for _ in lines {});
    let sim = SimProcess(child);
    let addr = rest_addr.unwrap_or_else(|| {
        let _ = fs::remove_dir_all(&dir);
        panic!("simulator never announced its REST address");
    });

    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("web/test/console-cdp.mjs");
    let output = Command::new("node")
        .arg(&script)
        .arg("--base")
        .arg(format!("http://{addr}"))
        .arg("--chromium")
        .arg(&chromium)
        .arg("--artifacts")
        .arg(dir.join("artifacts"))
        .output()
        .expect("run the CDP acceptance script");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "CDP acceptance failed\nstdout: {stdout}\nstderr: {stderr}"
    );
    let summary: serde_json::Value = serde_json::from_str(
        stdout
            .lines()
            .last()
            .unwrap_or_else(|| panic!("no JSON summary\nstdout: {stdout}\nstderr: {stderr}")),
    )
    .unwrap_or_else(|error| panic!("bad JSON summary ({error})\nstdout: {stdout}"));
    assert_eq!(summary["status"], "ok", "{summary}");
    assert_eq!(summary["trace_kind"], "raw", "{summary}");
    assert!(
        summary["log_rows"].as_u64().unwrap_or(0) > 0,
        "the log page must render captured INFO rows: {summary}"
    );
    assert!(
        summary["packets"].as_u64().unwrap_or(0) >= 2,
        "the packet list must show the RX and TX of one Modbus read: {summary}"
    );
    for shot in summary["screenshots"]
        .as_array()
        .cloned()
        .unwrap_or_default()
    {
        let shot = PathBuf::from(shot.as_str().unwrap_or_default());
        assert!(
            shot.metadata().map(|meta| meta.len()).unwrap_or(0) > 0,
            "screenshot {} must exist and be non-empty",
            shot.display()
        );
        eprintln!("screenshot: {}", shot.display());
    }
    drop(sim);
    let _ = fs::remove_dir_all(&dir);
}
