//! T6.11 / T6.11a: OPC UA endpoint security and subscriptions.
//!
//! Three things are pinned here that the v2 OPC UA face previously could not
//! do at all (it hardcoded `None` + anonymous):
//!
//!   * the endpoint matrix a client sees from `GetEndpoints` follows the
//!     configured policies, and `anonymous: false` really removes the anonymous
//!     token from what is advertised;
//!   * a secured session actually works - and a wrong password does not leave a
//!     client able to read values, rather than merely logging an error;
//!   * subscriptions deliver model changes, so a collector need not poll.
//!
//! Certificates: both sides use async-opcua's generated self-signed sample
//! pairs and the fixture sets `trust_client_certs: true` on the server, a knob
//! that exists precisely for test/dev use. No key material is written into the
//! repository.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use opcua_client::{ClientBuilder, DataChangeCallback, IdentityToken, MonitoredItem};
use opcua_types::{
    AttributeId, DataValue as UaDataValue, EndpointDescription, MessageSecurityMode,
    MonitoringMode, MonitoringParameters, NodeId, ReadValueId, StatusCode, TimestampsToReturn,
    UserTokenPolicy, UserTokenType, Variant, WriteValue,
};
use sim_core::model::Model;
use sim_core::value::Value;
use simulator::driver::{DriverCtx, ProtocolDriver};
use simulator::driver_opcua::OpcuaServer;
use simulator::SimulationHandle;

const NAMESPACE: &str = "urn:simulator-v2:model";
const NONE_URI: &str = "http://opcfoundation.org/UA/SecurityPolicy#None";
const SHA256_URI: &str = "http://opcfoundation.org/UA/SecurityPolicy#Basic256Sha256";

static COUNTER: AtomicUsize = AtomicUsize::new(0);

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "simulator-v2-opcua-sec-{tag}-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_project(dir: &Path, options: &str) -> PathBuf {
    fs::write(
        dir.join("bench.lua"),
        "function on_tick(ctx, dt)\n  ctx:set(\"level\", 3.5)\nend\n",
    )
    .unwrap();
    let body = format!(
        r#"
version: 1
plant: {{ id: opcua-sec }}
simulation: {{ tick_ms: 20, clock: real, epoch_ms: 0 }}
scripts_root: "."
rest: {{ enabled: false }}
device_types:
  bench:
    default_script: bench.lua
    variables:
      - {{ id: level, type: f32, kind: measurement, access: R, owner: script, default: 0 }}
      - {{ id: wave, type: f32, kind: measurement, access: R, owner: source, default: 50,
          source: {{ sine: {{ amplitude: 5, period_s: 0.2, offset: 50 }} }} }}
      - {{ id: setpoint, type: f32, kind: control, access: RW, owner: client, default: 1 }}
devices:
  - {{ id: dev1, type: bench }}
drivers:
  ua1:
    protocol: opcua
    bind: "127.0.0.1:0"
    devices: [dev1]
    options: {{ {options} }}
"#
    );
    fs::write(dir.join("plant.yaml"), body).unwrap();
    dir.join("plant.yaml")
}

struct Harness {
    dir: PathBuf,
    simulation: SimulationHandle,
    server: OpcuaServer,
    url: String,
}

impl Harness {
    fn new(tag: &str, options: &str) -> Self {
        let dir = temp_dir(tag);
        let path = write_project(&dir, options);
        let model = Arc::new(
            Model::load(&path)
                .unwrap_or_else(|error| panic!("fixture must load ({options:?}): {error}")),
        );
        let simulation = SimulationHandle::new(model.clone()).unwrap();
        let mut server = OpcuaServer::bind(&model, "ua1")
            .unwrap_or_else(|error| panic!("opcua bind ({options:?}): {error}"));
        let url = format!("opc.tcp://{}", server.bind_addr());
        server
            .start(DriverCtx {
                state: simulation.state(),
            })
            .unwrap();
        // One loop turn before the listener accepts.
        std::thread::sleep(Duration::from_millis(300));
        Self {
            dir,
            simulation,
            server,
            url,
        }
    }
}

impl Harness {
    /// The `own/cert.der` + `private/private.pem` this instance generated.
    ///
    /// Found by scanning this process's pki directories rather than by
    /// reconstructing the name, so the test does not have to mirror the driver's
    /// instance-numbering scheme (which is exactly what D74 changed).
    fn own_keypair(&self) -> Option<(PathBuf, PathBuf)> {
        let pki = self.server.pki_dir();
        let cert = pki.join("own").join("cert.der");
        let key = pki.join("private").join("private.pem");
        (cert.exists() && key.exists()).then_some((cert, key))
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        let _ = self.server.stop();
        self.simulation.stop();
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// Client with its own PKI dir and a generated sample keypair, so a secured
/// handshake has something to present.
fn client(tag: &str) -> opcua_client::Client {
    let pki = temp_dir(&format!("{tag}-pki"));
    ClientBuilder::new()
        .application_name(format!("simulator-v2-sec-{tag}"))
        .application_uri(format!("urn:simulator-v2:sec:{tag}"))
        .product_uri("urn:simulator-v2:sec-test")
        .create_sample_keypair(true)
        .trust_server_certs(true)
        .verify_server_certs(false)
        .pki_dir(pki)
        .client()
        .expect("build opcua client")
}

fn endpoint(url: &str, policy_uri: &str, mode: MessageSecurityMode) -> EndpointDescription {
    (
        url,
        policy_uri,
        mode,
        // The token policy in this tuple is a placeholder: the client picks the
        // matching id from what the SERVER advertised, based on IdentityToken.
        UserTokenPolicy::anonymous(),
    )
        .into()
}

/// Connect and wait until the session is actually usable.
async fn open(
    client: &mut opcua_client::Client,
    endpoint: EndpointDescription,
    identity: IdentityToken,
) -> (
    Arc<opcua_client::Session>,
    tokio::task::JoinHandle<StatusCode>,
) {
    let (session, event_loop) = client
        .connect_to_matching_endpoint(endpoint, identity)
        .await
        .expect("connect");
    let handle = event_loop.spawn();
    let connected = tokio::time::timeout(Duration::from_secs(20), session.wait_for_connection())
        .await
        .expect("timed out waiting for the session to connect");
    assert!(connected, "session never reached the Connected state");
    (session, handle)
}

async fn namespace(session: &opcua_client::Session) -> u16 {
    session
        .read_namespace_array()
        .await
        .expect("read namespace array")
        .get_index(NAMESPACE)
        .expect("simulator namespace must be present")
}

/// What the subscription callback recorded: which monitored item (by client
/// handle, resolved to a name) reported which float.
type Samples = Arc<Mutex<Vec<(String, Option<f32>)>>>;

fn read_value(node_id: NodeId) -> ReadValueId {
    ReadValueId {
        node_id,
        attribute_id: AttributeId::Value as u32,
        index_range: Default::default(),
        data_encoding: Default::default(),
    }
}

/// True when a read result carries a usable Good value. "Refused" is expressed
/// as *cannot read the model* rather than *the API returned Err*, because
/// async-opcua can hand back a session object whose activation failed.
fn serves_good(result: &Result<Vec<UaDataValue>, opcua_types::Error>) -> bool {
    result.as_ref().is_ok_and(|values| {
        values
            .first()
            .is_some_and(|value| value.status.is_none() || value.status == Some(StatusCode::Good))
    })
}

/// `security_policies` drives what `GetEndpoints` advertises, and
/// `anonymous: false` must remove the anonymous token from every endpoint.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn endpoints_follow_the_configured_policy_matrix() {
    let harness = Harness::new(
        "matrix",
        "security_policies: [none, basic256sha256], anonymous: false, \
         users: [{ username: admin, password: secret }], trust_client_certs: true",
    );
    let disco = client("disco");
    let endpoints = disco
        .get_server_endpoints_from_url(harness.url.as_str())
        .await
        .expect("GetEndpoints");

    let uris: Vec<&str> = endpoints
        .iter()
        .map(|entry| entry.security_policy_uri.as_ref())
        .collect();
    assert!(
        uris.contains(&NONE_URI),
        "configured none endpoint missing: {uris:?}"
    );
    let secured: Vec<&EndpointDescription> = endpoints
        .iter()
        .filter(|entry| entry.security_policy_uri.as_ref() == SHA256_URI)
        .collect();
    assert!(
        !secured.is_empty(),
        "no Basic256Sha256 endpoint advertised: {uris:?}"
    );
    for entry in &secured {
        assert_eq!(
            entry.security_mode,
            MessageSecurityMode::SignAndEncrypt,
            "a secured policy must mean SignAndEncrypt"
        );
    }
    // anonymous:false applies to the identity tokens of every endpoint.
    for entry in &endpoints {
        let tokens = entry
            .user_identity_tokens
            .as_ref()
            .unwrap_or_else(|| panic!("{} must advertise token policies", entry.endpoint_url));
        assert!(
            tokens
                .iter()
                .any(|t| t.token_type == UserTokenType::UserName),
            "username token missing on {}: {tokens:?}",
            entry.endpoint_url
        );
        assert!(
            !tokens
                .iter()
                .any(|t| t.token_type == UserTokenType::Anonymous),
            "anonymous advertised although anonymous: false on {}: {tokens:?}",
            entry.endpoint_url
        );
    }
    // Only the two configured policies may show up: an endpoint list built from
    // something other than the config would surface here.
    let unique: BTreeSet<&str> = uris.iter().copied().collect();
    assert_eq!(
        unique.len(),
        2,
        "expected exactly none + Basic256Sha256, got {uris:?}"
    );
}

/// A wrong password must never leave the client able to read the model.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wrong_password_cannot_read_over_the_encrypted_channel() {
    let harness = Harness::new(
        "badpass",
        "security_policies: [basic256sha256], anonymous: false, \
         users: [{ username: admin, password: secret }], trust_client_certs: true",
    );
    let mut bad = client("badpass");
    let attempt = tokio::time::timeout(
        Duration::from_secs(20),
        bad.connect_to_matching_endpoint(
            endpoint(
                &harness.url,
                SHA256_URI,
                MessageSecurityMode::SignAndEncrypt,
            ),
            IdentityToken::new_user_name("admin", "wrong-password"),
        ),
    )
    .await;

    // Two legitimate shapes of refusal: the connect itself fails, or a session
    // object comes back that cannot activate. Only the second needs probing.
    match attempt {
        Err(_) => {}
        Ok(Err(_)) => {}
        Ok(Ok((session, event_loop))) => {
            let handle = event_loop.spawn();
            let result = tokio::time::timeout(
                Duration::from_secs(8),
                session.read(
                    &[read_value(NodeId::new(2, "Devices/dev1/level"))],
                    TimestampsToReturn::Both,
                    0.0,
                ),
            )
            .await;
            let usable = matches!(&result, Ok(inner) if serves_good(inner));
            handle.abort();
            assert!(
                !usable,
                "a wrong password produced a session that serves model values"
            );
        }
    }

    // And the right password still works on the very same server, so the
    // refusal above cannot be explained by a broken fixture.
    let mut good = client("badpass-good");
    let (session, handle) = open(
        &mut good,
        endpoint(
            &harness.url,
            SHA256_URI,
            MessageSecurityMode::SignAndEncrypt,
        ),
        IdentityToken::new_user_name("admin", "secret"),
    )
    .await;
    let ns = namespace(&session).await;
    let values = session
        .read(
            &[read_value(NodeId::new(ns, "Devices/dev1/level"))],
            TimestampsToReturn::Both,
            0.0,
        )
        .await
        .expect("correct password must read");
    assert!(
        matches!(&values[0].value, Some(Variant::Float(v)) if (*v - 3.5).abs() < 0.001),
        "sanity: got {:?}",
        values[0]
    );
    handle.abort();
}

/// The point of the feature: a real client over a real encrypted channel reads
/// the same truth as every other face and writes through the unified path.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn encrypted_session_reads_and_writes_the_model() {
    let harness = Harness::new(
        "goodpass",
        "security_policies: [basic256sha256], anonymous: false, \
         users: [{ username: admin, password: secret }], trust_client_certs: true",
    );
    let mut good = client("goodpass");
    let (session, handle) = open(
        &mut good,
        endpoint(
            &harness.url,
            SHA256_URI,
            MessageSecurityMode::SignAndEncrypt,
        ),
        IdentityToken::new_user_name("admin", "secret"),
    )
    .await;
    let ns = namespace(&session).await;

    // The script writes 3.5 into `level` on every tick.
    let values = session
        .read(
            &[read_value(NodeId::new(ns, "Devices/dev1/level"))],
            TimestampsToReturn::Both,
            0.0,
        )
        .await
        .expect("read over the encrypted channel");
    assert!(
        matches!(&values[0].value, Some(Variant::Float(v)) if (*v - 3.5).abs() < 0.001),
        "encrypted read must see the model value, got {:?}",
        values[0]
    );
    // Good quality is carried as an *absent* status (the OPC UA convention the
    // rest of this driver follows), so assert it is not degraded rather than
    // demanding an explicit Good.
    assert!(
        values[0].status.is_none() || values[0].status == Some(StatusCode::Good),
        "a good value must not come back degraded over a secure channel: {:?}",
        values[0].status
    );

    // A write lands on the shared truth, not on a server-side copy.
    let written = session
        .write(&[WriteValue {
            node_id: NodeId::new(ns, "Devices/dev1/setpoint"),
            attribute_id: AttributeId::Value as u32,
            index_range: Default::default(),
            value: UaDataValue::new_now(Variant::Float(42.25)),
        }])
        .await
        .expect("write over the encrypted channel");
    assert_eq!(written, vec![StatusCode::Good]);
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(
        harness
            .simulation
            .state()
            .value("dev1", "setpoint")
            .map(|value| value.value),
        Some(Value::Float(42.25)),
        "an encrypted write must reach the model through the unified path"
    );
    handle.abort();
}

/// Default posture is strict: without `trust_client_certs: true` the server does
/// not accept an unseeded client certificate. Without this case the option
/// could be silently ignored and every test above would still pass.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn untrusted_client_certificate_is_refused_by_default() {
    let harness = Harness::new(
        "strict",
        "security_policies: [basic256sha256], anonymous: false, \
         users: [{ username: admin, password: secret }]",
    );
    let mut strict = client("strict");
    let outcome = tokio::time::timeout(
        Duration::from_secs(20),
        strict.connect_to_matching_endpoint(
            endpoint(
                &harness.url,
                SHA256_URI,
                MessageSecurityMode::SignAndEncrypt,
            ),
            IdentityToken::new_user_name("admin", "secret"),
        ),
    )
    .await;
    let refused = match outcome {
        // Refused at handshake, or refused later inside activation: both mean
        // the untrusted certificate did not buy a usable secure channel.
        Err(_) | Ok(Err(_)) => true,
        Ok(Ok((session, event_loop))) => {
            let handle = event_loop.spawn();
            let read = tokio::time::timeout(
                Duration::from_secs(8),
                session.read(
                    &[read_value(NodeId::new(2, "Devices/dev1/level"))],
                    TimestampsToReturn::Both,
                    0.0,
                ),
            )
            .await;
            let usable = matches!(&read, Ok(inner) if serves_good(inner));
            handle.abort();
            !usable
        }
    };
    assert!(
        refused,
        "a client certificate the server was never told to trust obtained a \
         working secured session: the trust_client_certs default is meaningless"
    );
}

/// A read of a node the model does not serve must name the gap rather than hand
/// back a stale or default value.
///
/// Scope note, learned by mutation rather than assumed: this status comes from
/// the address-space lookup in async-opcua's memory node manager, NOT from the
/// driver's read callback - the callback is never consulted for a node that was
/// never registered. Making the callback return a Good default for a missing
/// point therefore does not change this result (verified).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn missing_node_reads_report_bad_node_id_unknown() {
    let harness = Harness::new("missing", "");
    let mut plain = client("missing");
    let (session, handle) = open(
        &mut plain,
        endpoint(&harness.url, NONE_URI, MessageSecurityMode::None),
        IdentityToken::Anonymous,
    )
    .await;
    let ns = namespace(&session).await;
    let values = session
        .read(
            &[read_value(NodeId::new(ns, "Devices/dev1/nope"))],
            TimestampsToReturn::Both,
            0.0,
        )
        .await
        .expect("a read of an absent node must answer, not hang");
    assert_eq!(
        values[0].status,
        Some(StatusCode::BadNodeIdUnknown),
        "an absent node must be named by status, not answered with a default"
    );
    assert!(
        values[0].value.is_none(),
        "an absent node must not carry a payload"
    );
    handle.abort();
}

/// Subscriptions stream model changes, so a collector need not poll.
///
/// This was previously untested on the v2 face. It works without new server
/// code because every variable is registered with a read callback, and
/// async-opcua's memory node manager installs an existing callback as the
/// monitored item's sampler — so the notification path reads the live model
/// rather than a cached attribute. Both directions are pinned: a source point
/// that keeps moving, and a client write surfacing on an otherwise static point.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn subscriptions_stream_model_changes_without_polling() {
    let harness = Harness::new("sub", "");
    let mut plain = client("sub");
    let (session, handle) = open(
        &mut plain,
        endpoint(&harness.url, NONE_URI, MessageSecurityMode::None),
        IdentityToken::Anonymous,
    )
    .await;
    let ns = namespace(&session).await;

    let samples: Samples = Arc::new(Mutex::new(Vec::new()));
    let sink = samples.clone();
    let subscription = session
        .create_subscription(
            Duration::from_millis(100),
            100,
            10,
            0,
            0,
            true,
            DataChangeCallback::new(move |value: UaDataValue, item: &MonitoredItem| {
                // Key on the client handle the item was created with, so the
                // assertion does not depend on how a NodeId stores its string.
                let node = match item.client_handle() {
                    1 => "wave".to_string(),
                    2 => "setpoint".to_string(),
                    other => format!("unknown({other})"),
                };
                let float = match &value.value {
                    Some(Variant::Float(v)) => Some(*v),
                    _ => None,
                };
                sink.lock().unwrap().push((node, float));
            }),
        )
        .await
        .expect("create_subscription");

    let monitored = |name: &str, client_handle: u32| opcua_types::MonitoredItemCreateRequest {
        item_to_monitor: read_value(NodeId::new(ns, name)),
        monitoring_mode: MonitoringMode::Reporting,
        requested_parameters: MonitoringParameters {
            client_handle,
            sampling_interval: 100.0,
            queue_size: 10,
            discard_oldest: true,
            filter: Default::default(),
        },
    };
    let created = session
        .create_monitored_items(
            subscription,
            TimestampsToReturn::Both,
            vec![
                monitored("Devices/dev1/wave", 1),
                monitored("Devices/dev1/setpoint", 2),
            ],
        )
        .await
        .expect("create_monitored_items");
    for item in &created {
        assert_eq!(
            item.result.status_code,
            StatusCode::Good,
            "every monitored item must be accepted on a callback-backed node"
        );
    }

    // The initial values arrive at once, and they are the live model's values.
    tokio::time::sleep(Duration::from_millis(400)).await;
    {
        let seen = samples.lock().unwrap();
        assert!(
            seen.iter().any(|(node, _)| node == "wave"),
            "wave never reported: {seen:?}"
        );
        assert!(
            seen.iter()
                .any(|(node, value)| node == "setpoint" && *value == Some(1.0)),
            "initial setpoint value missing: {seen:?}"
        );
    }

    // A moving source point keeps producing samples. Without this the test
    // would pass on a single initial echo, which is not a subscription.
    tokio::time::sleep(Duration::from_millis(700)).await;
    let waves: Vec<f32> = samples
        .lock()
        .unwrap()
        .iter()
        .filter(|(node, _)| node == "wave")
        .filter_map(|(_, value)| *value)
        .collect();
    assert!(
        waves.len() >= 3,
        "expected several samples of a 0.2 s sine over ~1.1 s at 100 ms, got {waves:?}"
    );
    let distinct: BTreeSet<i32> = waves.iter().map(|v| (v * 100.0).round() as i32).collect();
    assert!(
        distinct.len() >= 2,
        "every sample identical, so the sampler is not re-reading the model: {waves:?}"
    );
    // The sine spans 45..55; a stale or zero default would show up here.
    assert!(
        waves.iter().all(|v| (44.0..=56.0).contains(v)),
        "sampled values outside the configured range: {waves:?}"
    );

    // A client write surfaces as a data-change notification on a static point.
    session
        .write(&[WriteValue {
            node_id: NodeId::new(ns, "Devices/dev1/setpoint"),
            attribute_id: AttributeId::Value as u32,
            index_range: Default::default(),
            value: UaDataValue::new_now(Variant::Float(7.5)),
        }])
        .await
        .expect("write setpoint");
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        let hit = samples
            .lock()
            .unwrap()
            .iter()
            .any(|(node, value)| node == "setpoint" && *value == Some(7.5));
        if hit {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the write never reached the subscription: {:?}",
            samples.lock().unwrap()
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    session
        .delete_subscriptions(&[subscription])
        .await
        .expect("delete_subscriptions");
    handle.abort();
}

/// An explicitly configured certificate pair must actually be the certificate
/// the server hands out — otherwise the option is only existence-checked and then
/// ignored. Compared black box: start one instance with the generated sample
/// pair, copy the files it wrote, start a second instance configured to use
/// them, and require both to advertise the same certificate bytes.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn configured_certificate_is_the_one_advertised() {
    let secured = "security_policies: [basic256sha256], anonymous: false, \
         users: [{ username: admin, password: secret }], trust_client_certs: true";
    let seed = Harness::new("certseed", secured);
    let advertised_seed = first_certificate(&seed).await;
    assert!(
        !advertised_seed.is_empty(),
        "the sample-keypair server must advertise a certificate"
    );

    // Adopt the seed instance's own generated pair through the explicit options.
    let source = seed
        .own_keypair()
        .expect("the seed instance must leave its generated pair on disk");
    let dir = temp_dir("certadopt");
    let cert = dir.join("adopted-cert.der");
    let key = dir.join("adopted-key.pem");
    fs::copy(&source.0, &cert).expect("copy certificate");
    fs::copy(&source.1, &key).expect("copy private key");

    let options = format!(
        "{secured}, certificate: \"{}\", private_key: \"{}\"",
        cert.display(),
        key.display()
    );
    let adopted = Harness::new("certadopt", &options);
    let advertised_adopted = first_certificate(&adopted).await;
    assert_eq!(
        advertised_adopted, advertised_seed,
        "the server advertised a certificate other than the configured pair"
    );

    // And the adopted instance still serves encrypted sessions end to end.
    let mut good = client("certadopt");
    let (session, handle) = open(
        &mut good,
        endpoint(
            &adopted.url,
            SHA256_URI,
            MessageSecurityMode::SignAndEncrypt,
        ),
        IdentityToken::new_user_name("admin", "secret"),
    )
    .await;
    let ns = namespace(&session).await;
    let values = session
        .read(
            &[read_value(NodeId::new(ns, "Devices/dev1/level"))],
            TimestampsToReturn::Both,
            0.0,
        )
        .await
        .expect("read over the configured-certificate channel");
    assert!(
        matches!(&values[0].value, Some(Variant::Float(v)) if (*v - 3.5).abs() < 0.001),
        "configured certificate must still serve the model: {:?}",
        values[0]
    );
    handle.abort();
    let _ = fs::remove_dir_all(dir);
}

/// The certificate the server advertises on its first secured endpoint, as base64
/// (async-opcua's `ByteString` exposes no byte slice, but encodes identically).
async fn first_certificate(harness: &Harness) -> String {
    let disco = client("cert-read");
    let endpoints = disco
        .get_server_endpoints_from_url(harness.url.as_str())
        .await
        .expect("GetEndpoints");
    let entry = endpoints
        .iter()
        .find(|entry| entry.security_policy_uri.as_ref() == SHA256_URI)
        .expect("a Basic256Sha256 endpoint must be advertised");
    entry.server_certificate.as_base64()
}

/// The unsafe or malformed combinations must fail `simulator check`, not start.
#[test]
fn unsafe_or_malformed_security_config_fails_check() {
    for (label, options, needle) in [
        (
            "credentials over an unsecured endpoint",
            "users: [{ username: admin, password: secret }]",
            "plaintext",
        ),
        (
            "no identity token at all",
            "security_policies: [basic256sha256]\n      anonymous: false",
            "no identity token",
        ),
        (
            "unknown policy name",
            "security_policies: [sha512]",
            "unknown OPC UA security policy",
        ),
        (
            "certificate without a key",
            "security_policies: [basic256sha256]\n      certificate: /tmp/sim-v2-absent.der",
            "must be set together",
        ),
        (
            "nonexistent certificate pair",
            "security_policies: [basic256sha256]\n      certificate: /tmp/sim-v2-absent.der\n      private_key: /tmp/sim-v2-absent.pem",
            "does not exist",
        ),
    ] {
        let dir = temp_dir(&format!("check-{label}"));
        let body = format!(
            r#"
version: 1
plant: {{ id: opcua-check }}
simulation: {{ tick_ms: 20, clock: virtual, epoch_ms: 0 }}
rest: {{ enabled: false }}
device_types:
  bench:
    variables:
      - {{ id: v, type: f32, kind: measurement, access: R, owner: source, default: 1,
          source: {{ constant: {{ value: 1 }} }} }}
devices:
  - {{ id: dev1, type: bench }}
drivers:
  ua1:
    protocol: opcua
    bind: "127.0.0.1:0"
    devices: [dev1]
    options:
      {options}
"#
        );
        let path = dir.join("plant.yaml");
        fs::write(&path, body).unwrap();
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_simulator"))
            .args(["check", path.to_str().unwrap()])
            .output()
            .expect("run simulator check");
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();
        let stdout = String::from_utf8_lossy(&output.stdout).to_string();
        assert!(
            !output.status.success(),
            "{label}: check must fail (stdout={stdout}, stderr={stderr})"
        );
        assert!(
            stderr.contains(needle),
            "{label}: expected {needle:?} in stderr, got {stderr}"
        );
        let _ = fs::remove_dir_all(dir);
    }
}
