//! Runtime tracing sink for `log.level` / `log.format`.
//!
//! Third-party `info` records are deliberately quieter than first-party info at
//! the default level: an edge runtime should not turn on every library's
//! lifecycle chatter just because the operator asked for our own info lines.
//! `debug` and `trace` open the full dependency stream.

use std::io;

use anyhow::anyhow;
use sim_core::config::LogCfg;
#[cfg(test)]
use tracing::Dispatch;
use tracing_subscriber::filter::{LevelFilter, Targets};
use tracing_subscriber::fmt;
#[cfg(test)]
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::Layer;

use crate::observability::{Observability, RingBufferLayer};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LogFormat {
    Text,
    Json,
}

/// Install the stderr sink and the structured ring layer together.
///
/// The fmt layer keeps its existing `Targets` filter; the ring layer is
/// deliberately independent so INFO+ and `io_trace` survive `log.level=info`.
pub fn init_with_observability(log: &LogCfg, observability: &Observability) -> anyhow::Result<()> {
    install(log, Some(observability.clone()))
}

fn install(log: &LogCfg, observability: Option<Observability>) -> anyhow::Result<()> {
    let level = parse_level(&log.level)?;
    let format = parse_format(&log.format)?;
    let filter = targets(level);
    let result = match (format, observability) {
        (LogFormat::Text, None) => tracing_subscriber::registry()
            .with(fmt::layer().with_writer(io::stderr).with_filter(filter))
            .try_init(),
        (LogFormat::Text, Some(observability)) => tracing_subscriber::registry()
            .with(fmt::layer().with_writer(io::stderr).with_filter(filter))
            .with(RingBufferLayer::new(observability))
            .try_init(),
        (LogFormat::Json, None) => tracing_subscriber::registry()
            .with(
                fmt::layer()
                    .with_writer(io::stderr)
                    .json()
                    .flatten_event(true)
                    .with_current_span(false)
                    .with_span_list(false)
                    .with_filter(filter),
            )
            .try_init(),
        (LogFormat::Json, Some(observability)) => tracing_subscriber::registry()
            .with(
                fmt::layer()
                    .with_writer(io::stderr)
                    .json()
                    .flatten_event(true)
                    .with_current_span(false)
                    .with_span_list(false)
                    .with_filter(filter),
            )
            .with(RingBufferLayer::new(observability))
            .try_init(),
    };
    result.map_err(|error| anyhow!("install tracing subscriber: {error}"))
}

/// Build a dispatcher around an arbitrary writer. Tests use this to inspect the
/// exact bytes the text/json formatters produce without touching the global
/// subscriber.
#[cfg(test)]
pub fn dispatch<W>(log: &LogCfg, writer: W) -> anyhow::Result<Dispatch>
where
    W: for<'writer> MakeWriter<'writer> + Send + Sync + 'static,
{
    let level = parse_level(&log.level)?;
    let format = parse_format(&log.format)?;
    let filter = targets(level);
    let dispatch = match format {
        LogFormat::Text => Dispatch::new(
            tracing_subscriber::registry()
                .with(fmt::layer().with_writer(writer).with_filter(filter)),
        ),
        LogFormat::Json => Dispatch::new(
            tracing_subscriber::registry().with(
                fmt::layer()
                    .with_writer(writer)
                    .json()
                    .flatten_event(true)
                    .with_current_span(false)
                    .with_span_list(false)
                    .with_filter(filter),
            ),
        ),
    };
    Ok(dispatch)
}

fn parse_level(level: &str) -> anyhow::Result<LevelFilter> {
    Ok(match level {
        "trace" => LevelFilter::TRACE,
        "debug" => LevelFilter::DEBUG,
        "info" => LevelFilter::INFO,
        "warn" => LevelFilter::WARN,
        "error" => LevelFilter::ERROR,
        other => anyhow::bail!("invalid log.level {other:?}"),
    })
}

fn parse_format(format: &str) -> anyhow::Result<LogFormat> {
    Ok(match format {
        "text" => LogFormat::Text,
        "json" => LogFormat::Json,
        other => anyhow::bail!("invalid log.format {other:?}"),
    })
}

fn targets(level: LevelFilter) -> Targets {
    let dependency_level = if level == LevelFilter::INFO {
        LevelFilter::WARN
    } else {
        level
    };
    Targets::new()
        .with_default(dependency_level)
        .with_target("simulator", level)
        .with_target("sim_core", level)
        .with_target("sim_lua", level)
}

#[cfg(test)]
mod tests {
    use std::io::{self, Write};
    use std::sync::{Arc, Mutex};

    use super::*;

    #[derive(Clone, Default)]
    struct Buffer(Arc<Mutex<Vec<u8>>>);

    struct BufferWriter(Arc<Mutex<Vec<u8>>>);

    impl<'a> MakeWriter<'a> for Buffer {
        type Writer = BufferWriter;

        fn make_writer(&'a self) -> Self::Writer {
            BufferWriter(self.0.clone())
        }
    }

    impl Write for BufferWriter {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Buffer {
        fn text(&self) -> String {
            String::from_utf8_lossy(&self.0.lock().unwrap_or_else(|error| error.into_inner()))
                .into_owned()
        }
    }

    fn capture(level: &str, format: &str) -> String {
        let cfg = LogCfg {
            level: level.to_string(),
            format: format.to_string(),
            ..LogCfg::default()
        };
        let buffer = Buffer::default();
        let dispatch = dispatch(&cfg, buffer.clone()).expect("dispatcher");
        tracing::dispatcher::with_default(&dispatch, || {
            tracing::debug!("debug-line");
            tracing::info!(answer = 42, "info-line");
            tracing::error!("error-line");
        });
        buffer.text()
    }

    #[test]
    fn error_level_filters_info_and_debug_but_keeps_errors() {
        let text = capture("error", "text");
        assert!(text.contains("error-line"), "{text}");
        assert!(!text.contains("info-line"), "{text}");
        assert!(!text.contains("debug-line"), "{text}");
    }

    #[test]
    fn debug_level_keeps_debug_records() {
        let text = capture("debug", "text");
        assert!(text.contains("debug-line"), "{text}");
        assert!(text.contains("info-line"), "{text}");
        assert!(text.contains("error-line"), "{text}");
    }

    #[test]
    fn info_level_keeps_app_info_but_suppresses_dependency_info() {
        let cfg = LogCfg {
            level: "info".to_string(),
            format: "text".to_string(),
            ..LogCfg::default()
        };
        let buffer = Buffer::default();
        let dispatch = dispatch(&cfg, buffer.clone()).expect("dispatcher");
        tracing::dispatcher::with_default(&dispatch, || {
            tracing::info!("app-info");
            tracing::info!(target: "async_opcua_server::server", "dependency-info");
            tracing::warn!(target: "async_opcua_server::server", "dependency-warn");
        });
        let text = buffer.text();
        assert!(text.contains("app-info"), "{text}");
        assert!(!text.contains("dependency-info"), "{text}");
        assert!(text.contains("dependency-warn"), "{text}");
    }

    #[test]
    fn debug_level_opens_dependency_debug_records() {
        let cfg = LogCfg {
            level: "debug".to_string(),
            format: "text".to_string(),
            ..LogCfg::default()
        };
        let buffer = Buffer::default();
        let dispatch = dispatch(&cfg, buffer.clone()).expect("dispatcher");
        tracing::dispatcher::with_default(&dispatch, || {
            tracing::debug!(target: "async_opcua_server::server", "dependency-debug");
        });
        assert!(buffer.text().contains("dependency-debug"));
    }

    #[test]
    fn text_format_is_human_readable() {
        let text = capture("info", "text");
        assert!(text.contains("INFO"), "{text}");
        assert!(text.contains("info-line"), "{text}");
        assert!(
            !text.lines().any(|line| line.trim_start().starts_with('{')),
            "{text}"
        );
    }

    #[test]
    fn json_format_is_one_parseable_object_per_line() {
        let text = capture("debug", "json");
        let mut saw_info = false;
        let mut saw_error = false;
        for line in text.lines().filter(|line| !line.trim().is_empty()) {
            let value: serde_json::Value = serde_json::from_str(line)
                .unwrap_or_else(|error| panic!("bad JSON line {line:?}: {error}"));
            let message = value.get("message").and_then(|value| value.as_str());
            match message {
                Some("info-line") => {
                    saw_info = true;
                    assert_eq!(
                        value.get("level").and_then(|value| value.as_str()),
                        Some("INFO")
                    );
                    assert_eq!(value.get("answer"), Some(&serde_json::json!(42)));
                }
                Some("error-line") => saw_error = true,
                _ => {}
            }
        }
        assert!(saw_info, "{text}");
        assert!(saw_error, "{text}");
    }

    #[test]
    fn malformed_level_and_format_are_rejected() {
        let buffer = Buffer::default();
        assert!(dispatch(
            &LogCfg {
                level: "verbose".to_string(),
                format: "text".to_string(),
                ..LogCfg::default()
            },
            buffer.clone(),
        )
        .is_err());
        assert!(dispatch(
            &LogCfg {
                level: "info".to_string(),
                format: "xml".to_string(),
                ..LogCfg::default()
            },
            buffer,
        )
        .is_err());
    }
}
