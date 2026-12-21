//! D124: the opt-in client transport for device scripts, UDP path.

mod common;

use std::net::UdpSocket;
use std::thread;

use common::{device, is_nil, number, text};
use sim_core::config::IoCfg;

#[test]
fn udp_request_round_trips_one_datagram() {
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    let port = socket.local_addr().unwrap().port();
    thread::spawn(move || {
        let mut buffer = [0u8; 64];
        loop {
            let (read, peer) = socket.recv_from(&mut buffer).unwrap();
            socket.send_to(&buffer[..read], peer).unwrap();
        }
    });
    let source = format!(
        r#"
function on_init(ctx)
  local ok, err = ctx.io.udp("echo", {{ host = "127.0.0.1", port = {port} }})
  assert(ok, err)
end

function on_tick(ctx, dt)
  local resp, err = ctx.io.request("echo", "\5\6", 200)
  ctx.state.value = resp and string.unpack(">I2", resp) or -1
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
    assert_eq!(number(&device, "value"), 0x0506 as f64);
}

#[test]
fn udp_request_keeps_a_datagram_larger_than_one_mtu() {
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    let port = socket.local_addr().unwrap().port();
    thread::spawn(move || {
        let mut buffer = vec![0u8; 65_535];
        loop {
            let (read, peer) = socket.recv_from(&mut buffer).unwrap();
            socket.send_to(&buffer[..read], peer).unwrap();
        }
    });
    let source = format!(
        r#"
function on_init(ctx)
  ctx.io.udp("echo", {{ host = "127.0.0.1", port = {port} }})
end

function on_tick(ctx, dt)
  local resp = ctx.io.request("echo", string.rep("z", 5000), 200)
  ctx.state.len = resp and #resp or -1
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
    assert_eq!(number(&device, "len"), 5000.0);
}

#[test]
fn udp_recv_reports_datagrams_larger_than_max_len() {
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    let port = socket.local_addr().unwrap().port();
    thread::spawn(move || {
        let mut buffer = [0u8; 64];
        loop {
            let (_, peer) = socket.recv_from(&mut buffer).unwrap();
            let payload = [b'y'; 200];
            socket.send_to(&payload, peer).unwrap();
        }
    });
    let source = format!(
        r#"
function on_init(ctx)
  ctx.io.udp("big", {{ host = "127.0.0.1", port = {port} }})
end

function on_tick(ctx, dt)
  ctx.io.send("big", "x", 200)
  local data, err = ctx.io.recv("big", 200, 100)
  ctx.state.data = data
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
    device.call_on_tick(0.1).unwrap();
    assert!(is_nil(&device, "data"));
    assert!(text(&device, "err").unwrap().contains("exceeds max_len"));
}
