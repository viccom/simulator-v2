//! D124: the opt-in client transport for device scripts, TCP paths.

mod common;

use std::io::{Read, Write};
use std::net::TcpListener;
use std::thread;
use std::time::{Duration, Instant};

use common::{device, is_nil, number, script, text};
use sim_core::config::IoCfg;
use sim_core::value::Value;

/// A minimal echo server: one accepted connection per request, no framing.
fn echo_server() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut buffer = [0u8; 256];
            // Keep the connection open: a named client connection outlives one
            // request, and the reload case reuses it.
            loop {
                let read = match stream.read(&mut buffer) {
                    Ok(0) | Err(_) => break,
                    Ok(read) => read,
                };
                if stream.write_all(&buffer[..read]).is_err() {
                    break;
                }
            }
        }
    });
    port
}

#[test]
fn tcp_request_round_trips_bytes_and_parses_them() {
    let port = echo_server();
    let source = format!(
        r#"
function on_init(ctx)
  local ok, err = ctx.io.tcp("echo", {{ host = "127.0.0.1", port = {port} }})
  assert(ok, err)
end

function on_tick(ctx, dt)
  local resp, err = ctx.io.request("echo", "\1\2\3\4", 200)
  ctx.state.value = resp and string.unpack(">I4", resp) or -1
end
"#
    );
    let device = device(
        &source,
        IoCfg {
            enable: true,
            ..IoCfg::default()
        },
    );
    device.call_on_init().unwrap();
    device.call_on_tick(0.1).unwrap();
    assert_eq!(number(&device, "value"), 0x0102_0304 as f64);
}

#[test]
fn tcp_request_returns_nil_and_an_error_when_the_peer_never_answers() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        for stream in listener.incoming() {
            // Hold the connection open without answering: the only way out is
            // the script-supplied timeout.
            let _stream = stream.unwrap();
            thread::sleep(Duration::from_secs(5));
        }
    });
    let source = format!(
        r#"
function on_init(ctx)
  ctx.io.tcp("slow", {{ host = "127.0.0.1", port = {port} }})
end

function on_tick(ctx, dt)
  local resp, err = ctx.io.request("slow", "x", 50)
  ctx.state.resp = resp
  ctx.state.err = err
end
"#
    );
    let device = device(
        &source,
        IoCfg {
            enable: true,
            ..IoCfg::default()
        },
    );
    device.call_on_init().unwrap();
    let started = Instant::now();
    device.call_on_tick(0.1).unwrap();
    let elapsed = started.elapsed();

    // The request must not raise, must report the timeout, and must return in
    // roughly the requested budget rather than blocking the tick loop.
    assert!(is_nil(&device, "resp"));
    assert!(text(&device, "err").unwrap().contains("no response"));
    assert!(
        elapsed < Duration::from_millis(500),
        "timeout request took {elapsed:?}"
    );
}

#[test]
fn the_connection_limit_is_enforced_per_device() {
    let port = echo_server();
    let source = format!(
        r#"
function on_init(ctx)
  local a, a_err = ctx.io.tcp("a", {{ host = "127.0.0.1", port = {port} }})
  local b, b_err = ctx.io.tcp("b", {{ host = "127.0.0.1", port = {port} }})
  local c, c_err = ctx.io.tcp("c", {{ host = "127.0.0.1", port = {port} }})
  ctx.state.a = a
  ctx.state.b = b
  ctx.state.c = c
  ctx.state.err = c_err
end
"#
    );
    let device = device(
        &source,
        IoCfg {
            enable: true,
            max_connections: 2,
            ..IoCfg::default()
        },
    );
    device.call_on_init().unwrap();
    assert!(device.state.get::<bool>("a").unwrap());
    assert!(device.state.get::<bool>("b").unwrap());
    assert!(is_nil(&device, "c"));
    assert!(text(&device, "err").unwrap().contains("connection limit"));
}

#[test]
fn the_io_namespace_is_absent_when_disabled() {
    let device = device(
        r#"
function on_init(ctx)
  ctx.state.has_io = ctx.io ~= nil
end
"#,
        IoCfg::default(),
    );
    device.call_on_init().unwrap();
    assert!(!device.state.get::<bool>("has_io").unwrap());
}

#[test]
fn the_io_namespace_is_rejected_from_on_write() {
    let device = device(
        r#"
function on_write(ctx, tag, value)
  local ok, err = ctx.io.tcp("x", { host = "127.0.0.1", port = 1 })
  assert(ok, err)
  return true
end
"#,
        IoCfg {
            enable: true,
            ..IoCfg::default()
        },
    );
    let error = device
        .call_on_write("value", Value::Float(1.0))
        .expect_err("on_write must refuse ctx.io");
    assert!(
        error.to_string().contains("not allowed from on_write"),
        "{error}"
    );
}

#[test]
fn reload_keeps_named_connections() {
    let port = echo_server();
    let source = format!(
        r#"
function on_init(ctx)
  ctx.io.tcp("echo", {{ host = "127.0.0.1", port = {port} }})
end

function on_tick(ctx, dt)
  local resp = ctx.io.request("echo", "\9", 200)
  ctx.state.value = resp and string.byte(resp, 1) or -1
end
"#
    );
    let mut device = device(
        &source,
        IoCfg {
            enable: true,
            ..IoCfg::default()
        },
    );
    device.call_on_init().unwrap();
    device.call_on_tick(0.1).unwrap();
    assert_eq!(number(&device, "value"), 9.0);

    // A hot reload replaces the VM but keeps the Rust-side registry, so the
    // connection must survive without re-running on_init.
    device.reload(script(&source), false).unwrap();
    device.call_on_tick(0.1).unwrap();
    assert_eq!(number(&device, "value"), 9.0);
}

#[test]
fn trickle_peer_is_cut_off_by_the_total_deadline() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut request = [0u8; 64];
            let _ = stream.read(&mut request);
            // 200 bytes, one every ~1ms: every gap is far below the 60ms idle
            // gap, so only the absolute deadline can stop the client.
            for _ in 0..200 {
                if stream.write_all(b"x").is_err() {
                    break;
                }
                thread::sleep(Duration::from_millis(1));
            }
        }
    });
    let source = format!(
        r#"
function on_init(ctx)
  ctx.io.tcp("trickle", {{ host = "127.0.0.1", port = {port} }})
end

function on_tick(ctx, dt)
  local resp, err = ctx.io.request("trickle", "q", 120, 60)
  ctx.state.resp = resp
  ctx.state.err = err
end
"#
    );
    let device = device(
        &source,
        IoCfg {
            enable: true,
            timeout_ms: 120,
            idle_gap_ms: 60,
            ..IoCfg::default()
        },
    );
    device.call_on_init().unwrap();
    let started = Instant::now();
    device.call_on_tick(0.1).unwrap();
    let elapsed = started.elapsed();
    assert!(is_nil(&device, "resp"));
    assert!(text(&device, "err").unwrap().contains("timeout"));
    assert!(
        elapsed < Duration::from_millis(600),
        "trickle request took {elapsed:?}"
    );
}

#[test]
fn request_tail_is_the_idle_gap_not_the_total_timeout() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut buffer = [0u8; 64];
            let read = stream.read(&mut buffer).unwrap();
            stream.write_all(&buffer[..read]).unwrap();
            // Keep the connection open so there is no EOF to shortcut the
            // idle gap.
            thread::sleep(Duration::from_secs(5));
        }
    });
    let source = format!(
        r#"
function on_init(ctx)
  ctx.io.tcp("fast", {{ host = "127.0.0.1", port = {port} }})
end

function on_tick(ctx, dt)
  local resp = ctx.io.request("fast", "\42", 500, 20)
  ctx.state.value = resp and string.byte(resp, 1) or -1
end
"#
    );
    let device = device(
        &source,
        IoCfg {
            enable: true,
            timeout_ms: 500,
            idle_gap_ms: 20,
            ..IoCfg::default()
        },
    );
    device.call_on_init().unwrap();
    let started = Instant::now();
    device.call_on_tick(0.1).unwrap();
    let elapsed = started.elapsed();
    assert_eq!(number(&device, "value"), 42.0);
    assert!(
        elapsed < Duration::from_millis(250),
        "idle tail should be ~20ms, took {elapsed:?}"
    );
}

#[test]
fn a_timed_out_request_drops_the_connection_and_never_reuses_a_late_reply() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        let mut first = true;
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut buffer = [0u8; 64];
            loop {
                let read = match stream.read(&mut buffer) {
                    Ok(0) | Err(_) => break,
                    Ok(read) => read,
                };
                if read == 0 {
                    break;
                }
                if first {
                    first = false;
                    thread::sleep(Duration::from_millis(120));
                    let _ = stream.write_all(b"OLD");
                } else {
                    let _ = stream.write_all(b"NEW");
                }
            }
        }
    });
    let source = format!(
        r#"
function on_init(ctx)
  ctx.io.tcp("c", {{ host = "127.0.0.1", port = {port} }})
end

function on_tick(ctx, dt)
  local r1 = ctx.io.request("c", "a", 50, 10)
  local r2, e2 = ctx.io.request("c", "b", 50, 10)
  local opened = ctx.io.tcp("c", {{ host = "127.0.0.1", port = {port} }})
  local r3 = opened and ctx.io.request("c", "c", 200, 10)
  ctx.state.r1_nil = r1 == nil
  ctx.state.r2_nil = r2 == nil
  ctx.state.e2 = e2
  ctx.state.r3 = r3
end
"#
    );
    let device = device(
        &source,
        IoCfg {
            enable: true,
            timeout_ms: 200,
            idle_gap_ms: 10,
            ..IoCfg::default()
        },
    );
    device.call_on_init().unwrap();
    device.call_on_tick(0.1).unwrap();
    assert!(device.state.get::<bool>("r1_nil").unwrap());
    assert!(device.state.get::<bool>("r2_nil").unwrap());
    assert!(text(&device, "e2").unwrap().contains("no connection named"));
    assert_eq!(text(&device, "r3").as_deref(), Some("NEW"));
}

#[test]
fn a_failed_reset_reload_keeps_live_connections() {
    let port = echo_server();
    let source = format!(
        r#"
function on_init(ctx)
  ctx.io.tcp("echo", {{ host = "127.0.0.1", port = {port} }})
end

function on_tick(ctx, dt)
  local resp = ctx.io.request("echo", "\7", 100)
  ctx.state.value = resp and string.byte(resp, 1) or -1
end
"#
    );
    let mut device = device(
        &source,
        IoCfg {
            enable: true,
            ..IoCfg::default()
        },
    );
    device.call_on_init().unwrap();
    device.call_on_tick(0.1).unwrap();
    assert_eq!(number(&device, "value"), 7.0);

    // Syntax error: reload fails and the old VM stays; its connection must
    // survive because the clear only happens after every fallible step.
    let broken = script("function on_tick(ctx, dt) this is not lua end");
    assert!(device.reload(broken, true).is_err());
    device.call_on_tick(0.1).unwrap();
    assert_eq!(number(&device, "value"), 7.0);
}

#[test]
fn reset_state_reload_closes_connections() {
    let port = echo_server();
    let source = format!(
        r#"
function on_init(ctx)
  ctx.io.tcp("echo", {{ host = "127.0.0.1", port = {port} }})
end

function on_tick(ctx, dt)
  local resp, err = ctx.io.request("echo", "\9", 100)
  ctx.state.ok = resp ~= nil
  ctx.state.err = err
end
"#
    );
    let mut device = device(
        &source,
        IoCfg {
            enable: true,
            ..IoCfg::default()
        },
    );
    device.call_on_init().unwrap();
    device.call_on_tick(0.1).unwrap();
    assert!(device.state.get::<bool>("ok").unwrap());

    device.reload(script(&source), true).unwrap();
    device.call_on_tick(0.1).unwrap();
    assert!(!device.state.get::<bool>("ok").unwrap());
    assert!(text(&device, "err")
        .unwrap()
        .contains("no connection named"));

    device.call_on_init().unwrap();
    device.call_on_tick(0.1).unwrap();
    assert!(device.state.get::<bool>("ok").unwrap());
}

#[test]
fn connection_names_are_bounded_and_non_empty() {
    let device = device(
        r#"
function on_init(ctx)
  local _, empty_err = ctx.io.tcp("", { host = "127.0.0.1", port = 1 })
  local _, long_err = ctx.io.tcp(string.rep("a", 65), { host = "127.0.0.1", port = 1 })
  ctx.state.empty_err = empty_err
  ctx.state.long_err = long_err
end
"#,
        IoCfg {
            enable: true,
            ..IoCfg::default()
        },
    );
    device.call_on_init().unwrap();
    assert!(text(&device, "empty_err")
        .unwrap()
        .contains("must not be empty"));
    assert!(text(&device, "long_err").unwrap().contains("at most 64"));
}

#[test]
fn allowlist_blocks_unlisted_endpoints() {
    let port = echo_server();
    let source = format!(
        r#"
function on_init(ctx)
  local ok, err = ctx.io.tcp("denied", {{ host = "127.0.0.1", port = {port} }})
  ctx.state.ok = ok
  ctx.state.err = err
end
"#
    );
    let denied = device(
        &source,
        IoCfg {
            enable: true,
            allow: vec!["10.0.0.1:*".to_string()],
            ..IoCfg::default()
        },
    );
    denied.call_on_init().unwrap();
    assert!(is_nil(&denied, "ok"));
    assert!(text(&denied, "err")
        .unwrap()
        .contains("not allowed by lua.io.allow"));

    let allowed = device(
        &source,
        IoCfg {
            enable: true,
            allow: vec!["127.0.0.1:*".to_string()],
            ..IoCfg::default()
        },
    );
    allowed.call_on_init().unwrap();
    assert!(allowed.state.get::<bool>("ok").unwrap());
}
