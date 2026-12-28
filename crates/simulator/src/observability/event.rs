//! Observability fan-out: the tracing ring layer and the bounded event bus.
//!
//! The ring is the durable-in-process snapshot used by `GET /logs/recent`; the
//! bus is a separate bounded fan-out for `/api/v1/observability/stream`. A slow
//! SSE client loses frames rather than blocking a protocol thread.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use chrono::Utc;
use tokio::sync::broadcast;
use tracing::field::{Field, Visit};
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::layer::Context;
use tracing_subscriber::registry::LookupSpan;
use tracing_subscriber::Layer;

use super::log_ring::{LogEntry, LogRing};

const EVENT_BUS_CAPACITY: usize = 256;

/// One event sent to observability SSE subscribers.
#[derive(Debug, Clone)]
pub enum ObservabilityEvent {
    /// A normal log entry. The SSE event name is `log`.
    Log(Arc<LogEntry>),
    /// A packet trace entry. The SSE event name is `packet`.
    Packet(Arc<LogEntry>),
}

impl ObservabilityEvent {
    /// SSE event name for this payload.
    #[must_use]
    pub fn event_name(&self) -> &'static str {
        match self {
            Self::Log(_) => "log",
            Self::Packet(_) => "packet",
        }
    }

    /// The structured entry carried by this payload.
    #[must_use]
    pub fn entry(&self) -> &LogEntry {
        match self {
            Self::Log(entry) | Self::Packet(entry) => entry,
        }
    }
}

#[derive(Debug, Clone)]
struct EventBus {
    sender: broadcast::Sender<ObservabilityEvent>,
    dropped: Arc<AtomicU64>,
}

impl EventBus {
    fn new(capacity: usize, dropped: Arc<AtomicU64>) -> Self {
        let (sender, _) = broadcast::channel(capacity);
        Self { sender, dropped }
    }

    fn publish(&self, event: ObservabilityEvent) {
        // No subscriber is a normal state; only lagged receivers count as loss.
        let _ = self.sender.send(event);
    }

    fn subscribe(&self) -> broadcast::Receiver<ObservabilityEvent> {
        self.sender.subscribe()
    }

    fn record_dropped(&self, count: u64) {
        self.dropped.fetch_add(count, Ordering::Relaxed);
    }
}

#[derive(Debug)]
struct ObservabilityInner {
    ring: LogRing,
    bus: EventBus,
    dropped: Arc<AtomicU64>,
}

/// Process-level observability handle.
///
/// Cloning is cheap: all producers and REST handlers share the same ring and
/// bounded event bus. The ring capacity is fixed for the process lifetime.
#[derive(Debug, Clone)]
pub struct Observability {
    inner: Arc<ObservabilityInner>,
}

impl Observability {
    /// Create a handle with a ring of `capacity` entries.
    #[must_use]
    pub fn new(capacity: usize) -> Self {
        let dropped = Arc::new(AtomicU64::new(0));
        Self {
            inner: Arc::new(ObservabilityInner {
                ring: LogRing::new(capacity),
                bus: EventBus::new(EVENT_BUS_CAPACITY, dropped.clone()),
                dropped,
            }),
        }
    }

    /// The shared structured-log ring.
    #[must_use]
    pub fn logs(&self) -> &LogRing {
        &self.inner.ring
    }

    /// Subscribe to log and packet events for SSE.
    #[must_use]
    pub fn subscribe(&self) -> broadcast::Receiver<ObservabilityEvent> {
        self.inner.bus.subscribe()
    }

    /// Number of frames dropped for slow observability subscribers.
    #[must_use]
    pub fn dropped_events(&self) -> u64 {
        self.inner.dropped.load(Ordering::Relaxed)
    }

    /// Record a lagged receiver's dropped-frame count.
    pub fn record_dropped(&self, count: u64) {
        self.inner.bus.record_dropped(count);
    }

    /// Publish a normal log entry to both the ring and the SSE bus.
    pub fn publish_log(&self, entry: LogEntry) {
        self.inner.ring.push(entry.clone());
        self.inner
            .bus
            .publish(ObservabilityEvent::Log(Arc::new(entry)));
    }

    /// Publish a packet trace entry to both the ring and the SSE bus.
    pub fn publish_packet(&self, entry: LogEntry) {
        self.inner.ring.push(entry.clone());
        self.inner
            .bus
            .publish(ObservabilityEvent::Packet(Arc::new(entry)));
    }

    fn capture(&self, entry: LogEntry) {
        self.inner.ring.push(entry.clone());
        // Packet traces are published by `TraceRegistry::dump` as `packet`
        // frames. A direct tracing event with this target only feeds the ring.
        if entry.target != "io_trace" {
            self.inner
                .bus
                .publish(ObservabilityEvent::Log(Arc::new(entry)));
        }
    }
}

/// `tracing` layer that copies INFO+ and `io_trace` events into the ring.
///
/// This layer deliberately has no `EnvFilter`: its filter is independent of the
/// stderr sink, so `log.level=info` still keeps `io_trace=trace` packet rows.
#[derive(Debug, Clone)]
pub struct RingBufferLayer {
    observability: Observability,
}

impl RingBufferLayer {
    /// Build a layer around an existing observability handle.
    #[must_use]
    pub fn new(observability: Observability) -> Self {
        Self { observability }
    }
}

impl<S> Layer<S> for RingBufferLayer
where
    S: Subscriber + for<'lookup> LookupSpan<'lookup>,
{
    fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
        let metadata = event.metadata();
        if !should_capture(metadata.level(), metadata.target()) {
            return;
        }
        let mut visitor = EntryVisitor::default();
        event.record(&mut visitor);
        self.observability.capture(LogEntry {
            ts: Utc::now().to_rfc3339(),
            level: metadata.level().as_str().to_string(),
            target: metadata.target().to_string(),
            message: visitor.message,
            fields: visitor.fields,
        });
    }
}

fn should_capture(level: &Level, target: &str) -> bool {
    if target == "io_trace" {
        return true;
    }
    matches!(*level, Level::INFO | Level::WARN | Level::ERROR)
}

#[derive(Default)]
struct EntryVisitor {
    message: String,
    fields: std::collections::BTreeMap<String, String>,
}

impl Visit for EntryVisitor {
    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            self.message = value.to_string();
        } else {
            self.fields
                .insert(field.name().to_string(), value.to_string());
        }
    }

    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        let value = format!("{value:?}");
        if field.name() == "message" {
            self.message = value;
        } else {
            self.fields.insert(field.name().to_string(), value);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tracing_subscriber::layer::SubscriberExt;

    #[test]
    fn ring_layer_captures_info_and_io_trace_targets() {
        let observability = Observability::new(16);
        let dispatch = tracing::Dispatch::new(
            tracing_subscriber::registry().with(RingBufferLayer::new(observability.clone())),
        );
        tracing::dispatcher::with_default(&dispatch, || {
            tracing::info!(driver_id = "mb1", "info");
            tracing::trace!(target: "io_trace", hex = "01 03", "packet");
            tracing::debug!("debug");
        });
        let entries = observability.logs().query(Default::default(), 16);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].target, "io_trace");
        assert_eq!(
            entries[0].fields.get("hex").map(String::as_str),
            Some("01 03")
        );
        assert_eq!(entries[1].message, "info");
    }
}
