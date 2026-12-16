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
    assert!(!detail.json()["effective_variables"]
        .as_array()
        .unwrap()
        .is_empty());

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

    let disable = h.request(
        "PATCH",
        "/api/v1/config/drivers/mb1",
        Some(&json!({ "enabled": false })),
        Some(&etag),
    );
    assert_eq!(disable.status, 200, "{}", disable.body);
    etag = disable.json()["etag"].as_str().unwrap().to_string();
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
