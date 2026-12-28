//! LTM-5: trace registry, dump contract, hex/truncation and redaction helpers.

use simulator::observability::{
    dump, hex, redact_bytes, Dir, LogQuery, Observability, TraceContext, TraceIo, TraceKind,
    TraceRegistry, MAX_DUMP_BYTES,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn future_ms(extra_ms: i64) -> i64 {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    now + extra_ms
}

#[test]
fn ltm_trace_registry_activates_and_expires_lazily() {
    let registry = TraceRegistry::new(Observability::new(16));
    registry.activate("drv", future_ms(-1));
    assert!(!registry.get("drv").unwrap().check_alive());
    assert!(registry.active_ids().is_empty());

    registry.activate("drv", future_ms(60_000));
    assert!(registry.get("drv").unwrap().check_alive());
    assert_eq!(registry.active_ids(), vec!["drv".to_string()]);
    registry.deactivate("drv");
    assert!(registry.get("drv").is_none());
}

#[test]
fn ltm_trace_inactive_dump_is_noop() {
    let observability = Observability::new(16);
    let registry = TraceRegistry::new(observability.clone());
    dump(
        &registry,
        "drv",
        Dir::Rx,
        &[0x01, 0x03],
        &TraceContext::new("modbus"),
    );
    assert!(observability
        .logs()
        .query(
            LogQuery {
                target: Some("io_trace"),
                ..LogQuery::default()
            },
            16,
        )
        .is_empty());
}

#[test]
fn ltm_trace_expiry_logs_once() {
    let observability = Observability::new(16);
    let registry = TraceRegistry::new(observability.clone());
    registry.activate("drv", future_ms(-1));

    // Two enumeration passes: the terminal log must land exactly once even
    // though the expired state stays in the map until stop/clear.
    assert!(registry.active_ids().is_empty());
    assert!(registry.active_ids().is_empty());
    dump(
        &registry,
        "drv",
        Dir::Rx,
        &[0x01],
        &TraceContext::new("modbus"),
    );

    let expired = observability
        .logs()
        .query(
            LogQuery {
                target: Some("simulator::driver"),
                ..LogQuery::default()
            },
            16,
        )
        .into_iter()
        .filter(|entry| entry.fields.get("event").map(String::as_str) == Some("trace_expired"))
        .collect::<Vec<_>>();
    assert_eq!(expired.len(), 1, "{expired:#?}");
    assert_eq!(
        expired[0].fields.get("driver_id").map(String::as_str),
        Some("drv")
    );
}

#[test]
fn ltm_trace_hex_is_space_separated_uppercase() {
    assert_eq!(hex(&[0x01, 0x03, 0x0A, 0xFF]), "01 03 0A FF");
    assert_eq!(hex(&[]), "");
}

#[test]
fn ltm_trace_caps_at_4096_and_keeps_total_len() {
    let observability = Observability::new(16);
    let registry = TraceRegistry::new(observability.clone());
    registry.activate("drv", future_ms(60_000));
    let frame = (0..MAX_DUMP_BYTES + 100)
        .map(|index| (index % 256) as u8)
        .collect::<Vec<_>>();
    dump(
        &registry,
        "drv",
        Dir::Rx,
        &frame,
        &TraceContext::new("modbus"),
    );

    let entries = observability.logs().query(
        LogQuery {
            target: Some("io_trace"),
            ..LogQuery::default()
        },
        16,
    );
    assert_eq!(entries.len(), 1);
    let fields = &entries[0].fields;
    assert_eq!(fields.get("total_len").map(String::as_str), Some("4196"));
    assert_eq!(
        fields.get("hex").map(String::len),
        Some(MAX_DUMP_BYTES * 3 - 1)
    );
    assert!(!fields["hex"].contains('…'));
}

#[test]
fn ltm_trace_redacts_dlt645_password_bytes() {
    let frame = [0x68, 0xAA, 0xBB, 0x04, 0x03, 0x02, 0x01, 0x16];
    let redacted = redact_bytes(&frame, &[0x04, 0x03, 0x02, 0x01]);
    assert_eq!(redacted, [0x68, 0xAA, 0xBB, 0x00, 0x00, 0x00, 0x00, 0x16]);
    assert_eq!(redact_bytes(&frame, &[]), frame);
}

#[test]
fn ltm_trace_kind_serializes_raw_none() {
    assert_eq!(serde_json::to_string(&TraceKind::Raw).unwrap(), "\"raw\"");
    assert_eq!(serde_json::to_string(&TraceKind::None).unwrap(), "\"none\"");
}

#[tokio::test]
async fn ltm_trace_io_dumps_tx_and_rx() {
    let observability = Observability::new(16);
    let registry = TraceRegistry::new(observability.clone());
    registry.activate("drv", future_ms(60_000));
    let (client, mut server) = tokio::io::duplex(64);
    let mut traced = TraceIo::new(
        client,
        "drv",
        registry,
        TraceContext::new("modbus").with_peer("127.0.0.1:502"),
    );

    traced.write_all(&[0x01, 0x03]).await.unwrap();
    let mut peer_read = [0u8; 2];
    server.read_exact(&mut peer_read).await.unwrap();
    server.write_all(&[0x02]).await.unwrap();
    let mut peer_write = [0u8; 1];
    traced.read_exact(&mut peer_write).await.unwrap();

    let entries = observability.logs().query(
        LogQuery {
            target: Some("io_trace"),
            ..LogQuery::default()
        },
        16,
    );
    assert_eq!(entries.len(), 2);
    assert!(entries.iter().any(|entry| {
        entry.fields.get("dir").map(String::as_str) == Some("tx")
            && entry.fields.get("hex").map(String::as_str) == Some("01 03")
    }));
    assert!(entries.iter().any(|entry| {
        entry.fields.get("dir").map(String::as_str) == Some("rx")
            && entry.fields.get("hex").map(String::as_str) == Some("02")
    }));
}
