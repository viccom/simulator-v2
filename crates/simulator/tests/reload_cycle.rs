//! Reload must be repeatable, and a failed apply must roll back cleanly.
//!
//! Two real defects, both found on a live plant (2026-12-17) when a config edit
//! failed to apply and the rollback failed too, leaving every face `failed`
//! until the process was restarted:
//!
//! * an async face tears its accept task down with `abort()`, which only
//!   *schedules* the drop of the listener that task owns, so the very next bind
//!   of the same port loses a race (`Address already in use`);
//! * `start_driver_set` propagates a mid-loop failure without stopping the faces
//!   it already started, so their accept loops keep holding the ports and the
//!   rollback cannot rebind them either.

use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use sim_core::config::DriverCfg;
use sim_core::model::Model;
use simulator::driver::DriverState;
use simulator::manager::DriverManager;

/// Cycles per reload loop. The race is per-attempt, so repeating it is what makes
/// a single-face regression fail loudly instead of passing by luck. The
/// whole-model path rebuilds every face from scratch (for OPC UA that means a
/// fresh keypair and address space, ~2 s per cycle), so it gets its own count.
const CYCLES: usize = 20;
const MODEL_CYCLES: usize = 5;

fn temp_dir(name: &str) -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("simulator-v2-reload-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn free_port() -> u16 {
    let scratch = std::net::TcpListener::bind("127.0.0.1:0").expect("pick a port");
    scratch.local_addr().unwrap().port()
}

/// One device, one synchronous face (modbus) and one async face (opcua), each on
/// a fixed port so a reload has to rebind the *same* port.
fn write_project(dir: &Path, mb_port: u16, ua_port: u16) -> PathBuf {
    let config = format!(
        r#"
version: 1
plant: {{ id: reload-bench }}
simulation: {{ tick_ms: 10, clock: real, epoch_ms: 0 }}
rest: {{ enabled: false }}
device_types:
  bench:
    variables:
      - {{ id: value, type: u16, kind: measurement, access: R, owner: source, default: 7,
          source: {{ constant: {{ value: 7 }} }},
          bindings: {{ modbus: {{ kind: holding_register, address: 0 }}, opcua: {{}} }} }}
devices:
  - {{ id: dev1, type: bench, bindings: {{ modbus: {{ unit_id: 1 }} }} }}
drivers:
  mb1:
    protocol: modbus
    bind: "127.0.0.1:{mb_port}"
    devices: [dev1]
  ua1:
    protocol: opcua
    bind: "127.0.0.1:{ua_port}"
    devices: [dev1]
"#
    );
    fs::write(dir.join("plant.yaml"), config).unwrap();
    dir.join("plant.yaml")
}

/// One plain FC3 read; `None` means the face did not answer.
fn read_holding(bind: &str, unit: u8, address: u16) -> Option<u16> {
    let mut stream = TcpStream::connect(bind).ok()?;
    stream.set_read_timeout(Some(Duration::from_secs(3))).ok()?;
    let mut request = 1u16.to_be_bytes().to_vec();
    request.extend([0, 0]);
    // MBAP length covers the unit id plus the PDU: 1 + (1 + 2 + 2) = 6.
    request.extend(6u16.to_be_bytes());
    request.extend([unit, 3]);
    request.extend(address.to_be_bytes());
    request.extend(1u16.to_be_bytes());
    stream.write_all(&request).ok()?;
    stream.flush().ok()?;
    let mut header = [0u8; 7];
    stream.read_exact(&mut header).ok()?;
    let len = u16::from_be_bytes([header[4], header[5]]) as usize;
    let mut body = vec![0u8; len - 1];
    stream.read_exact(&mut body).ok()?;
    if body.len() < 4 || body[0] != 3 {
        return None;
    }
    Some(u16::from_be_bytes([body[2], body[3]]))
}

/// `POST /api/v1/drivers/{id}/reload` reaches `reload_driver`, which stops the
/// face and rebinds the **same** port. The async face owns its listener inside
/// the spawned accept task, so an `abort()`-only stop makes the next attempt
/// fail intermittently — the UI saw this as a stuck `failed` face.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn opcua_face_survives_consecutive_reloads() {
    let dir = temp_dir("opcua-cycle");
    let mb_port = free_port();
    let ua_port = free_port();
    let path = write_project(&dir, mb_port, ua_port);
    let model = Arc::new(Model::load(&path).unwrap());
    let mut manager = DriverManager::start(model).expect("start faces");
    let bind = format!("127.0.0.1:{ua_port}");

    for cycle in 1..=CYCLES {
        let status = manager
            .reload_driver("ua1")
            .unwrap_or_else(|error| panic!("opcua reload #{cycle} failed: {error}"));
        assert_eq!(
            status.state,
            DriverState::Running,
            "reload #{cycle} must leave the face running"
        );
        assert_eq!(
            status.bind,
            Some(bind.clone()),
            "a reload onto a fixed bind must keep the same port at #{cycle}"
        );
    }

    assert!(
        manager.is_ready(),
        "{CYCLES} reloads must leave the plant ready: {:?}",
        manager.driver_status()
    );
    assert_eq!(
        read_holding(&format!("127.0.0.1:{mb_port}"), 1, 0),
        Some(7),
        "the neighbour face must keep serving through every cycle"
    );

    manager.stop();
    let _ = fs::remove_dir_all(dir);
}

/// Control group: Modbus owns its listener on the driver struct, so it never had
/// this race. Keeping it in the same loop pins down that the fix is about the
/// async faces and not about reload plumbing in general.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn modbus_face_survives_consecutive_reloads() {
    let dir = temp_dir("modbus-cycle");
    let mb_port = free_port();
    let ua_port = free_port();
    let path = write_project(&dir, mb_port, ua_port);
    let model = Arc::new(Model::load(&path).unwrap());
    let mut manager = DriverManager::start(model).expect("start faces");

    for cycle in 1..=CYCLES {
        let status = manager
            .reload_driver("mb1")
            .unwrap_or_else(|error| panic!("modbus reload #{cycle} failed: {error}"));
        assert_eq!(status.state, DriverState::Running);
    }
    assert_eq!(
        read_holding(&format!("127.0.0.1:{mb_port}"), 1, 0),
        Some(7),
        "the reloaded face must still project the model"
    );

    manager.stop();
    let _ = fs::remove_dir_all(dir);
}

/// A rejected candidate has to leave the plant serving. The candidate points its
/// OPC UA face at an occupied port: `mb1` starts first (BTreeMap order), `ua1`
/// then fails to bind. The rollback has to rebind both ports, which only works if
/// the candidate's already-started face was *stopped* rather than leaked, and if
/// the async face released its listener synchronously. This is the reported
/// `reload failed: ...; rollback failed: ...` pair.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failed_candidate_rolls_back_to_the_old_serving_set() {
    let dir = temp_dir("rollback-rebind");
    let mb_port = free_port();
    let ua_port = free_port();
    let path = write_project(&dir, mb_port, ua_port);
    let model = Arc::new(Model::load(&path).unwrap());
    let mut manager = DriverManager::start(model).expect("start faces");
    assert_eq!(read_holding(&format!("127.0.0.1:{mb_port}"), 1, 0), Some(7));

    let occupied = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let occupied_addr = occupied.local_addr().unwrap().to_string();
    let mut broken: DriverCfg = manager.model().drivers["ua1"].clone();
    broken.bind = Some(occupied_addr);
    let before = manager.model_version();

    let error = manager
        .apply_driver_cfg("ua1", broken)
        .expect_err("the candidate must fail to bind");
    assert!(
        error.to_string().contains("already in use"),
        "expected a bind failure, got {error}"
    );
    assert_eq!(
        manager.model_version(),
        before,
        "a rejected candidate keeps the model version"
    );
    assert!(
        manager.is_ready(),
        "the rollback must restore a serving plant: {:?}",
        manager.driver_status()
    );
    assert_eq!(
        read_holding(&format!("127.0.0.1:{mb_port}"), 1, 0),
        Some(7),
        "the rolled-back face must still answer on the wire"
    );

    // And the plant stays reloadable afterwards — a leaked accept loop would
    // poison every following attempt, which is what happened in the field.
    for cycle in 1..=CYCLES {
        manager
            .reload_driver("ua1")
            .unwrap_or_else(|error| panic!("post-rollback reload #{cycle} failed: {error}"));
    }
    assert!(manager.is_ready());

    drop(occupied);
    manager.stop();
    let _ = fs::remove_dir_all(dir);
}

/// The same loop at the whole-model level, which is what `POST
/// /api/v1/config/reload` does: tear the set down and rebind every port.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn config_reload_rebinds_every_face_each_time() {
    let dir = temp_dir("config-reload");
    let mb_port = free_port();
    let ua_port = free_port();
    let path = write_project(&dir, mb_port, ua_port);
    let model = Arc::new(Model::load(&path).unwrap());
    let mut manager = DriverManager::start(model).expect("start faces");

    for cycle in 1..=MODEL_CYCLES {
        manager
            .reload_config()
            .unwrap_or_else(|error| panic!("config reload #{cycle} failed: {error}"));
        assert!(
            manager.is_ready(),
            "config reload #{cycle} left the plant not ready: {:?}",
            manager.driver_status()
        );
    }
    assert_eq!(
        read_holding(&format!("127.0.0.1:{mb_port}"), 1, 0),
        Some(7),
        "the plant must still project the model after {CYCLES} config reloads"
    );
    assert_eq!(
        manager
            .driver_status()
            .iter()
            .map(|face| (face.id.as_str(), face.state))
            .collect::<Vec<_>>(),
        vec![("mb1", DriverState::Running), ("ua1", DriverState::Running)],
        "both faces must be up after {MODEL_CYCLES} config reloads"
    );

    manager.stop();
    let _ = fs::remove_dir_all(dir);
}

/// A refused rebuild has to be reported as `failed`, not left looking healthy.
///
/// `rebuild_driver` used to propagate the error *before* writing the status back
/// to the registry, so `GET /api/v1/config/status` kept serving the pre-reload
/// state and stayed silent about why the face never came back — the same false
/// healthy report T6.8 removed from `DriverManager::stop()`. The port is squatted
/// from outside while the face is stopped, which makes the rebuild's bind fail
/// deterministically instead of racing it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_rebuild_reports_failed_rather_than_the_old_state() {
    let dir = temp_dir("failed-status");
    let mb_port = free_port();
    let ua_port = free_port();
    let path = write_project(&dir, mb_port, ua_port);
    let model = Arc::new(Model::load(&path).unwrap());
    let mut manager = DriverManager::start(model).expect("start faces");
    let bind = format!("127.0.0.1:{mb_port}");

    manager
        .stop_driver("mb1")
        .expect("stop the face so its port is free");
    assert_eq!(
        manager.driver("mb1").expect("mb1 listed").state,
        DriverState::Stopped,
        "the face must be down before the squat, or this asserts nothing"
    );

    let squatter = std::net::TcpListener::bind(&bind).expect("squat the port");
    let error = manager
        .start_driver("mb1")
        .expect_err("the rebuild cannot bind the squatted port");
    assert!(
        error.to_string().contains("Address already in use"),
        "expected a bind failure, got {error}"
    );

    let status = manager.driver("mb1").expect("mb1 listed");
    assert_eq!(
        status.state,
        DriverState::Failed,
        "a refused rebuild must not keep reporting the previous state"
    );
    assert_eq!(
        status.last_error.as_deref(),
        Some(error.to_string().as_str()),
        "the status has to carry why the face is down"
    );
    assert!(
        !manager.is_ready(),
        "a failed face makes the plant not ready"
    );

    // And it recovers once the port is handed back — the failure is retryable,
    // not a dead end.
    drop(squatter);
    let revived = manager
        .start_driver("mb1")
        .expect("the face comes back once the port is free");
    assert_eq!(revived.state, DriverState::Running);
    assert_eq!(read_holding(&bind, 1, 0), Some(7));
    assert!(manager.is_ready());

    manager.stop();
    let _ = fs::remove_dir_all(dir);
}
