#![cfg(unix)]

//! `log.level` / `log.format` must control the runtime tracing sink.
//!
//! The runner keeps its `[simulator] ...` readiness lines on stdout for
//! automation. Structured tracing goes to stderr, so these cases drive a real
//! child process and inspect only stderr.

use std::fs;
use std::io::{BufRead, BufReader, Read};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn project(level: &str, format: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "simulator-v2-logging-{}-{level}-{format}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("plant.yaml");
    fs::write(
        &path,
        format!(
            r#"
version: 1
plant: {{ id: logging-e2e }}
simulation: {{ tick_ms: 1000, clock: real, epoch_ms: 0 }}
rest: {{ enabled: false }}
log: {{ level: {level}, format: {format} }}
device_types:
  bench:
    variables:
      - {{ id: temp, type: f32, kind: measurement, access: R, owner: source,
          source: {{ constant: {{ value: 1.0 }} }} }}
devices:
  - {{ id: dev1, type: bench }}
drivers: {{}}
"#
        ),
    )
    .unwrap();
    path
}

fn run_case(level: &str, format: &str) -> String {
    let path = project(level, format);
    let mut child = Command::new(env!("CARGO_BIN_EXE_simulator"))
        .args(["run", path.to_str().unwrap()])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn simulator");

    let stderr = child.stderr.take().expect("stderr");
    let stderr_reader = std::thread::spawn(move || {
        let mut text = String::new();
        BufReader::new(stderr)
            .read_to_string(&mut text)
            .expect("read stderr");
        text
    });

    let stdout = child.stdout.take().expect("stdout");
    let mut stdout = BufReader::new(stdout);
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut ready = false;
    while Instant::now() < deadline {
        let mut line = String::new();
        if stdout.read_line(&mut line).expect("read stdout") == 0 {
            break;
        }
        if line.contains("[simulator] ready:") {
            ready = true;
            break;
        }
    }
    if !ready {
        let _ = child.kill();
        let _ = child.wait();
        let stderr = stderr_reader.join().expect("stderr thread");
        panic!("simulator never became ready; stderr:\n{stderr}");
    }

    let _ = Command::new("kill")
        .args(["-TERM", &child.id().to_string()])
        .status();
    let _ = child.wait();
    drop(stdout);
    let stderr = stderr_reader.join().expect("stderr thread");
    let _ = fs::remove_dir_all(path.parent().unwrap());
    stderr
}

#[test]
fn error_level_hides_debug_startup_event() {
    let stderr = run_case("error", "text");
    assert!(
        !stderr.contains("simulator starting"),
        "error level must not emit the debug startup event: {stderr}"
    );
}

#[test]
fn debug_level_emits_text_startup_event() {
    let stderr = run_case("debug", "text");
    assert!(
        stderr.contains("DEBUG"),
        "text log must show level: {stderr}"
    );
    assert!(
        stderr.contains("simulator starting"),
        "text log must show the startup event: {stderr}"
    );
    assert!(
        !stderr
            .lines()
            .any(|line| line.trim_start().starts_with('{')),
        "text mode must not emit JSON objects: {stderr}"
    );
}

#[test]
fn debug_level_emits_parseable_json_startup_event() {
    let stderr = run_case("debug", "json");
    let mut found = false;
    for line in stderr.lines().filter(|line| !line.trim().is_empty()) {
        let value: serde_json::Value = serde_json::from_str(line)
            .unwrap_or_else(|error| panic!("bad JSON line {line:?}: {error}"));
        if value.get("message").and_then(|message| message.as_str()) == Some("simulator starting") {
            assert_eq!(
                value.get("level").and_then(|level| level.as_str()),
                Some("DEBUG")
            );
            found = true;
        }
    }
    assert!(found, "JSON log must contain the startup event: {stderr}");
}
