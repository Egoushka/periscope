//! The device key of the Mac app (docs/specs/2026-12-24-device-key.md): pairing, the signed challenge, what a device may do.
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use futures_util::{SinkExt, StreamExt};
use periscope::adapter::Connector;
use periscope::auth::{Auth, ProxyConfig};
use periscope::devices::Devices;
use periscope::driver_seam::{ContextHost, DriverResult, InputEvent, PageDriver};
use periscope::manager::Manager;
use periscope::netpolicy::NetPolicy;
use periscope::profiles::{ProfileStore, generate_key};
use periscope::registry::{CostBook, Engine, Registry};
use periscope::routes::{AppState, router};
use periscope_driver::{Snapshot, StorageState};
use ring::rand::SystemRandom;
use sha2::{Digest, Sha256};
use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair};
use serde_json::{Value, json};
use tower::ServiceExt;

const OWNER: &str = "owner-token";
const AGENT: &str = "agent-token";
const SECRET: &str = "s3cret";
const ORIGIN: &str = "https://hub.example";

type Log = Arc<Mutex<Vec<String>>>;

struct FakePage(Log);

#[async_trait]
impl PageDriver for FakePage {
    async fn goto(&self, _: &str) -> DriverResult<()> {
        Ok(())
    }
    async fn back(&self) -> DriverResult<()> {
        Ok(())
    }
    async fn url(&self) -> DriverResult<String> {
        Ok("https://example.org/".into())
    }
    async fn snapshot(&self) -> DriverResult<Snapshot> {
        Ok(Snapshot::default())
    }
    async fn click(&self, _: &str, _: &periscope_driver::Seal) -> DriverResult<()> {
        Ok(())
    }
    async fn type_text(&self, _: &str, _: &periscope_driver::Seal, _: &str) -> DriverResult<()> {
        Ok(())
    }
    async fn select(&self, _: &str, _: &periscope_driver::Seal, _: &str) -> DriverResult<()> {
        Ok(())
    }
    async fn screenshot_png(&self) -> DriverResult<Vec<u8>> {
        Ok(vec![0x89, b'P', b'N', b'G'])
    }
    async fn js_exception_count(&self) -> DriverResult<u32> {
        Ok(0)
    }
    async fn close(&self) -> DriverResult<()> {
        Ok(())
    }
    async fn export_state(&self) -> DriverResult<StorageState> {
        Ok(StorageState {
            cookies: vec![],
            origins: vec![],
        })
    }
    async fn input(&self, e: &InputEvent) -> DriverResult<()> {
        self.0.lock().unwrap().push(format!("input {}", e.kind));
        Ok(())
    }
}

struct FakeHost(Log);

#[async_trait]
impl ContextHost for FakeHost {
    async fn new_page(&self, _: Option<&StorageState>, _: &NetPolicy) -> DriverResult<Box<dyn PageDriver>> {
        Ok(Box::new(FakePage(self.0.clone())))
    }
    async fn stats(&self) -> DriverResult<(Option<u64>, Option<u64>)> {
        Ok((Some(1 << 20), Some(1 << 30)))
    }
}

struct FakeConnector(Arc<FakeHost>);

#[async_trait]
impl Connector for FakeConnector {
    async fn host(&self, _: Engine) -> DriverResult<Arc<dyn ContextHost>> {
        Ok(self.0.clone())
    }
}

struct Rig {
    state: AppState,
    log: Log,
    dir: tempfile::TempDir,
}

fn auth(dir: &Path) -> Auth {
    Auth::new(Some(OWNER.into()), Some(AGENT.into()))
        .with_proxy(
            ProxyConfig::new("Remote-User", "yehor, anna", SECRET)
                .map(|p| p.with_admins("anna").with_owner("yehor")),
        )
        .with_public_url(Some("https://hub.example/"))
        .with_data_dir(dir)
}

fn rig() -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let log = Log::default();
    let mut vars = HashMap::new();
    vars.insert(
        "PERISCOPE_ENGINE_CHROMIUM".to_string(),
        "http://127.0.0.1:1".to_string(),
    );
    let manager = Manager::new(
        Arc::new(Registry::from_vars(&vars)),
        Arc::new(FakeConnector(Arc::new(FakeHost(log.clone())))),
        ProfileStore::new(dir.path(), Some(&generate_key())),
        CostBook::in_memory(),
        dir.path().to_path_buf(),
    );
    let state = AppState {
        manager: Arc::new(manager),
        auth: Arc::new(auth(dir.path())),
        wwwroot: dir.path().join("www"),
    };
    Rig { state, log, dir }
}

/// Who sends a request.
#[derive(Clone, Copy, Debug)]
enum As<'a> {
    Nobody,
    Bearer(&'a str),
    /// A person the sign-in proxy names, on a page of this hub.
    Person(&'a str),
}

async fn send(
    st: &AppState,
    who: As<'_>,
    method: &str,
    uri: &str,
    headers: &[(&str, &str)],
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut b = Request::builder()
        .method(method)
        .uri(uri)
        .header("host", "hub.example");
    match who {
        As::Nobody => {}
        As::Bearer(t) => b = b.header("authorization", format!("Bearer {t}")),
        As::Person(p) => {
            b = b
                .header("remote-user", p)
                .header("x-periscope-proxy-secret", SECRET)
                .header("origin", ORIGIN)
        }
    }
    for (k, v) in headers {
        b = b.header(*k, *v);
    }
    let req = match body {
        Some(v) => b
            .header("content-type", "application/json")
            .body(Body::from(v.to_string()))
            .unwrap(),
        None => b.body(Body::empty()).unwrap(),
    };
    let resp = router(st.clone()).oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

struct Key(EcdsaKeyPair);

impl Key {
    fn new() -> Self {
        let rng = SystemRandom::new();
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng).unwrap();
        Key(EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, pkcs8.as_ref(), &rng).unwrap())
    }
    fn public(&self) -> String {
        B64.encode(self.0.public_key().as_ref())
    }
    fn sign(&self, message: &str) -> String {
        B64.encode(self.0.sign(&SystemRandom::new(), message.as_bytes()).unwrap())
    }
}

fn pairing_body(key: &Key, name: &str) -> Value {
    json!({"name": name, "publicKey": key.public()})
}

async fn ask_to_pair(st: &AppState, key: &Key) -> String {
    let (s, v) = send(
        st,
        As::Nobody,
        "POST",
        "/api/devices/pairings",
        &[],
        Some(pairing_body(key, "Test Mac")),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    v["id"].as_str().unwrap().to_string()
}

async fn pairing_status(st: &AppState, key: &Key, origin: &str, id: &str) -> (StatusCode, Value) {
    let proof = key.sign(&format!("periscope-device-pairing\n{origin}\n{id}"));
    send(
        st,
        As::Nobody,
        "GET",
        &format!("/api/devices/pairings/{id}"),
        &[("x-periscope-device-proof", &proof)],
        None,
    )
    .await
}

/// Pairs `key` with the person the proxy names; returns the device id.
async fn pair(st: &AppState, key: &Key, person: &str) -> String {
    let id = ask_to_pair(st, key).await;
    let (s, v) = send(
        st,
        As::Person(person),
        "POST",
        &format!("/api/devices/pairings/{id}/accept"),
        &[],
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    v["deviceId"].as_str().unwrap().to_string()
}

async fn challenge(st: &AppState, device: &str) -> (StatusCode, String) {
    let (s, v) = send(
        st,
        As::Nobody,
        "POST",
        &format!("/api/devices/{device}/challenge"),
        &[],
        None,
    )
    .await;
    (s, v["challenge"].as_str().unwrap_or_default().to_string())
}

fn signin_message(origin: &str, device: &str, challenge: &str) -> String {
    format!("periscope-device-signin\n{origin}\n{device}\n{challenge}")
}

async fn answer(st: &AppState, device: &str, challenge: &str, signature: &str) -> (StatusCode, Value) {
    send(
        st,
        As::Nobody,
        "POST",
        &format!("/api/devices/{device}/signin"),
        &[],
        Some(json!({"challenge": challenge, "signature": signature})),
    )
    .await
}

async fn sign_in(st: &AppState, key: &Key, device: &str) -> String {
    let (s, c) = challenge(st, device).await;
    assert_eq!(s, StatusCode::OK);
    let (s, v) = answer(st, device, &c, &key.sign(&signin_message(ORIGIN, device, &c))).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    v["token"].as_str().unwrap().to_string()
}

/// Opens a tab of the built-in person.
async fn open_tab(st: &AppState) -> String {
    let (s, v) = send(
        st,
        As::Bearer(OWNER),
        "POST",
        "/api/sessions",
        &[],
        Some(json!({"engine": "chromium", "policy": "read", "purpose": "test"})),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    v["id"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn a_paired_device_signs_in_with_its_key() {
    let r = rig();
    let key = Key::new();
    let (s, v) = send(&r.state, As::Nobody, "POST", "/api/devices/pairings", &[], Some(pairing_body(&key, "Test Mac"))).await;
    assert_eq!((s, v["origin"].as_str()), (StatusCode::OK, Some(ORIGIN)));
    let pairing = v["id"].as_str().unwrap().to_string();
    let (s, v) = pairing_status(&r.state, &key, ORIGIN, &pairing).await;
    assert_eq!((s, v["state"].as_str()), (StatusCode::OK, Some("waiting")));

    let (s, list) = send(&r.state, As::Person("yehor"), "GET", "/api/devices/pairings", &[], None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(list[0]["id"], pairing.as_str());
    assert_eq!(list[0]["name"], "Test Mac");
    assert_eq!(list[0]["code"], code_of(&key).as_str());

    let (s, v) = send(
        &r.state,
        As::Person("yehor"),
        "POST",
        &format!("/api/devices/pairings/{pairing}/accept"),
        &[],
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let device = v["deviceId"].as_str().unwrap().to_string();
    let (s, v) = pairing_status(&r.state, &key, ORIGIN, &pairing).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["state"], "accepted");
    assert_eq!(v["deviceId"], device.as_str());

    let token = sign_in(&r.state, &key, &device).await;
    let (s, me) = send(&r.state, As::Bearer(&token), "GET", "/api/me", &[], None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(me["tier"], "device");
    // The proxy user named as the hub's owner is the built-in person.
    assert_eq!(me["person"], "owner");
    // Nothing is waiting any more.
    let (_, list) = send(&r.state, As::Person("yehor"), "GET", "/api/devices/pairings", &[], None).await;
    assert_eq!(list, json!([]));
}

#[tokio::test]
async fn only_the_holder_of_the_key_reads_a_pairing() {
    let r = rig();
    let key = Key::new();
    let id = ask_to_pair(&r.state, &key).await;
    let uri = format!("/api/devices/pairings/{id}");
    for headers in [vec![], vec![("x-periscope-device-proof", "not base64 !")]] {
        let (s, _) = send(&r.state, As::Nobody, "GET", &uri, &headers, None).await;
        assert_eq!(s, StatusCode::NOT_FOUND);
    }
    let (s, _) = pairing_status(&r.state, &Key::new(), ORIGIN, &id).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _) = pairing_status(&r.state, &key, "https://evil.example", &id).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_bad_signature_or_challenge_is_refused() {
    let r = rig();
    let (key, other) = (Key::new(), Key::new());
    let device = pair(&r.state, &key, "yehor").await;
    let second = pair(&r.state, &other, "yehor").await;

    // Another key.
    let (_, c) = challenge(&r.state, &device).await;
    let (s, _) = answer(&r.state, &device, &c, &other.sign(&signin_message(ORIGIN, &device, &c))).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED, "wrong signature");
    // That attempt used the challenge up.
    let (s, _) = answer(&r.state, &device, &c, &key.sign(&signin_message(ORIGIN, &device, &c))).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED, "used challenge");

    // A good one works once only.
    let (_, c) = challenge(&r.state, &device).await;
    let sig = key.sign(&signin_message(ORIGIN, &device, &c));
    assert_eq!(answer(&r.state, &device, &c, &sig).await.0, StatusCode::OK);
    assert_eq!(answer(&r.state, &device, &c, &sig).await.0, StatusCode::UNAUTHORIZED, "replay");

    // A challenge of another device.
    let (_, c) = challenge(&r.state, &second).await;
    let (s, _) = answer(&r.state, &device, &c, &key.sign(&signin_message(ORIGIN, &device, &c))).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED, "another device's challenge");

    // A signature for another origin: what a relaying server would get.
    let (_, c) = challenge(&r.state, &device).await;
    let sig = key.sign(&signin_message("https://evil.example", &device, &c));
    assert_eq!(answer(&r.state, &device, &c, &sig).await.0, StatusCode::UNAUTHORIZED, "other origin");

    // A challenge the hub never made, and a device it does not know.
    let made_up = B64.encode([7u8; 32]);
    let sig = key.sign(&signin_message(ORIGIN, &device, &made_up));
    assert_eq!(answer(&r.state, &device, &made_up, &sig).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(challenge(&r.state, "0000").await.0, StatusCode::NOT_FOUND);
}

#[tokio::test(start_paused = true)]
async fn challenges_pairings_and_sign_ins_run_out() {
    let r = rig();
    let key = Key::new();
    let device = pair(&r.state, &key, "yehor").await;

    let (_, c) = challenge(&r.state, &device).await;
    tokio::time::advance(Duration::from_secs(61)).await;
    let (s, _) = answer(&r.state, &device, &c, &key.sign(&signin_message(ORIGIN, &device, &c))).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED, "old challenge");

    let token = sign_in(&r.state, &key, &device).await;
    let me = || async { send(&r.state, As::Bearer(&token), "GET", "/api/me", &[], None).await.0 };
    tokio::time::advance(Duration::from_secs(14 * 60)).await;
    assert_eq!(me().await, StatusCode::OK);
    tokio::time::advance(Duration::from_secs(2 * 60)).await;
    assert_eq!(me().await, StatusCode::UNAUTHORIZED, "old sign-in");

    let waiting = Key::new();
    let id = ask_to_pair(&r.state, &waiting).await;
    tokio::time::advance(Duration::from_secs(5 * 60 + 1)).await;
    let (s, _) = pairing_status(&r.state, &waiting, ORIGIN, &id).await;
    assert_eq!(s, StatusCode::NOT_FOUND, "old pairing");
    let (s, _) = send(
        &r.state,
        As::Person("yehor"),
        "POST",
        &format!("/api/devices/pairings/{id}/accept"),
        &[],
        None,
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

#[tokio::test(start_paused = true)]
async fn pairing_requests_are_checked_and_limited() {
    let r = rig();
    let key = Key::new();
    let ask = |body: Value| {
        let st = r.state.clone();
        async move { send(&st, As::Nobody, "POST", "/api/devices/pairings", &[], Some(body)).await.0 }
    };
    let good = pairing_body(&key, "Test Mac");
    for (field, value) in [
        ("name", json!("")),
        ("name", json!("x".repeat(65))),
        ("name", json!("Mac\nSafe")),
        ("name", json!("Mac\u{202e}caM")),
        ("publicKey", json!("AAAA")),
        ("publicKey", json!("not base64 !")),
        ("publicKey", json!(B64.encode([2u8; 33]))),
    ] {
        let mut body = good.clone();
        body[field] = value.clone();
        assert_eq!(ask(body).await, StatusCode::BAD_REQUEST, "{field} {value}");
    }

    assert_eq!(ask(good.clone()).await, StatusCode::OK);
    for _ in 0..4 {
        assert_eq!(ask(pairing_body(&Key::new(), "Mac")).await, StatusCode::OK);
    }
    assert_eq!(
        ask(pairing_body(&Key::new(), "Mac")).await,
        StatusCode::TOO_MANY_REQUESTS,
        "at most five wait"
    );
    tokio::time::advance(Duration::from_secs(5 * 60 + 1)).await;
    assert_eq!(ask(pairing_body(&Key::new(), "Mac")).await, StatusCode::OK);
}

#[tokio::test]
async fn challenge_requests_are_limited_per_device() {
    let r = rig();
    let (key, other) = (Key::new(), Key::new());
    let device = pair(&r.state, &key, "yehor").await;
    let second = pair(&r.state, &other, "yehor").await;
    let mut refused = false;
    for _ in 0..100 {
        match challenge(&r.state, &device).await.0 {
            StatusCode::OK => {}
            StatusCode::TOO_MANY_REQUESTS => {
                refused = true;
                break;
            }
            s => panic!("{s}"),
        }
    }
    assert!(refused);
    assert_eq!(challenge(&r.state, &second).await.0, StatusCode::OK);
}

#[tokio::test]
async fn only_a_signed_in_person_manages_devices() {
    let r = rig();
    let key = Key::new();
    let device = pair(&r.state, &key, "yehor").await;
    let token = sign_in(&r.state, &key, &device).await;
    let waiting = ask_to_pair(&r.state, &Key::new()).await;
    let routes = [
        ("GET", "/api/devices".to_string()),
        ("GET", "/api/devices/pairings".to_string()),
        ("POST", format!("/api/devices/pairings/{waiting}/accept")),
        ("DELETE", format!("/api/devices/{device}")),
        ("DELETE", format!("/api/devices/pairings/{waiting}")),
    ];
    for (method, uri) in &routes {
        for who in [As::Bearer(OWNER), As::Bearer(AGENT), As::Bearer(&token)] {
            let (s, _) = send(&r.state, who, method, uri, &[("origin", ORIGIN)], None).await;
            assert_eq!(s, StatusCode::FORBIDDEN, "{who:?} {method} {uri}");
        }
        let (s, _) = send(&r.state, As::Nobody, method, uri, &[("origin", ORIGIN)], None).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED, "nobody {method} {uri}");
    }
    // A write from another site, or from none, is refused although the proxy named the person.
    let proxied = [("remote-user", "yehor"), ("x-periscope-proxy-secret", SECRET)];
    for extra in [vec![], vec![("origin", "https://evil.example")]] {
        let headers: Vec<_> = proxied.iter().copied().chain(extra).collect();
        for (method, uri) in routes.iter().filter(|(m, _)| *m != "GET") {
            let (s, _) = send(&r.state, As::Nobody, method, uri, &headers, None).await;
            assert_eq!(s, StatusCode::FORBIDDEN, "{method} {uri} {headers:?}");
        }
    }
    // Another person sees none of it and cannot remove it.
    let (s, list) = send(&r.state, As::Person("anna"), "GET", "/api/devices", &[], None).await;
    assert_eq!((s, list), (StatusCode::OK, json!([])));
    let (s, _) = send(&r.state, As::Person("anna"), "DELETE", &routes[3].1, &[], None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    // None of the refused calls declined the request that waits.
    let (_, rows) = send(&r.state, As::Person("yehor"), "GET", "/api/devices/pairings", &[], None).await;
    assert_eq!(rows[0]["id"], waiting.as_str(), "{rows}");
    let (s, list) = send(&r.state, As::Person("yehor"), "GET", "/api/devices", &[], None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(list.as_array().unwrap().len(), 1);
    assert_eq!(list[0]["id"], device.as_str());
    assert_eq!(list[0]["name"], "Test Mac");
    assert!(list[0]["pairedAt"].as_str().is_some_and(|s| !s.is_empty()));
    assert!(list[0]["lastUsed"].as_str().is_some_and(|s| !s.is_empty()));
}

#[tokio::test]
async fn a_device_reaches_only_its_tabs() {
    let r = rig();
    let key = Key::new();
    let device = pair(&r.state, &key, "yehor").await;
    let token = sign_in(&r.state, &key, &device).await;
    let tab = open_tab(&r.state).await;
    let me = As::Bearer(&token);

    let (s, v) = send(&r.state, me, "GET", "/api/sessions", &[], None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v[0]["id"], tab.as_str());
    for verb in ["takeover", "handback"] {
        let (s, v) = send(&r.state, me, "POST", &format!("/api/sessions/{tab}/{verb}"), &[], None).await;
        assert_eq!(s, StatusCode::OK, "{verb} {v}");
    }

    let s_ = format!("/api/sessions/{tab}");
    for (method, uri) in [
        ("GET", "/api/tokens".to_string()),
        ("POST", "/api/tokens".into()),
        ("DELETE", "/api/tokens/x".into()),
        ("GET", "/api/admin/people".into()),
        ("POST", "/api/admin/people/anna/disable".into()),
        ("POST", "/api/admin/people/anna/enable".into()),
        ("DELETE", "/api/admin/people/anna/tokens".into()),
        ("GET", "/api/stats".into()),
        ("GET", "/api/engines".into()),
        ("POST", "/api/sessions".into()),
        ("GET", s_.clone()),
        ("DELETE", s_.clone()),
        ("GET", format!("{s_}/actions")),
        ("GET", format!("{s_}/snapshot")),
        ("GET", format!("{s_}/screenshot")),
        ("GET", format!("{s_}/downloads")),
        ("GET", format!("{s_}/downloads/f1")),
        ("GET", "/api/profiles".into()),
        ("DELETE", "/api/profiles/x".into()),
        ("POST", format!("/api/profiles/x/save-from/{tab}")),
        ("GET", "/api/devices".into()),
        ("GET", "/api/devices/pairings".into()),
        ("POST", "/api/devices/pairings/x/accept".into()),
        ("DELETE", format!("/api/devices/{device}")),
        // A device answers no question and neither stops nor releases the agents.
        ("GET", "/api/approvals".into()),
        ("POST", "/api/approvals/x".into()),
        ("GET", "/api/stop".into()),
        ("POST", "/api/stop".into()),
        ("DELETE", "/api/stop".into()),
    ] {
        let (s, _) = send(&r.state, me, method, &uri, &[], Some(json!({}))).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{method} {uri}");
    }
    // A sign-in of a device is not a token for MCP, nor for the login page.
    let (s, _) = send(&r.state, me, "POST", "/mcp", &[("accept", "application/json, text/event-stream")], Some(json!({}))).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let (s, _) = send(&r.state, As::Nobody, "POST", "/api/login", &[("origin", ORIGIN)], Some(json!({"token": token}))).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    // The tab is still there.
    let (_, v) = send(&r.state, As::Bearer(OWNER), "GET", "/api/sessions", &[], None).await;
    assert_eq!(v.as_array().unwrap().len(), 1);
}

type Ws = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn watch(st: &AppState, tab: &str, token: &str) -> Ws {
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = router(st.clone());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let mut req = format!("ws://{addr}/api/sessions/{tab}/live")
        .into_client_request()
        .unwrap();
    req.headers_mut()
        .insert("authorization", format!("Bearer {token}").parse().unwrap());
    tokio_tungstenite::connect_async(req).await.unwrap().0
}

/// Whether the hub closes the socket before the deadline.
async fn closes(ws: &mut Ws) -> bool {
    use tokio_tungstenite::tungstenite::Message;
    let f = async {
        while let Some(Ok(m)) = ws.next().await {
            if matches!(m, Message::Close(_)) {
                break;
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(5), f).await.is_ok()
}

#[tokio::test]
async fn removing_a_device_ends_its_sign_ins_and_open_sockets() {
    use tokio_tungstenite::tungstenite::Message;
    let r = rig();
    let (key, other) = (Key::new(), Key::new());
    let device = pair(&r.state, &key, "yehor").await;
    let kept = pair(&r.state, &other, "yehor").await;
    let token = sign_in(&r.state, &key, &device).await;
    let kept_token = sign_in(&r.state, &other, &kept).await;
    let tab = open_tab(&r.state).await;
    let mut ws = watch(&r.state, &tab, &token).await;
    let mut kept_ws = watch(&r.state, &tab, &kept_token).await;
    // The device takes over and its input reaches the page.
    let (s, _) = send(&r.state, As::Bearer(&token), "POST", &format!("/api/sessions/{tab}/takeover"), &[], None).await;
    assert_eq!(s, StatusCode::OK);
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !r.log.lock().unwrap().iter().any(|l| l == "input click") {
        assert!(std::time::Instant::now() < deadline, "input never reached the page");
        ws.send(Message::Text(r#"{"type":"click","x":1,"y":2}"#.into()))
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let (s, _) = send(&r.state, As::Person("yehor"), "DELETE", &format!("/api/devices/{device}"), &[], None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    assert!(closes(&mut ws).await, "the removed device's socket stayed open");
    let (s, _) = send(&r.state, As::Bearer(&token), "GET", "/api/me", &[], None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    assert_eq!(challenge(&r.state, &device).await.0, StatusCode::NOT_FOUND);
    // The other device keeps both.
    let (s, _) = send(&r.state, As::Bearer(&kept_token), "GET", "/api/me", &[], None).await;
    assert_eq!(s, StatusCode::OK);
    assert!(
        tokio::time::timeout(Duration::from_millis(300), async {
            while let Some(Ok(m)) = kept_ws.next().await {
                if matches!(m, Message::Close(_)) {
                    break;
                }
            }
        })
        .await
        .is_err(),
        "the kept device's socket closed"
    );
}

#[tokio::test]
async fn a_switched_off_person_loses_their_devices() {
    let r = rig();
    let key = Key::new();
    let device = pair(&r.state, &key, "anna").await;
    let token = sign_in(&r.state, &key, &device).await;
    r.state.auth.disable_person("anna").unwrap();
    let (s, _) = send(&r.state, As::Bearer(&token), "GET", "/api/me", &[], None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let (s, c) = challenge(&r.state, &device).await;
    if s == StatusCode::OK {
        let (s, _) = answer(&r.state, &device, &c, &key.sign(&signin_message(ORIGIN, &device, &c))).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
    }
}

#[tokio::test]
async fn public_keys_are_all_that_is_kept() {
    let r = rig();
    let key = Key::new();
    let device = pair(&r.state, &key, "yehor").await;
    let token = sign_in(&r.state, &key, &device).await;
    let file = r.dir.path().join("devices.json");
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.contains(&key.public()));
    for absent in [token.as_str(), code_of(&key).as_str(), OWNER] {
        assert!(!text.contains(absent), "{absent} is on disk");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
    }

    // A restart keeps the device and drops every sign-in.
    let restarted = AppState {
        auth: Arc::new(auth(r.dir.path())),
        ..r.state.clone()
    };
    let (s, _) = send(&restarted, As::Bearer(&token), "GET", "/api/me", &[], None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    sign_in(&restarted, &key, &device).await;

    // A damaged file is refused and left as it is: no device signs in, and pairing does not write over it.
    std::fs::write(&file, b"{broken").unwrap();
    let damaged = AppState {
        auth: Arc::new(auth(r.dir.path())),
        ..r.state.clone()
    };
    assert_eq!(challenge(&damaged, &device).await.0, StatusCode::NOT_FOUND);
    let id = ask_to_pair(&damaged, &Key::new()).await;
    let (s, _) = send(&damaged, As::Person("yehor"), "POST", &format!("/api/devices/pairings/{id}/accept"), &[], None).await;
    assert_eq!(s, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(std::fs::read(&file).unwrap(), b"{broken");
}

#[tokio::test]
async fn without_a_public_address_only_a_loopback_origin_is_signed() {
    let r = rig();
    let st = AppState {
        auth: Arc::new(
            Auth::new(Some(OWNER.into()), None)
                .with_proxy(ProxyConfig::new("Remote-User", "yehor", SECRET))
                .with_data_dir(r.dir.path()),
        ),
        ..r.state.clone()
    };
    let key = Key::new();
    let ask = |host: &'static str| {
        let req = Request::builder()
            .method("POST")
            .uri("/api/devices/pairings")
            .header("host", host)
            .header("content-type", "application/json")
            .body(Body::from(pairing_body(&key, "Test Mac").to_string()))
            .unwrap();
        let app = router(st.clone());
        async move {
            let resp = app.oneshot(req).await.unwrap();
            let status = resp.status();
            let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
            (status, serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null))
        }
    };
    // Nothing could be signed for this name, so the hub says why at the first step.
    assert_eq!(ask("hub.example").await.0, StatusCode::SERVICE_UNAVAILABLE);
    let (s, v) = ask("127.0.0.1:8080").await;
    assert_eq!((s, v["origin"].as_str()), (StatusCode::OK, Some("http://127.0.0.1:8080")));
    let id = v["id"].as_str().unwrap().to_string();
    let proof = |origin: &str| key.sign(&format!("periscope-device-pairing\n{origin}\n{id}"));
    let uri = format!("/api/devices/pairings/{id}");
    for (host, origin, want) in [
        ("127.0.0.1:8080", "http://127.0.0.1:8080", StatusCode::OK),
        ("localhost:8080", "http://localhost:8080", StatusCode::OK),
        ("[::1]:8080", "http://[::1]:8080", StatusCode::OK),
        // A relay would sign for its own name; only the configured address says which hub this is.
        ("hub.example", "https://hub.example", StatusCode::NOT_FOUND),
        ("127.0.0.1.evil.example", "http://127.0.0.1.evil.example", StatusCode::NOT_FOUND),
    ] {
        let req = Request::builder()
            .uri(&uri)
            .header("host", host)
            .header("x-periscope-device-proof", proof(origin))
            .body(Body::empty())
            .unwrap();
        let got = router(st.clone()).oneshot(req).await.unwrap().status();
        assert_eq!(got, want, "{host}");
    }
}

/// The code as the two-sided rule gives it, worked out here apart from the hub: fourteen of twenty letters from a hash of the key.
fn code_of(key: &Key) -> String {
    let mut h = Sha256::new();
    h.update(b"periscope-device-code\n");
    h.update(B64.decode(key.public()).unwrap());
    let mut n = u128::from_be_bytes(h.finalize()[..16].try_into().unwrap());
    (0..14)
        .map(|_| {
            let c = b"BCDFGHJKLMNPQRSTVWXZ"[(n % 20) as usize];
            n /= 20;
            char::from(c)
        })
        .collect()
}

/// A person compares the code, so a key put in on the way must show another one.
#[tokio::test]
async fn the_code_comes_from_the_key_and_not_from_the_caller() {
    let r = rig();
    let (mac, other) = (Key::new(), Key::new());
    let ask = |body: Value| send(&r.state, As::Nobody, "POST", "/api/devices/pairings", &[], Some(body));
    let (s, v) = ask(json!({"name": "Test Mac", "publicKey": mac.public()})).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let swapped = json!({"name": "Test Mac", "publicKey": other.public(), "code": code_of(&mac)});
    assert_eq!(ask(swapped).await.0, StatusCode::OK);

    let (_, list) = send(&r.state, As::Person("yehor"), "GET", "/api/devices/pairings", &[], None).await;
    assert_eq!(list[0]["code"], code_of(&mac).as_str());
    assert_eq!(list[1]["code"], code_of(&other).as_str());
    assert_ne!(list[0]["code"], list[1]["code"]);

    // The same key asking again is the same request, not a second row with the same code.
    let (s, again) = ask(json!({"name": "Test Mac", "publicKey": mac.public()})).await;
    assert_eq!((s, &again["id"]), (StatusCode::OK, &v["id"]));
    let (_, list) = send(&r.state, As::Person("yehor"), "GET", "/api/devices/pairings", &[], None).await;
    assert_eq!(list.as_array().map(Vec::len), Some(2));
}

#[tokio::test]
async fn a_user_taken_off_the_proxy_list_loses_the_mac_too() {
    let r = rig();
    let (hers, owners) = (Key::new(), Key::new());
    let anna = pair(&r.state, &hers, "anna").await;
    let yehor = pair(&r.state, &owners, "yehor").await;
    sign_in(&r.state, &hers, &anna).await;

    // The hub again, over the same files, without her.
    let without = AppState {
        auth: Arc::new(
            Auth::new(Some(OWNER.into()), Some(AGENT.into()))
                .with_proxy(ProxyConfig::new("Remote-User", "yehor", SECRET).map(|p| p.with_owner("yehor")))
                .with_public_url(Some("https://hub.example/"))
                .with_data_dir(r.dir.path()),
        ),
        ..r.state.clone()
    };
    let (s, c) = challenge(&without, &anna).await;
    assert_eq!(s, StatusCode::OK);
    let (s, _) = answer(&without, &anna, &c, &hers.sign(&signin_message(ORIGIN, &anna, &c))).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    sign_in(&without, &owners, &yehor).await;
}

#[tokio::test]
async fn a_removal_that_cannot_be_saved_holds_and_can_be_repeated() {
    let r = rig();
    let key = Key::new();
    let device = pair(&r.state, &key, "yehor").await;
    let token = sign_in(&r.state, &key, &device).await;
    // A directory where the temporary file goes: every save fails.
    let blocker = r.dir.path().join("devices.json.tmp");
    std::fs::create_dir(&blocker).unwrap();
    let delete = || {
        let uri = format!("/api/devices/{device}");
        let st = r.state.clone();
        async move { send(&st, As::Person("yehor"), "DELETE", &uri, &[], None).await.0 }
    };
    let list = || send(&r.state, As::Person("yehor"), "GET", "/api/devices", &[], None);

    assert_eq!(delete().await, StatusCode::INTERNAL_SERVER_ERROR);
    let (s, _) = send(&r.state, As::Bearer(&token), "GET", "/api/me", &[], None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED, "signed out all the same");
    assert_eq!(challenge(&r.state, &device).await.0, StatusCode::NOT_FOUND);
    let (_, v) = list().await;
    assert_eq!((v[0]["id"].as_str(), v[0]["removalUnsaved"].as_bool()), (Some(device.as_str()), Some(true)), "{v}");

    std::fs::remove_dir(&blocker).unwrap();
    assert_eq!(delete().await, StatusCode::NO_CONTENT);
    assert_eq!(list().await.1, json!([]));
    let again = AppState {
        auth: Arc::new(auth(r.dir.path())),
        ..r.state.clone()
    };
    assert_eq!(challenge(&again, &device).await.0, StatusCode::NOT_FOUND, "back after a restart");
}

/// The device id is in every request path, so someone else can ask for challenges with it.
#[tokio::test]
async fn others_asking_for_challenges_do_not_push_out_the_macs() {
    let r = rig();
    let key = Key::new();
    let device = pair(&r.state, &key, "yehor").await;
    let (s, mine) = challenge(&r.state, &device).await;
    assert_eq!(s, StatusCode::OK);
    while challenge(&r.state, &device).await.0 == StatusCode::OK {}
    let (s, v) = answer(&r.state, &device, &mine, &key.sign(&signin_message(ORIGIN, &device, &mine))).await;
    assert_eq!(s, StatusCode::OK, "{v}");
}

async fn decline(st: &AppState, person: &str, id: &str) -> (StatusCode, Value) {
    send(
        st,
        As::Person(person),
        "DELETE",
        &format!("/api/devices/pairings/{id}"),
        &[],
        None,
    )
    .await
}

async fn accept(st: &AppState, person: &str, id: &str) -> (StatusCode, Value) {
    send(
        st,
        As::Person(person),
        "POST",
        &format!("/api/devices/pairings/{id}/accept"),
        &[],
        None,
    )
    .await
}

async fn waiting_ids(st: &AppState) -> Vec<String> {
    let (s, v) = send(st, As::Person("yehor"), "GET", "/api/devices/pairings", &[], None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    v.as_array()
        .unwrap()
        .iter()
        .map(|p| p["id"].as_str().unwrap().to_string())
        .collect()
}

async fn paired_ids(st: &AppState) -> Vec<String> {
    let (s, v) = send(st, As::Person("yehor"), "GET", "/api/devices", &[], None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    v.as_array()
        .unwrap()
        .iter()
        .map(|d| d["id"].as_str().unwrap().to_string())
        .collect()
}

#[tokio::test]
async fn a_declined_pairing_cannot_be_accepted_and_the_mac_is_told_it_is_gone() {
    let r = rig();
    let (key, other) = (Key::new(), Key::new());
    let id = ask_to_pair(&r.state, &key).await;
    let kept = ask_to_pair(&r.state, &other).await;

    assert_eq!(
        decline(&r.state, "yehor", &id).await,
        (StatusCode::NO_CONTENT, Value::Null)
    );

    assert_eq!(waiting_ids(&r.state).await, [kept]);
    assert_eq!(accept(&r.state, "yehor", &id).await.0, StatusCode::NOT_FOUND);
    // The poll answers as for a request that ran out or never was.
    let polled = pairing_status(&r.state, &key, ORIGIN, &id).await;
    assert_eq!(polled.0, StatusCode::NOT_FOUND);
    assert_eq!(polled, pairing_status(&r.state, &key, ORIGIN, "nope").await);
    assert!(paired_ids(&r.state).await.is_empty());
}

#[tokio::test(start_paused = true)]
async fn declining_what_does_not_wait_answers_as_accept_does_for_an_unknown_id() {
    let r = rig();
    let unknown = accept(&r.state, "yehor", "nope").await;
    assert_eq!(unknown.0, StatusCode::NOT_FOUND);
    assert_eq!(decline(&r.state, "yehor", "nope").await, unknown);

    let declined = ask_to_pair(&r.state, &Key::new()).await;
    assert_eq!(
        decline(&r.state, "yehor", &declined).await.0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(decline(&r.state, "yehor", &declined).await, unknown);

    let expired = ask_to_pair(&r.state, &Key::new()).await;
    tokio::time::advance(Duration::from_secs(5 * 60 + 1)).await;
    assert_eq!(decline(&r.state, "yehor", &expired).await, unknown);
}

#[tokio::test]
async fn declining_never_removes_a_paired_mac() {
    let r = rig();
    let key = Key::new();
    let id = ask_to_pair(&r.state, &key).await;
    let (s, v) = accept(&r.state, "yehor", &id).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let device = v["deviceId"].as_str().unwrap().to_string();
    let token = sign_in(&r.state, &key, &device).await;

    let unknown = accept(&r.state, "yehor", "nope").await;
    for target in [&id, &device] {
        assert_eq!(decline(&r.state, "yehor", target).await, unknown, "{target}");
    }

    assert_eq!(paired_ids(&r.state).await, [device.as_str()]);
    let (s, v) = pairing_status(&r.state, &key, ORIGIN, &id).await;
    assert_eq!(
        (s, v),
        (StatusCode::OK, json!({"state": "accepted", "deviceId": device}))
    );
    let (s, _) = send(&r.state, As::Bearer(&token), "GET", "/api/me", &[], None).await;
    assert_eq!(s, StatusCode::OK);
    sign_in(&r.state, &key, &device).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn of_an_accept_and_a_decline_at_once_exactly_one_wins() {
    for round in 0..100 {
        let r = rig();
        let id = ask_to_pair(&r.state, &Key::new()).await;
        let start = Arc::new(tokio::sync::Barrier::new(2));
        let accepting = {
            let (st, id, start) = (r.state.clone(), id.clone(), start.clone());
            tokio::spawn(async move {
                start.wait().await;
                accept(&st, "yehor", &id).await.0
            })
        };
        let declining = {
            let (st, id) = (r.state.clone(), id.clone());
            tokio::spawn(async move {
                start.wait().await;
                decline(&st, "yehor", &id).await.0
            })
        };
        let answers = (accepting.await.unwrap(), declining.await.unwrap());
        let devices = paired_ids(&r.state).await.len();
        match answers {
            (StatusCode::OK, StatusCode::NOT_FOUND) => assert_eq!(devices, 1, "round {round}"),
            (StatusCode::NOT_FOUND, StatusCode::NO_CONTENT) => assert_eq!(devices, 0, "round {round}"),
            other => panic!("round {round}: {other:?}"),
        }
    }
}

/// Everything this test binary logs. One subscriber for the whole process: a scoped one can miss a line when
/// other tests reach the same log call first.
fn logged() -> Arc<Mutex<Vec<u8>>> {
    static LOG: std::sync::OnceLock<Arc<Mutex<Vec<u8>>>> = std::sync::OnceLock::new();
    struct Sink(Arc<Mutex<Vec<u8>>>);
    impl std::io::Write for Sink {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    LOG.get_or_init(|| {
        let log = Arc::new(Mutex::new(Vec::new()));
        let sink = log.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(move || Sink(sink.clone()))
            .finish();
        tracing::subscriber::set_global_default(subscriber).unwrap();
        log
    })
    .clone()
}

#[tokio::test]
async fn a_decline_is_logged_without_the_code_or_the_key() {
    let log = logged();
    let r = rig();
    let key = Key::new();
    let id = ask_to_pair(&r.state, &key).await;
    assert_eq!(decline(&r.state, "anna", &id).await.0, StatusCode::NO_CONTENT);
    assert_eq!(decline(&r.state, "anna", &id).await.0, StatusCode::NOT_FOUND);

    let text = String::from_utf8(log.lock().unwrap().clone()).unwrap();
    let lines: Vec<_> = text.lines().filter(|l| l.contains(&id)).collect();
    assert_eq!(lines.len(), 1, "one line for the one decline: {lines:?}");
    assert!(
        lines[0].contains("a pairing request was declined"),
        "{}",
        lines[0]
    );
    assert!(lines[0].contains("person=anna"), "{}", lines[0]);
    for secret in [code_of(&key), key.public()] {
        assert!(!text.contains(&secret), "a code or a key is in the log");
    }
}

/// The store without the routes: two threads released together, one of them held back by a head start that is
/// swept from one side to the other, so each call arrives at every point of the other. A decline that checks,
/// unlocks and then removes lets an accept in between, and both succeed. New threads for each batch, because
/// where the scheduler puts a pair decides whether the two ever run side by side.
#[test]
fn an_accept_and_a_decline_on_two_threads_never_both_succeed() {
    // derive: with the split lock put back, no run of 120 on a loaded box needed more than four batches
    const BATCHES: usize = 8;
    let mut accept_won = 0;
    let mut decline_won = 0;
    for batch in 0..BATCHES {
        for (round, (accepted, declined, devices)) in race_accept_and_decline().into_iter().enumerate() {
            assert!(
                accepted != declined,
                "batch {batch} round {round}: both {accepted}"
            );
            assert_eq!(devices, usize::from(accepted), "batch {batch} round {round}");
            accept_won += usize::from(accepted);
            decline_won += usize::from(declined);
        }
    }
    assert!(accept_won > 0 && decline_won > 0, "only one order was tried");
}

/// One batch of rounds, each on a store with one waiting request: whether accept succeeded, whether decline
/// did, and how many devices are paired afterwards.
fn race_accept_and_decline() -> Vec<(bool, bool, usize)> {
    const ROUNDS: usize = 5_000;
    const SWEEP: usize = 200;
    let key = B64.encode([4; 65]);
    let rounds: Vec<(Devices, String)> = (0..ROUNDS)
        .map(|_| {
            let devices = Devices::default();
            let id = devices.ask("Test Mac", &key).unwrap();
            (devices, id)
        })
        .collect();
    let arrived = AtomicUsize::new(0);
    // Spins, so both leave at once; yields too, so a busy box does not stall a round for a whole time slice.
    let meet = |round: usize, head_start: usize| {
        arrived.fetch_add(1, Ordering::SeqCst);
        let mut spins = 0u32;
        while arrived.load(Ordering::SeqCst) < 2 * (round + 1) {
            spins += 1;
            if spins.is_multiple_of(1000) {
                std::thread::yield_now();
            } else {
                std::hint::spin_loop();
            }
        }
        (0..head_start).for_each(|_| std::hint::spin_loop());
    };
    let (accepted, declined) = std::thread::scope(|scope| {
        let accepting = scope.spawn(|| {
            let call = |(i, (devices, id)): (usize, &(Devices, String))| {
                meet(i, i % SWEEP);
                devices.accept(id, "yehor").is_ok()
            };
            rounds.iter().enumerate().map(call).collect::<Vec<_>>()
        });
        let call = |(i, (devices, id)): (usize, &(Devices, String))| {
            meet(i, SWEEP - i % SWEEP);
            devices.decline(id).is_ok()
        };
        let declined: Vec<_> = rounds.iter().enumerate().map(call).collect();
        (accepting.join().unwrap(), declined)
    });
    rounds
        .iter()
        .zip(accepted.into_iter().zip(declined))
        .map(|((devices, _), (accepted, declined))| (accepted, declined, devices.list("yehor").len()))
        .collect()
}
