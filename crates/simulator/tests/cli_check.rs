use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn example_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/plant.example.yaml")
}

#[test]
fn check_accepts_example_and_rejects_invalid_config() {
    let output = Command::new(env!("CARGO_BIN_EXE_simulator"))
        .args(["check", example_path().to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("modbus_points=8"), "{stdout}");

    let path =
        std::env::temp_dir().join(format!("simulator-v2-cli-bad-{}.yaml", std::process::id()));
    fs::write(
        &path,
        r#"
version: 1
plant: { id: demo }
device_types:
  bad:
    variables:
      - { id: x, type: f32, kind: control, access: R, owner: client }
devices:
  - { id: d1, type: bad }
"#,
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_simulator"))
        .args(["check", path.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("/devices/d1/variables/x/access"),
        "{stderr}"
    );
    let _ = fs::remove_file(path);
}
