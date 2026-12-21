//! Generic desktop console orchestrator core.
//!
//! The Tauri shell never manages processes itself: it calls this crate (and the
//! standalone `consolectl` binary calls the same functions). Configuration is a
//! single TOML file; all paths are relative to that file.

pub mod web_origin;

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Seek, SeekFrom, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
#[cfg(unix)]
use sysinfo::Signal;
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum CloseBehavior {
    #[default]
    Keep,
    Stop,
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
pub struct AppConfig {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub auto_start: bool,
    #[serde(default)]
    pub auto_open: bool,
    #[serde(default)]
    pub close_behavior: CloseBehavior,
    #[serde(default)]
    pub state_dir: Option<String>,
    #[serde(default)]
    pub log_dir: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ServiceConfig {
    pub id: String,
    #[serde(default)]
    pub name: Option<String>,
    pub program: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub depends_on: Vec<String>,
    #[serde(default)]
    pub health: Option<String>,
    #[serde(default)]
    pub log: Option<String>,
    #[serde(default)]
    pub start_timeout_ms: Option<u64>,
    #[serde(default)]
    pub stop_timeout_ms: Option<u64>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct WebEntryConfig {
    pub id: String,
    pub title: String,
    pub url: String,
    #[serde(default)]
    pub service: Option<String>,
    #[serde(default)]
    pub default: bool,
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
pub struct LauncherConfig {
    #[serde(default)]
    pub app: AppConfig,
    #[serde(default)]
    pub services: Vec<ServiceConfig>,
    #[serde(default)]
    pub web_entries: Vec<WebEntryConfig>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ServiceView {
    pub id: String,
    pub name: String,
    pub program: String,
    pub args: Vec<String>,
    pub depends_on: Vec<String>,
    pub health: Option<String>,
    pub log: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct WebEntryView {
    pub id: String,
    pub title: String,
    pub url: String,
    pub service: Option<String>,
    pub default: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct UiSnapshot {
    pub config_path: String,
    pub title: String,
    pub auto_start: bool,
    pub auto_open: bool,
    pub close_behavior: CloseBehavior,
    pub services: Vec<ServiceView>,
    pub web_entries: Vec<WebEntryView>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ServiceStatus {
    pub id: String,
    pub name: String,
    pub program: String,
    pub args: Vec<String>,
    pub depends_on: Vec<String>,
    pub health: Option<String>,
    pub alive: bool,
    pub healthy: bool,
    /// True when this console owns the process (a live PID recorded in
    /// `state.json`). False means it was started outside this console, e.g. by
    /// `run.sh`/`run.cmd`, and was detected through its health endpoint.
    pub managed: bool,
    pub pid: Option<u32>,
    pub log: String,
    pub log_tail: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct Progress {
    pub step: String,
    pub message: String,
    pub ready: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct StateFile {
    #[serde(default)]
    services: BTreeMap<String, ServiceState>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ServiceState {
    pid: u32,
    program: String,
    started_at: u64,
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

pub fn load_config(path: &Path) -> Result<LauncherConfig, String> {
    let text = fs::read_to_string(path)
        .map_err(|error| format!("读取配置 {} 失败：{error}", path.display()))?;
    let config: LauncherConfig = toml::from_str(&text)
        .map_err(|error| format!("解析配置 {} 失败：{error}", path.display()))?;
    validate_config(&config)?;
    Ok(config)
}

/// ids become log file names and (for web entries) window labels, so they must
/// stay portable and must not be able to escape the package directory.
fn validate_id(kind: &str, id: &str) -> Result<(), String> {
    if id.is_empty() || id.len() > 48 {
        return Err(format!("{kind} id 长度必须为 1..=48：{id:?}"));
    }
    if !id
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_')
    {
        return Err(format!("{kind} id 只能包含字母、数字、`-`、`_`：{id:?}"));
    }
    Ok(())
}

pub fn validate_config(config: &LauncherConfig) -> Result<(), String> {
    let mut ids = BTreeSet::new();
    for service in &config.services {
        validate_id("服务", &service.id)?;
        if !ids.insert(service.id.clone()) {
            return Err(format!("服务 id 重复：{}", service.id));
        }
        if service.program.trim().is_empty() {
            return Err(format!("服务 {} 的 program 不能为空", service.id));
        }
        if let Some(health) = &service.health {
            validate_health_spec(health)
                .map_err(|error| format!("服务 {} 的 health：{error}", service.id))?;
        }
        if service.start_timeout_ms == Some(0) || service.stop_timeout_ms == Some(0) {
            return Err(format!("服务 {} 的 timeout 必须大于 0", service.id));
        }
    }
    for service in &config.services {
        for dependency in &service.depends_on {
            if dependency == &service.id {
                return Err(format!("服务 {} 不能依赖自己", service.id));
            }
            if !ids.contains(dependency) {
                return Err(format!(
                    "服务 {} 依赖不存在的服务 {}",
                    service.id, dependency
                ));
            }
        }
    }
    let _ = topo_order(config)?;

    let mut web_ids = BTreeSet::new();
    let mut defaults = 0;
    for entry in &config.web_entries {
        validate_id("web entry", &entry.id)?;
        if entry.title.trim().is_empty() {
            return Err("web_entries[].title 不能为空".to_string());
        }
        if !web_ids.insert(entry.id.clone()) {
            return Err(format!("web entry id 重复：{}", entry.id));
        }
        if !entry.url.starts_with("http://") && !entry.url.starts_with("https://") {
            return Err(format!(
                "web entry {} 的 url 必须是 http:// 或 https:// 开头",
                entry.id
            ));
        }
        if let Some(service) = &entry.service {
            if !ids.contains(service) {
                return Err(format!(
                    "web entry {} 引用了不存在的服务 {}",
                    entry.id, service
                ));
            }
        }
        if entry.default {
            defaults += 1;
        }
    }
    if defaults > 1 {
        return Err("web_entries 最多只能有一个 default = true".to_string());
    }
    Ok(())
}

fn validate_health_spec(spec: &str) -> Result<(), String> {
    let spec = spec.trim();
    if spec.is_empty() {
        return Err("不能为空".to_string());
    }
    if spec.starts_with("https://") {
        return Err("只支持 tcp:// 或 http://（HTTPS 请交给上一层反向代理）".to_string());
    }
    if let Some(rest) = spec.strip_prefix("http://") {
        let host = rest.split('/').next().unwrap_or("");
        if host.is_empty() {
            return Err("http host 为空".to_string());
        }
        return Ok(());
    }
    let addr = spec.strip_prefix("tcp://").unwrap_or(spec);
    if !addr.contains(':') {
        return Err("TCP 地址必须包含端口，例如 tcp://127.0.0.1:18080".to_string());
    }
    Ok(())
}

/// Resolves the configuration file.
///
/// `prefer_cwd` selects the CLI convention (`./console.toml` first) or the GUI
/// convention (the directory containing the executable first). Without this
/// split, `bin/consolectl` would silently operate on the package config no
/// matter which directory the user ran it from.
pub fn resolve_config_path(explicit: Option<&Path>, prefer_cwd: bool) -> Result<PathBuf, String> {
    const NAMES: [&str; 2] = ["console.toml", "desktop-console.toml"];

    if let Some(path) = explicit {
        return absolute_existing(path);
    }
    if let Ok(value) = std::env::var("DESKTOP_CONSOLE_CONFIG") {
        if !value.trim().is_empty() {
            return absolute_existing(Path::new(value.trim()));
        }
    }
    if prefer_cwd {
        if let Ok(cwd) = std::env::current_dir() {
            for name in NAMES {
                let candidate = cwd.join(name);
                if candidate.is_file() {
                    return Ok(candidate);
                }
            }
        }
    }
    let exe = std::env::current_exe().map_err(|error| format!("无法获取当前 exe 路径：{error}"))?;
    let mut dir = exe.parent().map(Path::to_path_buf);
    for _ in 0..3 {
        let Some(current) = dir else { break };
        for name in NAMES {
            let candidate = current.join(name);
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
        dir = current.parent().map(Path::to_path_buf);
    }
    Err(
        "未找到 console.toml（放在当前目录或 exe 同目录，或设置 DESKTOP_CONSOLE_CONFIG）"
            .to_string(),
    )
}

fn absolute_existing(path: &Path) -> Result<PathBuf, String> {
    if !path.is_file() {
        return Err(format!("配置文件不存在：{}", path.display()));
    }
    path.canonicalize()
        .map_err(|error| format!("解析配置文件路径 {} 失败：{error}", path.display()))
}

fn config_dir(config_path: &Path) -> PathBuf {
    config_path
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."))
}

fn resolve_relative(base: &Path, value: &str) -> PathBuf {
    let path = PathBuf::from(value);
    if path.is_absolute() {
        path
    } else {
        base.join(path)
    }
}

fn state_dir(config_path: &Path, config: &LauncherConfig) -> PathBuf {
    let base = config_dir(config_path);
    match &config.app.state_dir {
        Some(value) if !value.trim().is_empty() => resolve_relative(&base, value),
        _ => base.join(".desktop-console"),
    }
}

fn log_dir(config_path: &Path, config: &LauncherConfig) -> PathBuf {
    let base = config_dir(config_path);
    match &config.app.log_dir {
        Some(value) if !value.trim().is_empty() => resolve_relative(&base, value),
        _ => state_dir(config_path, config).join("logs"),
    }
}

fn state_path(config_path: &Path, config: &LauncherConfig) -> PathBuf {
    state_dir(config_path, config).join("state.json")
}

fn service_log_path(
    config_path: &Path,
    config: &LauncherConfig,
    service: &ServiceConfig,
) -> PathBuf {
    match &service.log {
        Some(value) if !value.trim().is_empty() => {
            resolve_relative(&config_dir(config_path), value)
        }
        _ => log_dir(config_path, config).join(format!("{}.log", service.id)),
    }
}

fn service_cwd(config_path: &Path, service: &ServiceConfig) -> PathBuf {
    match &service.cwd {
        Some(value) if !value.trim().is_empty() => {
            resolve_relative(&config_dir(config_path), value)
        }
        _ => config_dir(config_path),
    }
}

fn service_program(config_path: &Path, service: &ServiceConfig) -> PathBuf {
    let raw = service.program.trim();
    let looks_like_path = raw.starts_with('.')
        || raw.starts_with('/')
        || raw.starts_with('\\')
        || raw.contains('/')
        || raw.contains('\\');
    let resolved = if looks_like_path {
        resolve_relative(&config_dir(config_path), raw)
    } else {
        PathBuf::from(raw)
    };
    // Windows: a config shared with Linux may name `bin/simulator` while the
    // shipped image is `bin\simulator.exe`. Prefer the file that exists so the
    // same console.toml works on both platforms.
    #[cfg(windows)]
    {
        if resolved.extension().is_none() && !resolved.is_file() {
            let with_exe = resolved.with_extension("exe");
            if with_exe.is_file() {
                return with_exe;
            }
        }
    }
    resolved
}

fn service_name(service: &ServiceConfig) -> String {
    service
        .name
        .clone()
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| service.id.clone())
}

fn load_state(path: &Path) -> StateFile {
    fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

/// Drops entries whose recorded PID no longer belongs to the configured
/// program. Returns true when anything was removed.
fn prune_dead_services(state: &mut StateFile) -> bool {
    let before = state.services.len();
    state.services.retain(|_, entry| process_alive(entry));
    state.services.len() != before
}

/// True while another operation owns the orchestration lock (or this process
/// does). `system_status` is read-only apart from pruning dead entries, and it
/// must not rewrite `state.json` while a start/stop is updating it.
fn orchestration_in_progress(config_path: &Path, config: &LauncherConfig) -> bool {
    let path = state_dir(config_path, config).join("orchestrator.lock");
    let Some(owner) = fs::read_to_string(path)
        .ok()
        .and_then(|text| text.trim().parse::<u32>().ok())
    else {
        return false;
    };
    owner == std::process::id() || pid_alive(owner)
}

fn save_state(path: &Path, state: &StateFile) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| format!("创建状态目录 {} 失败：{error}", parent.display()))?;
    }
    let text = serde_json::to_string_pretty(state).map_err(|error| error.to_string())?;
    // Write-then-rename: a crash in the middle of a plain `fs::write` leaves a
    // truncated state file, `load_state` then silently falls back to "nothing
    // is running", and the next start spawns a second copy of every service.
    let temp = path.with_extension("json.tmp");
    fs::write(&temp, text)
        .map_err(|error| format!("写入状态文件 {} 失败：{error}", temp.display()))?;
    fs::rename(&temp, path)
        .map_err(|error| format!("替换状态文件 {} 失败：{error}", path.display()))
}

/// Cross-process mutual exclusion for start/stop.
///
/// The Tauri shell has an in-process guard, but `consolectl` can be invoked
/// from two terminals at once. Two concurrent starts used to spawn two copies
/// of every service, and `stop` could only reap the copy recorded last.
pub struct OrchestratorLock {
    path: PathBuf,
}

impl OrchestratorLock {
    pub fn acquire(config_path: &Path, config: &LauncherConfig) -> Result<Self, String> {
        let dir = state_dir(config_path, config);
        fs::create_dir_all(&dir)
            .map_err(|error| format!("创建状态目录 {} 失败：{error}", dir.display()))?;
        let path = dir.join("orchestrator.lock");
        let me = std::process::id();
        for _ in 0..3 {
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(mut file) => {
                    let _ = writeln!(file, "{me}");
                    return Ok(Self { path });
                }
                Err(error) if error.kind() == ErrorKind::AlreadyExists => {
                    let owner = fs::read_to_string(&path)
                        .ok()
                        .and_then(|text| text.trim().parse::<u32>().ok());
                    match owner {
                        Some(pid) if pid != me && pid_alive(pid) => {
                            return Err(format!(
                                "另一个编排器正在运行（PID {pid}），请等它结束或用 --config 指定另一份配置"
                            ));
                        }
                        _ => {
                            // Stale lock left by a crashed owner. Rename before
                            // deleting so two waiters cannot both claim it.
                            let stale = dir.join(format!(
                                "orchestrator.lock.stale.{}-{}",
                                now_secs(),
                                std::process::id()
                            ));
                            if fs::rename(&path, &stale).is_ok() {
                                let _ = fs::remove_file(&stale);
                            }
                        }
                    }
                }
                Err(error) => {
                    return Err(format!("获取编排锁 {} 失败：{error}", path.display()));
                }
            }
        }
        Err(format!("获取编排锁 {} 失败：重试次数用尽", path.display()))
    }
}

impl Drop for OrchestratorLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

fn topo_order(config: &LauncherConfig) -> Result<Vec<ServiceConfig>, String> {
    let by_id: BTreeMap<&str, &ServiceConfig> = config
        .services
        .iter()
        .map(|service| (service.id.as_str(), service))
        .collect();
    let mut marks: BTreeMap<&str, u8> = BTreeMap::new();
    let mut order = Vec::with_capacity(config.services.len());

    fn visit<'a>(
        id: &'a str,
        by_id: &BTreeMap<&'a str, &'a ServiceConfig>,
        marks: &mut BTreeMap<&'a str, u8>,
        order: &mut Vec<ServiceConfig>,
    ) -> Result<(), String> {
        match marks.get(id).copied().unwrap_or(0) {
            2 => return Ok(()),
            1 => return Err(format!("服务依赖存在环：{id}")),
            _ => {}
        }
        marks.insert(id, 1);
        let service = by_id
            .get(id)
            .ok_or_else(|| format!("依赖不存在的服务 {id}"))?;
        for dependency in &service.depends_on {
            visit(dependency.as_str(), by_id, marks, order)?;
        }
        marks.insert(id, 2);
        order.push((*service).clone());
        Ok(())
    }

    for service in &config.services {
        visit(service.id.as_str(), &by_id, &mut marks, &mut order)?;
    }
    Ok(order)
}

/// A single process read.
///
/// `System::new_all()` enumerates every process on the machine; the
/// orchestrator polls liveness every 180 ms during startup and every 5 s from
/// the UI, so it refreshes exactly one PID instead.
struct ProcessSnapshot {
    exe: Option<PathBuf>,
    cmd: Vec<OsString>,
}

fn process_snapshot(pid: u32) -> Option<ProcessSnapshot> {
    let pid = Pid::from_u32(pid);
    let mut system = System::new();
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[pid]),
        true,
        ProcessRefreshKind::new()
            .with_cmd(UpdateKind::OnlyIfNotSet)
            .with_exe(UpdateKind::OnlyIfNotSet),
    );
    let process = system.process(pid)?;
    if matches!(
        process.status(),
        sysinfo::ProcessStatus::Zombie | sysinfo::ProcessStatus::Dead
    ) {
        return None;
    }
    Some(ProcessSnapshot {
        exe: process.exe().map(Path::to_path_buf),
        cmd: process.cmd().to_vec(),
    })
}

/// Normalises a path for comparison: separators, the Linux `(deleted)` suffix
/// of a replaced binary, and case on Windows.
fn normalize_path(path: &Path) -> String {
    let raw = path.to_string_lossy().replace('\\', "/");
    let raw = raw
        .strip_suffix(" (deleted)")
        .unwrap_or(raw.as_str())
        .to_string();
    #[cfg(windows)]
    {
        raw.to_ascii_lowercase()
    }
    #[cfg(not(windows))]
    {
        raw
    }
}

fn same_path(left: &Path, right: &Path) -> bool {
    normalize_path(left) == normalize_path(right)
}

/// PID ownership check.
///
/// Path comparison comes first: the state file stores the absolute program
/// path and the process image must agree with it. Comparing only the image
/// name would let a recycled PID that happens to run another copy of the same
/// binary be killed by mistake.
fn process_matches(snapshot: &ProcessSnapshot, state: &ServiceState) -> bool {
    let expected = Path::new(&state.program);
    if expected.as_os_str().is_empty() {
        return false;
    }
    if let Some(exe) = &snapshot.exe {
        if same_path(exe, expected) {
            return true;
        }
    }
    if snapshot
        .cmd
        .iter()
        .any(|arg| same_path(Path::new(arg), expected))
    {
        return true;
    }
    // A bare program name (no path separator) cannot be compared by path, so
    // the image name is the only signal left.
    if expected.components().count() == 1 {
        let name = expected.to_string_lossy();
        return snapshot
            .exe
            .as_deref()
            .and_then(Path::file_name)
            .and_then(|value| value.to_str())
            .is_some_and(|actual| name_matches(actual, &name));
    }
    false
}

/// Compares a process image name with the configured program name.
///
/// A shared `console.toml` names `bin/simulator`; on Windows the running image
/// is `simulator.exe`. Comparing the stem keeps PID ownership detection working
/// on both platforms without duplicating the config.
fn name_matches(actual: &str, expected: &str) -> bool {
    if expected.is_empty() {
        return false;
    }
    if actual.eq_ignore_ascii_case(expected) {
        return true;
    }
    let actual_path = Path::new(actual);
    let expected_path = Path::new(expected);
    match (
        actual_path.extension().and_then(|value| value.to_str()),
        expected_path.extension(),
    ) {
        (Some(extension), None) if extension.eq_ignore_ascii_case("exe") => actual_path
            .file_stem()
            .and_then(|value| value.to_str())
            .is_some_and(|stem| stem.eq_ignore_ascii_case(expected)),
        _ => false,
    }
}

fn process_alive(state: &ServiceState) -> bool {
    process_snapshot(state.pid).is_some_and(|snapshot| process_matches(&snapshot, state))
}

fn pid_alive(pid: u32) -> bool {
    process_snapshot(pid).is_some()
}

fn connect_addr(host_port: &str, timeout: Duration) -> Result<TcpStream, String> {
    let mut last = format!("无法解析地址 {host_port}");
    for addr in host_port
        .to_socket_addrs()
        .map_err(|error| format!("解析 {host_port} 失败：{error}"))?
    {
        match TcpStream::connect_timeout(&addr, timeout) {
            Ok(stream) => return Ok(stream),
            Err(error) => last = format!("连接 {addr} 失败：{error}"),
        }
    }
    Err(last)
}

pub fn check_health(spec: &str) -> bool {
    let spec = spec.trim();
    if spec.is_empty() {
        return true;
    }
    if let Some(rest) = spec.strip_prefix("http://") {
        let (host, path) = match rest.split_once('/') {
            Some((host, path)) => (host, format!("/{path}")),
            None => (rest, "/".to_string()),
        };
        let host = if host.contains(':') {
            host.to_string()
        } else {
            format!("{host}:80")
        };
        let Ok(mut stream) = connect_addr(&host, Duration::from_millis(700)) else {
            return false;
        };
        let _ = stream.set_read_timeout(Some(Duration::from_millis(700)));
        let _ = stream.set_write_timeout(Some(Duration::from_millis(700)));
        let request = format!(
            "GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\nUser-Agent: desktop-console-health\r\n\r\n"
        );
        if stream.write_all(request.as_bytes()).is_err() {
            return false;
        }
        // The status line can arrive split across TCP segments; a single read
        // of 64 bytes would occasionally see a partial line and report a
        // healthy service as down.
        let mut buf = Vec::with_capacity(256);
        let mut chunk = [0u8; 256];
        let deadline = Instant::now() + Duration::from_millis(700);
        loop {
            if buf.windows(2).any(|window| window == b"\r\n") || Instant::now() > deadline {
                break;
            }
            match stream.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(size) => buf.extend_from_slice(&chunk[..size]),
            }
        }
        let head = String::from_utf8_lossy(&buf);
        let status = head
            .lines()
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .and_then(|value| value.parse::<u16>().ok())
            .unwrap_or(0);
        return (200..400).contains(&status);
    }
    let addr = spec.strip_prefix("tcp://").unwrap_or(spec);
    connect_addr(addr, Duration::from_millis(500)).is_ok()
}

fn log_tail(path: &Path, max_lines: usize) -> Vec<String> {
    let Ok(mut file) = File::open(path) else {
        return Vec::new();
    };
    let Ok(metadata) = file.metadata() else {
        return Vec::new();
    };
    if metadata.len() > 32 * 1024 {
        let _ = file.seek(SeekFrom::End(-(32 * 1024)));
    }
    // Read bytes and decode lossily: seeking to a fixed offset can land in the
    // middle of a multi-byte character, and `read_to_string` then fails and
    // leaves the buffer empty — exactly when a large CJK log needs reading.
    let mut bytes = Vec::new();
    let _ = file.read_to_end(&mut bytes);
    let text = String::from_utf8_lossy(&bytes);
    let lines: Vec<&str> = text.lines().collect();
    lines
        .iter()
        .rev()
        .take(max_lines)
        .rev()
        .map(|line| line.to_string())
        .collect()
}

/// Appends the last log lines to a startup failure so "port already in use"
/// and similar causes are visible without hunting for the log file.
fn failure_with_log(log: &Path, reason: String) -> String {
    let tail = log_tail(log, 6);
    if tail.is_empty() {
        reason
    } else {
        format!(
            "{reason}\n最近日志（{}）：\n{}",
            log.display(),
            tail.join("\n")
        )
    }
}

fn emit(progress: &mut dyn FnMut(Progress), step: &str, message: impl Into<String>, ready: bool) {
    progress(Progress {
        step: step.to_string(),
        message: message.into(),
        ready,
    });
}

fn start_one(
    config_path: &Path,
    config: &LauncherConfig,
    service: &ServiceConfig,
    state_path: &Path,
    state: &mut StateFile,
) -> Result<u32, String> {
    if let Some(existing) = state.services.get(&service.id) {
        if process_alive(existing) {
            return Ok(existing.pid);
        }
    }
    let program = service_program(config_path, service);
    let cwd = service_cwd(config_path, service);
    let log = service_log_path(config_path, config, service);
    if let Some(parent) = log.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| format!("创建日志目录 {} 失败：{error}", parent.display()))?;
    }
    let stdout = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log)
        .map_err(|error| format!("打开日志 {} 失败：{error}", log.display()))?;
    let stderr = stdout
        .try_clone()
        .map_err(|error| format!("复制日志句柄失败：{error}"))?;

    let mut command = Command::new(&program);
    command
        .args(&service.args)
        .current_dir(&cwd)
        .envs(&service.env)
        .stdin(Stdio::null())
        .stdout(Stdio::from(stdout))
        .stderr(Stdio::from(stderr));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(CREATE_NO_WINDOW);
    }

    // Probe writability before spawning: a read-only package must fail before
    // the service starts, not after it is already running and untracked.
    if let Some(parent) = state_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| format!("创建状态目录 {} 失败：{error}", parent.display()))?;
        let probe = parent.join(".write-probe");
        fs::write(&probe, b"ok")
            .map_err(|error| format!("状态目录 {} 不可写：{error}", parent.display()))?;
        let _ = fs::remove_file(&probe);
    }

    let mut child = command.spawn().map_err(|error| {
        format!(
            "启动 {} 失败（{}）：{error}",
            service_name(service),
            program.display()
        )
    })?;
    let pid = child.id();
    state.services.insert(
        service.id.clone(),
        ServiceState {
            pid,
            program: program.to_string_lossy().to_string(),
            started_at: now_secs(),
        },
    );
    // Persist before handing the child to the reaper thread. If this write
    // fails, the process is killed and reaped inline; otherwise it would keep
    // running while `status` reports it as stopped.
    if let Err(error) = save_state(state_path, state) {
        let _ = child.kill();
        let _ = child.wait();
        state.services.remove(&service.id);
        return Err(error);
    }
    std::thread::spawn(move || {
        let _ = child.wait();
    });

    let timeout = Duration::from_millis(service.start_timeout_ms.unwrap_or(30_000));
    match wait_healthy(service, pid, &log, timeout) {
        Ok(()) => Ok(pid),
        Err(error) => {
            if !pid_alive(pid) {
                state.services.remove(&service.id);
                let _ = save_state(state_path, state);
            }
            Err(error)
        }
    }
}

#[cfg(windows)]
fn taskkill_path() -> PathBuf {
    if let Some(root) = std::env::var_os("SystemRoot") {
        let candidate = PathBuf::from(root).join("System32").join("taskkill.exe");
        if candidate.is_file() {
            return candidate;
        }
    }
    PathBuf::from("taskkill.exe")
}

#[cfg(windows)]
fn run_taskkill(pid: u32, tree: bool) -> bool {
    use std::os::windows::process::CommandExt;
    let mut command = Command::new(taskkill_path());
    command
        .arg("/PID")
        .arg(pid.to_string())
        .arg("/F")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW);
    if tree {
        command.arg("/T");
    }
    command
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

#[cfg(windows)]
fn terminate_process_direct(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenProcess, TerminateProcess, PROCESS_TERMINATE};

    let handle = unsafe { OpenProcess(PROCESS_TERMINATE, 0, pid) };
    if handle.is_null() {
        return false;
    }
    let terminated = unsafe { TerminateProcess(handle, 1) != 0 };
    unsafe {
        CloseHandle(handle);
    }
    terminated
}

fn wait_healthy(
    service: &ServiceConfig,
    pid: u32,
    log: &Path,
    timeout: Duration,
) -> Result<(), String> {
    let Some(health) = &service.health else {
        std::thread::sleep(Duration::from_millis(150));
        if !pid_alive(pid) {
            return Err(failure_with_log(
                log,
                format!(
                    "{} 启动后提前退出（端口被占用时会在这里出现）",
                    service_name(service)
                ),
            ));
        }
        return Ok(());
    };
    let deadline = Instant::now() + timeout;
    loop {
        if check_health(health) {
            return Ok(());
        }
        if !pid_alive(pid) {
            return Err(format!(
                "{} 启动后提前退出（日志：{}）",
                service_name(service),
                log.display()
            ));
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "{} 健康检查超时（{}，{} ms）；进程仍在运行，请看日志 {}",
                service_name(service),
                health,
                timeout.as_millis(),
                log.display()
            ));
        }
        std::thread::sleep(Duration::from_millis(180));
    }
}

fn selected_ids(
    config: &LauncherConfig,
    requested: Option<&[String]>,
    with_dependencies: bool,
) -> Result<BTreeSet<String>, String> {
    let mut selected = BTreeSet::new();
    let Some(requested) = requested else {
        selected.extend(config.services.iter().map(|service| service.id.clone()));
        return Ok(selected);
    };
    if requested.is_empty() {
        selected.extend(config.services.iter().map(|service| service.id.clone()));
        return Ok(selected);
    }
    let by_id: BTreeMap<&str, &ServiceConfig> = config
        .services
        .iter()
        .map(|service| (service.id.as_str(), service))
        .collect();
    let mut stack: Vec<String> = Vec::new();
    for id in requested {
        if !by_id.contains_key(id.as_str()) {
            return Err(format!("未知服务 id：{id}"));
        }
        stack.push(id.clone());
    }
    while let Some(id) = stack.pop() {
        if !selected.insert(id.clone()) {
            continue;
        }
        if with_dependencies {
            if let Some(service) = by_id.get(id.as_str()) {
                stack.extend(service.depends_on.iter().cloned());
            }
        }
    }
    Ok(selected)
}

pub fn start_services(
    config_path: &Path,
    requested: Option<&[String]>,
    progress: &mut dyn FnMut(Progress),
) -> Result<(), String> {
    let config = load_config(config_path)?;
    let _lock = OrchestratorLock::acquire(config_path, &config)?;
    let selected = selected_ids(&config, requested, true)?;
    let order = topo_order(&config)?;
    let state_path = state_path(config_path, &config);
    let mut state = load_state(&state_path);
    // A crashed service leaves its PID in state.json; clear those before
    // deciding whether anything needs to be started.
    if prune_dead_services(&mut state) {
        save_state(&state_path, &state)?;
    }
    for service in order {
        if !selected.contains(&service.id) {
            continue;
        }
        if let Some(existing) = state.services.get(&service.id).cloned() {
            if process_alive(&existing) {
                if let Some(health) = &service.health {
                    if !check_health(health) {
                        emit(
                            progress,
                            "starting",
                            format!("等待 {} 健康检查 {}…", service_name(&service), health),
                            false,
                        );
                        let log = service_log_path(config_path, &config, &service);
                        let timeout =
                            Duration::from_millis(service.start_timeout_ms.unwrap_or(30_000));
                        wait_healthy(&service, existing.pid, &log, timeout)?;
                    }
                }
                emit(
                    progress,
                    "ready",
                    format!(
                        "{} 已在运行（PID {}）",
                        service_name(&service),
                        existing.pid
                    ),
                    true,
                );
                continue;
            }
        }
        emit(
            progress,
            "starting",
            format!("启动 {}…", service_name(&service)),
            false,
        );
        let pid = start_one(config_path, &config, &service, &state_path, &mut state)?;
        emit(
            progress,
            "ready",
            format!("{} 已就绪（PID {pid}）", service_name(&service)),
            true,
        );
    }
    Ok(())
}

fn terminate(service: &ServiceConfig, state: &ServiceState) -> Result<(), String> {
    let pid = state.pid;
    if !process_alive(state) {
        return Ok(());
    }
    #[cfg(windows)]
    {
        // `taskkill /T` is the normal path. If the command itself fails or
        // returns a non-zero status (for example because a child process
        // cannot be enumerated), retry the target without `/T` and only then
        // fall back to sysinfo. Do not rely on `status.is_err()` alone: a
        // launched taskkill that exits 1 would otherwise skip termination.
        if !run_taskkill(pid, true) {
            let _ = run_taskkill(pid, false);
            let _ = terminate_process_direct(pid);
            let system = System::new_all();
            if let Some(process) = system.process(Pid::from_u32(pid)) {
                let _ = process.kill();
            }
        }
    }
    #[cfg(not(windows))]
    {
        let mut system = System::new();
        system.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[Pid::from_u32(pid)]),
            true,
            ProcessRefreshKind::new(),
        );
        if let Some(process) = system.process(Pid::from_u32(pid)) {
            let _ = process.kill_with(Signal::Term);
        }
    }
    let timeout = Duration::from_millis(service.stop_timeout_ms.unwrap_or(5_000));
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline && pid_alive(pid) {
        std::thread::sleep(Duration::from_millis(100));
    }
    if pid_alive(pid) {
        #[cfg(windows)]
        {
            // A stale tree/child can make the first `/T` attempt fail; try a
            // direct force kill again after the configured stop timeout.
            let _ = run_taskkill(pid, false);
            let _ = terminate_process_direct(pid);
        }
        let mut system = System::new();
        system.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[Pid::from_u32(pid)]),
            true,
            ProcessRefreshKind::new(),
        );
        if let Some(process) = system.process(Pid::from_u32(pid)) {
            let _ = process.kill();
        }
    }
    std::thread::sleep(Duration::from_millis(120));
    if pid_alive(pid) {
        return Err(format!(
            "{}（PID {pid}）在停止超时后仍然存活，请手工检查",
            service_name(service)
        ));
    }
    Ok(())
}

pub fn stop_services(
    config_path: &Path,
    requested: Option<&[String]>,
    progress: &mut dyn FnMut(Progress),
) -> Result<(), String> {
    let config = load_config(config_path)?;
    let _lock = OrchestratorLock::acquire(config_path, &config)?;
    let selected = selected_ids(&config, requested, false)?;
    let mut order = topo_order(&config)?;
    order.reverse();
    let state_path = state_path(config_path, &config);
    let mut state = load_state(&state_path);
    if prune_dead_services(&mut state) {
        save_state(&state_path, &state)?;
    }
    for service in order {
        if !selected.contains(&service.id) {
            continue;
        }
        let Some(existing) = state.services.get(&service.id).cloned() else {
            emit(
                progress,
                "stopped",
                format!("{} 未在运行", service_name(&service)),
                false,
            );
            continue;
        };
        if process_alive(&existing) {
            emit(
                progress,
                "stopping",
                format!("停止 {}（PID {}）…", service_name(&service), existing.pid),
                false,
            );
            terminate(&service, &existing)?;
        }
        state.services.remove(&service.id);
        save_state(&state_path, &state)?;
        emit(
            progress,
            "stopped",
            format!("{} 已停止", service_name(&service)),
            false,
        );
    }
    Ok(())
}

pub fn ui_snapshot(config_path: &Path) -> Result<UiSnapshot, String> {
    let config = load_config(config_path)?;
    let base = config_dir(config_path);
    let services = config
        .services
        .iter()
        .map(|service| ServiceView {
            id: service.id.clone(),
            name: service_name(service),
            program: service.program.clone(),
            args: service.args.clone(),
            depends_on: service.depends_on.clone(),
            health: service.health.clone(),
            log: service_log_path(config_path, &config, service)
                .strip_prefix(&base)
                .map(|path| path.display().to_string())
                .unwrap_or_else(|_| {
                    service_log_path(config_path, &config, service)
                        .display()
                        .to_string()
                }),
        })
        .collect();
    let web_entries = config
        .web_entries
        .iter()
        .map(|entry| WebEntryView {
            id: entry.id.clone(),
            title: entry.title.clone(),
            url: entry.url.clone(),
            service: entry.service.clone(),
            default: entry.default,
        })
        .collect();
    Ok(UiSnapshot {
        config_path: config_path.display().to_string(),
        title: config
            .app
            .title
            .clone()
            .filter(|title| !title.trim().is_empty())
            .unwrap_or_else(|| "Desktop Console".to_string()),
        auto_start: config.app.auto_start,
        auto_open: config.app.auto_open,
        close_behavior: config.app.close_behavior,
        services,
        web_entries,
    })
}

pub fn system_status(config_path: &Path) -> Result<Vec<ServiceStatus>, String> {
    let config = load_config(config_path)?;
    let state_path = state_path(config_path, &config);
    let mut state = load_state(&state_path);
    // `status` is the natural place for an operator to notice a crash. Remove
    // dead records so the file stops claiming a process that is gone, but do
    // not write while a start/stop owns the lock.
    if prune_dead_services(&mut state) && !orchestration_in_progress(config_path, &config) {
        let _ = save_state(&state_path, &state);
    }
    let mut out = Vec::with_capacity(config.services.len());
    for service in &config.services {
        let entry = state.services.get(&service.id);
        let managed = entry.is_some_and(process_alive);
        let health = service
            .health
            .as_deref()
            .filter(|spec| !spec.trim().is_empty());
        let (alive, healthy, pid) = if managed {
            (
                true,
                health.map(check_health).unwrap_or(true),
                entry.map(|existing| existing.pid),
            )
        } else {
            // The PID may be missing because the service was started outside
            // this console (run.sh/run.cmd). A reachable health endpoint is
            // then the only evidence that it is up; report it as alive but
            // unmanaged rather than claiming the service is stopped.
            let reachable = health.is_some_and(check_health);
            (reachable, reachable, None)
        };
        let log = service_log_path(config_path, &config, service);
        out.push(ServiceStatus {
            id: service.id.clone(),
            name: service_name(service),
            program: service.program.clone(),
            args: service.args.clone(),
            depends_on: service.depends_on.clone(),
            health: service.health.clone(),
            alive,
            healthy,
            managed,
            pid,
            log: log.display().to_string(),
            log_tail: log_tail(&log, 12),
        });
    }
    Ok(out)
}

pub fn run_cli(args: &[String]) -> Result<(), String> {
    let mut config_arg: Option<PathBuf> = None;
    let mut json = false;
    let mut positional = Vec::new();
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--config" => {
                index += 1;
                let value = args.get(index).ok_or("--config 需要参数")?;
                if value.starts_with("--") {
                    return Err(format!("--config 需要文件路径，收到 {value}"));
                }
                config_arg = Some(PathBuf::from(value));
            }
            "--json" => json = true,
            "-h" | "--help" => {
                println!("用法: consolectl [--config console.toml] <status [--json] | start [id...] | stop [id...] | snapshot>");
                return Ok(());
            }
            other => positional.push(other.to_string()),
        }
        index += 1;
    }
    let command = positional.first().map(String::as_str).unwrap_or("status");
    let ids: Vec<String> = positional.iter().skip(1).cloned().collect();
    let config_path = resolve_config_path(config_arg.as_deref(), true)?;
    match command {
        "status" => {
            let status = system_status(&config_path)?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&status).map_err(|error| error.to_string())?
                );
            } else {
                for item in status {
                    println!(
                        "{}\t{}\t{}\t{}",
                        item.id,
                        if item.alive { "alive" } else { "stopped" },
                        if item.healthy { "healthy" } else { "unhealthy" },
                        item.pid
                            .map(|pid| pid.to_string())
                            .unwrap_or_else(|| "-".to_string())
                    );
                }
            }
            Ok(())
        }
        "snapshot" => {
            let snapshot = ui_snapshot(&config_path)?;
            println!(
                "{}",
                serde_json::to_string_pretty(&snapshot).map_err(|error| error.to_string())?
            );
            Ok(())
        }
        "start" => {
            let requested = if ids.is_empty() {
                None
            } else {
                Some(ids.as_slice())
            };
            start_services(&config_path, requested, &mut |progress| {
                println!("{}\t{}", progress.step, progress.message);
            })
        }
        "stop" => {
            let requested = if ids.is_empty() {
                None
            } else {
                Some(ids.as_slice())
            };
            stop_services(&config_path, requested, &mut |progress| {
                println!("{}\t{}", progress.step, progress.message);
            })
        }
        other => Err(format!(
            "未知命令 {other}（可用：status/start/stop/snapshot）"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "desktop-console-core-{}-{name}-{}",
            std::process::id(),
            now_secs()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn validates_unique_ids_dependencies_and_web_entries() {
        let config: LauncherConfig = toml::from_str(
            r#"
[app]
title = "Test"

[[services]]
id = "a"
program = "bin/a"

[[services]]
id = "b"
program = "bin/b"
depends_on = ["a"]

[[web_entries]]
id = "web"
title = "Web"
url = "http://127.0.0.1:8080/"
service = "b"
"#,
        )
        .unwrap();
        validate_config(&config).unwrap();
        let order = topo_order(&config).unwrap();
        assert_eq!(order[0].id, "a");
        assert_eq!(order[1].id, "b");

        let duplicate: LauncherConfig = toml::from_str(
            r#"
[[services]]
id = "a"
program = "bin/a"
[[services]]
id = "a"
program = "bin/b"
"#,
        )
        .unwrap();
        assert!(validate_config(&duplicate).unwrap_err().contains("重复"));

        let missing: LauncherConfig = toml::from_str(
            r#"
[[services]]
id = "a"
program = "bin/a"
depends_on = ["ghost"]
"#,
        )
        .unwrap();
        assert!(validate_config(&missing).unwrap_err().contains("不存在"));

        let cycle: LauncherConfig = toml::from_str(
            r#"
[[services]]
id = "a"
program = "bin/a"
depends_on = ["b"]
[[services]]
id = "b"
program = "bin/b"
depends_on = ["a"]
"#,
        )
        .unwrap();
        assert!(validate_config(&cycle).unwrap_err().contains("环"));

        let bad_web: LauncherConfig = toml::from_str(
            r#"
[[services]]
id = "a"
program = "bin/a"
[[web_entries]]
id = "web"
title = "Web"
url = "ftp://example.test/"
service = "a"
"#,
        )
        .unwrap();
        assert!(validate_config(&bad_web).unwrap_err().contains("http://"));
    }

    #[test]
    fn checks_tcp_and_http_health() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                let mut buf = [0u8; 512];
                let _ = stream.read(&mut buf);
                let _ = stream.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                );
            }
        });
        assert!(check_health(&format!("tcp://{addr}")));
        assert!(check_health(&format!("http://{addr}/ready")));
        assert!(!check_health("http://127.0.0.1:1/ready"));
        assert!(!check_health("tcp://127.0.0.1:1"));
    }

    #[test]
    fn health_probe_reports_an_unmanaged_service_as_alive() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                let mut buf = [0u8; 512];
                let _ = stream.read(&mut buf);
                let _ = stream.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                );
            }
        });

        // A PID that cannot exist, as if the service had been started by
        // run.sh/run.cmd and never recorded (or has since been reaped).
        let dead_pid = u32::MAX;

        let dir = temp_dir("unmanaged");
        let config_path = dir.join("console.toml");
        fs::write(
            &config_path,
            format!(
                r#"
[app]
title = "Unmanaged"
state_dir = ".state"
log_dir = "logs"

[[services]]
id = "external"
program = "bin/external"
health = "http://{addr}/ready"

[[services]]
id = "down"
program = "bin/down"
health = "tcp://127.0.0.1:1"
"#
            ),
        )
        .unwrap();
        fs::create_dir_all(dir.join(".state")).unwrap();
        fs::write(
            dir.join(".state").join("state.json"),
            format!(
                r#"{{"services":{{"external":{{"pid":{dead_pid},"program":"bin/external","started_at":0}},"down":{{"pid":{dead_pid},"program":"bin/down","started_at":0}}}}}}"#
            ),
        )
        .unwrap();

        let status = system_status(&config_path).unwrap();
        let external = status.iter().find(|item| item.id == "external").unwrap();
        assert!(external.alive, "a reachable health endpoint means alive");
        assert!(external.healthy);
        assert!(external.pid.is_none(), "there is no live PID to report");
        assert!(!external.managed, "run.sh-started services are unmanaged");

        let down = status.iter().find(|item| item.id == "down").unwrap();
        assert!(!down.alive, "an unreachable health endpoint is not alive");
        assert!(!down.healthy);
        assert!(down.pid.is_none());
        assert!(!down.managed);

        let saved = fs::read_to_string(dir.join(".state").join("state.json")).unwrap();
        let saved: serde_json::Value = serde_json::from_str(&saved).unwrap();
        assert_eq!(
            saved["services"].as_object().unwrap().len(),
            0,
            "status must prune dead PID records: {saved}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn starts_reports_and_stops_a_process() {
        let dir = temp_dir("lifecycle");
        let config_path = dir.join("console.toml");
        fs::write(
            &config_path,
            r#"
[app]
title = "Lifecycle"
state_dir = ".state"
log_dir = "logs"

[[services]]
id = "sleeper"
name = "Sleeper"
program = "sh"
args = ["-c", "sleep 30"]
start_timeout_ms = 3000
stop_timeout_ms = 3000
"#,
        )
        .unwrap();

        start_services(&config_path, None, &mut |_| {}).unwrap();
        let status = system_status(&config_path).unwrap();
        assert_eq!(status.len(), 1);
        assert!(status[0].alive);
        let pid = status[0].pid.unwrap();

        stop_services(&config_path, None, &mut |_| {}).unwrap();
        let status = system_status(&config_path).unwrap();
        assert!(!status[0].alive, "pid {pid} should be stopped");
        let _ = fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod cli_tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "desktop-console-cli-{}-{name}-{}",
            std::process::id(),
            now_secs()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn run(config: &Path, args: &[&str]) -> Result<(), String> {
        let mut argv: Vec<String> = vec!["--config".into(), config.display().to_string()];
        argv.extend(args.iter().map(|value| value.to_string()));
        run_cli(&argv)
    }

    fn status_by_id(config: &Path) -> BTreeMap<String, ServiceStatus> {
        system_status(config)
            .unwrap()
            .into_iter()
            .map(|item| (item.id.clone(), item))
            .collect()
    }

    #[cfg(unix)]
    #[test]
    fn start_stops_at_the_first_failing_service_and_keeps_earlier_ones() {
        let dir = temp_dir("deps");
        let config_path = dir.join("console.toml");
        fs::write(
            &config_path,
            r#"
[app]
title = "Deps"
state_dir = ".state"
log_dir = "logs"

[[services]]
id = "base"
program = "sh"
args = ["-c", "sleep 30"]
start_timeout_ms = 3000
stop_timeout_ms = 3000

[[services]]
id = "dependent"
program = "sh"
args = ["-c", "exit 7"]
depends_on = ["base"]
start_timeout_ms = 3000
stop_timeout_ms = 3000

[[services]]
id = "never_reached"
program = "sh"
args = ["-c", "sleep 30"]
depends_on = ["dependent"]
start_timeout_ms = 3000
stop_timeout_ms = 3000
"#,
        )
        .unwrap();

        let error = run(&config_path, &["start"]).unwrap_err();
        assert!(error.contains("dependent"), "unexpected error: {error}");
        let status = status_by_id(&config_path);
        assert!(status["base"].alive && status["base"].healthy);
        assert!(
            !status["dependent"].alive,
            "exit 7 must not be reported alive"
        );
        assert!(
            !status["never_reached"].alive,
            "topology order must not start a service behind a failed dependency"
        );
        run(&config_path, &["stop"]).unwrap();
        assert!(status_by_id(&config_path).values().all(|item| !item.alive));
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn health_timeout_keeps_the_process_and_reports_unhealthy() {
        let dir = temp_dir("timeout");
        let config_path = dir.join("console.toml");
        fs::write(
            &config_path,
            r#"
[app]
title = "Timeout"
state_dir = ".state"
log_dir = "logs"

[[services]]
id = "no_port"
program = "sh"
args = ["-c", "sleep 30"]
health = "tcp://127.0.0.1:1"
start_timeout_ms = 600
stop_timeout_ms = 3000
"#,
        )
        .unwrap();

        let error = run(&config_path, &["start"]).unwrap_err();
        assert!(error.contains("健康检查超时"), "unexpected error: {error}");
        let status = status_by_id(&config_path);
        assert!(
            status["no_port"].alive,
            "a timeout is not a crash; the operator decides whether to stop it"
        );
        assert!(!status["no_port"].healthy);
        run(&config_path, &["stop"]).unwrap();
        assert!(!status_by_id(&config_path)["no_port"].alive);
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn stopping_one_service_leaves_its_dependencies_running() {
        let dir = temp_dir("partial");
        let config_path = dir.join("console.toml");
        fs::write(
            &config_path,
            r#"
[app]
title = "Partial"
state_dir = ".state"
log_dir = "logs"

[[services]]
id = "a"
program = "sh"
args = ["-c", "sleep 30"]
stop_timeout_ms = 3000

[[services]]
id = "b"
program = "sh"
args = ["-c", "sleep 30"]
depends_on = ["a"]
stop_timeout_ms = 3000
"#,
        )
        .unwrap();

        run(&config_path, &["start"]).unwrap();
        run(&config_path, &["stop", "b"]).unwrap();
        let status = status_by_id(&config_path);
        assert!(
            status["a"].alive,
            "stopping b must not stop its dependency a"
        );
        assert!(!status["b"].alive);
        run(&config_path, &["stop"]).unwrap();
        assert!(status_by_id(&config_path).values().all(|item| !item.alive));
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_crashed_service_is_not_reported_alive_on_the_next_start() {
        let dir = temp_dir("stale");
        let config_path = dir.join("console.toml");
        fs::write(
            &config_path,
            r#"
[app]
title = "Stale"
state_dir = ".state"
log_dir = "logs"

[[services]]
id = "flaky"
program = "sh"
args = ["-c", "exit 3"]
stop_timeout_ms = 3000
"#,
        )
        .unwrap();

        assert!(run(&config_path, &["start"]).is_err());
        assert!(!status_by_id(&config_path)["flaky"].alive);
        let _ = fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod name_match_tests {
    use super::name_matches;

    #[test]
    fn matches_exact_and_exe_suffixed_image_names() {
        assert!(name_matches("simulator", "simulator"));
        assert!(name_matches("SIMULATOR", "simulator"));
        assert!(name_matches("simulator.exe", "simulator"));
        assert!(name_matches("demo-host.EXE", "demo-host"));
        assert!(!name_matches("simulator.exe", "sim"));
        assert!(!name_matches("simulator.exe", "simulator.exe.bak"));
        assert!(!name_matches("simulator", ""));
        assert!(!name_matches("simulator.exe", "demo-host"));
    }
}
