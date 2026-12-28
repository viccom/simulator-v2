//! LTM-1: the structured log ring's retention and query contract.

use std::collections::BTreeMap;

use simulator::observability::{LogEntry, LogQuery, LogRing};

fn entry(level: &str, target: &str, message: &str, fields: &[(&str, &str)]) -> LogEntry {
    LogEntry {
        ts: "2026-12-28T12:00:00+08:00".to_string(),
        level: level.to_string(),
        target: target.to_string(),
        message: message.to_string(),
        fields: fields
            .iter()
            .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
            .collect::<BTreeMap<_, _>>(),
    }
}

#[test]
fn log_ring_evicts_the_oldest_entry_at_capacity() {
    let ring = LogRing::new(2);
    ring.push(entry("INFO", "simulator", "first", &[]));
    ring.push(entry("INFO", "simulator", "second", &[]));
    ring.push(entry("INFO", "simulator", "third", &[]));

    let entries = ring.query(LogQuery::default(), 10);
    assert_eq!(
        entries
            .iter()
            .map(|entry| entry.message.as_str())
            .collect::<Vec<_>>(),
        vec!["third", "second"]
    );
}

#[test]
fn log_ring_filters_before_applying_limit() {
    let ring = LogRing::new(4);
    ring.push(entry("INFO", "simulator", "b-first", &[("driver_id", "b")]));
    ring.push(entry("INFO", "simulator", "a-last", &[("driver_id", "a")]));
    ring.push(entry("INFO", "simulator", "b-last", &[("driver_id", "b")]));

    let entries = ring.query(
        LogQuery {
            driver_id: Some("b"),
            ..LogQuery::default()
        },
        1,
    );
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].message, "b-last");
}

#[test]
fn log_ring_level_is_a_threshold() {
    let ring = LogRing::new(4);
    ring.push(entry("INFO", "simulator", "info", &[]));
    ring.push(entry("WARN", "simulator", "warn", &[]));
    ring.push(entry("ERROR", "simulator", "error", &[]));

    let entries = ring.query(
        LogQuery {
            level: Some("warn"),
            ..LogQuery::default()
        },
        10,
    );
    assert_eq!(
        entries
            .iter()
            .map(|entry| entry.message.as_str())
            .collect::<Vec<_>>(),
        vec!["error", "warn"]
    );
}

#[test]
fn log_ring_level_exact_overrides_the_threshold() {
    let ring = LogRing::new(4);
    ring.push(entry("WARN", "simulator", "warn", &[]));
    ring.push(entry("ERROR", "simulator", "error", &[]));

    let entries = ring.query(
        LogQuery {
            level: Some("error"),
            level_exact: Some("warn"),
            ..LogQuery::default()
        },
        10,
    );
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].message, "warn");
}

#[test]
fn log_ring_filters_driver_device_and_target() {
    let ring = LogRing::new(4);
    ring.push(entry(
        "INFO",
        "simulator::driver",
        "a",
        &[("driver_id", "mb1"), ("device_id", "dev1")],
    ));
    ring.push(entry(
        "INFO",
        "simulator::driver",
        "b",
        &[("driver_id", "mb2"), ("device_id", "dev2")],
    ));
    ring.push(entry(
        "TRACE",
        "io_trace",
        "packet",
        &[("driver_id", "mb1"), ("dir", "rx")],
    ));

    let entries = ring.query(
        LogQuery {
            target: Some("simulator::driver"),
            driver_id: Some("mb1"),
            device_id: Some("dev1"),
            ..LogQuery::default()
        },
        10,
    );
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].message, "a");
}
