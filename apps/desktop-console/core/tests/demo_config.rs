//! The shipped demo configuration is a contract: the desktop shell and
//! `consolectl` must both accept it, and its dependency graph must put the
//! simulator before the reverse proxy that fronts it.

use desktop_console_core::{load_config, validate_config};
use std::path::PathBuf;

fn demo_config() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../console.demo.toml")
}

#[test]
fn demo_config_parses_and_validates() {
    let path = demo_config();
    let config = load_config(&path).expect("console.demo.toml must load");
    validate_config(&config).expect("console.demo.toml must validate");

    assert_eq!(config.app.title.as_deref(), Some("simulator-v2 + HMI 演示"));
    assert!(config.app.auto_start, "demo must start services on launch");
    assert!(config.app.auto_open, "demo must open the default web entry");
    assert_eq!(
        config.app.close_behavior,
        desktop_console_core::CloseBehavior::Keep
    );

    let ids: Vec<&str> = config.services.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(ids, vec!["simulator", "demo-host"]);
    let host = config
        .services
        .iter()
        .find(|s| s.id == "demo-host")
        .expect("demo-host service");
    assert_eq!(host.depends_on, vec!["simulator".to_string()]);
    assert_eq!(host.health.as_deref(), Some("http://127.0.0.1:18080/"));

    let defaults: Vec<&str> = config
        .web_entries
        .iter()
        .filter(|entry| entry.default)
        .map(|entry| entry.id.as_str())
        .collect();
    assert_eq!(defaults, vec!["landing"]);
    for entry in &config.web_entries {
        assert!(
            entry.url.starts_with("http://127.0.0.1:18080/"),
            "web entry {} must stay on the unified host: {}",
            entry.id,
            entry.url
        );
        assert_eq!(entry.service.as_deref(), Some("demo-host"));
    }
}

#[test]
fn web_entry_ids_are_window_label_safe() {
    let config = load_config(&demo_config()).unwrap();
    for entry in &config.web_entries {
        assert!(
            entry
                .id
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_'),
            "web entry id {:?} must be usable as a Tauri window label",
            entry.id
        );
    }
    for service in &config.services {
        assert!(
            service
                .id
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_'),
            "service id {:?} is used as a log file name and must be path-safe",
            service.id
        );
    }
}

#[test]
fn service_programs_stay_portable_relative_paths() {
    let config = load_config(&demo_config()).unwrap();
    for service in &config.services {
        assert!(
            !service.program.is_empty(),
            "service {} needs a program",
            service.id
        );
        assert!(
            !service.program.starts_with('/') && !service.program.contains(':'),
            "program {:?} must stay portable (relative to the package root)",
            service.program
        );
        assert!(
            !service.program.split(['/', '\\']).any(|part| part == ".."),
            "program {:?} must not escape the package root",
            service.program
        );
        assert_eq!(
            service.cwd, None,
            "cwd must default to the config directory so the demo stays relocatable"
        );
    }
}
