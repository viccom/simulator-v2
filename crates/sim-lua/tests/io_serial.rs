//! D124: the opt-in client transport for device scripts, serial path over a
//! `socat` pty pair (the test side speaks plain `File` I/O).

mod common;

use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use common::{device, is_nil, number, text};
use sim_core::config::IoCfg;

fn temp_dir(name: &str) -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("simulator-v2-lua-io-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

struct PtyPair {
    child: Child,
    slave: PathBuf,
    master: PathBuf,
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
    let mut child = Command::new("socat")
        .args([
            "-d",
            "-d",
            &format!("pty,raw,echo=0,link={}", slave.display()),
            &format!("pty,raw,echo=0,link={}", master.display()),
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn socat");
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if slave.exists() && master.exists() {
            return PtyPair {
                child,
                slave,
                master,
            };
        }
        thread::sleep(Duration::from_millis(50));
    }
    let _ = child.kill();
    let _ = child.wait();
    panic!("socat never created the pty links");
}

#[test]
fn serial_request_round_trips_over_a_pty_pair() {
    let dir = temp_dir("serial");
    let pty = spawn_pty_pair(&dir);
    let mut master = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&pty.master)
        .unwrap();
    let slave = pty.slave.display().to_string();
    let source = format!(
        r#"
function on_init(ctx)
  local ok, err = ctx.io.serial("line", {{ path = "{slave}", baud = 9600 }})
  assert(ok, err)
end

function on_tick(ctx, dt)
  local resp, err = ctx.io.request("line", "\1\2\3", 500)
  ctx.state.value = resp and string.byte(resp, 1) or -1
end
"#
    );
    let device = device(
        &source,
        IoCfg {
            enable: true,
            timeout_ms: 1000,
            ..IoCfg::default()
        },
    );
    device.call_on_init().unwrap();

    let echo = thread::spawn(move || {
        let mut buffer = [0u8; 3];
        master.read_exact(&mut buffer).unwrap();
        master.write_all(&buffer).unwrap();
    });
    device.call_on_tick(0.1).unwrap();
    echo.join().unwrap();

    assert_eq!(number(&device, "value"), 1.0);
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn serial_allowlist_blocks_unlisted_paths() {
    let dir = temp_dir("serial-allow");
    let pty = spawn_pty_pair(&dir);
    let slave = pty.slave.display().to_string();
    let source = format!(
        r#"
function on_init(ctx)
  local ok, err = ctx.io.serial("line", {{ path = "{slave}", baud = 9600 }})
  ctx.state.ok = ok
  ctx.state.err = err
end
"#
    );
    let device = device(
        &source,
        IoCfg {
            enable: true,
            allow: vec!["/dev/ttyACM*".to_string()],
            ..IoCfg::default()
        },
    );
    device.call_on_init().unwrap();
    assert!(is_nil(&device, "ok"));
    assert!(text(&device, "err")
        .unwrap()
        .contains("not allowed by lua.io.allow"));
    let _ = fs::remove_dir_all(dir);
}
