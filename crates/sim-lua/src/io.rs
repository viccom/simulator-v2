//! Opt-in client-mode transport for device scripts (D124).
//!
//! Synchronous by design: `sim-lua` runs on the single simulation thread and
//! has no async runtime. Every call is bounded by an absolute deadline
//! (`lua.io.timeout_ms`) so a slow or streaming peer cannot hold the tick loop
//! longer than the configured budget; the frame gap after the first byte is a
//! separate, shorter `lua.io.idle_gap_ms`. IO failures return `nil, err`
//! instead of raising, so a flaky link does not push the device into
//! `degraded` unless the script itself raises.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs, UdpSocket};
use std::rc::Rc;
use std::time::{Duration, Instant};

use mlua::{Lua, Table, Value as LuaValue};
use sim_core::config::IoCfg;

use crate::ctx::CtxData;

/// Cap on a single `request`/`recv` response so a peer cannot exhaust the
/// device VM's memory budget through the transport. Also the UDP receive
/// buffer: the largest possible UDP payload is 65507 bytes.
const MAX_RESPONSE: usize = 64 * 1024;
/// Connection names live in Rust memory (outside the Lua VM limit), so they
/// are bounded explicitly.
const MAX_NAME_BYTES: usize = 64;
/// Serial `open()` is a blocking syscall that can wedge on a bad driver; it
/// runs on a helper thread and the caller waits at most this long.
#[cfg(feature = "io-serial")]
const SERIAL_OPEN_TIMEOUT: Duration = Duration::from_secs(5);

enum Conn {
    Tcp(TcpStream),
    Udp(UdpSocket),
    #[cfg(feature = "io-serial")]
    Serial(Box<dyn serialport::SerialPort>),
}

impl Conn {
    fn kind(&self) -> &'static str {
        match self {
            Conn::Tcp(_) => "tcp",
            Conn::Udp(_) => "udp",
            #[cfg(feature = "io-serial")]
            Conn::Serial(_) => "serial",
        }
    }
}

/// Per-device named connection registry (D124).
///
/// It lives on the Rust side of the VM instead of `ctx.state`: `copy_value`
/// only preserves scalars and tables, so a userdata handle would make a hot
/// reload fail. A named registry also makes `ctx.io.tcp("plc", ...)` idempotent
/// across `on_init` and reloads.
pub struct IoRegistry {
    cfg: IoCfg,
    conns: BTreeMap<String, Conn>,
}

impl IoRegistry {
    pub fn new(cfg: IoCfg) -> Self {
        Self {
            cfg,
            conns: BTreeMap::new(),
        }
    }

    pub fn clear(&mut self) {
        self.conns.clear();
    }
}

fn clamp_total(cfg: &IoCfg, requested: Option<u64>) -> Duration {
    let ceiling = cfg.timeout_ms.max(1);
    Duration::from_millis(requested.unwrap_or(ceiling).clamp(1, ceiling))
}

fn clamp_idle(cfg: &IoCfg, requested: Option<u64>, total: Duration) -> Duration {
    let ceiling = cfg.idle_gap_ms.max(1).min(cfg.timeout_ms.max(1));
    let millis = requested.unwrap_or(ceiling).clamp(1, ceiling);
    Duration::from_millis(millis).min(total)
}

fn nil_err(lua: &Lua, message: String) -> mlua::Result<(LuaValue, LuaValue)> {
    Ok((LuaValue::Nil, LuaValue::String(lua.create_string(message)?)))
}

fn blocked(data: &Rc<RefCell<CtxData>>) -> Option<String> {
    if data.borrow().in_on_write {
        Some("ctx.io is not allowed from on_write".to_string())
    } else {
        None
    }
}

fn check_name(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("connection name must not be empty".to_string());
    }
    if name.len() > MAX_NAME_BYTES {
        return Err(format!(
            "connection name must be at most {MAX_NAME_BYTES} bytes"
        ));
    }
    Ok(())
}

fn is_timeout(error: &std::io::Error) -> bool {
    matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut)
}

/// `*` matches any run of bytes and `?` matches one byte. Used only for the
/// optional `lua.io.allow` list, so a tiny two-pointer matcher is enough.
fn glob_match(pattern: &str, text: &str) -> bool {
    let pattern = pattern.as_bytes();
    let text = text.as_bytes();
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star: Option<usize> = None;
    let mut mark = 0usize;
    while ti < text.len() {
        if pi < pattern.len() && (pattern[pi] == b'?' || pattern[pi] == text[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < pattern.len() && pattern[pi] == b'*' {
            star = Some(pi);
            pi += 1;
            mark = ti;
        } else if let Some(star_index) = star {
            pi = star_index + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    while pi < pattern.len() && pattern[pi] == b'*' {
        pi += 1;
    }
    pi == pattern.len()
}

/// Empty allowlist = no restriction. A non-empty list restricts network
/// endpoints to matching `host:port` patterns; entries containing `/` are
/// serial-path patterns and never match a network endpoint. Both the literal
/// `host:port` the script passed and every resolved `ip:port` are checked, so
/// a hostname alias cannot smuggle in a disallowed IP.
fn net_allowed(allow: &[String], host: &str, port: u16, address: &SocketAddr) -> bool {
    if allow.is_empty() {
        return true;
    }
    let literal = format!("{host}:{port}");
    let resolved = address.to_string();
    allow.iter().any(|pattern| {
        if pattern == "*" {
            return true;
        }
        if pattern.contains('/') {
            return false;
        }
        glob_match(pattern, &literal) || glob_match(pattern, &resolved)
    })
}

#[cfg(feature = "io-serial")]
fn serial_allowed(allow: &[String], path: &str) -> bool {
    if allow.is_empty() {
        return true;
    }
    allow
        .iter()
        .any(|pattern| pattern == "*" || (pattern.contains('/') && glob_match(pattern, path)))
}

fn resolve_all(host: &str, port: u16) -> Result<Vec<SocketAddr>, String> {
    let addresses: Vec<SocketAddr> = (host, port)
        .to_socket_addrs()
        .map_err(|error| format!("resolve {host}:{port}: {error}"))?
        .collect();
    if addresses.is_empty() {
        Err(format!("resolve {host}:{port}: no address"))
    } else {
        Ok(addresses)
    }
}

fn connect_tcp_addresses(
    host: &str,
    port: u16,
    addresses: &[SocketAddr],
    allow: &[String],
    timeout: Duration,
) -> Result<TcpStream, String> {
    let deadline = Instant::now() + timeout;
    let mut allowed_any = false;
    let mut last_error = None;
    for address in addresses {
        if !net_allowed(allow, host, port, address) {
            continue;
        }
        allowed_any = true;
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            last_error = Some(format!("tcp connect {host}:{port}: timed out"));
            break;
        }
        match TcpStream::connect_timeout(address, remaining) {
            Ok(stream) => {
                stream
                    .set_nodelay(true)
                    .map_err(|error| format!("tcp nodelay {address}: {error}"))?;
                return Ok(stream);
            }
            Err(error) => last_error = Some(format!("tcp connect {address}: {error}")),
        }
    }
    if !allowed_any {
        return Err(format!(
            "endpoint {host}:{port} is not allowed by lua.io.allow"
        ));
    }
    Err(last_error.unwrap_or_else(|| format!("tcp connect {host}:{port}: failed")))
}

fn connect_tcp(
    host: &str,
    port: u16,
    allow: &[String],
    timeout: Duration,
) -> Result<TcpStream, String> {
    let addresses = resolve_all(host, port)?;
    connect_tcp_addresses(host, port, &addresses, allow, timeout)
}

fn connect_udp(host: &str, port: u16, allow: &[String]) -> Result<UdpSocket, String> {
    let addresses = resolve_all(host, port)?;
    let mut allowed_any = false;
    let mut last_error = None;
    for address in &addresses {
        if !net_allowed(allow, host, port, address) {
            continue;
        }
        allowed_any = true;
        let bind = if address.is_ipv4() {
            "0.0.0.0:0"
        } else {
            "[::]:0"
        };
        let socket = match UdpSocket::bind(bind) {
            Ok(socket) => socket,
            Err(error) => {
                last_error = Some(format!("udp bind {bind}: {error}"));
                continue;
            }
        };
        match socket.connect(*address) {
            Ok(()) => return Ok(socket),
            Err(error) => last_error = Some(format!("udp connect {address}: {error}")),
        }
    }
    if !allowed_any {
        return Err(format!(
            "endpoint {host}:{port} is not allowed by lua.io.allow"
        ));
    }
    Err(last_error.unwrap_or_else(|| format!("udp connect {host}:{port}: failed")))
}

#[cfg(feature = "io-serial")]
fn open_serial(
    path: &str,
    baud: u32,
    data_bits: u8,
    parity: &str,
    stop_bits: u8,
) -> Result<Box<dyn serialport::SerialPort>, String> {
    use serialport::{DataBits, FlowControl, Parity, StopBits};

    let data_bits = match data_bits {
        5 => DataBits::Five,
        6 => DataBits::Six,
        7 => DataBits::Seven,
        8 => DataBits::Eight,
        other => return Err(format!("serial data_bits must be 5..=8, got {other}")),
    };
    let parity = match parity {
        "none" => Parity::None,
        "even" => Parity::Even,
        "odd" => Parity::Odd,
        other => {
            return Err(format!(
                "serial parity must be none/even/odd, got {other:?}"
            ))
        }
    };
    let stop_bits = match stop_bits {
        1 => StopBits::One,
        2 => StopBits::Two,
        other => return Err(format!("serial stop_bits must be 1 or 2, got {other}")),
    };

    // `open()` is a blocking syscall (Windows CreateFileW can wedge on a bad
    // driver), so it runs on a helper thread and the tick thread waits at most
    // SERIAL_OPEN_TIMEOUT. A wedged open keeps its thread until the driver
    // returns; the handle is dropped at the end of the closure.
    let (tx, rx) = std::sync::mpsc::channel();
    let owner = path.to_string();
    std::thread::Builder::new()
        .name("sim-lua-serial-open".to_string())
        .spawn(move || {
            let result = (|| -> Result<Box<dyn serialport::SerialPort>, String> {
                let mut port = serialport::new(&owner, baud)
                    .timeout(Duration::from_millis(200))
                    .open()
                    .map_err(|error| format!("serial open {owner}: {error}"))?;
                port.set_data_bits(data_bits)
                    .map_err(|error| format!("serial data_bits on {owner}: {error}"))?;
                port.set_parity(parity)
                    .map_err(|error| format!("serial parity on {owner}: {error}"))?;
                port.set_stop_bits(stop_bits)
                    .map_err(|error| format!("serial stop_bits on {owner}: {error}"))?;
                port.set_flow_control(FlowControl::None)
                    .map_err(|error| format!("serial flow control on {owner}: {error}"))?;
                Ok(port)
            })();
            let _ = tx.send(result);
        })
        .map_err(|error| format!("serial open worker on {path}: {error}"))?;
    match rx.recv_timeout(SERIAL_OPEN_TIMEOUT) {
        Ok(result) => result,
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => Err(format!(
            "serial open {path}: timed out after {}s",
            SERIAL_OPEN_TIMEOUT.as_secs()
        )),
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
            Err(format!("serial open {path}: worker exited"))
        }
    }
}

fn timeout_error(buffer: &[u8]) -> String {
    if buffer.is_empty() {
        "no response (timeout)".to_string()
    } else {
        format!("timeout with partial response ({} bytes)", buffer.len())
    }
}

/// Read one framed response: the first byte may take up to the total deadline;
/// after that, a gap longer than `idle` ends the frame. The loop is bounded by
/// the absolute deadline, so a trickling or streaming peer cannot hold the
/// tick thread past `total`.
fn read_until_idle(
    mut read: impl FnMut(&mut [u8], Duration) -> std::io::Result<usize>,
    total: Duration,
    idle: Duration,
) -> Result<Vec<u8>, String> {
    let deadline = Instant::now() + total;
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 4096];
    let mut got_any = false;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(timeout_error(&buffer));
        }
        let (wait, deadline_bound) = if got_any {
            (remaining.min(idle), remaining <= idle)
        } else {
            (remaining, true)
        };
        match read(&mut chunk, wait) {
            Ok(0) => break,
            Ok(read) => {
                buffer.extend_from_slice(&chunk[..read]);
                got_any = true;
            }
            Err(error) if is_timeout(&error) => {
                if deadline_bound {
                    return Err(timeout_error(&buffer));
                }
                break;
            }
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            Err(error) => return Err(format!("read: {error}")),
        }
        if buffer.len() > MAX_RESPONSE {
            return Err(format!("response exceeds {MAX_RESPONSE} bytes"));
        }
    }
    if buffer.is_empty() {
        Err("no response".to_string())
    } else {
        Ok(buffer)
    }
}

fn read_once(
    mut read: impl FnMut(&mut [u8]) -> std::io::Result<usize>,
    max_len: usize,
) -> Result<Vec<u8>, String> {
    let mut buffer = vec![0u8; max_len.min(MAX_RESPONSE)];
    match read(&mut buffer) {
        Ok(0) => Err("no data".to_string()),
        Ok(read) => {
            buffer.truncate(read);
            Ok(buffer)
        }
        Err(error) if is_timeout(&error) => Err("no data".to_string()),
        Err(error) => Err(format!("read: {error}")),
    }
}

fn request_conn(
    conn: &mut Conn,
    frame: &[u8],
    total: Duration,
    idle: Duration,
) -> Result<Vec<u8>, String> {
    match conn {
        Conn::Tcp(stream) => {
            stream
                .set_write_timeout(Some(total))
                .map_err(|error| format!("tcp: {error}"))?;
            stream
                .write_all(frame)
                .map_err(|error| format!("tcp write: {error}"))?;
            read_until_idle(
                |chunk, wait| {
                    stream.set_read_timeout(Some(wait))?;
                    stream.read(chunk)
                },
                total,
                idle,
            )
        }
        Conn::Udp(socket) => {
            socket
                .set_write_timeout(Some(total))
                .map_err(|error| format!("udp: {error}"))?;
            let sent = socket
                .send(frame)
                .map_err(|error| format!("udp send: {error}"))?;
            if sent != frame.len() {
                return Err(format!("udp short send: {sent}/{}", frame.len()));
            }
            socket
                .set_read_timeout(Some(total))
                .map_err(|error| format!("udp: {error}"))?;
            let mut buffer = vec![0u8; MAX_RESPONSE];
            match socket.recv(&mut buffer) {
                Ok(read) => {
                    buffer.truncate(read);
                    Ok(buffer)
                }
                Err(error) if is_timeout(&error) => Err("no response (timeout)".to_string()),
                Err(error) => Err(format!("udp recv: {error}")),
            }
        }
        #[cfg(feature = "io-serial")]
        Conn::Serial(port) => {
            port.set_timeout(total)
                .map_err(|error| format!("serial: {error}"))?;
            port.write_all(frame)
                .map_err(|error| format!("serial write: {error}"))?;
            read_until_idle(
                |chunk, wait| {
                    port.set_timeout(wait)
                        .map_err(|error| std::io::Error::other(error.to_string()))?;
                    port.read(chunk)
                },
                total,
                idle,
            )
        }
    }
}

fn send_conn(conn: &mut Conn, frame: &[u8], timeout: Duration) -> Result<(), String> {
    match conn {
        Conn::Tcp(stream) => {
            stream
                .set_write_timeout(Some(timeout))
                .map_err(|error| format!("tcp: {error}"))?;
            stream
                .write_all(frame)
                .map_err(|error| format!("tcp write: {error}"))
        }
        Conn::Udp(socket) => {
            socket
                .set_write_timeout(Some(timeout))
                .map_err(|error| format!("udp: {error}"))?;
            let sent = socket
                .send(frame)
                .map_err(|error| format!("udp send: {error}"))?;
            if sent == frame.len() {
                Ok(())
            } else {
                Err(format!("udp short send: {sent}/{}", frame.len()))
            }
        }
        #[cfg(feature = "io-serial")]
        Conn::Serial(port) => {
            port.set_timeout(timeout)
                .map_err(|error| format!("serial: {error}"))?;
            port.write_all(frame)
                .map_err(|error| format!("serial write: {error}"))
        }
    }
}

fn recv_conn(conn: &mut Conn, timeout: Duration, max_len: usize) -> Result<Vec<u8>, String> {
    match conn {
        Conn::Tcp(stream) => {
            stream
                .set_read_timeout(Some(timeout))
                .map_err(|error| format!("tcp: {error}"))?;
            read_once(|buffer| stream.read(buffer), max_len)
        }
        Conn::Udp(socket) => {
            socket
                .set_read_timeout(Some(timeout))
                .map_err(|error| format!("udp: {error}"))?;
            let mut buffer = vec![0u8; MAX_RESPONSE];
            match socket.recv(&mut buffer) {
                Ok(read) if read > max_len => Err(format!(
                    "datagram of {read} bytes exceeds max_len ({max_len})"
                )),
                Ok(read) => {
                    buffer.truncate(read);
                    Ok(buffer)
                }
                Err(error) if is_timeout(&error) => Err("no data".to_string()),
                Err(error) => Err(format!("udp recv: {error}")),
            }
        }
        #[cfg(feature = "io-serial")]
        Conn::Serial(port) => {
            port.set_timeout(timeout)
                .map_err(|error| format!("serial: {error}"))?;
            read_once(|buffer| port.read(buffer), max_len)
        }
    }
}

/// Install the `ctx.io` table. Only called when `lua.io.enable` is true, so a
/// default build/config keeps the sandbox's documented "no io" shape.
pub fn install(
    lua: &Lua,
    data: Rc<RefCell<CtxData>>,
    io: Rc<RefCell<IoRegistry>>,
) -> mlua::Result<Table> {
    let table = lua.create_table()?;

    let tcp_data = data.clone();
    let tcp_io = io.clone();
    table.set(
        "tcp",
        lua.create_function(move |lua, (name, opts): (String, Table)| {
            if let Some(message) = blocked(&tcp_data) {
                return nil_err(lua, message);
            }
            if let Err(message) = check_name(&name) {
                return nil_err(lua, message);
            }
            let host: String = opts.get("host")?;
            let port: u16 = opts.get("port")?;
            let connect_ms: Option<u64> = opts.get::<Option<u64>>("connect_timeout_ms")?;
            let cfg = tcp_io.borrow().cfg.clone();
            let connect_timeout = clamp_total(&cfg, connect_ms);
            let stream = match connect_tcp(&host, port, &cfg.allow, connect_timeout) {
                Ok(stream) => stream,
                Err(message) => return nil_err(lua, message),
            };
            let mut registry = tcp_io.borrow_mut();
            if !registry.conns.contains_key(&name)
                && registry.conns.len() >= registry.cfg.max_connections as usize
            {
                return nil_err(
                    lua,
                    format!(
                        "connection limit ({}) reached",
                        registry.cfg.max_connections
                    ),
                );
            }
            registry.conns.insert(name, Conn::Tcp(stream));
            Ok((LuaValue::Boolean(true), LuaValue::Nil))
        })?,
    )?;

    let udp_data = data.clone();
    let udp_io = io.clone();
    table.set(
        "udp",
        lua.create_function(move |lua, (name, opts): (String, Table)| {
            if let Some(message) = blocked(&udp_data) {
                return nil_err(lua, message);
            }
            if let Err(message) = check_name(&name) {
                return nil_err(lua, message);
            }
            let host: String = opts.get("host")?;
            let port: u16 = opts.get("port")?;
            let cfg = udp_io.borrow().cfg.clone();
            let socket = match connect_udp(&host, port, &cfg.allow) {
                Ok(socket) => socket,
                Err(message) => return nil_err(lua, message),
            };
            let mut registry = udp_io.borrow_mut();
            if !registry.conns.contains_key(&name)
                && registry.conns.len() >= registry.cfg.max_connections as usize
            {
                return nil_err(
                    lua,
                    format!(
                        "connection limit ({}) reached",
                        registry.cfg.max_connections
                    ),
                );
            }
            registry.conns.insert(name, Conn::Udp(socket));
            Ok((LuaValue::Boolean(true), LuaValue::Nil))
        })?,
    )?;

    #[cfg(feature = "io-serial")]
    {
        let serial_data = data.clone();
        let serial_io = io.clone();
        table.set(
            "serial",
            lua.create_function(move |lua, (name, opts): (String, Table)| {
                if let Some(message) = blocked(&serial_data) {
                    return nil_err(lua, message);
                }
                if let Err(message) = check_name(&name) {
                    return nil_err(lua, message);
                }
                let path: String = opts.get("path")?;
                let baud: u32 = opts.get::<Option<u32>>("baud")?.unwrap_or(9600);
                let data_bits: u8 = opts.get::<Option<u8>>("data_bits")?.unwrap_or(8);
                let parity: String = opts
                    .get::<Option<String>>("parity")?
                    .unwrap_or_else(|| "none".to_string());
                let stop_bits: u8 = opts.get::<Option<u8>>("stop_bits")?.unwrap_or(1);
                let cfg = serial_io.borrow().cfg.clone();
                if !serial_allowed(&cfg.allow, &path) {
                    return nil_err(
                        lua,
                        format!("serial path {path:?} is not allowed by lua.io.allow"),
                    );
                }
                let port = match open_serial(&path, baud, data_bits, &parity, stop_bits) {
                    Ok(port) => port,
                    Err(message) => return nil_err(lua, message),
                };
                let mut registry = serial_io.borrow_mut();
                if !registry.conns.contains_key(&name)
                    && registry.conns.len() >= registry.cfg.max_connections as usize
                {
                    return nil_err(
                        lua,
                        format!(
                            "connection limit ({}) reached",
                            registry.cfg.max_connections
                        ),
                    );
                }
                registry.conns.insert(name, Conn::Serial(port));
                Ok((LuaValue::Boolean(true), LuaValue::Nil))
            })?,
        )?;
    }

    // Without the `io-serial` feature the name still exists but reports the
    // missing face, so a default build gives an actionable error instead of
    // "attempt to call a nil value".
    #[cfg(not(feature = "io-serial"))]
    {
        let serial_data = data.clone();
        table.set(
            "serial",
            lua.create_function(move |lua, (_name, _opts): (String, Table)| {
                if let Some(message) = blocked(&serial_data) {
                    return nil_err(lua, message);
                }
                nil_err(
                    lua,
                    "serial io requires the `io-serial` feature".to_string(),
                )
            })?,
        )?;
    }

    let request_data = data.clone();
    let request_io = io.clone();
    table.set(
        "request",
        lua.create_function(
            move |lua,
                  (name, frame, timeout_ms, idle_gap_ms): (
                String,
                mlua::LuaString,
                Option<u64>,
                Option<u64>,
            )| {
                if let Some(message) = blocked(&request_data) {
                    return nil_err(lua, message);
                }
                if let Err(message) = check_name(&name) {
                    return nil_err(lua, message);
                }
                let (total, idle) = {
                    let registry = request_io.borrow();
                    let total = clamp_total(&registry.cfg, timeout_ms);
                    (total, clamp_idle(&registry.cfg, idle_gap_ms, total))
                };
                let mut registry = request_io.borrow_mut();
                let result = match registry.conns.get_mut(&name) {
                    Some(conn) => request_conn(conn, frame.as_bytes().as_ref(), total, idle),
                    None => return nil_err(lua, format!("no connection named {name:?}")),
                };
                // A timed-out or failed request leaves the stream in an
                // unknown state (late reply still queued, or a partial frame
                // already written). Drop the connection so the next request
                // fails loudly instead of consuming a stale response; the
                // script reconnects by calling the constructor again.
                if result.is_err() {
                    registry.conns.remove(&name);
                }
                drop(registry);
                match result {
                    Ok(response) => Ok((
                        LuaValue::String(lua.create_string(&response)?),
                        LuaValue::Nil,
                    )),
                    Err(message) => nil_err(lua, message),
                }
            },
        )?,
    )?;

    let send_data = data.clone();
    let send_io = io.clone();
    table.set(
        "send",
        lua.create_function(
            move |lua, (name, frame, timeout_ms): (String, mlua::LuaString, Option<u64>)| {
                if let Some(message) = blocked(&send_data) {
                    return nil_err(lua, message);
                }
                if let Err(message) = check_name(&name) {
                    return nil_err(lua, message);
                }
                let total = clamp_total(&send_io.borrow().cfg, timeout_ms);
                let mut registry = send_io.borrow_mut();
                let result = match registry.conns.get_mut(&name) {
                    Some(conn) => send_conn(conn, frame.as_bytes().as_ref(), total),
                    None => return nil_err(lua, format!("no connection named {name:?}")),
                };
                if result.is_err() {
                    registry.conns.remove(&name);
                }
                drop(registry);
                match result {
                    Ok(()) => Ok((LuaValue::Boolean(true), LuaValue::Nil)),
                    Err(message) => nil_err(lua, message),
                }
            },
        )?,
    )?;

    let recv_data = data.clone();
    let recv_io = io.clone();
    table.set(
        "recv",
        lua.create_function(
            move |lua, (name, timeout_ms, max_len): (String, Option<u64>, Option<usize>)| {
                if let Some(message) = blocked(&recv_data) {
                    return nil_err(lua, message);
                }
                if let Err(message) = check_name(&name) {
                    return nil_err(lua, message);
                }
                let total = clamp_total(&recv_io.borrow().cfg, timeout_ms);
                let max_len = max_len.unwrap_or(4096);
                let mut registry = recv_io.borrow_mut();
                let result = match registry.conns.get_mut(&name) {
                    Some(conn) => recv_conn(conn, total, max_len),
                    None => return nil_err(lua, format!("no connection named {name:?}")),
                };
                drop(registry);
                match result {
                    Ok(response) => Ok((
                        LuaValue::String(lua.create_string(&response)?),
                        LuaValue::Nil,
                    )),
                    Err(message) => nil_err(lua, message),
                }
            },
        )?,
    )?;

    let close_data = data.clone();
    let close_io = io.clone();
    table.set(
        "close",
        lua.create_function(move |lua, name: Option<String>| {
            if let Some(message) = blocked(&close_data) {
                return nil_err(lua, message);
            }
            let mut registry = close_io.borrow_mut();
            match name {
                Some(name) => Ok((
                    LuaValue::Boolean(registry.conns.remove(&name).is_some()),
                    LuaValue::Nil,
                )),
                None => {
                    registry.conns.clear();
                    Ok((LuaValue::Boolean(true), LuaValue::Nil))
                }
            }
        })?,
    )?;

    let list_io = io;
    table.set(
        "connections",
        lua.create_function(move |lua, ()| {
            let registry = list_io.borrow();
            let table = lua.create_table()?;
            for (name, conn) in &registry.conns {
                table.set(name.as_str(), conn.kind())?;
            }
            Ok(table)
        })?,
    )?;

    Ok(table)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glob_matches_stars_and_question_marks() {
        assert!(glob_match("127.0.0.1:502", "127.0.0.1:502"));
        assert!(glob_match("127.0.0.1:*", "127.0.0.1:502"));
        assert!(glob_match("*:502", "10.0.0.7:502"));
        assert!(glob_match("*", "anything"));
        assert!(glob_match("/dev/ttyUSB*", "/dev/ttyUSB0"));
        assert!(glob_match("192.168.?.1:502", "192.168.3.1:502"));
        assert!(!glob_match("127.0.0.1:502", "127.0.0.1:503"));
        assert!(!glob_match("10.*", "127.0.0.1:502"));
    }

    #[test]
    fn allowlist_is_empty_by_default_and_splits_paths_from_endpoints() {
        let address: SocketAddr = "127.0.0.1:502".parse().unwrap();
        assert!(net_allowed(&[], "127.0.0.1", 502, &address));
        assert!(net_allowed(
            &["127.0.0.1:*".into()],
            "127.0.0.1",
            502,
            &address
        ));
        assert!(!net_allowed(
            &["10.0.0.1:502".into()],
            "127.0.0.1",
            502,
            &address
        ));
        assert!(!net_allowed(
            &["/dev/ttyUSB*".into()],
            "127.0.0.1",
            502,
            &address
        ));
        #[cfg(feature = "io-serial")]
        {
            assert!(serial_allowed(&[], "/dev/ttyUSB0"));
            assert!(serial_allowed(&["/dev/ttyUSB*".into()], "/dev/ttyUSB0"));
            assert!(!serial_allowed(&["/dev/ttyACM*".into()], "/dev/ttyUSB0"));
            assert!(!serial_allowed(&["127.0.0.1:502".into()], "/dev/ttyUSB0"));
        }
    }

    #[test]
    fn connect_tries_every_resolved_address() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let good = listener.local_addr().unwrap();
        let port = good.port();
        // A well-formed but unreachable first address must not stop the loop
        // from reaching the live IPv4 one.
        let bad: SocketAddr = format!("[::1]:{port}").parse().unwrap();
        let stream = connect_tcp_addresses(
            "localhost",
            port,
            &[bad, good],
            &[],
            Duration::from_millis(500),
        );
        assert!(stream.is_ok(), "{stream:?}");
    }
}
