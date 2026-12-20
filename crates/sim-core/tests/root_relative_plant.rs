use std::path::Path;

use sim_core::model::Model;

#[test]
fn bare_plant_filename_resolves_roots_against_current_directory() {
    let old = std::env::current_dir().unwrap();
    let dir = std::env::temp_dir().join(format!("sim-core-root-relative-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("scripts")).unwrap();
    std::fs::write(
        dir.join("plant.yaml"),
        r#"
version: 1
plant: { id: root-relative }
simulation: { tick_ms: 100, clock: virtual, epoch_ms: 0 }
rest: { enabled: false }
device_types:
  t:
    variables:
      - id: value
        type: u16
        kind: measurement
        access: R
        owner: source
        source: { constant: { value: 1 } }
devices:
  - { id: dev1, type: t }
"#,
    )
    .unwrap();

    std::env::set_current_dir(&dir).unwrap();
    let result = Model::load(Path::new("plant.yaml"));
    std::env::set_current_dir(&old).unwrap();
    let model = result.expect("bare plant.yaml must resolve relative roots");
    assert_eq!(model.plant.id, "root-relative");
    assert_eq!(model.scripts_root, dir.join("scripts"));
    let _ = std::fs::remove_dir_all(&dir);
}
