use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};
use sim_core::model::Model;
use simulator::manager::DriverManager;
use simulator::rest::RestServer;

struct Harness {
    manager: Arc<Mutex<DriverManager>>,
    rest: RestServer,
    addr: String,
    dir: PathBuf,
    etag: String,
}

#[derive(Debug)]
struct Reply {
    status: u16,
    headers: String,
    body: String,
}

impl Reply {
    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or_else(|error| {
            panic!(
                "bad JSON {:?}: {error}\nheaders: {}",
                self.body, self.headers
            )
        })
    }

    fn header(&self, name: &str) -> Option<&str> {
        self.headers.lines().find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.eq_ignore_ascii_case(name).then_some(value.trim())
        })
    }
}

fn matches_contract_type(value: &Value, spec: &str) -> bool {
    if spec == "any" {
        return true;
    }
    spec.split('|').any(|part| match part {
        "null" => value.is_null(),
        "string" => value.is_string(),
        "number" => value.is_number(),
        "bool" => value.is_boolean(),
        "object" => value.is_object(),
        "array" => value.is_array(),
        other => {
            let inner = other
                .strip_prefix("array<")
                .and_then(|inner| inner.strip_suffix('>'))
                .unwrap_or_else(|| panic!("unknown contract type {other:?}"));
            value
                .as_array()
                .is_some_and(|items| items.iter().all(|item| matches_contract_type(item, inner)))
        }
    })
}

fn assert_dto(contract: &Value, name: &str, value: &Value, context: &str) {
    let dto = &contract["dtos"][name];
    assert!(dto.is_object(), "contract DTO {name:?} is missing");
    let list = |key: &str| -> Vec<&str> {
        dto[key]
            .as_array()
            .map(|items| items.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default()
    };
    let required = list("required");
    let optional = list("optional");
    let object = value
        .as_object()
        .unwrap_or_else(|| panic!("{context}: expected an object for {name}, got {value}"));
    for key in &required {
        assert!(
            object.contains_key(*key),
            "{context}: {name} is missing required key {key:?}; got {:?}",
            object.keys().collect::<Vec<_>>()
        );
    }
    for key in object.keys() {
        assert!(
            required.contains(&key.as_str()) || optional.contains(&key.as_str()),
            "{context}: {name} has an undeclared key {key:?}"
        );
    }
    if let Some(types) = dto["types"].as_object() {
        for (key, spec) in types {
            let spec = spec.as_str().expect("contract type is a string");
            if let Some(field) = object.get(key) {
                assert!(
                    matches_contract_type(field, spec),
                    "{context}: {name}.{key} expected {spec}, got {field}"
                );
            }
        }
    }
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "simulator-v2-config-crud-{}-{name}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("scripts")).unwrap();
    fs::write(
        dir.join("scripts/tick.lua"),
        "function on_tick(ctx, dt)\n  ctx:set('value', 2)\nend\n",
    )
    .unwrap();
    dir
}

fn fixture(extra_driver: &str) -> String {
    format!(
        r#"
version: 1
plant: {{ id: config-crud }}
simulation: {{ tick_ms: 10, clock: virtual, epoch_ms: 0 }}
scripts_root: scripts
types_root: types
rest: {{ enabled: true, bind: "127.0.0.1:0", enable_web: true }}
log: {{ level: error }}
device_types:
  bench:
    default_script: tick.lua
    variables:
      - {{ id: value, type: u16, kind: measurement, access: R, owner: source, default: 1,
          source: {{ constant: {{ value: 1 }} }},
          bindings: {{ modbus: {{ kind: holding_register, address: 0 }} }} }}
      - {{ id: setpoint, type: u16, kind: control, access: RW, owner: client, default: 0,
          bindings: {{ modbus: {{ kind: holding_register, address: 1 }} }} }}
devices:
  - {{ id: dev1, type: bench, bindings: {{ modbus: {{ unit_id: 1 }} }} }}
drivers:
  mb1:
    protocol: modbus
    bind: "127.0.0.1:0"
    devices: [dev1]
{extra_driver}
"#
    )
}

impl Harness {
    async fn new(name: &str, extra_driver: &str) -> Self {
        let dir = temp_dir(name);
        let path = dir.join("plant.yaml");
        fs::write(&path, fixture(extra_driver)).unwrap();
        let model = Arc::new(Model::load(&path).unwrap());
        let manager = Arc::new(Mutex::new(DriverManager::start(model.clone()).unwrap()));
        let mut rest = RestServer::bind(&model).unwrap();
        let addr = rest.bind_addr().to_string();
        rest.start(manager.clone()).unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        let etag = manager
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .current_etag();
        Self {
            manager,
            rest,
            addr,
            dir,
            etag,
        }
    }

    fn request(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        if_match: Option<&str>,
    ) -> Reply {
        let body = body.map(ToString::to_string).unwrap_or_default();
        let mut stream = TcpStream::connect(&self.addr).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let if_match = if_match
            .map(|etag| format!("If-Match: \"{etag}\"\r\n"))
            .unwrap_or_default();
        let request = format!(
            "{method} {path} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nContent-Type: application/json\r\n{}{}Content-Length: {}\r\n\r\n{body}",
            self.addr,
            if_match,
            "",
            body.len()
        );
        stream.write_all(request.as_bytes()).unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        let status = response
            .lines()
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .and_then(|status| status.parse().ok())
            .unwrap_or(0);
        let (headers, body) = response
            .split_once("\r\n\r\n")
            .map(|(headers, body)| (headers.to_string(), body.to_string()))
            .unwrap_or_default();
        Reply {
            status,
            headers,
            body,
        }
    }

    fn get(&self, path: &str) -> Reply {
        self.request("GET", path, None, None)
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.rest.stop();
        self.manager
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .stop();
        let _ = fs::remove_dir_all(&self.dir);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn protocols_scripts_and_if_match_contract() {
    let h = Harness::new("protocols", "").await;
    let reply = h.get("/api/v1/config/protocols");
    assert_eq!(reply.status, 200, "{}", reply.body);
    assert!(reply.header("ETag").unwrap().contains(&h.etag));
    let body = reply.json();
    let modbus = body["protocols"]
        .as_array()
        .unwrap()
        .iter()
        .find(|protocol| protocol["id"] == "modbus")
        .unwrap();
    assert_eq!(modbus["default_transport"], "tcp");
    assert_eq!(modbus["faces"].as_array().unwrap().len(), 2);
    assert!(modbus["faces"][0]["options"]
        .as_array()
        .unwrap()
        .iter()
        .any(|option| option["key"] == "max_connections"));
    let s7 = body["protocols"]
        .as_array()
        .unwrap()
        .iter()
        .find(|protocol| protocol["id"] == "s7")
        .unwrap();
    let mappings = s7["faces"][0]["options"]
        .as_array()
        .unwrap()
        .iter()
        .find(|option| option["key"] == "mappings")
        .unwrap();
    assert_eq!(mappings["required"], true);
    assert!(mappings["example"].is_array());
    assert!(!mappings["item_fields"].as_array().unwrap().is_empty());

    let scripts = h.get("/api/v1/config/scripts");
    assert_eq!(scripts.status, 200, "{}", scripts.body);
    assert!(scripts.json()["scripts"]
        .as_array()
        .unwrap()
        .iter()
        .any(|script| script["name"] == "tick.lua"));

    let missing = h.request(
        "POST",
        "/api/v1/config/device-types",
        Some(&json!({ "id": "x", "variables": [] })),
        None,
    );
    assert_eq!(missing.status, 428, "{}", missing.body);
    assert_eq!(missing.json()["code"], "precondition_required");

    let wrong = h.request(
        "POST",
        "/api/v1/config/device-types",
        Some(&json!({ "id": "x", "variables": [] })),
        Some("wrong:1"),
    );
    assert_eq!(wrong.status, 409, "{}", wrong.body);
    assert_eq!(wrong.json()["code"], "model_version_conflict");
    assert_eq!(wrong.json()["current_etag"], h.etag);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn device_type_and_variable_crud_roundtrip() {
    let h = Harness::new("types", "").await;
    let mut etag = h.etag.clone();
    let create = h.request(
        "POST",
        "/api/v1/config/device-types",
        Some(&json!({
            "id": "spare",
            "variables": [{
                "id": "value", "type": "u16", "kind": "measurement", "access": "R",
                "owner": "source", "default": 1,
                "source": { "constant": { "value": 1 } }
            }]
        })),
        Some(&etag),
    );
    assert_eq!(create.status, 201, "{}", create.body);
    etag = create.json()["etag"].as_str().unwrap().to_string();
    assert_eq!(create.json()["model_version"], 2);

    let add = h.request(
        "POST",
        "/api/v1/config/device-types/spare/variables",
        Some(&json!({
            "id": "extra", "type": "u16", "kind": "configuration", "access": "R",
            "owner": "source", "default": 3,
            "source": { "constant": { "value": 3 } }
        })),
        Some(&etag),
    );
    assert_eq!(add.status, 201, "{}", add.body);
    etag = add.json()["etag"].as_str().unwrap().to_string();

    let update = h.request(
        "PUT",
        "/api/v1/config/device-types/spare/variables/extra",
        Some(&json!({
            "id": "extra", "type": "u16", "kind": "configuration", "access": "R",
            "owner": "source", "default": 4,
            "source": { "constant": { "value": 4 } }
        })),
        Some(&etag),
    );
    assert_eq!(update.status, 200, "{}", update.body);
    etag = update.json()["etag"].as_str().unwrap().to_string();

    let list = h.get("/api/v1/config/device-types/spare/variables");
    assert_eq!(list.status, 200, "{}", list.body);
    assert_eq!(list.json()["variables"].as_array().unwrap().len(), 2);

    let remove = h.request(
        "DELETE",
        "/api/v1/config/device-types/spare/variables/extra",
        None,
        Some(&etag),
    );
    assert_eq!(remove.status, 200, "{}", remove.body);
    etag = remove.json()["etag"].as_str().unwrap().to_string();

    let delete = h.request(
        "DELETE",
        "/api/v1/config/device-types/spare",
        None,
        Some(&etag),
    );
    assert_eq!(delete.status, 200, "{}", delete.body);

    let gone = h.get("/api/v1/config/device-types/spare");
    assert_eq!(gone.status, 404, "{}", gone.body);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn device_crud_copies_scripts_and_protects_references() {
    let h = Harness::new("devices", "").await;
    let mut etag = h.etag.clone();
    let create = h.request(
        "POST",
        "/api/v1/config/devices",
        Some(&json!({
            "id": "dev2", "type": "bench", "copy_script": true
        })),
        Some(&etag),
    );
    assert_eq!(create.status, 201, "{}", create.body);
    etag = create.json()["etag"].as_str().unwrap().to_string();
    assert_eq!(create.json()["allocated_bindings"]["modbus"]["unit_id"], 2);
    assert!(h.dir.join("scripts/dev2.lua").is_file());

    let disable = h.request(
        "PATCH",
        "/api/v1/config/devices/dev2",
        Some(&json!({ "enabled": false })),
        Some(&etag),
    );
    assert_eq!(disable.status, 200, "{}", disable.body);
    etag = disable.json()["etag"].as_str().unwrap().to_string();

    let detail = h.get("/api/v1/config/devices/dev2");
    assert_eq!(detail.status, 200, "{}", detail.body);
    assert_eq!(detail.json()["device"]["enabled"], false);
    assert_eq!(detail.json()["device"]["bindings"]["modbus"]["unit_id"], 2);
    assert_eq!(detail.json()["effective_variables"][0]["origin"], "type");
    assert!(!detail.json()["effective_variables"]
        .as_array()
        .unwrap()
        .is_empty());
    let list = h.get("/api/v1/config/devices");
    let list_json = list.json();
    let dev1 = list_json["devices"]
        .as_array()
        .unwrap()
        .iter()
        .find(|device| device["id"] == "dev1")
        .unwrap();
    assert_eq!(dev1["selected_by_drivers"], json!(["mb1"]));

    let driver = h.request(
        "POST",
        "/api/v1/config/drivers",
        Some(&json!({
            "id": "mb2", "protocol": "modbus", "bind": "127.0.0.1:0", "devices": ["dev2"]
        })),
        Some(&etag),
    );
    assert_eq!(driver.status, 201, "{}", driver.body);
    etag = driver.json()["etag"].as_str().unwrap().to_string();

    let blocked = h.request("DELETE", "/api/v1/config/devices/dev2", None, Some(&etag));
    assert_eq!(blocked.status, 409, "{}", blocked.body);
    assert_eq!(blocked.json()["code"], "reference_conflict");
    assert!(!blocked.json()["references"].as_array().unwrap().is_empty());

    let remove_driver = h.request("DELETE", "/api/v1/config/drivers/mb2", None, Some(&etag));
    assert_eq!(remove_driver.status, 200, "{}", remove_driver.body);
    etag = remove_driver.json()["etag"].as_str().unwrap().to_string();

    let remove = h.request("DELETE", "/api/v1/config/devices/dev2", None, Some(&etag));
    assert_eq!(remove.status, 200, "{}", remove.body);
    assert!(
        h.dir.join("scripts/dev2.lua").is_file(),
        "deleting the device must not delete the script file"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn driver_crud_reports_resolved_and_actual_status() {
    let h = Harness::new("drivers", "").await;
    let mut etag = h.etag.clone();
    let detail = h.get("/api/v1/config/drivers/mb1");
    assert_eq!(detail.status, 200, "{}", detail.body);
    assert_eq!(detail.json()["resolved"]["selected_devices"][0], "dev1");
    assert_eq!(detail.json()["resolved"]["transport"], "tcp");
    assert_eq!(detail.json()["resolved"]["compiled"], true);
    assert_eq!(
        detail.json()["resolved"]["projected_points"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    // A binding-driven face reports the address the compiled map resolved, not
    // just the point name: the console shows this column, and it cannot
    // re-derive block bases or auto-allocated addresses from the YAML itself.
    assert_eq!(
        detail.json()["resolved"]["projected_points"][0],
        json!({
            "point": "dev1.value",
            "source": "variable",
            "pointer": "/devices/dev1/variables/value",
            "address": "unit 1 · holding_register@0 · ab_cd",
            "type": "u16",
        })
    );

    let disable = h.request(
        "PATCH",
        "/api/v1/config/drivers/mb1",
        Some(&json!({ "enabled": false })),
        Some(&etag),
    );
    assert_eq!(disable.status, 200, "{}", disable.body);
    etag = disable.json()["etag"].as_str().unwrap().to_string();
    let start = h.request("POST", "/api/v1/drivers/mb1/start", None, None);
    assert_eq!(start.status, 409, "{}", start.body);
    assert_eq!(start.json()["code"], "driver_disabled");
    assert!(disable.json()["apply"]["drivers"]
        .as_array()
        .unwrap()
        .iter()
        .any(|driver| driver["id"] == "mb1" && driver["enabled"] == false));

    let enable = h.request(
        "PATCH",
        "/api/v1/config/drivers/mb1",
        Some(&json!({ "enabled": true })),
        Some(&etag),
    );
    assert_eq!(enable.status, 200, "{}", enable.body);
    let runtime = h.get("/api/v1/drivers");
    assert_eq!(runtime.status, 200, "{}", runtime.body);
    assert!(runtime.json()["drivers"]
        .as_array()
        .unwrap()
        .iter()
        .any(|driver| driver["id"] == "mb1" && driver["state"] == "running"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_variable_edit_cannot_leave_a_filter_group_dangling() {
    let contract: Value = serde_json::from_str(include_str!("fixtures/config_api_contract.json"))
        .expect("contract fixture is valid JSON");
    let h = Harness::new("group-ref", "").await;
    let mut etag = h.etag.clone();
    let create_type = h.request(
        "POST",
        "/api/v1/config/device-types",
        Some(&json!({
            "id": "grouped",
            "variables": [{
                "id": "value", "type": "u16", "kind": "measurement", "access": "R",
                "owner": "source", "group": "g1", "default": 1,
                "source": { "constant": { "value": 1 } },
                "bindings": { "modbus": { "kind": "holding_register", "address": 0 } }
            }]
        })),
        Some(&etag),
    );
    assert_eq!(create_type.status, 201, "{}", create_type.body);
    etag = create_type.json()["etag"].as_str().unwrap().to_string();
    let create_device = h.request(
        "POST",
        "/api/v1/config/devices",
        Some(
            &json!({ "id": "devg", "type": "grouped", "bindings": { "modbus": { "unit_id": 9 } } }),
        ),
        Some(&etag),
    );
    assert_eq!(create_device.status, 201, "{}", create_device.body);
    etag = create_device.json()["etag"].as_str().unwrap().to_string();
    let create_driver = h.request(
        "POST",
        "/api/v1/config/drivers",
        Some(&json!({
            "id": "group-driver", "protocol": "modbus", "bind": "127.0.0.1:0",
            "filter": { "types": ["grouped"], "groups": ["g1"] }
        })),
        Some(&etag),
    );
    assert_eq!(create_driver.status, 201, "{}", create_driver.body);
    etag = create_driver.json()["etag"].as_str().unwrap().to_string();

    let delete = h.request(
        "DELETE",
        "/api/v1/config/device-types/grouped/variables/value",
        None,
        Some(&etag),
    );
    assert_eq!(delete.status, 409, "{}", delete.body);
    assert_eq!(delete.json()["code"], "reference_conflict");
    let reference = delete.json()["references"]
        .as_array()
        .unwrap()
        .iter()
        .find(|reference| reference["pointer"] == "/drivers/group-driver/filter/groups")
        .expect("group reference is reported")
        .clone();
    assert_dto(
        &contract,
        "error_reference",
        &reference,
        "dangling group reference",
    );

    // Replacing the whole type is another way to drop the group; it must be a
    // reference conflict, not a generic 422 from model validation.
    let type_put = h.request(
        "PUT",
        "/api/v1/config/device-types/grouped",
        Some(&json!({
            "variables": [{
                "id": "value", "type": "u16", "kind": "measurement", "access": "R",
                "owner": "source", "default": 1,
                "source": { "constant": { "value": 1 } }
            }]
        })),
        Some(&etag),
    );
    assert_eq!(type_put.status, 409, "{}", type_put.body);
    assert_eq!(type_put.json()["code"], "reference_conflict");
    assert!(type_put.json()["references"]
        .as_array()
        .unwrap()
        .iter()
        .any(|reference| reference["pointer"] == "/drivers/group-driver/filter/groups"));

    // The driver only selects devg through filter.groups, so removing the last
    // device carrying g1 would leave the filter dangling.
    let device_delete = h.request("DELETE", "/api/v1/config/devices/devg", None, Some(&etag));
    assert_eq!(device_delete.status, 409, "{}", device_delete.body);
    assert_eq!(device_delete.json()["code"], "reference_conflict");
    assert!(device_delete.json()["references"]
        .as_array()
        .unwrap()
        .iter()
        .any(|reference| reference["pointer"] == "/drivers/group-driver/filter/groups"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn plant_roundtrip_redacts_and_preserves_secrets() {
    let extra = r#"  dlt_off:
    protocol: dlt645
    enabled: false
    options:
      password: s3cr3t
      mappings: []"#;
    let h = Harness::new("secrets", extra).await;
    let etag = h.etag.clone();
    let reply = h.get("/api/v1/config/plant");
    assert_eq!(reply.status, 200, "{}", reply.body);
    let plant = reply.json();
    assert_eq!(
        plant["plant"]["drivers"]["dlt_off"]["options"]["password"],
        "***"
    );
    assert!(plant["redacted_fields"]
        .as_array()
        .unwrap()
        .iter()
        .any(|pointer| pointer
            .as_str()
            .unwrap()
            .contains("/drivers/dlt_off/options/password")));

    let candidate = plant["plant"].clone();
    let put = h.request("PUT", "/api/v1/config/plant", Some(&candidate), Some(&etag));
    assert_eq!(put.status, 200, "{}", put.body);
    let etag2 = put.json()["etag"].as_str().unwrap().to_string();
    let after = h.get("/api/v1/config/plant").json();
    assert_eq!(
        after["plant"]["drivers"]["dlt_off"]["options"]["password"],
        "***"
    );
    {
        let manager = h.manager.lock().unwrap_or_else(|error| error.into_inner());
        assert_eq!(
            manager.persisted_plant().drivers["dlt_off"].options["password"],
            serde_yaml::Value::String("s3cr3t".into())
        );
    }

    let mut bad = candidate.clone();
    bad["drivers"]["new_driver"] = json!({
        "protocol": "dlt645", "enabled": false,
        "options": { "password": "***", "mappings": [] }
    });
    let rejected = h.request("PUT", "/api/v1/config/plant", Some(&bad), Some(&etag2));
    assert_eq!(rejected.status, 422, "{}", rejected.body);
    assert_eq!(rejected.json()["code"], "secret_placeholder_unresolved");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn external_edit_is_a_409_until_reload() {
    let h = Harness::new("external", "").await;
    let etag = h.etag.clone();
    let path = h.dir.join("plant.yaml");
    let text = fs::read_to_string(&path).unwrap();
    fs::write(&path, text.replace("tick_ms: 10", "tick_ms: 20")).unwrap();
    let candidate = h.get("/api/v1/config/plant").json()["plant"].clone();
    let rejected = h.request("PUT", "/api/v1/config/plant", Some(&candidate), Some(&etag));
    assert_eq!(rejected.status, 409, "{}", rejected.body);
    assert_eq!(rejected.json()["code"], "external_change_detected");

    let reload = h.request("POST", "/api/v1/config/reload", None, None);
    assert_eq!(reload.status, 200, "{}", reload.body);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn web_routes_follow_enable_web_without_restarting_rest() {
    let h = Harness::new("web", "").await;
    let etag = h.etag.clone();
    let index = h.get("/");
    assert_eq!(index.status, 200, "{}", index.body);
    assert!(index.body.contains("simulator-v2"));
    assert_eq!(h.get("/assets/app.js").status, 200);
    assert_eq!(h.get("/assets/app.css").status, 200);

    let mut plant = h.get("/api/v1/config/plant").json()["plant"].clone();
    plant["rest"]["enable_web"] = json!(false);
    let put = h.request("PUT", "/api/v1/config/plant", Some(&plant), Some(&etag));
    assert_eq!(put.status, 200, "{}", put.body);
    assert_eq!(h.get("/").status, 404);
    assert_eq!(h.get("/api/v1/config/status").status, 200);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn uncompiled_enabled_driver_is_unsupported_feature() {
    let h = Harness::new("unsupported", "").await;
    let reply = h.request(
        "POST",
        "/api/v1/config/drivers",
        Some(&json!({
            "id": "dlt_on",
            "protocol": "dlt645",
            "bind": "127.0.0.1:0",
            "options": { "mappings": [] }
        })),
        Some(&h.etag),
    );
    assert_eq!(reply.status, 422, "{}", reply.body);
    assert_eq!(reply.json()["code"], "unsupported_feature");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn copy_script_without_a_template_is_invalid_script() {
    let h = Harness::new("invalid-script", "").await;
    let mut etag = h.etag.clone();
    let create = h.request(
        "POST",
        "/api/v1/config/device-types",
        Some(&json!({
            "id": "noscript",
            "variables": [{
                "id": "value", "type": "u16", "kind": "measurement", "access": "R",
                "owner": "script"
            }]
        })),
        Some(&etag),
    );
    assert_eq!(create.status, 201, "{}", create.body);
    etag = create.json()["etag"].as_str().unwrap().to_string();
    let reply = h.request(
        "POST",
        "/api/v1/config/devices",
        Some(&json!({ "id": "dev9", "type": "noscript", "copy_script": true })),
        Some(&etag),
    );
    assert_eq!(reply.status, 422, "{}", reply.body);
    assert_eq!(reply.json()["code"], "invalid_script");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn json_contract_fixture_matches_live_api() {
    let contract: Value = serde_json::from_str(include_str!("fixtures/config_api_contract.json"))
        .expect("contract fixture is valid JSON");
    // A disabled, uncompiled mapping face keeps the contract test runnable in
    // the default feature tier while still exercising mapped_by_drivers and
    // resolved.projected_points.
    let extra = r#"  s7_contract:
    protocol: s7
    enabled: false
    filter: { types: [bench] }
    options:
      mappings:
        - { point: dev1.setpoint, area: db, db: 1, byte: 2, type: u16 }
"#;
    let h = Harness::new("contract", extra).await;

    let mut cache: std::collections::HashMap<String, (u16, Option<String>, Value)> =
        std::collections::HashMap::new();
    for check in contract["checks"].as_array().unwrap() {
        let path = check["path"].as_str().unwrap();
        if !cache.contains_key(path) {
            let reply = h.get(path);
            let header = reply.header("ETag").map(str::to_string);
            cache.insert(path.to_string(), (reply.status, header, reply.json()));
        }
        let (status, header, body) = &cache[path];
        assert_eq!(*status, 200, "GET {path}: {body}");
        let header = header
            .as_deref()
            .unwrap_or_else(|| panic!("GET {path}: missing ETag header"));
        assert_eq!(
            header.trim_matches('"'),
            body["etag"].as_str().unwrap(),
            "GET {path}: ETag header does not match the body"
        );
        let at = check["at"].as_str().unwrap();
        let value = if at.is_empty() {
            body.clone()
        } else {
            body.pointer(at)
                .unwrap_or_else(|| panic!("GET {path}: no value at {at:?} in {body}"))
                .clone()
        };
        assert_dto(
            &contract,
            check["dto"].as_str().unwrap(),
            &value,
            &format!("GET {path} at {at:?}"),
        );
    }

    // Default features do not compile the S7 face; it must still be listed,
    // with compiled:false, so the console can show it as unavailable.
    let protocols = &cache["/api/v1/config/protocols"].2;
    let s7 = protocols["protocols"]
        .as_array()
        .unwrap()
        .iter()
        .find(|protocol| protocol["id"] == "s7")
        .expect("s7 is always listed");
    assert_eq!(s7["compiled"], false);
    assert!(s7["faces"]
        .as_array()
        .unwrap()
        .iter()
        .all(|face| face["compiled"] == false));

    let patch = h.request(
        "PATCH",
        "/api/v1/config/devices/dev1",
        Some(&json!({ "enabled": true })),
        Some(&h.etag),
    );
    assert_eq!(patch.status, 200, "{}", patch.body);
    let body = patch.json();
    assert_dto(&contract, "write_envelope", &body, "PATCH device");
    assert_dto(
        &contract,
        "device_config",
        &body["device"],
        "PATCH device/device",
    );
    assert_dto(
        &contract,
        "apply_report",
        &body["apply"],
        "PATCH device/apply",
    );
    assert_dto(
        &contract,
        "apply_driver",
        &body["apply"]["drivers"][0],
        "PATCH device/apply/drivers/0",
    );
    let mut etag = body["etag"].as_str().unwrap().to_string();

    let create = h.request(
        "POST",
        "/api/v1/config/devices",
        Some(&json!({
            "id": "dev2", "type": "bench",
            "bindings": { "modbus": { "unit_id": 2 } }
        })),
        Some(&etag),
    );
    assert_eq!(create.status, 201, "{}", create.body);
    let body = create.json();
    assert_dto(&contract, "write_envelope", &body, "POST device");
    assert_dto(
        &contract,
        "device_config",
        &body["device"],
        "POST device/device",
    );
    etag = body["etag"].as_str().unwrap().to_string();

    let delete = h.request("DELETE", "/api/v1/config/devices/dev2", None, Some(&etag));
    assert_eq!(delete.status, 200, "{}", delete.body);
    let body = delete.json();
    assert_dto(&contract, "write_envelope", &body, "DELETE device");
    let warnings = body["warnings"].as_array().unwrap();
    for warning in warnings {
        assert_dto(&contract, "write_warning", warning, "DELETE device/warning");
    }
    assert!(warnings
        .iter()
        .any(|warning| warning["code"] == "device_unselected"));
    assert!(warnings
        .iter()
        .any(|warning| warning["code"] == "protocol_not_compiled"));
    let etag = body["etag"].as_str().unwrap().to_string();

    let missing = h.get("/api/v1/config/devices/nope");
    assert_eq!(missing.status, 404, "{}", missing.body);
    assert_dto(
        &contract,
        "error_envelope",
        &missing.json(),
        "GET missing device",
    );

    let invalid = h.request(
        "POST",
        "/api/v1/config/device-types",
        Some(&json!({ "variables": [] })),
        Some(&etag),
    );
    assert_eq!(invalid.status, 422, "{}", invalid.body);
    let body = invalid.json();
    assert_dto(&contract, "error_envelope", &body, "POST invalid type");
    assert_dto(
        &contract,
        "error_detail",
        &body["details"][0],
        "POST invalid type/details/0",
    );
    assert_eq!(body["details"][0]["pointer"], "/id");
    assert!(body["details"][0]["message"]
        .as_str()
        .unwrap()
        .contains("required"));

    let no_match = h.request(
        "POST",
        "/api/v1/config/device-types",
        Some(&json!({ "id": "x", "variables": [] })),
        None,
    );
    assert_eq!(no_match.status, 428, "{}", no_match.body);
    assert_dto(
        &contract,
        "error_envelope",
        &no_match.json(),
        "POST without If-Match",
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn validate_is_pure_and_rejects_bad_candidates() {
    let h = Harness::new("validate", "").await;
    let plant = h.get("/api/v1/config/plant").json();
    let version = plant["model_version"].clone();
    let etag = plant["etag"].as_str().unwrap().to_string();

    let mut bad = plant["plant"].clone();
    bad["device_types"]["bench"]["variables"][0]["precision"] = json!(200);
    let rejected = h.request("POST", "/api/v1/config/validate", Some(&bad), None);
    assert_eq!(rejected.status, 422, "{}", rejected.body);
    let body = rejected.json();
    assert_eq!(body["code"], "validation_error");
    assert!(body["details"]
        .as_array()
        .unwrap()
        .iter()
        .any(|detail| detail["pointer"].as_str().unwrap().ends_with("/precision")));

    let mut good = plant["plant"].clone();
    good["device_types"]["bench"]["description"] = json!("validated only");
    let accepted = h.request("POST", "/api/v1/config/validate", Some(&good), None);
    assert_eq!(accepted.status, 200, "{}", accepted.body);
    let body = accepted.json();
    assert_eq!(body["valid"], true);
    assert!(body["warnings"].as_array().unwrap().is_empty());

    // Neither branch may touch the persisted plant or the model version.
    let after = h.get("/api/v1/config/plant").json();
    assert_eq!(after["model_version"], version);
    assert_eq!(after["etag"], etag);
    assert!(after["plant"]["device_types"]["bench"]["description"].is_null());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn device_put_replaces_mutable_fields_and_guards_identity() {
    let h = Harness::new("device-put", "").await;
    let detail = h.get("/api/v1/config/devices/dev1").json();
    let mut device = detail["device"].clone();
    device.as_object_mut().unwrap().remove("variable_count");
    device["name"] = json!("Renamed bench");

    let put = h.request(
        "PUT",
        "/api/v1/config/devices/dev1",
        Some(&device),
        Some(&h.etag),
    );
    assert_eq!(put.status, 200, "{}", put.body);
    let body = put.json();
    assert_eq!(body["device"]["name"], "Renamed bench");
    assert_eq!(body["device"]["type"], "bench");
    let etag = body["etag"].as_str().unwrap().to_string();
    let reread = h.get("/api/v1/config/devices/dev1").json();
    assert_eq!(reread["device"]["name"], "Renamed bench");

    let mut wrong_id = device.clone();
    wrong_id["id"] = json!("dev2");
    let reply = h.request(
        "PUT",
        "/api/v1/config/devices/dev1",
        Some(&wrong_id),
        Some(&etag),
    );
    assert_eq!(reply.status, 422, "{}", reply.body);
    assert_eq!(reply.json()["details"][0]["pointer"], "/id");

    let mut wrong_type = device.clone();
    wrong_type["type"] = json!("other");
    let reply = h.request(
        "PUT",
        "/api/v1/config/devices/dev1",
        Some(&wrong_type),
        Some(&etag),
    );
    assert_eq!(reply.status, 422, "{}", reply.body);
    assert_eq!(reply.json()["details"][0]["pointer"], "/type");

    let mut with_copy = device.clone();
    with_copy["copy_script"] = json!(true);
    let reply = h.request(
        "PUT",
        "/api/v1/config/devices/dev1",
        Some(&with_copy),
        Some(&etag),
    );
    assert_eq!(reply.status, 422, "{}", reply.body);
    assert_eq!(reply.json()["code"], "validation_error");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn driver_put_replaces_configuration_and_reports_resolution() {
    let h = Harness::new("driver-put", "").await;
    let detail = h.get("/api/v1/config/drivers/mb1").json();
    let mut driver = detail["driver"].clone();
    driver["description"] = json!("updated by PUT");

    let put = h.request(
        "PUT",
        "/api/v1/config/drivers/mb1",
        Some(&driver),
        Some(&h.etag),
    );
    assert_eq!(put.status, 200, "{}", put.body);
    let body = put.json();
    assert_eq!(body["driver"]["description"], "updated by PUT");
    assert_eq!(body["resolved"]["transport"], "tcp");
    assert_eq!(body["resolved"]["compiled"], true);
    assert!(body["resolved"]["selected_devices"]
        .as_array()
        .unwrap()
        .iter()
        .any(|device| device == "dev1"));
    let etag = body["etag"].as_str().unwrap().to_string();

    let mut wrong_id = driver.clone();
    wrong_id["id"] = json!("other");
    let reply = h.request(
        "PUT",
        "/api/v1/config/drivers/mb1",
        Some(&wrong_id),
        Some(&etag),
    );
    assert_eq!(reply.status, 422, "{}", reply.body);
    assert_eq!(reply.json()["details"][0]["pointer"], "/id");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn device_type_put_replaces_a_type_and_revalidates_instances() {
    let h = Harness::new("type-put", "").await;
    let detail = h.get("/api/v1/config/device-types/bench").json();
    let mut device_type = detail["device_type"].clone();
    device_type["description"] = json!("bench type v2");

    let put = h.request(
        "PUT",
        "/api/v1/config/device-types/bench",
        Some(&device_type),
        Some(&h.etag),
    );
    assert_eq!(put.status, 200, "{}", put.body);
    let body = put.json();
    assert_eq!(body["device_type"]["description"], "bench type v2");
    let etag = body["etag"].as_str().unwrap().to_string();
    let reread = h.get("/api/v1/config/device-types/bench").json();
    assert_eq!(reread["device_type"]["description"], "bench type v2");

    let mut wrong_id = device_type.clone();
    wrong_id["id"] = json!("other");
    let reply = h.request(
        "PUT",
        "/api/v1/config/device-types/bench",
        Some(&wrong_id),
        Some(&etag),
    );
    assert_eq!(reply.status, 422, "{}", reply.body);
    assert_eq!(reply.json()["details"][0]["pointer"], "/id");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn duplicate_overlap_bind_and_lifecycle_errors_are_typed() {
    let h = Harness::new("conflicts", "").await;
    let etag = h.etag.clone();

    let duplicate_type = h.request(
        "POST",
        "/api/v1/config/device-types",
        Some(&json!({ "id": "bench", "variables": [] })),
        Some(&etag),
    );
    assert_eq!(duplicate_type.status, 409, "{}", duplicate_type.body);
    assert_eq!(duplicate_type.json()["code"], "duplicate_id");

    let duplicate_device = h.request(
        "POST",
        "/api/v1/config/devices",
        Some(&json!({ "id": "dev1", "type": "bench" })),
        Some(&etag),
    );
    assert_eq!(duplicate_device.status, 409, "{}", duplicate_device.body);
    assert_eq!(duplicate_device.json()["code"], "duplicate_id");

    let duplicate_driver = h.request(
        "POST",
        "/api/v1/config/drivers",
        Some(&json!({ "id": "mb1", "protocol": "modbus" })),
        Some(&etag),
    );
    assert_eq!(duplicate_driver.status, 409, "{}", duplicate_driver.body);
    assert_eq!(duplicate_driver.json()["code"], "duplicate_id");

    let overlap = h.request(
        "POST",
        "/api/v1/config/drivers",
        Some(&json!({
            "id": "mb_overlap", "protocol": "modbus",
            "bind": "127.0.0.1:0", "devices": ["dev1"]
        })),
        Some(&etag),
    );
    assert_eq!(overlap.status, 409, "{}", overlap.body);
    assert_eq!(overlap.json()["code"], "overlap_conflict");

    let bad_bind = h.request(
        "POST",
        "/api/v1/config/drivers",
        Some(&json!({
            "id": "mb_bad_bind", "protocol": "modbus", "enabled": false,
            "bind": "not-a-host-port", "devices": ["dev1"]
        })),
        Some(&etag),
    );
    assert_eq!(bad_bind.status, 422, "{}", bad_bind.body);
    assert_eq!(bad_bind.json()["code"], "invalid_bind");

    let bad_transport = h.request(
        "POST",
        "/api/v1/config/drivers",
        Some(&json!({
            "id": "mb_bad_transport", "protocol": "modbus", "enabled": false,
            "options": { "transport": "bogus" }, "devices": ["dev1"]
        })),
        Some(&etag),
    );
    assert_eq!(bad_transport.status, 422, "{}", bad_transport.body);
    assert_eq!(bad_transport.json()["code"], "invalid_transport");

    // Runtime lifecycle: a second stop finds the instance already stopped.
    let stop = h.request("POST", "/api/v1/drivers/mb1/stop", None, None);
    assert_eq!(stop.status, 200, "{}", stop.body);
    let stop_again = h.request("POST", "/api/v1/drivers/mb1/stop", None, None);
    assert_eq!(stop_again.status, 409, "{}", stop_again.body);
    assert_eq!(stop_again.json()["code"], "driver_state_conflict");

    // Nothing above may bump the configuration generation.
    assert_eq!(h.manager.lock().unwrap().model_version(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn copy_script_conflicts_and_reports_shared_overwrite() {
    let h = Harness::new("script-conflict", "").await;
    fs::write(
        h.dir.join("scripts/shared.lua"),
        "function on_tick(ctx, dt)\n  ctx:set('value', 3)\nend\n",
    )
    .unwrap();
    let mut etag = h.etag.clone();

    let other = h.request(
        "POST",
        "/api/v1/config/devices",
        Some(&json!({
            "id": "dev_other", "type": "bench", "script": "shared.lua",
            "bindings": { "modbus": { "unit_id": 2 } }
        })),
        Some(&etag),
    );
    assert_eq!(other.status, 201, "{}", other.body);
    etag = other.json()["etag"].as_str().unwrap().to_string();

    let existing = h.request(
        "POST",
        "/api/v1/config/devices",
        Some(&json!({ "id": "shared", "type": "bench", "copy_script": true })),
        Some(&etag),
    );
    assert_eq!(existing.status, 409, "{}", existing.body);
    assert_eq!(existing.json()["code"], "script_exists");

    let overwritten = h.request(
        "POST",
        "/api/v1/config/devices",
        Some(&json!({
            "id": "shared", "type": "bench",
            "copy_script": true, "overwrite_script": true
        })),
        Some(&etag),
    );
    assert_eq!(overwritten.status, 201, "{}", overwritten.body);
    let body = overwritten.json();
    let warning = body["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|warning| warning["code"] == "shared_script_overwritten")
        .expect("shared overwrite warning is reported");
    assert!(warning["used_by_devices"]
        .as_array()
        .unwrap()
        .iter()
        .any(|device| device == "dev_other"));
    etag = body["etag"].as_str().unwrap().to_string();

    let orphan_overwrite = h.request(
        "POST",
        "/api/v1/config/devices",
        Some(&json!({
            "id": "shared2", "type": "bench", "overwrite_script": true
        })),
        Some(&etag),
    );
    assert_eq!(orphan_overwrite.status, 422, "{}", orphan_overwrite.body);
    assert_eq!(orphan_overwrite.json()["code"], "validation_error");
    assert_eq!(
        orphan_overwrite.json()["details"][0]["pointer"],
        "/overwrite_script"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mapping_to_a_disabled_device_is_reported_in_resolved() {
    let extra = r#"  s7_contract:
    protocol: s7
    enabled: false
    filter: { types: [bench] }
    options:
      mappings:
        - { point: dev1.setpoint, area: db, db: 1, byte: 2, type: u16 }
"#;
    let h = Harness::new("mapping-disabled", extra).await;

    let disable = h.request(
        "PATCH",
        "/api/v1/config/devices/dev1",
        Some(&json!({ "enabled": false })),
        Some(&h.etag),
    );
    assert_eq!(disable.status, 200, "{}", disable.body);
    let etag = disable.json()["etag"].as_str().unwrap().to_string();

    let resolved = h.get("/api/v1/config/drivers/s7_contract").json();
    assert!(resolved["resolved"]["projected_points"]
        .as_array()
        .unwrap()
        .is_empty());
    assert!(resolved["resolved"]["projected_devices"]
        .as_array()
        .unwrap()
        .is_empty());
    let warning = resolved["resolved"]["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|warning| warning["code"] == "mapping_device_disabled")
        .expect("disabled mapping warning is reported");
    assert!(warning["pointer"]
        .as_str()
        .unwrap()
        .contains("/options/mappings/0"));

    let enable = h.request(
        "PATCH",
        "/api/v1/config/devices/dev1",
        Some(&json!({ "enabled": true })),
        Some(&etag),
    );
    assert_eq!(enable.status, 200, "{}", enable.body);
    let resolved = h.get("/api/v1/config/drivers/s7_contract").json();
    assert!(resolved["resolved"]["warnings"]
        .as_array()
        .unwrap()
        .is_empty());
    assert_eq!(
        resolved["resolved"]["projected_points"][0]["point"],
        "dev1.setpoint"
    );
}
