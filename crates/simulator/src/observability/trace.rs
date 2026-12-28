//! Driver-scoped packet trace: activation state, byte dumps and IO adapters.
//!
//! Trace is keyed by `driver_id` (not by a plugin instance). The registry is
//! deliberately a Mutex<BTreeMap> rather than a new concurrent-map dependency:
//! the hot path checks one state and returns immediately when no trace is on.

use std::collections::BTreeMap;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context as TaskContext, Poll};

use chrono::Utc;
use serde::Serialize;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

use super::event::Observability;
use super::log_ring::LogEntry;

/// Maximum bytes retained in one packet dump.
pub const MAX_DUMP_BYTES: usize = 4096;

/// Packet direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dir {
    /// Driver sent bytes.
    Tx,
    /// Driver received bytes.
    Rx,
}

impl Dir {
    /// Wire/SSE direction string.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tx => "tx",
            Self::Rx => "rx",
        }
    }
}

/// Trace capability advertised by a driver status.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum TraceKind {
    /// Raw TX/RX bytes can be dumped.
    Raw,
    /// No raw trace is available; logs are the diagnostic surface.
    #[default]
    None,
}

impl TraceKind {
    /// String form used by status JSON and the console.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Raw => "raw",
            Self::None => "none",
        }
    }
}

/// Protocol-specific context copied into every packet entry.
#[derive(Debug, Clone)]
pub struct TraceContext {
    protocol: String,
    peer: Option<String>,
    conn_id: Option<String>,
    pipe: Option<String>,
}

impl TraceContext {
    /// Create context for one protocol.
    #[must_use]
    pub fn new(protocol: impl Into<String>) -> Self {
        Self {
            protocol: protocol.into(),
            peer: None,
            conn_id: None,
            pipe: None,
        }
    }

    /// Attach the peer address/path.
    #[must_use]
    pub fn with_peer(mut self, peer: impl Into<String>) -> Self {
        self.peer = Some(peer.into());
        self
    }

    /// Attach a connection identifier.
    #[must_use]
    pub fn with_conn_id(mut self, conn_id: impl Into<String>) -> Self {
        self.conn_id = Some(conn_id.into());
        self
    }

    /// Attach a pipe name (`mgmt`/`data` for PMU).
    #[must_use]
    pub fn with_pipe(mut self, pipe: impl Into<String>) -> Self {
        self.pipe = Some(pipe.into());
        self
    }
}

/// Mutable activation record for one driver.
#[derive(Debug)]
pub struct TraceState {
    active: AtomicBool,
    deadline_ms: std::sync::atomic::AtomicI64,
    /// Set once the terminal "trace expired" log has been emitted, so a trace
    /// observed through many GET/dump calls logs its expiry exactly once.
    expiry_logged: AtomicBool,
}

impl TraceState {
    fn new(deadline_ms: i64) -> Self {
        Self {
            active: AtomicBool::new(true),
            deadline_ms: std::sync::atomic::AtomicI64::new(deadline_ms),
            expiry_logged: AtomicBool::new(false),
        }
    }

    /// Whether the trace is active and its deadline has not passed.
    #[must_use]
    pub fn check_alive(&self) -> bool {
        use std::sync::atomic::Ordering;
        if !self.active.load(Ordering::Relaxed) {
            return false;
        }
        if now_unix_ms() > self.deadline_ms.load(Ordering::Relaxed) {
            self.active.store(false, Ordering::Relaxed);
            return false;
        }
        true
    }

    /// Absolute deadline in Unix milliseconds.
    #[must_use]
    pub fn deadline_ms(&self) -> i64 {
        self.deadline_ms.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Whether this state should emit its one-shot "expired" log now. Returns
    /// true at most once per activation; the caller supplies the registry and
    /// driver id (this record has no observability handle of its own).
    fn take_expiry_notice(&self) -> bool {
        !self.active.load(Ordering::Relaxed) && !self.expiry_logged.swap(true, Ordering::Relaxed)
    }
}

/// Per-driver trace activation registry.
#[derive(Clone, Debug)]
pub struct TraceRegistry {
    states: Arc<Mutex<BTreeMap<String, Arc<TraceState>>>>,
    observability: Observability,
}

impl TraceRegistry {
    /// Build an empty registry bound to the process observability handle.
    #[must_use]
    pub fn new(observability: Observability) -> Self {
        Self {
            states: Arc::new(Mutex::new(BTreeMap::new())),
            observability,
        }
    }

    /// Activate (or replace) a driver trace until an absolute Unix-ms deadline.
    pub fn activate(&self, driver_id: &str, deadline_ms: i64) {
        self.states
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(
                driver_id.to_string(),
                Arc::new(TraceState::new(deadline_ms)),
            );
    }

    /// Activate for a relative duration.
    pub fn activate_for(&self, driver_id: &str, duration_ms: i64) {
        self.activate(driver_id, now_unix_ms() + duration_ms.max(1));
    }

    /// Deactivate one driver.
    pub fn deactivate(&self, driver_id: &str) {
        self.states
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(driver_id);
    }

    /// Deactivate every driver trace.
    pub fn clear(&self) {
        self.states
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clear();
    }

    /// Fetch a driver's state, if present.
    #[must_use]
    pub fn get(&self, driver_id: &str) -> Option<Arc<TraceState>> {
        self.states
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(driver_id)
            .cloned()
    }

    /// Active, non-expired driver ids.
    #[must_use]
    pub fn active_ids(&self) -> Vec<String> {
        let states = self
            .states
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let mut active = Vec::new();
        for (id, state) in states.iter() {
            if state.check_alive() {
                active.push(id.clone());
            } else {
                self.note_expiry(id, state);
            }
        }
        active
    }

    /// Emit a terminal `trace_expired` log once when a lazily-observed trace has
    /// passed its deadline. Without this the operator sees only that `GET
    /// /api/v1/trace` stopped listing it; the ring keeps a reason.
    fn note_expiry(&self, driver_id: &str, state: &TraceState) {
        if !state.take_expiry_notice() {
            return;
        }
        let mut fields = BTreeMap::new();
        fields.insert("driver_id".to_string(), driver_id.to_string());
        fields.insert("target".to_string(), "simulator::driver".to_string());
        fields.insert("event".to_string(), "trace_expired".to_string());
        self.observability.publish_log(LogEntry {
            ts: Utc::now().to_rfc3339(),
            level: "INFO".to_string(),
            target: "simulator::driver".to_string(),
            message: format!("raw trace for {driver_id} expired"),
            fields,
        });
    }

    /// Observability handle used by dumps.
    #[must_use]
    pub fn observability(&self) -> Observability {
        self.observability.clone()
    }
}

/// Dump one TX/RX byte slice when the driver trace is active.
pub fn dump(
    registry: &TraceRegistry,
    driver_id: &str,
    dir: Dir,
    bytes: &[u8],
    context: &TraceContext,
) {
    let Some(state) = registry.get(driver_id) else {
        return;
    };
    if !state.check_alive() {
        registry.note_expiry(driver_id, &state);
        return;
    }
    let total_len = bytes.len();
    let shown = &bytes[..total_len.min(MAX_DUMP_BYTES)];
    let mut fields = BTreeMap::new();
    fields.insert("driver_id".to_string(), driver_id.to_string());
    fields.insert("protocol".to_string(), context.protocol.clone());
    fields.insert("dir".to_string(), dir.as_str().to_string());
    fields.insert("hex".to_string(), hex(shown));
    fields.insert("total_len".to_string(), total_len.to_string());
    if let Some(peer) = &context.peer {
        fields.insert("peer".to_string(), peer.clone());
    }
    if let Some(conn_id) = &context.conn_id {
        fields.insert("conn_id".to_string(), conn_id.clone());
    }
    if let Some(pipe) = &context.pipe {
        fields.insert("pipe".to_string(), pipe.clone());
    }
    registry.observability.publish_packet(LogEntry {
        ts: Utc::now().to_rfc3339(),
        level: "TRACE".to_string(),
        target: "io_trace".to_string(),
        message: format!("{} {} B", dir.as_str().to_ascii_uppercase(), total_len),
        fields,
    });
}

/// Space-separated uppercase byte pairs.
#[must_use]
pub fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(bytes.len().saturating_mul(3).saturating_sub(1));
    for (index, byte) in bytes.iter().enumerate() {
        if index > 0 {
            out.push(' ');
        }
        let _ = write!(out, "{byte:02X}");
    }
    out
}

/// Replace every occurrence of `secret` in `bytes` with zeroes.
#[must_use]
pub fn redact_bytes(bytes: &[u8], secret: &[u8]) -> Vec<u8> {
    let mut out = bytes.to_vec();
    if secret.is_empty() || secret.len() > out.len() {
        return out;
    }
    let mut index = 0;
    while index + secret.len() <= out.len() {
        if &out[index..index + secret.len()] == secret {
            out[index..index + secret.len()].fill(0);
            index += secret.len();
        } else {
            index += 1;
        }
    }
    out
}

/// Tokio IO adapter that dumps successful reads/writes.
#[derive(Debug)]
pub struct TraceIo<T> {
    inner: T,
    driver_id: String,
    registry: TraceRegistry,
    context: TraceContext,
}

impl<T> TraceIo<T> {
    /// Wrap an async transport.
    #[must_use]
    pub fn new(
        inner: T,
        driver_id: impl Into<String>,
        registry: TraceRegistry,
        context: TraceContext,
    ) -> Self {
        Self {
            inner,
            driver_id: driver_id.into(),
            registry,
            context,
        }
    }
}

impl<T: AsyncWrite + Unpin> TraceIo<T> {
    /// Write the real bytes but dump a caller-supplied redacted copy.
    pub async fn write_all_redacted(
        &mut self,
        bytes: &[u8],
        redacted: &[u8],
    ) -> std::io::Result<()> {
        use tokio::io::AsyncWriteExt as _;
        self.inner.write_all(bytes).await?;
        dump(
            &self.registry,
            &self.driver_id,
            Dir::Tx,
            redacted,
            &self.context,
        );
        Ok(())
    }
}

impl<T: AsyncRead + Unpin> AsyncRead for TraceIo<T> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let this = self.get_mut();
        match Pin::new(&mut this.inner).poll_read(cx, buf) {
            Poll::Ready(Ok(())) => {
                let filled = buf.filled();
                if !filled.is_empty() {
                    dump(
                        &this.registry,
                        &this.driver_id,
                        Dir::Rx,
                        filled,
                        &this.context,
                    );
                }
                Poll::Ready(Ok(()))
            }
            other => other,
        }
    }
}

impl<T: AsyncWrite + Unpin> AsyncWrite for TraceIo<T> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        let this = self.get_mut();
        match Pin::new(&mut this.inner).poll_write(cx, buf) {
            Poll::Ready(Ok(written)) => {
                dump(
                    &this.registry,
                    &this.driver_id,
                    Dir::Tx,
                    &buf[..written],
                    &this.context,
                );
                Poll::Ready(Ok(written))
            }
            other => other,
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<std::io::Result<()>> {
        let this = self.get_mut();
        Pin::new(&mut this.inner).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<std::io::Result<()>> {
        let this = self.get_mut();
        Pin::new(&mut this.inner).poll_shutdown(cx)
    }
}

fn now_unix_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}
