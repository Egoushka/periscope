//! End-to-end harness: the real control plane (served in-process on a loopback port) against the
//! compose engines, driven only through its public surface (`/api` REST and `/mcp`), plus a fixture
//! web server the engines reach through `host.docker.internal`.

use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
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

/// Which openings of the trap page, by their `?n=`.
type Nths = Arc<Mutex<HashSet<String>>>;

type Submissions = Arc<Mutex<Vec<HashMap<String, String>>>>;

/// Every request the fixture received: the host name it was asked for and the path.
type Hits = Arc<Mutex<Vec<(String, String)>>>;

/// The body of `/report.bin`, the file the download test fetches.
pub const REPORT: &[u8] = b"quarterly report\0\x01\x02 not a program";

/// One endless download being served; it ends when the engine hangs up.
struct Slow(Arc<AtomicUsize>);

impl Slow {
    fn new(count: Arc<AtomicUsize>) -> Slow {
        count.fetch_add(1, Ordering::SeqCst);
        Slow(count)
    }
}

impl Drop for Slow {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// The fixture web server the engines browse to.
pub struct Fixture {
    pub port: u16,
    pub host: String,
    /// A second name for this same server; the shield tests leave it off the allow-list.
    pub blocked_host: String,
    submissions: Submissions,
    hits: Hits,
    slow: Arc<AtomicUsize>,
    /// The trap pages the test has armed, and those that have said they are.
    armed: Nths,
    ready: Nths,
    renamed: Arc<AtomicBool>,
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn page(body: String) -> Html<String> {
    Html(format!("<!doctype html><html><head><meta charset=\"utf-8\"><title>fixture</title></head><body>{body}</body></html>"))
}

// The wizard's controls sit at fixed places, so a person's clicks can be sent by position.
const WIZARD_STYLE: &str = "<style>body{margin:0}h1{position:absolute;left:400px;top:0}input{position:absolute;left:20px;width:300px;height:30px;top:60px;margin:0}input[type=checkbox]{width:30px}button{position:absolute;left:20px;top:120px;width:120px;height:30px}</style>";

fn wizard_two(q: &HashMap<String, String>, renamed: bool) -> Html<String> {
    let who = escape(q.get("who").map(String::as_str).unwrap_or(""));
    let next = if renamed { "Proceed" } else { "Continue" };
    page(format!("{WIZARD_STYLE}<h1>Terms</h1><form method=\"get\" action=\"/wizard/3\"><input type=\"hidden\" name=\"who\" value=\"{who}\"><input type=\"checkbox\" name=\"terms\" aria-label=\"Accept terms\"><button type=\"submit\">{next}</button></form>"))
}

fn wizard_three(q: &HashMap<String, String>) -> Html<String> {
    let held = |k: &str| escape(q.get(k).map(String::as_str).unwrap_or(""));
    page(format!("{WIZARD_STYLE}<h1>Password</h1><form method=\"post\" action=\"/wizard/done\"><input type=\"hidden\" name=\"who\" value=\"{}\"><input type=\"hidden\" name=\"terms\" value=\"{}\"><input type=\"password\" name=\"password\" aria-label=\"Password\"><button type=\"submit\">Sign in</button></form>", held("who"), held("terms")))
}

impl Fixture {
    pub async fn start() -> Fixture {
        let submissions: Submissions = Default::default();
        let sink = submissions.clone();
        let hits: Hits = Default::default();
        let seen = hits.clone();
        let slow = Arc::new(AtomicUsize::new(0));
        let serving = slow.clone();
        let (armed, ready): (Nths, Nths) = Default::default();
        let (arm_asked, arm_taken) = (armed.clone(), ready.clone());
        let renamed = Arc::new(AtomicBool::new(false));
        let relabelled = renamed.clone();
        let done = submissions.clone();
        let app = Router::new()
            .route("/wizard/1", get(|| async { Html(include_str!("../fixtures/wizard.html")) }))
            .route("/wizard/2", get(move |Query(q): Query<HashMap<String, String>>| async move { wizard_two(&q, relabelled.load(Ordering::SeqCst)) }))
            .route("/wizard/3", get(|Query(q): Query<HashMap<String, String>>| async move { wizard_three(&q) }))
            .route("/wizard/done", post(move |Form(f): Form<HashMap<String, String>>| async move {
                done.lock().unwrap().push(f);
                page("<h1>All done</h1>".into())
            }))
            .route("/page.html", get(|| async { Html(include_str!("../fixtures/page.html")) }))
            .route("/form.html", get(|| async { Html(include_str!("../fixtures/form.html")) }))
            .route("/login.html", get(|| async { Html(include_str!("../fixtures/login.html")) }))
            .route("/handoff.html", get(|| async { Html(include_str!("../fixtures/handoff.html")) }))
            .route("/app.html", get(|| async { Html(include_str!("../fixtures/app.html")) }))
            .route("/broken.html", get(|| async { Html(include_str!("../fixtures/broken.html")) }))
            .route("/escape.html", get(|| async { Html(include_str!("../fixtures/escape.html")) }))
            .route("/download.html", get(|| async { Html(include_str!("../fixtures/download.html")) }))
            .route("/upload.html", get(|| async { Html(include_str!("../fixtures/upload.html")) }))
            .route("/trap.html", get(|| async { Html(include_str!("../fixtures/trap.html")) }))
            .route("/enter.html", get(|| async { Html(include_str!("../fixtures/enter.html")) }))
            .route("/child.html", get(|| async { Html(include_str!("../fixtures/child.html")) }))
            .route("/named.html", get(|| async { Html(include_str!("../fixtures/named.html")) }))
            .route("/twin.html", get(|| async { Html(include_str!("../fixtures/twin.html")) }))
            .route("/twin", get(|| async { Html(include_str!("../fixtures/twin.html")) }).post({
                let sink = submissions.clone();
                move |Form(fields): Form<HashMap<String, String>>| async move { sink.lock().unwrap().push(fields) }
            }))
            .route("/trap-arm", get(move |Query(q): Query<HashMap<String, String>>| async move { if q.get("n").is_some_and(|n| arm_asked.lock().unwrap().contains(n)) { "go" } else { "wait" } }))
            .route("/trap-armed", get(move |Query(q): Query<HashMap<String, String>>| async move { arm_taken.lock().unwrap().extend(q.get("n").cloned()) }))
            .route("/input.html", get(|| async { Html(include_str!("../fixtures/input.html")) }))
            .route("/input-frame.html", get(|| async { Html(include_str!("../fixtures/input-frame.html")) }))
            .route("/input-victim.html", get(|| async { Html(include_str!("../fixtures/input-victim.html")) }))
            .route("/target.html", get(|| async { Html(include_str!("../fixtures/target.html")) }))
            // A sensitive address, answering after `delay` milliseconds.
            .route("/security", get(|Query(q): Query<HashMap<String, String>>| async move {
                tokio::time::sleep(Duration::from_millis(q.get("delay").and_then(|d| d.parse().ok()).unwrap_or(0))).await;
                Html(include_str!("../fixtures/victim.html"))
            }))
            .route("/device.html", get(|| async { Html(include_str!("../fixtures/device.html")) }))
            .route("/seen", get({
                let sink = submissions.clone();
                move |Query(seen): Query<HashMap<String, String>>| async move { sink.lock().unwrap().push(seen) }
            }))
            .route("/hop/from", get(|| async { Html(include_str!("../fixtures/hop.html")) }))
            .route("/hop/victim", get(|| async { page("<form method=\"post\" action=\"/hop/deleted\"><button type=\"submit\">Delete account</button></form>".into()) }))
            .route("/hop/deleted", post(|| async { page("<h1>Deleted</h1>".into()) }))
            .route("/slow.html", get(|| async { Html(include_str!("../fixtures/slow.html")) }))
            .route(
                "/slow.bin",
                get(move || async move {
                    let endless = futures_util::stream::unfold(Slow::new(serving), |s| async {
                        tokio::time::sleep(Duration::from_millis(200)).await;
                        Some((Ok::<_, std::io::Error>("a little more"), s))
                    });
                    let head = [(header::CONTENT_TYPE, "application/octet-stream"), (header::CONTENT_DISPOSITION, "attachment; filename=\"slow.bin\"")];
                    (head, axum::body::Body::from_stream(endless))
                }),
            )
            .route(
                "/report.bin",
                get(|| async { ([(header::CONTENT_TYPE, "application/octet-stream"), (header::CONTENT_DISPOSITION, "attachment; filename=\"report.bin\"")], REPORT) }),
            )
            // Where it leads is not in its own address.
            .route("/go", get(|| async { axum::response::Redirect::temporary("/item/delete") }))
            .route("/redirect", get(|Query(q): Query<HashMap<String, String>>| async move { axum::response::Redirect::temporary(q.get("to").map(String::as_str).unwrap_or("/")) }))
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
            )
            // Outermost, so a request counts whether or not the path exists.
            .layer(axum::middleware::from_fn(move |req: axum::extract::Request, next: axum::middleware::Next| {
                let host = req.headers().get(header::HOST).and_then(|v| v.to_str().ok()).unwrap_or("");
                seen.lock().unwrap().push((host.split(':').next().unwrap_or("").to_string(), req.uri().path().to_string()));
                next.run(req)
            }));
        let listener = tokio::net::TcpListener::bind("0.0.0.0:0").await.expect("bind the fixture server");
        let port = listener.local_addr().expect("fixture address").port();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let host = std::env::var("PERISCOPE_E2E_FIXTURE_HOST").unwrap_or_else(|_| "host.docker.internal".into());
        let blocked_host = std::env::var("PERISCOPE_E2E_BLOCKED_HOST").unwrap_or_else(|_| "blocked.docker.internal".into());
        Fixture { port, host, blocked_host, submissions, hits, slow, armed, ready, renamed }
    }

    /// The `/hit/..` paths asked for under `host`, sorted, each once.
    pub fn hits(&self, host: &str) -> Vec<String> {
        let mut paths: Vec<String> = self.hits.lock().unwrap().iter().filter(|(h, p)| h == host && p.starts_with("/hit/")).map(|(_, p)| p.clone()).collect();
        paths.sort();
        paths.dedup();
        paths
    }

    /// How many endless downloads are being served now.
    pub fn slow_downloads(&self) -> usize {
        self.slow.load(Ordering::SeqCst)
    }

    /// Arms the trap page opened with `?n=`, and returns once the page says it is armed.
    pub async fn arm_trap(&self, nth: usize) {
        let nth = nth.to_string();
        self.armed.lock().unwrap().insert(nth.clone());
        let armed = async {
            while !self.ready.lock().unwrap().contains(&nth) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(60), armed).await.expect("the trap page arms");
    }

    /// How many requests asked for `path`, under any host name.
    pub fn requests_for(&self, path: &str) -> usize {
        self.hits.lock().unwrap().iter().filter(|(_, p)| p == path).count()
    }

    /// How many requests of any kind named `host`.
    pub fn requests_to(&self, host: &str) -> usize {
        self.hits.lock().unwrap().iter().filter(|(h, _)| h == host).count()
    }

    /// The URL an engine uses to reach `path` on this server.
    pub fn url(&self, path: &str) -> String {
        format!("http://{}:{}{}", self.host, self.port, path)
    }

    /// The button of the second wizard page gets another label, as after a redesign.
    pub fn rename_wizard_button(&self) {
        self.renamed.store(true, Ordering::SeqCst);
    }

    /// How often `path` was asked for, under either name.
    pub fn asked(&self, path: &str) -> usize {
        self.hits.lock().unwrap().iter().filter(|(_, p)| p == path).count()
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
/// The questions answered so far.
pub struct Asks {
    seen: Arc<Mutex<Vec<Value>>>,
    task: tokio::task::JoinHandle<()>,
}

impl Asks {
    pub fn classes(&self) -> Vec<String> {
        self.seen.lock().unwrap().iter().filter_map(|q| q["class"].as_str().map(str::to_string)).collect()
    }

    /// What each question said the step would do.
    pub fn actions(&self) -> Vec<String> {
        self.seen.lock().unwrap().iter().filter_map(|q| q["action"].as_str().map(str::to_string)).collect()
    }
}

impl Drop for Asks {
    fn drop(&mut self) {
        self.task.abort();
    }
}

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
        let manager = Arc::new(Manager::new(registry.clone(), Arc::new(DriverConnector::new(registry)), profiles, CostBook::in_memory(), dir.path().to_path_buf()).with_private_hosts(&format!("{},{}", fixture.host, fixture.blocked_host)));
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
        let out = self.try_open(json!({"engine": self.engine, "purpose": "e2e check", "policy": policy})).await;
        self.session_id(&out)
    }

    /// The id in the text of a successful `session_open`.
    pub fn session_id(&self, out: &ToolOut) -> String {
        assert!(!out.is_error, "[{}] tool session_open failed: {}", self.engine, out.text);
        out.text.lines().find_map(|l| l.strip_prefix("session: ")).unwrap_or_else(|| panic!("[{}] no session id in: {}", self.engine, out.text)).trim().to_string()
    }

    /// `session_open` with these arguments, waiting out an engine that is still held by an earlier rig.
    pub async fn try_open(&self, args: Value) -> ToolOut {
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
        out
    }

    /// Signs in as the person (the owner token through the login route) and returns the cookie header value.
    pub async fn sign_in(&self) -> String {
        let resp = self.http.post(format!("{}/api/login", self.control)).json(&json!({"token": OWNER_TOKEN})).send().await.expect("login");
        assert!(resp.status().is_success(), "login answered {}", resp.status());
        let cookie = resp.headers().get(header::SET_COOKIE).expect("a session cookie").to_str().expect("cookie text");
        cookie.split(';').next().unwrap_or_default().to_string()
    }

    /// Answers each question the person is asked with `answer`, as their signed-in browser would, until dropped.
    pub async fn answer_asks(&self, answer: &'static str) -> Asks {
        let cookie = self.sign_in().await;
        let (http, control) = (self.http.clone(), self.control.clone());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let asked = seen.clone();
        let task = tokio::spawn(async move {
            loop {
                let waiting = http.get(format!("{control}/api/approvals")).header(header::COOKIE, &cookie).send().await;
                if let Ok(resp) = waiting {
                    for q in resp.json::<Vec<Value>>().await.unwrap_or_default() {
                        let url = format!("{control}/api/approvals/{}", q["id"].as_str().unwrap_or_default());
                        let sent = http.post(url).header(header::COOKIE, &cookie).header(header::ORIGIN, &control).json(&json!({"answer": answer})).send().await;
                        if sent.is_ok_and(|r| r.status().is_success()) {
                            asked.lock().unwrap().push(q);
                        }
                    }
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        });
        Asks { seen, task }
    }

    /// The questions waiting for the person signed in with `cookie`, as their screen reads them.
    pub async fn questions(&self, cookie: &str) -> Vec<Value> {
        let resp = self.http.get(format!("{}/api/approvals", self.control)).header(header::COOKIE, cookie).send().await.expect("approvals");
        resp.json().await.expect("a list of questions")
    }

    /// The person's answer to one question.
    pub async fn answer(&self, cookie: &str, id: &str, answer: &str) {
        let url = format!("{}/api/approvals/{id}", self.control);
        let sent = self.http.post(url).header(header::COOKIE, cookie).header(header::ORIGIN, &self.control).json(&json!({"answer": answer})).send().await;
        assert!(sent.expect("answer").status().is_success(), "the answer was not taken");
    }

    /// GET of a file: status and bytes, signed in with `cookie`, or with the owner bearer token when there is none.
    pub async fn download(&self, path: &str, cookie: Option<&str>) -> (u16, Vec<u8>) {
        let req = self.http.get(format!("{}{path}", self.control));
        let req = match cookie {
            Some(c) => req.header(header::COOKIE, c),
            None => req.bearer_auth(OWNER_TOKEN),
        };
        let resp = req.send().await.expect("GET a download");
        (resp.status().as_u16(), resp.bytes().await.expect("download body").to_vec())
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

    /// A REST call with the owner token; the status and the body as text.
    pub async fn rest(&self, method: reqwest::Method, path: &str, body: Option<Value>) -> (u16, String) {
        let mut req = self.http.request(method, format!("{}{path}", self.control)).bearer_auth(OWNER_TOKEN);
        if let Some(b) = body {
            req = req.header("content-type", "application/json").body(b.to_string());
        }
        let resp = req.send().await.expect("REST call");
        (resp.status().as_u16(), resp.text().await.unwrap_or_default())
    }

    /// A call from the person's signed-in browser, which alone writes a flow or starts a run of their own.
    pub async fn as_person(&self, method: reqwest::Method, path: &str, body: &str) -> (u16, String) {
        let req = self
            .http
            .request(method, format!("{}{path}", self.control))
            .header(header::COOKIE, self.sign_in().await)
            .header(header::ORIGIN, &self.control)
            .header(header::CONTENT_TYPE, "application/json");
        let resp = req.body(body.to_string()).send().await.expect("call as the person");
        (resp.status().as_u16(), resp.text().await.unwrap_or_default())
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
