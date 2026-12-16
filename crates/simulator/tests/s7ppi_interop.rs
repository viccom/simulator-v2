//! PPI third-party interop (T3.1c, step 2): the slave driven by a client this
//! project does not own.
//!
//! `s7ppi_e2e` proves the slave answers a master written from the protocol
//! description. That is still one house's reading of the spec, so a shared
//! misreading would pass both sides. This test removes that assumption: the
//! other end of the pty pair is driven by **python-snap7's own `PPIClient`**, an
//! independent implementation with its own frame vectors, PDU builders and
//! response validation.
//!
//! Two implementations that never shared code agreeing on negotiation, AI/AQ
//! reads, V writes, the SM byte and the item-error path is the strongest evidence
//! available without a physical S7-200. The remaining gap is electrical rather
//! than protocol: a pty carries raw bytes, so real 8E1 character timing and
//! RS-485 collision behaviour still need hardware (rs-iot TODO T3.1c).
//!
//! The driver runs in-process so the same test can assert the *model* effect of
//! a write, which an echo test could not: `dev1.word` must change, not just the
//! slave's byte image.
//!
//! Location follows the repo's third-party convention (`SIM_PMUSIM_DIR` for
//! PmuSim): point `SIM_PYTHON_SNAP7_DIR` at a python-snap7 checkout (>= 3.2, the
//! release where the `ppi` extra landed). Without it, or without `python3` plus
//! `pyserial`, the test prints SKIP and passes — recorded honestly in
//! `docs/verification.md` rather than counted as a pass.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use sim_core::model::Model;
use simulator::driver::{DriverCtx, ProtocolDriver};
use simulator::s7ppi::S7PpiServer;
use simulator::simulation::SimulationHandle;

/// The client script. Every expectation is python-snap7's own reading of PPI;
/// this file only states the values the plant declares.
const CLIENT: &str = r#"
import struct
import sys

sys.path.insert(0, "SYS_PATH")
from s7 import PPIClient, PPIArea

PORT = sys.argv[1]
BAUD = int(sys.argv[2])
fails = []


def check(label, got, want):
    if got == want:
        print("PASS %s: %r" % (label, got))
    else:
        print("FAIL %s: got %r want %r" % (label, got, want))
        fails.append(label)


with PPIClient(PORT, station=2, local_station=0, baudrate=BAUD, timeout=1.0) as client:
    # Negotiation: the slave grants a PDU an SD2 frame can actually carry.
    check("pdu_length", client.pdu_length, 240)

    # AI is the area that started this work: two 16-bit channels, one positive
    # and one negative, big-endian on the wire.
    data = bytes(client.read_area(PPIArea.AI, 0, 2))
    check("AI hex", data.hex(), "03e8f830")
    check("AIW0", struct.unpack(">h", data[0:2])[0], 1000)
    check("AIW2", struct.unpack(">h", data[2:4])[0], -2000)

    # V memory travels on the wire as DB1 and carries the control point.
    check("V0", struct.unpack(">H", bytes(client.read_area(PPIArea.V, 0, 2)))[0], 7)

    # SM is a byte area; SM0 bit 0 is the bool point, false by default.
    check("SM0", bytes(client.read_area(PPIArea.SM, 0, 1))[0], 0)

    # A write must land in the image and survive a re-read.
    client.write_area(PPIArea.V, 0, struct.pack(">H", 4660))
    check("V0 after write",
          struct.unpack(">H", bytes(client.read_area(PPIArea.V, 0, 2)))[0], 4660)

    # Counters are element-indexed: element 3 lives at wire bytes 6..8, not 3..5.
    # A slave that used the index as a byte offset answers zeros here.
    check("C3", struct.unpack(">H", bytes(client.read_area(PPIArea.C, 3, 1)))[0], 77)
    client.write_area(PPIArea.C, 5, struct.pack(">H", 1234))
    check("C5 after write",
          struct.unpack(">H", bytes(client.read_area(PPIArea.C, 5, 1)))[0], 1234)

    # An unmapped area is an S7 item error, not a hang and not a silent zero.
    try:
        client.read_area(PPIArea.AQ, 0, 1)
        print("FAIL AQ unmapped: no error raised")
        fails.append("AQ unmapped")
    except Exception as exc:
        text = str(exc)
        if "0x0a" in text or "does not exist" in text:
            print("PASS AQ unmapped raised %s" % type(exc).__name__)
        else:
            print("FAIL AQ unmapped raised the wrong error: %s" % text)
            fails.append("AQ error")

print("RESULT: %s" % ("ALL PASS" if not fails else "FAILURES %s" % fails))
sys.exit(1 if fails else 0)
"#;

/// Plant with one S7-200: two analog channels (one negative, to pin signed
/// handling), a writable V word and an SM bit.
const PLANT: &str = r#"
version: 1
plant: { id: s7ppi-interop }
simulation: { tick_ms: 20, clock: virtual, epoch_ms: 0 }
rest: { enabled: false }
device_types:
  bench:
    variables:
      - { id: ai0, type: i16, kind: measurement, access: R, owner: source, default: 1000,
          source: { constant: { value: 1000 } } }
      - { id: ai1, type: i16, kind: measurement, access: R, owner: source, default: -2000,
          source: { constant: { value: -2000 } } }
      - { id: word, type: u16, kind: control, access: RW, owner: client, default: 7 }
      - { id: flag, type: bool, kind: control, access: RW, owner: client, default: false }
      - { id: count, type: u16, kind: measurement, access: R, owner: source, default: 77,
          source: { constant: { value: 77 } } }
      - { id: csetw, type: u16, kind: control, access: RW, owner: client, default: 0 }
devices:
  - { id: dev1, type: bench }
drivers:
  ppi_1:
    protocol: s7ppi
    bind: "PLACEHOLDER"
    devices: [dev1]
    options:
      station: 2
      baud: 19200
      parity: even
      push_ms: 20
      mappings:
        - { point: dev1.ai0, area: ai, byte: 0, type: i16 }
        - { point: dev1.ai1, area: ai, byte: 2, type: i16 }
        - { point: dev1.word, area: v, byte: 0, type: u16 }
        - { point: dev1.flag, area: sm, byte: 0, bit: 0, type: bool }
        - { point: dev1.count, area: c, byte: 3, type: u16 }
        - { point: dev1.csetw, area: c, byte: 5, type: u16 }
"#;

const BAUD: &str = "19200";

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "simulator-v2-s7ppi-interop-{}-{name}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// Locate python-snap7, or [`None`] to skip. It must be a package checkout that
/// ships the PPI module.
fn python_snap7_dir() -> Option<PathBuf> {
    let dir = PathBuf::from(std::env::var("SIM_PYTHON_SNAP7_DIR").ok()?);
    for candidate in [dir.join("snap7"), dir.join("src").join("snap7")] {
        if candidate.join("ppi.py").is_file() {
            return Some(dir);
        }
    }
    None
}

/// `python3` present and able to import `serial` (python-snap7's ppi extra).
fn pyserial_available() -> bool {
    Command::new("python3")
        .args(["-c", "import serial"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

struct PtyPair {
    child: Child,
    slave: PathBuf,
    client: PathBuf,
}

impl Drop for PtyPair {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// socat tears the channel down when either end closes, so every scenario needs
/// its own pair — a pair whose slave end was once opened and closed is dead.
fn spawn_pty_pair(dir: &Path) -> PtyPair {
    let slave = dir.join("slave.pty");
    let client = dir.join("client.pty");
    let mut child = Command::new("socat")
        .args([
            "-d",
            "-d",
            &format!("pty,raw,echo=0,link={}", slave.display()),
            &format!("pty,raw,echo=0,link={}", client.display()),
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn socat for the pty pair");
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if slave.exists() && client.exists() {
            return PtyPair {
                child,
                slave,
                client,
            };
        }
        thread::sleep(Duration::from_millis(50));
    }
    let _ = child.kill();
    let _ = child.wait();
    panic!("socat never created the pty links");
}

/// One booted scenario: in-process simulation plus the PPI slave on `slave`.
struct Bench {
    sim: SimulationHandle,
    slave: S7PpiServer,
    script: PathBuf,
    pty: PtyPair,
}

impl Drop for Bench {
    fn drop(&mut self) {
        // Stop the worker before the pty goes away, so the port is released
        // while the channel still exists.
        let _ = self.slave.stop();
    }
}

fn boot(dir: &Path, snap7_dir: &Path) -> Bench {
    let pty = spawn_pty_pair(dir);
    let config = dir.join("plant.yaml");
    fs::write(
        &config,
        PLANT.replace("PLACEHOLDER", &pty.slave.to_string_lossy()),
    )
    .expect("write plant");
    let script = dir.join("client.py");
    fs::write(
        &script,
        CLIENT.replace("SYS_PATH", &snap7_dir.display().to_string()),
    )
    .expect("write client");

    let model = Arc::new(Model::load(&config).expect("load plant"));
    let sim = SimulationHandle::new(model.clone()).expect("simulation");
    let mut slave = S7PpiServer::bind(&model, "ppi_1").expect("bind s7ppi");
    slave
        .start(DriverCtx { state: sim.state() })
        .expect("open the pty as a PPI slave");
    // Let the first model scan populate the image before any client arrives.
    thread::sleep(Duration::from_millis(150));
    Bench {
        sim,
        slave,
        script,
        pty,
    }
}

fn run_client(bench: &Bench) -> (bool, String) {
    let output = Command::new("python3")
        .arg(&bench.script)
        .arg(&bench.pty.client)
        .arg(BAUD)
        .output()
        .expect("run python3");
    let mut text = String::from_utf8_lossy(&output.stdout).to_string();
    text.push_str(&String::from_utf8_lossy(&output.stderr));
    (output.status.success(), text)
}

/// Every labelled check must have actually run: the exit code alone would also
/// be "success" for a client that exited early.
const EXPECTED: &[&str] = &[
    "PASS pdu_length",
    "PASS AI hex",
    "PASS AIW0",
    "PASS AIW2",
    "PASS V0",
    "PASS SM0",
    "PASS V0 after write",
    "PASS C3",
    "PASS C5 after write",
    "PASS AQ unmapped",
    "RESULT: ALL PASS",
];

#[test]
fn python_snap7_ppi_client_reads_and_writes_the_slave() {
    let Some(snap7_dir) = python_snap7_dir() else {
        eprintln!(
            "SKIP: SIM_PYTHON_SNAP7_DIR is unset or not a python-snap7 checkout with \
             snap7/ppi.py; the third-party PPI interop needs it (docs/verification.md)"
        );
        return;
    };
    if !pyserial_available() {
        eprintln!(
            "SKIP: python3 cannot import serial, which python-snap7's ppi extra requires \
             (pip install pyserial)"
        );
        return;
    }

    let dir = temp_dir("wire");
    let bench = boot(&dir, &snap7_dir);
    let (ok, text) = run_client(&bench);
    println!("{text}");
    assert!(ok, "python-snap7's PPIClient was not satisfied:\n{text}");
    for label in EXPECTED {
        assert!(text.contains(label), "missing {label} in:\n{text}");
    }
}

#[test]
fn a_python_snap7_write_reaches_the_model() {
    // The write above is re-read over the same link, which only proves the
    // slave's image. Reading the model proves projection: `dev1.word` is a
    // `kind: control, owner: client` point, so the value the simulation holds
    // must change through the unified WriteSource::Protocol path.
    let Some(snap7_dir) = python_snap7_dir() else {
        eprintln!("SKIP: SIM_PYTHON_SNAP7_DIR unset (see the case above)");
        return;
    };
    if !pyserial_available() {
        eprintln!("SKIP: python3 cannot import serial");
        return;
    }

    let dir = temp_dir("model");
    let bench = boot(&dir, &snap7_dir);
    let before = value(&bench, "dev1", "word");
    assert_eq!(before, Some(7.0), "the plant declares word = 7");

    let (ok, text) = run_client(&bench);
    assert!(ok, "client run failed:\n{text}");

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if value(&bench, "dev1", "word") == Some(4660.0) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the PPI write never reached the model, last seen {:?}",
            value(&bench, "dev1", "word")
        );
        thread::sleep(Duration::from_millis(20));
    }
    // The bool point lives in a different area, so a V write must not disturb it.
    assert!(
        !bool_value(&bench, "dev1", "flag").unwrap_or(true),
        "the SM bool point was disturbed by a V-area write"
    );
    // The counter write must reach the model through the same projection path,
    // at the element's wire offset rather than its index.
    assert_eq!(
        value(&bench, "dev1", "csetw"),
        Some(1234.0),
        "the counter write never reached the model at element 5"
    );
}

fn bool_value(bench: &Bench, device: &str, variable: &str) -> Option<bool> {
    bench
        .sim
        .state()
        .value(device, variable)
        .map(|value| matches!(value.value, sim_core::value::Value::Bool(true)))
}

fn value(bench: &Bench, device: &str, variable: &str) -> Option<f64> {
    bench
        .sim
        .state()
        .value(device, variable)
        .and_then(|value| value.value.as_f64())
}

/// Opening the client path for writing at all proves the symlink resolves to a
/// live pts node before python is asked to talk to it; a dead pair would fail
/// here with a clear message instead of a client timeout.
#[test]
fn the_client_end_of_the_pair_is_openable() {
    let dir = temp_dir("probe");
    let pty = spawn_pty_pair(&dir);
    let mut file = OpenOptions::new()
        .write(true)
        .open(&pty.client)
        .expect("the client end must be openable");
    file.write_all(b"\xe5").expect("write a byte");
    file.flush().expect("flush");
}
