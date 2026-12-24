//! End-to-end harness: the real control plane (served in-process on a loopback port) against the
//! compose engines, driven only through its public surface (`/api` REST and `/mcp`), plus a fixture
//! web server the engines reach through `host.docker.internal`.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::extract::{Form, Query};
use axum::http::{header, HeaderMap};
use axum::response::{Html, IntoResponse};
use axum::routing::{get, post};
use axum::Router;
use periscope::adapter::DriverConnector;
use periscope::auth::Auth;
use periscope::manager::Manager;
use periscope::profiles::{generate_key, ProfileStore};
use periscope::registry::{CostBook, Registry};
use periscope::routes::{router, AppState};
use rmcp::model::CallToolRequestParams;
use rmcp::service::RunningService;
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::{RoleClient, ServiceExt};
use serde_json::{json, Value};
use tempfile::TempDir;

pub const ENGINES: [&str; 4] = ["chromium", "firefox", "moli", "lightpanda"];

const OWNER_TOKEN: &str = "e2e-owner-token";
const AGENT_TOKEN: &str = "e2e-agent-token";
const START_HINT: &str = "PERISCOPE_E2E is not set: start the engines with `docker compose -f deploy/compose.yaml -f deploy/compose.e2e.yaml up -d --build chromium firefox moli lightpanda`, then `set -a; . deploy/e2e.env; set +a`";

/// Generates one test per engine so that a failure names the engine:
/// `on_each_engine!(my_check)` runs `async fn my_check(engine: &str)` as `my_check::chromium`, `::firefox`, `::moli`, `::lightpanda`.
#[macro_export]
macro_rules! on_each_engine {
    ($name:ident) => {
        mod $name {
            #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
            async fn chromium() {
                super::$name("chromium").await
            }
            #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
            async fn firefox() {
                super::$name("firefox").await
            }
            #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
            async fn moli() {
                super::$name("moli").await
            }
            #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
            async fn lightpanda() {
                super::$name("lightpanda").await
            }
        }
    };
}

/// What a tool call returned: the joined text content and the `isError` flag.
#[derive(Debug, Clone)]
pub struct ToolOut {
    pub is_error: bool,
    pub text: String,
}

type Submissions = Arc<Mutex<Vec<HashMap<String, String>>>>;

/// The fixture web server the engines browse to.
pub struct Fixture {
    pub port: u16,
    pub host: String,
    submissions: Submissions,
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn page(body: String) -> Html<String> {
    Html(format!("<!doctype html><html><head><meta charset=\"utf-8\"><title>fixture</title></head><body>{body}</body></html>"))
}

impl Fixture {
    pub async fn start() -> Fixture {
        let submissions: Submissions = Default::default();
        let sink = submissions.clone();
        let app = Router::new()
            .route("/page.html", get(|| async { Html(include_str!("../fixtures/page.html")) }))
            .route("/form.html", get(|| async { Html(include_str!("../fixtures/form.html")) }))
            .route("/login.html", get(|| async { Html(include_str!("../fixtures/login.html")) }))
            .route("/handoff.html", get(|| async { Html(include_str!("../fixtures/handoff.html")) }))
            .route("/app.html", get(|| async { Html(include_str!("../fixtures/app.html")) }))
            .route("/broken.html", get(|| async { Html(include_str!("../fixtures/broken.html")) }))
            .route(
                "/submit",
                post(move |Form(fields): Form<HashMap<String, String>>| {
                    let sink = sink.clone();
                    async move {
                        let mut keys: Vec<&String> = fields.keys().collect();
                        keys.sort();
                        let rows: String = keys.iter().map(|k| format!("<p>{}: {}</p>", escape(k), escape(&fields[*k]))).collect();
                        let body = page(format!("<h1>Received</h1>{rows}"));
                        sink.lock().unwrap().push(fields);
                        body
                    }
                }),
            )
            .route("/handoff-done", get(|Query(q): Query<HashMap<String, String>>| async move { page(format!("<h1>Done</h1><p>h: {}</p>", escape(q.get("h").map(String::as_str).unwrap_or("")))) }))
            .route("/cookie-set", get(|Query(q): Query<HashMap<String, String>>| async move { ([(header::SET_COOKIE, format!("sid={}; Path=/", q.get("v").map(String::as_str).unwrap_or("")))], page("<h1>cookie set</h1>".into())).into_response() }))
            .route(
                "/whoami",
                get(|headers: HeaderMap| async move {
                    let seen = headers.get(header::COOKIE).and_then(|v| v.to_str().ok()).unwrap_or("none").to_string();
                    page(format!("<h1>Who am I</h1><p>seen cookie: {}</p>", escape(&seen)))
                }),
            );
        let listener = tokio::net::TcpListener::bind("0.0.0.0:0").await.expect("bind the fixture server");
        let port = listener.local_addr().expect("fixture address").port();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let host = std::env::var("PERISCOPE_E2E_FIXTURE_HOST").unwrap_or_else(|_| "host.docker.internal".into());
        Fixture { port, host, submissions }
    }

    /// The URL an engine uses to reach `path` on this server.
    pub fn url(&self, path: &str) -> String {
        format!("http://{}:{}{}", self.host, self.port, path)
    }

    /// Every form body the server has received so far.
    pub fn submissions(&self) -> Vec<HashMap<String, String>> {
        self.submissions.lock().unwrap().clone()
    }

    /// Waits until at least one form was submitted and returns the first.
    pub async fn first_submission(&self, within: Duration) -> Option<HashMap<String, String>> {
        let end = Instant::now() + within;
        loop {
            if let Some(s) = self.submissions().into_iter().next() {
                return Some(s);
            }
            if Instant::now() >= end {
                return None;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }
}

/// One control plane, one engine, one fixture server and an MCP client, all in this process.
pub struct Rig {
    pub engine: String,
    pub fixture: Fixture,
    pub control: String,
    pub http: reqwest::Client,
    client: Arc<RunningService<RoleClient, ()>>,
    _dir: TempDir,
    // Declared last so the control plane and its engine connection are dropped before the next test may start.
    _turn: Option<tokio::sync::OwnedMutexGuard<()>>,
}

/// Firefox allows one BiDi session per browser, and every rig is its own control plane, so Firefox rigs take turns.
fn firefox_turn() -> Arc<tokio::sync::Mutex<()>> {
    static TURN: std::sync::OnceLock<Arc<tokio::sync::Mutex<()>>> = std::sync::OnceLock::new();
    TURN.get_or_init(Default::default).clone()
}

impl Rig {
    pub async fn start(engine: &str) -> Rig {
        if std::env::var("PERISCOPE_E2E").is_err() {
            panic!("{START_HINT}");
        }
        let turn = if engine == "firefox" { Some(firefox_turn().lock_owned().await) } else { None };
        let mut vars: HashMap<String, String> = HashMap::new();
        for e in ENGINES {
            let up = e.to_uppercase();
            if let Ok(v) = std::env::var(format!("PERISCOPE_E2E_{up}")) {
                vars.insert(format!("PERISCOPE_ENGINE_{up}"), v);
            }
            if let Ok(v) = std::env::var(format!("PERISCOPE_E2E_STATS_{up}")) {
                vars.insert(format!("PERISCOPE_ENGINE_STATS_{up}"), v);
            }
        }
        let up = engine.to_uppercase();
        assert!(vars.contains_key(&format!("PERISCOPE_ENGINE_{up}")), "PERISCOPE_E2E_{up} is not set: source deploy/e2e.env");

        let fixture = Fixture::start().await;
        let dir = tempfile::tempdir().expect("temp dir");
        let registry = Arc::new(Registry::from_vars(&vars));
        let profiles = ProfileStore::new(dir.path(), Some(&generate_key()));
        let manager = Arc::new(Manager::new(registry.clone(), Arc::new(DriverConnector::new(registry)), profiles, CostBook::in_memory(), dir.path().to_path_buf()).with_private_hosts(&fixture.host));
        let wwwroot = dir.path().join("www");
        std::fs::create_dir_all(&wwwroot).expect("wwwroot");
        let state = AppState { manager, auth: Arc::new(Auth::new(Some(OWNER_TOKEN.into()), Some(AGENT_TOKEN.into()))), wwwroot };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind the control plane");
        let addr: SocketAddr = listener.local_addr().expect("control plane address");
        let app = router(state);
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let control = format!("http://{addr}");

        // The agent token may open read sessions only; the form and refusal tests need an act session.
        let cfg = StreamableHttpClientTransportConfig::with_uri(format!("{control}/mcp")).auth_header(OWNER_TOKEN);
        let transport = StreamableHttpClientTransport::from_config(cfg);
        let client = ().serve(transport).await.expect("connect the MCP client to /mcp");
        Rig { engine: engine.to_string(), fixture, control, http: reqwest::Client::new(), client: Arc::new(client), _dir: dir, _turn: turn }
    }

    pub fn url(&self, path: &str) -> String {
        self.fixture.url(path)
    }

    /// A shared handle on the MCP client for calls that block (spawn them).
    pub fn client(&self) -> Arc<RunningService<RoleClient, ()>> {
        self.client.clone()
    }

    /// Calls an MCP tool; a transport failure panics, a tool error is reported in `is_error`.
    pub async fn call(&self, tool: &str, args: Value) -> ToolOut {
        call_on(&self.client, tool, args).await
    }

    /// Calls a tool and panics with its text unless it succeeded.
    pub async fn call_ok(&self, tool: &str, args: Value) -> String {
        let out = self.call(tool, args).await;
        assert!(!out.is_error, "[{}] tool {tool} failed: {}", self.engine, out.text);
        out.text
    }

    /// Opens a session on this rig's engine and returns its id.
    pub async fn open(&self, policy: &str) -> String {
        let args = json!({"engine": self.engine, "purpose": "e2e check", "policy": policy});
        // The previous rig never said goodbye (its control plane is only dropped), so Firefox is held until the
        // engine wrapper restarts it; until then the session is refused or the engine is unreachable.
        let mut out = self.call("session_open", args.clone()).await;
        for _ in 0..240 {
            if !(out.is_error && (out.text.contains("Maximum number of active sessions") || out.text.contains("is unreachable"))) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            out = self.call("session_open", args.clone()).await;
        }
        assert!(!out.is_error, "[{}] tool session_open failed: {}", self.engine, out.text);
        let text = out.text;
        text.lines().find_map(|l| l.strip_prefix("session: ")).unwrap_or_else(|| panic!("[{}] no session id in: {text}", self.engine)).trim().to_string()
    }

    pub async fn navigate(&self, session: &str, path: &str) -> String {
        self.call_ok("navigate", json!({"session": session, "url": self.url(path)})).await
    }

    /// Full snapshot (refs are looked up in a full one; actions only return diffs).
    pub async fn snapshot_full(&self, session: &str) -> String {
        self.call_ok("snapshot", json!({"session": session, "full": true})).await
    }

    pub async fn close(&self, session: &str) {
        let _ = self.call("session_close", json!({"session": session})).await;
    }

    /// GET on the control plane's REST surface with the owner token.
    pub async fn rest_get(&self, path: &str) -> Value {
        let resp = self.http.get(format!("{}{path}", self.control)).bearer_auth(OWNER_TOKEN).send().await.expect("REST GET");
        assert!(resp.status().is_success(), "GET {path} answered {}", resp.status());
        resp.json().await.expect("REST body is JSON")
    }

    /// POST on the REST surface with the owner token; the status and the JSON body (null when there is none).
    pub async fn rest_post(&self, path: &str) -> (u16, Value) {
        let resp = self.http.post(format!("{}{path}", self.control)).bearer_auth(OWNER_TOKEN).send().await.expect("REST POST");
        let status = resp.status().as_u16();
        (status, resp.json().await.unwrap_or(Value::Null))
    }

    /// Status of a GET made with the agent token.
    pub async fn agent_rest_status(&self, path: &str) -> u16 {
        self.http.get(format!("{}{path}", self.control)).bearer_auth(AGENT_TOKEN).send().await.expect("REST GET as agent").status().as_u16()
    }

    /// A second MCP client that signs in with the agent token, so it sees agent-opened sessions only.
    pub async fn agent_client(&self) -> Arc<RunningService<RoleClient, ()>> {
        let cfg = StreamableHttpClientTransportConfig::with_uri(format!("{}/mcp", self.control)).auth_header(AGENT_TOKEN);
        Arc::new(().serve(StreamableHttpClientTransport::from_config(cfg)).await.expect("connect the agent MCP client to /mcp"))
    }

    /// Opens the live view of a session as its owner.
    pub async fn live(&self, session: &str) -> LiveView {
        use tokio_tungstenite::tungstenite::client::IntoClientRequest;
        let url = format!("{}/api/sessions/{session}/live", self.control.replacen("http", "ws", 1));
        let mut req = url.into_client_request().expect("live socket request");
        req.headers_mut().insert("authorization", format!("Bearer {OWNER_TOKEN}").parse().expect("authorization header"));
        LiveView(tokio_tungstenite::connect_async(req).await.expect("open the live socket").0)
    }

    /// The person's input path: sends events over the live socket as the owner, then returns the text events
    /// (state changes, `rejected`) seen while it settled.
    pub async fn live_input(&self, session: &str, events: &[Value]) -> Vec<Value> {
        use futures_util::{SinkExt, StreamExt};
        use tokio_tungstenite::tungstenite::{client::IntoClientRequest, Message};
        let url = format!("{}/api/sessions/{session}/live", self.control.replacen("http", "ws", 1));
        let mut req = url.into_client_request().expect("live socket request");
        req.headers_mut().insert("authorization", format!("Bearer {OWNER_TOKEN}").parse().expect("authorization header"));
        let (mut ws, _) = tokio_tungstenite::connect_async(req).await.expect("open the live socket");
        for e in events {
            ws.send(Message::Text(e.to_string().into())).await.expect("send input");
        }
        let mut seen = Vec::new();
        let end = Instant::now() + Duration::from_millis(800);
        while let Ok(Some(Ok(m))) = tokio::time::timeout(end.saturating_duration_since(Instant::now()), ws.next()).await {
            if let Message::Text(t) = m {
                if let Ok(v) = serde_json::from_str::<Value>(t.as_ref()) {
                    seen.push(v);
                }
            }
        }
        let _ = ws.close(None).await;
        seen
    }

    /// Waits until the session reports `state` (`agent`, `human`, `needs-you`, ...) and returns whether it did.
    pub async fn wait_state(&self, session: &str, state: &str) -> bool {
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            if self.rest_get(&format!("/api/sessions/{session}")).await["state"] == state {
                return true;
            }
            if Instant::now() >= end {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }
}

pub struct LiveView(tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>);

impl LiveView {
    /// The next picture (JPEG), or None when none comes in time.
    pub async fn picture(&mut self, within: Duration) -> Option<Vec<u8>> {
        use tokio_tungstenite::tungstenite::Message;
        let next = async {
            loop {
                match futures_util::StreamExt::next(&mut self.0).await {
                    Some(Ok(Message::Binary(jpeg))) => return Some(jpeg.to_vec()),
                    Some(Ok(_)) => {}
                    _ => return None,
                }
            }
        };
        tokio::time::timeout(within, next).await.ok().flatten()
    }

    /// The last picture once no other follows for a second.
    pub async fn settled(&mut self) -> Option<Vec<u8>> {
        let mut last = self.picture(Duration::from_secs(10)).await?;
        for _ in 0..50 {
            match self.picture(Duration::from_secs(1)).await {
                Some(p) => last = p,
                None => break,
            }
        }
        Some(last)
    }
}

pub async fn call_on(client: &RunningService<RoleClient, ()>, tool: &str, args: Value) -> ToolOut {
    let params = CallToolRequestParams::new(tool.to_string()).with_arguments(args.as_object().cloned().unwrap_or_default());
    let result = client.call_tool(params).await.unwrap_or_else(|e| panic!("MCP call {tool} failed at the transport: {e}"));
    let v = serde_json::to_value(&result).expect("tool result is JSON");
    let text = v["content"].as_array().map(|items| items.iter().filter_map(|c| c["text"].as_str()).collect::<Vec<_>>().join("\n")).unwrap_or_default();
    ToolOut { is_error: v["isError"].as_bool().unwrap_or(false), text }
}

/// The ref (`e3`) on the first snapshot line holding a `[ref=..]` and every needle.
pub fn ref_for(snapshot: &str, needles: &[&str]) -> String {
    snapshot
        .lines()
        .filter(|l| needles.iter().all(|n| l.contains(n)))
        .find_map(|l| {
            let rest = l.split("[ref=").nth(1)?;
            Some(rest.split(']').next()?.to_string())
        })
        .unwrap_or_else(|| panic!("no element with {needles:?} in the snapshot:\n{snapshot}"))
}

/// What sits between the untrusted-content markers; panics if the wrapper is missing.
pub fn untrusted_inner(text: &str) -> String {
    let start = text.find("<untrusted-page-content>").unwrap_or_else(|| panic!("no untrusted-content wrapper in:\n{text}"));
    let after = &text[start + "<untrusted-page-content>".len()..];
    let end = after.find("</untrusted-page-content>").unwrap_or_else(|| panic!("untrusted-content wrapper is not closed in:\n{text}"));
    after[..end].to_string()
}
