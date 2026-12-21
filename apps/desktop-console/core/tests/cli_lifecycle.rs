//! Drives the real `consolectl` binary (not just the library): argument
//! parsing, dependency order, status output, and shutdown.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "consolectl-{}-{name}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

struct Child {
    dir: PathBuf,
}

impl Drop for Child {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn ctl(config: &Path, args: &[&str]) -> (bool, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_consolectl"))
        .arg("--config")
        .arg(config)
        .args(args)
        .output()
        .expect("spawn consolectl");
    (
        output.status.success(),
        format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ),
    )
}

#[cfg(unix)]
#[test]
fn cli_starts_in_dependency_order_and_stops_cleanly() {
    let dir = temp_dir("order");
    let child = Child { dir: dir.clone() };
    let config = dir.join("console.toml");
    fs::write(
        &config,
        r#"
[app]
title = "Order"

[[services]]
id = "second"
program = "sh"
args = ["-c", "sleep 30"]
depends_on = ["first"]
stop_timeout_ms = 3000

[[services]]
id = "first"
program = "sh"
args = ["-c", "sleep 30"]
stop_timeout_ms = 3000
"#,
    )
    .unwrap();

    let (ok, out) = ctl(&config, &["start"]);
    assert!(ok, "start failed: {out}");
    let first = out
        .find("first 已就绪")
        .expect("first must be reported ready");
    let second = out
        .find("second 已就绪")
        .expect("second must be reported ready");
    assert!(
        first < second,
        "dependency order must be reported in start order:\n{out}"
    );

    let (ok, out) = ctl(&config, &["status"]);
    assert!(ok, "status failed: {out}");
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines.len(), 2, "one line per service:\n{out}");
    assert!(lines.iter().all(|line| line.contains("\talive\t")), "{out}");

    let (ok, out) = ctl(&config, &["status", "--json"]);
    assert!(ok, "json status failed: {out}");
    assert!(out.contains("\"alive\": true"), "{out}");

    let (ok, out) = ctl(&config, &["stop"]);
    assert!(ok, "stop failed: {out}");
    let (ok, out) = ctl(&config, &["status"]);
    assert!(ok);
    assert!(
        out.lines().all(|line| line.contains("\tstopped\t")),
        "{out}"
    );
    drop(child);
}

#[cfg(unix)]
#[test]
fn cli_reports_the_tail_of_a_failing_service_log() {
    let dir = temp_dir("fail");
    let child = Child { dir: dir.clone() };
    let config = dir.join("console.toml");
    fs::write(
        &config,
        r#"
[app]
title = "Fail"

[[services]]
id = "boom"
program = "sh"
args = ["-c", "echo exploded-on-purpose >&2; exit 9"]
stop_timeout_ms = 3000
"#,
    )
    .unwrap();

    let (ok, out) = ctl(&config, &["start"]);
    assert!(!ok, "a failing service must exit non-zero:\n{out}");
    assert!(out.contains("boom"), "{out}");
    let (ok, out) = ctl(&config, &["status", "--json"]);
    assert!(ok);
    assert!(
        out.contains("exploded-on-purpose"),
        "log tail must be surfaced:\n{out}"
    );
    assert!(out.contains("\"alive\": false"), "{out}");
    drop(child);
}

#[cfg(unix)]
#[test]
fn cli_force_kills_a_service_that_ignores_sigterm() {
    let dir = temp_dir("force-kill");
    let child = Child { dir: dir.clone() };
    let config = dir.join("console.toml");
    fs::write(
        &config,
        r#"
[app]
title = "Force kill"

[[services]]
id = "stubborn"
program = "sh"
args = ["-c", "trap '' TERM; exec sleep 30"]
stop_timeout_ms = 200
"#,
    )
    .unwrap();

    let (ok, out) = ctl(&config, &["start"]);
    assert!(ok, "start failed: {out}");
    let (ok, out) = ctl(&config, &["stop"]);
    assert!(ok, "stop must force-kill after the timeout: {out}");
    let (ok, out) = ctl(&config, &["status", "--json"]);
    assert!(ok);
    assert!(out.contains("\"alive\": false"), "{out}");
    drop(child);
}

#[test]
fn cli_rejects_an_unknown_service_and_a_missing_config() {
    let dir = temp_dir("errors");
    let child = Child { dir: dir.clone() };
    let config = dir.join("console.toml");
    fs::write(
        &config,
        r#"
[app]
title = "Errors"

[[services]]
id = "only"
program = "sh"
args = ["-c", "sleep 30"]
"#,
    )
    .unwrap();

    let (ok, out) = ctl(&config, &["start", "ghost"]);
    assert!(!ok);
    assert!(out.contains("未知服务"), "{out}");

    let (ok, out) = ctl(&dir.join("nope.toml"), &["status"]);
    assert!(!ok);
    assert!(out.contains("配置文件不存在"), "{out}");

    let (ok, out) = ctl(&config, &["snapshot"]);
    assert!(ok, "snapshot failed: {out}");
    assert!(out.contains("\"title\": \"Errors\""), "{out}");
    assert!(out.contains("\"services\""), "{out}");
    drop(child);
}

#[test]
fn cli_help_and_unknown_command() {
    let (ok, out) = ctl(Path::new("unused.toml"), &["--help"]);
    assert!(ok);
    for keyword in ["status", "start", "stop", "snapshot"] {
        assert!(out.contains(keyword), "help must mention {keyword}:\n{out}");
    }

    let dir = temp_dir("unknown");
    let child = Child { dir: dir.clone() };
    let config = dir.join("console.toml");
    fs::write(&config, "[[services]]\nid = \"a\"\nprogram = \"sh\"\n").unwrap();
    let (ok, out) = ctl(&config, &["restart"]);
    assert!(!ok);
    assert!(out.contains("未知命令"), "{out}");
    drop(child);
}

// ---------------------------------------------------------------------------
// Regressions from the 2026-12-20 code review.
// ---------------------------------------------------------------------------

fn count_processes_containing(needle: &str) -> usize {
    let mut system = sysinfo::System::new_all();
    system.refresh_all();
    system
        .processes()
        .values()
        .filter(|process| {
            process
                .cmd()
                .iter()
                .any(|arg| arg.to_string_lossy().contains(needle))
        })
        .count()
}

fn write_config(dir: &Path, body: &str) -> PathBuf {
    let config = dir.join("console.toml");
    fs::write(&config, body).unwrap();
    config
}

#[test]
fn a_second_orchestrator_is_rejected_while_the_lock_is_held() {
    let dir = temp_dir("lock-held");
    let child = Child { dir: dir.clone() };
    let config = write_config(
        &dir,
        r#"
[app]
title = "Lock"
state_dir = ".state"
log_dir = "logs"

[[services]]
id = "svc"
program = "sh"
args = ["-c", "sleep 30"]
stop_timeout_ms = 3000
"#,
    );

    let parsed = desktop_console_core::load_config(&config).unwrap();
    let lock = desktop_console_core::OrchestratorLock::acquire(&config, &parsed).unwrap();
    let error = ctl(&config, &["start"]).1;
    assert!(
        !error.is_empty(),
        "start must not run while another orchestrator holds the lock"
    );
    assert!(error.contains("另一个编排器正在运行"), "{error}");
    drop(lock);

    ctl(&config, &["start"])
        .0
        .then_some(())
        .expect("start must work after the lock is released");
    ctl(&config, &["stop"])
        .0
        .then_some(())
        .expect("stop must work");
    drop(child);
}

#[test]
fn a_stale_lock_from_a_dead_process_is_reclaimed() {
    let dir = temp_dir("lock-stale");
    let child = Child { dir: dir.clone() };
    let config = write_config(
        &dir,
        r#"
[app]
title = "Stale"
state_dir = ".state"
log_dir = "logs"

[[services]]
id = "svc"
program = "sh"
args = ["-c", "sleep 30"]
stop_timeout_ms = 3000
"#,
    );
    let lock_path = dir.join(".state/orchestrator.lock");
    fs::create_dir_all(lock_path.parent().unwrap()).unwrap();
    // 999999 is not a live PID on a normal machine; the lock must be reclaimed.
    fs::write(&lock_path, "999999").unwrap();

    let (ok, out) = ctl(&config, &["start"]);
    assert!(ok, "a stale lock must not block start: {out}");
    let (ok, out) = ctl(&config, &["stop"]);
    assert!(ok, "stop failed: {out}");
    drop(child);
}

#[cfg(unix)]
#[test]
fn an_unwritable_state_dir_fails_before_spawning() {
    use std::os::unix::fs::PermissionsExt;
    let dir = temp_dir("readonly");
    let child = Child { dir: dir.clone() };
    let ro = dir.join("ro");
    fs::create_dir_all(&ro).unwrap();
    fs::set_permissions(&ro, fs::Permissions::from_mode(0o555)).unwrap();

    // A duration no other test uses, so the process count is unambiguous.
    let duration = 100 + (std::process::id() % 100);
    let config = write_config(
        &dir,
        &format!(
            r#"
[app]
title = "Readonly"
state_dir = "ro/state"
log_dir = "logs"

[[services]]
id = "leaky"
program = "sh"
args = ["-c", "sleep {duration}"]
stop_timeout_ms = 3000
"#
        ),
    );

    let (ok, out) = ctl(&config, &["start"]);
    assert!(!ok, "start must fail on a read-only state dir: {out}");
    assert!(
        out.contains("不可写") || out.contains("失败"),
        "expected a writability error: {out}"
    );
    let leftover = count_processes_containing(&format!("sleep {duration}"));
    assert_eq!(
        leftover, 0,
        "a failed start must not leave a running service"
    );

    fs::set_permissions(&ro, fs::Permissions::from_mode(0o755)).unwrap();
    drop(child);
}

#[test]
fn log_tail_survives_a_utf8_boundary_split() {
    let dir = temp_dir("utf8");
    let child = Child { dir: dir.clone() };
    let config = write_config(
        &dir,
        r#"
[app]
title = "Utf8"
state_dir = ".state"
log_dir = "logs"

[[services]]
id = "svc"
program = "sh"
args = ["-c", "sleep 30"]
stop_timeout_ms = 3000
"#,
    );
    fs::create_dir_all(dir.join("logs")).unwrap();
    // 36000 bytes of 3-byte characters: offset 32768 (the tail window start)
    // is the third byte of a character, which used to make read_to_string fail.
    fs::write(dir.join("logs").join("svc.log"), "中".repeat(12_000)).unwrap();

    let status = desktop_console_core::system_status(&config).unwrap();
    assert!(
        !status[0].log_tail.is_empty(),
        "the tail must be readable when the 32 KiB window starts mid-character"
    );
    drop(child);
}

#[test]
fn cli_prefers_the_config_in_the_current_directory() {
    let dir = temp_dir("cwd");
    let child = Child { dir: dir.clone() };
    write_config(
        &dir,
        r#"
[app]
title = "Cwd"

[[services]]
id = "cwd-only-service"
program = "sh"
args = ["-c", "sleep 30"]
"#,
    );

    let output = Command::new(env!("CARGO_BIN_EXE_consolectl"))
        .arg("status")
        .current_dir(&dir)
        .output()
        .expect("spawn consolectl");
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        text.contains("cwd-only-service"),
        "expected the config in the current directory, got: {text}"
    );
    drop(child);
}

#[test]
fn service_and_web_entry_ids_reject_path_separators() {
    for id in ["../evil", "a/b", "a\\b", "a:b", ""] {
        let config = format!(
            r#"
[app]
title = "Ids"

[[services]]
id = "{id}"
program = "sh"
args = ["-c", "sleep 30"]
"#
        );
        let parsed: desktop_console_core::LauncherConfig =
            toml::from_str(&config).expect("config must parse");
        let error = desktop_console_core::validate_config(&parsed)
            .expect_err("path separators must be rejected");
        assert!(
            error.contains("只能包含") || error.contains("长度"),
            "unexpected error for {id:?}: {error}"
        );
    }
}

#[test]
fn state_writes_are_atomic_and_leave_no_temp_file() {
    let dir = temp_dir("atomic");
    let child = Child { dir: dir.clone() };
    let config = write_config(
        &dir,
        r#"
[app]
title = "Atomic"
state_dir = ".state"
log_dir = "logs"

[[services]]
id = "svc"
program = "sh"
args = ["-c", "sleep 30"]
stop_timeout_ms = 3000
"#,
    );
    let (ok, out) = ctl(&config, &["start"]);
    assert!(ok, "start failed: {out}");
    assert!(
        !dir.join(".state/state.json.tmp").exists(),
        "the temporary state file must be renamed away"
    );
    assert!(dir.join(".state/state.json").is_file());
    let (ok, out) = ctl(&config, &["stop"]);
    assert!(ok, "stop failed: {out}");
    drop(child);
}
