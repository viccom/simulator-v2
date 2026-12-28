//! Bounded, process-wide structured log ring.
//!
//! Entries are stored newest-last and queried newest-first. Filtering happens
//! before `limit`, so a noisy neighbour cannot hide the requested driver or
//! device. The ring is intentionally in-memory only; restarting the simulator
//! clears it.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Mutex;

use serde::Serialize;

/// One structured log record.
///
/// The shape mirrors the gateway's `LogEntry` contract: `fields` is a string
/// map so consumers do not have to guess field types.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LogEntry {
    /// Timestamp in ISO8601/RFC3339 form.
    pub ts: String,
    /// Level name, for example `INFO`, `WARN`, or `TRACE`.
    pub level: String,
    /// Tracing target or a stable subsystem target such as `io_trace`.
    pub target: String,
    /// Human-readable message.
    pub message: String,
    /// Structured fields such as `driver_id`, `device_id`, `event`, or `hex`.
    pub fields: BTreeMap<String, String>,
}

/// Optional filters for [`LogRing::query`].
#[derive(Debug, Default, Clone, Copy)]
pub struct LogQuery<'a> {
    /// Minimum level; `warn` includes error and warn.
    pub level: Option<&'a str>,
    /// Exact level; when set, it takes precedence over `level`.
    pub level_exact: Option<&'a str>,
    /// Exact tracing target.
    pub target: Option<&'a str>,
    /// Exact `fields.driver_id`.
    pub driver_id: Option<&'a str>,
    /// Exact `fields.device_id`.
    pub device_id: Option<&'a str>,
    /// Exclude an exact tracing target (e.g. `io_trace`), so a log view can
    /// skip a packet flood sharing the same ring. `Some` target is dropped
    /// before `limit`, otherwise a high-rate packet face starves the log view.
    pub exclude_target: Option<&'a str>,
}

/// Bounded process-wide log ring.
#[derive(Debug)]
pub struct LogRing {
    entries: Mutex<VecDeque<LogEntry>>,
    capacity: usize,
}

impl LogRing {
    /// Create a ring. A zero capacity is clamped to one so direct callers cannot
    /// produce an ever-growing or permanently empty queue; config validation
    /// rejects zero before this constructor is reached in production.
    #[must_use]
    pub fn new(capacity: usize) -> Self {
        let capacity = capacity.max(1);
        Self {
            entries: Mutex::new(VecDeque::with_capacity(capacity)),
            capacity,
        }
    }

    /// Configured maximum number of retained entries.
    #[must_use]
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// Append one entry, evicting the oldest entry when full.
    pub fn push(&self, entry: LogEntry) {
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if entries.len() >= self.capacity {
            entries.pop_front();
        }
        entries.push_back(entry);
    }

    /// Return matching entries newest-first.
    ///
    /// Filtering is applied before `limit`; see the module comment.
    #[must_use]
    pub fn query(&self, query: LogQuery<'_>, limit: usize) -> Vec<LogEntry> {
        let entries = self
            .entries
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let threshold = query.level.map(level_rank);
        let exact = query.level_exact.map(level_rank);
        let threshold = if exact.is_some() { None } else { threshold };

        entries
            .iter()
            .rev()
            .filter(|entry| threshold.is_none_or(|rank| level_rank(&entry.level) <= rank))
            .filter(|entry| exact.is_none_or(|rank| level_rank(&entry.level) == rank))
            .filter(|entry| query.target.is_none_or(|target| entry.target == target))
            .filter(|entry| {
                query
                    .exclude_target
                    .is_none_or(|target| entry.target != target)
            })
            .filter(|entry| field_matches(entry, "driver_id", query.driver_id))
            .filter(|entry| field_matches(entry, "device_id", query.device_id))
            .take(limit)
            .cloned()
            .collect()
    }
}

fn field_matches(entry: &LogEntry, key: &str, expected: Option<&str>) -> bool {
    expected.is_none_or(|expected| entry.fields.get(key).map(String::as_str) == Some(expected))
}

/// Numeric severity used by the ring; unknown names behave like `INFO`.
fn level_rank(level: &str) -> u8 {
    match level.to_ascii_uppercase().as_str() {
        "ERROR" => 1,
        "WARN" => 2,
        "INFO" => 3,
        "DEBUG" => 4,
        "TRACE" => 5,
        _ => 3,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(level: &str, message: &str) -> LogEntry {
        LogEntry {
            ts: "2026-12-28T12:00:00+08:00".to_string(),
            level: level.to_string(),
            target: "simulator".to_string(),
            message: message.to_string(),
            fields: BTreeMap::new(),
        }
    }

    #[test]
    fn unknown_levels_are_treated_as_info() {
        let ring = LogRing::new(2);
        ring.push(entry("CUSTOM", "unknown"));
        ring.push(entry("WARN", "warn"));

        let entries = ring.query(
            LogQuery {
                level: Some("info"),
                ..LogQuery::default()
            },
            10,
        );
        assert_eq!(
            entries
                .iter()
                .map(|entry| entry.message.as_str())
                .collect::<Vec<_>>(),
            vec!["warn", "unknown"]
        );
    }

    #[test]
    fn limit_zero_returns_no_entries() {
        let ring = LogRing::new(2);
        ring.push(entry("INFO", "one"));
        assert!(ring.query(LogQuery::default(), 0).is_empty());
    }
}
