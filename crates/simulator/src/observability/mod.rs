//! Process-level observability: structured logs and packet traces.
//!
//! LTM-1 lands the protocol-independent log ring first. The ring is deliberately
//! separate from the tracing sink: the sink decides what reaches stderr, while
//! the ring keeps a recent in-memory snapshot that REST/SSE can read later.

pub mod event;
pub mod log_ring;
pub mod trace;

pub use event::{Observability, ObservabilityEvent, RingBufferLayer};
pub use log_ring::{LogEntry, LogQuery, LogRing};
pub use trace::{
    dump, hex, redact_bytes, Dir, TraceContext, TraceIo, TraceKind, TraceRegistry, MAX_DUMP_BYTES,
};
