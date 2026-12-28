use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use serde_json::{json, Value};
use tokio::sync::{broadcast, mpsc, watch, OnceCell};

use crate::conn::{Conn, Event, CLOSED_EVENT};
use crate::downloads::Downloads;
use crate::engine::{Engine, Protocol};
use crate::error::{Error, Result};
use crate::input::{self, Mods};
use crate::snapshot::{ElementBox, Seal, Snapshot};
use crate::types::{ConnectOptions, Frame, JsError, LayoutMode, MouseButton};

mod drag;
mod frames;
pub use frames::{FrameLookup, FrameRef};

// derive: the depth the walker reads frames to.
// An element named after a member takes its place on a document or a form, so both are read through the interfaces.
const FRAMES_JS: &str = "(() => { const out = []; \
const shadow = Object.getOwnPropertyDescriptor(Element.prototype, 'shadowRoot').get; \
const all = (r) => (Object.prototype.toString.call(r) === '[object ShadowRoot]' ? DocumentFragment : Document).prototype.querySelectorAll.call(r, '*'); \
const look = (root, depth) => { if (!root || depth > 4) return; for (const el of all(root)) { \
if (el.tagName === 'IFRAME' || el.tagName === 'FRAME') { if (el.src) out.push(String(el.src)); \
try { look(el.contentDocument, depth + 1); } catch (e) {} } \
const s = shadow.call(el); if (s) look(s, depth); } }; look(document, 0); return out; })()";

/// Names of the files chosen in any file input, hidden ones too, through open shadow roots and same-origin frames.
/// Frames nested too deep to look into are reported as one unnamed file, so the step is asked about.
/// derive: 50 names of 200 characters are more than the person's card holds; the rest is counted.
const FILES_JS: &str = "(() => { const out = []; \
const shadow = Object.getOwnPropertyDescriptor(Element.prototype, 'shadowRoot').get; \
const all = (r) => (Object.prototype.toString.call(r) === '[object ShadowRoot]' ? DocumentFragment : Document).prototype.querySelectorAll.call(r, '*'); \
const look = (root, depth) => { if (!root) return; \
if (depth > 4) { out.push('(a frame too deep to check)'); return; } for (const el of all(root)) { \
if (el.localName === 'input' && el.type === 'file' && el.files) { for (const f of el.files) out.push(String(f.name)); } \
const s = shadow.call(el); if (s) look(s, depth); \
if (el.localName === 'iframe' || el.localName === 'frame') { try { look(el.contentDocument, depth + 1); } catch (e) {} } \
} }; look(document, 0); const names = out.slice(0, 50).map((n) => n.length > 200 ? n.slice(0, 200) + '...' : n); \
if (out.length > 50) names.push('(and ' + (out.length - 50) + ' more files)'); return names; })()";

/// What makes an agent's click safe to send as engine input (js/guard.js).
const GUARD_JS: &str = include_str!("../js/guard.js");
const GUARD_WORLD: &str = "periscope-guard";
const CLICKED: &str = "__periscopeClicked";
// derive: the report is sent before the engine answers the release and only has to cross another pipe; two seconds is
// far past that on a loaded machine, and only an act that was stopped waits them out.
const REPORT_WAIT: Duration = Duration::from_secs(2);

/// The calls that put the guard into every document of a session, those already open included.
fn guard_calls() -> [(&'static str, Value); 2] {
    [
        ("Page.addScriptToEvaluateOnNewDocument", json!({"source": GUARD_JS, "worldName": GUARD_WORLD, "runImmediately": true})),
        ("Runtime.addBinding", json!({"name": CLICKED, "executionContextName": GUARD_WORLD})),
    ]
}

/// The page script as one expression that evaluates to its object (`roleOf` and `nameOf` among its members).
pub const WALKER_JS: &str = include_str!("../js/walker.js");

/// What one browser handle shares with its contexts and pages.
pub(crate) struct BrowserInner {
    pub conn: Arc<Conn>,
    pub engine: Engine,
    pub opts: ConnectOptions,
    pub version: String,
    /// Attached pages by target id.
    pub pages: Mutex<HashMap<String, Page>>,
    /// Browser contexts this handle created.
    pub ctxs: Mutex<HashSet<String>>,
    pub popups: Popups,
    pub downloads: Arc<Downloads>,
}

/// A window that has not made a request yet. It answers few calls before `resume`: one opened with `noopener` answers
/// none, so anything it needs beforehand is sent with `Page::post`.
#[derive(Clone)]
pub struct Popup {
    pub page: Page,
    /// Target id of the page that opened it.
    pub opener: String,
    pub(crate) resumed: Arc<AtomicBool>,
}

impl Popup {
    pub fn resume(&self) {
        if !self.resumed.swap(true, Ordering::SeqCst) {
            self.page.post("Runtime.runIfWaitingForDebugger", json!({}));
        }
    }
}

#[derive(Default)]
pub(crate) struct Popups {
    pub(crate) started: OnceCell<()>,
    pub(crate) listeners: Mutex<HashMap<String, Vec<mpsc::UnboundedSender<Popup>>>>,
}

impl Popups {
    /// Ends the streams of a context that closes.
    pub(crate) fn forget(&self, ctx: &str) {
        self.listeners.lock().unwrap().remove(ctx);
    }
}

#[derive(Clone)]
pub struct Page {
    inner: Arc<PageInner>,
}

struct PageInner {
    browser: Arc<BrowserInner>,
    ctx: Option<String>,
    target: String,
    session: String,
    state: Arc<Mutex<PageState>>,
    /// Advances whenever an event changes the page state, waking `wait_network_idle` without polling.
    net: watch::Sender<u64>,
    /// The running screencast, if any; see `cast.rs`.
    cast: Mutex<Option<Arc<crate::cast::Slot>>>,
}

#[derive(Default)]
pub(crate) struct PageState {
    pub inflight: HashMap<String, Instant>,
    pub last_activity: Option<Instant>,
    pub max_req_dur: Duration,
    pub errors: Vec<JsError>,
    /// Buttons currently held (for `buttons` on move events).
    pub buttons: u32,
    /// Last viewport point the pointer was moved or pressed at; wheel events dispatch there.
    pub mouse_x: f64,
    pub mouse_y: f64,
    /// Modifier keys currently held down, carried on mouse and wheel events.
    pub mods: Mods,
    /// Cached geometry probe of the current document.
    pub layout: Option<bool>,
    pub closed: bool,
    /// URLs the request filter refused, until the owner of the page drains them.
    pub blocked: Vec<String>,
    /// One predicate per held navigation under way, and the address the last one stopped.
    pub holds: Vec<fn(&str) -> bool>,
    pub held: Option<String>,
    /// Child target sessions (workers, out-of-process frames) auto-attached from this page.
    pub child_sessions: HashSet<String>,
    /// Worker targets attached to this page: target id -> URL.
    pub workers: HashMap<String, String>,
    /// Child session id -> worker target id, for cleanup on detach.
    pub worker_sessions: HashMap<String, String>,
    /// Frame id -> child session id, for out-of-process frames.
    pub frame_sessions: HashMap<String, String>,
    /// The main frame's id, once known.
    pub main_frame: Option<String>,
}

/// Folds one protocol event into the page state. Pure so it can be tested with recorded frames.
pub(crate) fn apply_event(st: &mut PageState, session: &str, target: &str, ev: &Event, now: Instant) {
    let p = &ev.params;
    let ours = ev.session_id.as_deref() == Some(session)
        || ev.session_id.as_deref().is_some_and(|s| st.child_sessions.contains(s));
    match ev.method.as_str() {
        CLOSED_EVENT => st.closed = true,
        "Target.detachedFromTarget" if p["sessionId"] == session => st.closed = true,
        "Target.targetDestroyed" if p["targetId"] == target => st.closed = true,
        _ if !ours => {}
        "Network.requestWillBeSent" => {
            if !matches!(p["type"].as_str(), Some("WebSocket" | "EventSource")) {
                if let Some(id) = p["requestId"].as_str() {
                    st.inflight.insert(id.to_string(), now);
                }
            }
            st.last_activity = Some(now);
        }
        "Network.loadingFinished" | "Network.loadingFailed" => {
            if let Some(start) = p["requestId"].as_str().and_then(|id| st.inflight.remove(id)) {
                st.max_req_dur = st.max_req_dur.max(now.saturating_duration_since(start));
            }
            st.last_activity = Some(now);
        }
        "Runtime.exceptionThrown" => {
            let d = &p["exceptionDetails"];
            let text = d["exception"]["description"].as_str().or_else(|| d["text"].as_str()).unwrap_or("exception").to_string();
            st.errors.push(JsError {
                kind: "exception".into(),
                text,
                url: d["url"].as_str().map(str::to_string),
                line: d["lineNumber"].as_u64().map(|l| l as u32 + 1),
            });
        }
        "Runtime.consoleAPICalled" if p["type"] == "error" => {
            let text = p["args"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|a| match a.get("value") {
                    Some(Value::String(s)) => s.clone(),
                    Some(v) => v.to_string(),
                    None => a["description"].as_str().unwrap_or("").to_string(),
                })
                .collect::<Vec<_>>()
                .join(" ");
            let frame = &p["stackTrace"]["callFrames"][0];
            st.errors.push(JsError { kind: "console.error".into(), text, url: frame["url"].as_str().map(str::to_string), line: frame["lineNumber"].as_u64().map(|l| l as u32 + 1) });
        }
        "Log.entryAdded" if p["entry"]["level"] == "error" => {
            let e = &p["entry"];
            st.errors.push(JsError { kind: "log.error".into(), text: e["text"].as_str().unwrap_or("").into(), url: e["url"].as_str().map(str::to_string), line: e["lineNumber"].as_u64().map(|l| l as u32 + 1) });
        }
        "Page.frameNavigated" if p["frame"].get("parentId").is_none() => {
            // A new document aborts the old document's requests; Chromium may not report each one as failed,
            // so drop them here or one aborted preload would keep every later `networkidle` from settling.
            st.inflight.clear();
            st.layout = None;
            st.max_req_dur = Duration::ZERO;
        }
        "Target.attachedToTarget" if ev.session_id.as_deref() == Some(session) => {
            let t = &p["targetInfo"];
            if matches!(t["type"].as_str(), Some("worker" | "service_worker" | "shared_worker")) {
                if let (Some(id), Some(child)) = (t["targetId"].as_str(), p["sessionId"].as_str()) {
                    st.workers.insert(id.to_string(), t["url"].as_str().unwrap_or("").to_string());
                    st.worker_sessions.insert(child.to_string(), id.to_string());
                }
            }
        }
        "Target.detachedFromTarget" => {
            if let Some(child) = p["sessionId"].as_str() {
                if let Some(id) = st.worker_sessions.remove(child) {
                    st.workers.remove(&id);
                }
                st.frame_sessions.retain(|_, s| s != child);
            }
        }
        _ => {}
    }
}

/// Quiet period required after the last network activity: twice the slowest observed request, bounded.
/// The old lower bound was 100 ms with no upper bound, so one slow asset made every later `networkidle`
/// wait seconds long. The upper bound keeps the settle gap a fixed small cost while still catching the
/// requests a page starts right after a response.
pub(crate) fn quiet_period(st: &PageState) -> Duration {
    (st.max_req_dur * 2).clamp(Duration::from_millis(50), Duration::from_millis(100))
}

pub(crate) fn is_network_idle(st: &PageState, now: Instant) -> bool {
    st.inflight.is_empty() && st.last_activity.map_or(true, |t| now.saturating_duration_since(t) >= quiet_period(st))
}

/// A `Page.screencastFrame` event as (frame, ack session id).
pub(crate) fn parse_screencast_frame(params: &Value) -> Option<(Frame, u64)> {
    let data = params.get("data")?.as_str()?;
    let jpeg = base64::engine::general_purpose::STANDARD.decode(data).ok()?;
    let ack = params.get("sessionId")?.as_u64()?;
    let m = &params["metadata"];
    let dim = |k: &str| m[k].as_f64().filter(|v| *v > 0.0).map(|v| v.round() as u32);
    Some((Frame { jpeg, width: dim("deviceWidth"), height: dim("deviceHeight") }, ack))
}

/// One protocol event of a page's session.
#[derive(Debug, Clone)]
pub struct PageEvent {
    pub method: String,
    pub params: Value,
}

/// The main document's network response from a navigation.
#[derive(Debug, Clone)]
pub struct NavigationResponse {
    pub url: String,
    pub status: u16,
    /// Lower-case header names.
    pub headers: Vec<(String, String)>,
}

/// The events of one page. `next` ends with `None` when the page or the connection closes.
pub struct PageEvents {
    rx: broadcast::Receiver<Event>,
    session: String,
    progress: Arc<Progress>,
}

/// How far a reader of events is, in events of the whole browser.
#[derive(Debug, Default)]
pub struct Progress {
    read: AtomicU64,
    sent: AtomicU64,
}

impl Progress {
    pub fn new(read: u64, sent: u64) -> Progress {
        Progress { read: read.into(), sent: sent.into() }
    }

    /// Events read, and events sent when the last one was read.
    pub fn now(&self) -> (u64, u64) {
        (self.read.load(Ordering::SeqCst), self.sent.load(Ordering::SeqCst))
    }
}

impl PageEvents {
    pub fn progress(&self) -> Arc<Progress> {
        self.progress.clone()
    }

    pub async fn next(&mut self) -> Option<PageEvent> {
        loop {
            if let Ok(e) = self.next_or_lost().await? {
                return Some(e);
            }
        }
    }

    /// The next event, or how many events of the browser came too fast for this reader and are lost.
    pub async fn next_or_lost(&mut self) -> Option<std::result::Result<PageEvent, u64>> {
        loop {
            let got = self.rx.recv().await;
            let passed = if let Err(broadcast::error::RecvError::Lagged(n)) = got { n } else { 1 };
            let read = self.progress.read.fetch_add(passed, Ordering::SeqCst) + passed;
            self.progress.sent.store(read + self.rx.len() as u64, Ordering::SeqCst);
            match got {
                Ok(ev) if ev.method == CLOSED_EVENT => return None,
                Ok(ev) if ev.method == "Target.detachedFromTarget" && ev.params["sessionId"] == self.session.as_str() => return None,
                Ok(ev) if ev.session_id.as_deref() == Some(self.session.as_str()) => return Some(Ok(PageEvent { method: ev.method, params: ev.params })),
                Ok(_) => {}
                Err(broadcast::error::RecvError::Lagged(n)) => return Some(Err(n)),
                Err(_) => return None,
            }
        }
    }
}

impl Page {
    pub(crate) async fn attach(browser: &Arc<BrowserInner>, ctx: Option<String>, target: String) -> Result<Page> {
        let rx = browser.conn.subscribe();
        let r = browser.conn.call("Target.attachToTarget", json!({"targetId": target, "flatten": true}), None).await?;
        let session = r["sessionId"].as_str().ok_or_else(|| Error::protocol("attachToTarget returned no sessionId"))?.to_string();
        let page = Page::follow(browser, ctx, target.clone(), session, rx);
        for m in ["Page.enable", "Runtime.enable", "Network.enable", "Log.enable"] {
            let _ = page.cdp(m, json!({})).await;
        }
        let _ = page.cdp("Page.setLifecycleEventsEnabled", json!({"enabled": true})).await;
        if browser.engine == Engine::Chromium {
            for (method, params) in guard_calls() {
                let _ = page.cdp(method, params).await;
            }
        }
        if browser.engine.protocol() == Protocol::Cdp {
            // Worker script requests start on the page session but finish on the worker's session.
            // Attach to child targets before they run so their Network events are seen here.
            let _ = page.cdp("Target.setAutoAttach", json!({"autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true})).await;
        }
        browser.pages.lock().unwrap().insert(target, page.clone());
        Ok(page)
    }

    /// A page on a session the browser attached itself. The page may still be held, when it answers no call, so its
    /// set-up is posted.
    pub(crate) fn adopt(browser: &Arc<BrowserInner>, ctx: Option<String>, target: String, session: String) -> Page {
        let page = Page::follow(browser, ctx, target.clone(), session, browser.conn.subscribe());
        for m in ["Page.enable", "Runtime.enable", "Network.enable", "Log.enable"] {
            page.post(m, json!({}));
        }
        page.post("Page.setLifecycleEventsEnabled", json!({"enabled": true}));
        if browser.engine == Engine::Chromium {
            for (method, params) in guard_calls() {
                page.post(method, params);
            }
        }
        page.post("Target.setAutoAttach", json!({"autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true}));
        browser.pages.lock().unwrap().insert(target, page.clone());
        page
    }

    /// Sends one call on this page's session without waiting for its answer.
    pub fn post(&self, method: &str, params: Value) {
        self.inner.browser.conn.post(method, params, Some(&self.inner.session));
    }

    fn follow(browser: &Arc<BrowserInner>, ctx: Option<String>, target: String, session: String, mut rx: broadcast::Receiver<Event>) -> Page {
        let state = Arc::new(Mutex::new(PageState::default()));
        let (net, _net_rx) = watch::channel(0u64);
        {
            let (state, session, target) = (state.clone(), session.clone(), target.clone());
            let net = net.clone();
            let conn = browser.conn.clone();
            let guarded = browser.engine == Engine::Chromium;
            tokio::spawn(async move {
                loop {
                    match rx.recv().await {
                        Ok(ev) => {
                            let end = ev.method == CLOSED_EVENT;
                            let parent_ours = ev.session_id.as_deref() == Some(session.as_str())
                                || ev.session_id.as_deref().is_some_and(|s| state.lock().unwrap().child_sessions.contains(s));
                            if ev.method == "Target.attachedToTarget" && parent_ours {
                                if let Some(child) = ev.params["sessionId"].as_str() {
                                    let child = child.to_string();
                                    let kind = ev.params["targetInfo"]["type"].as_str().unwrap_or("").to_string();
                                    state.lock().unwrap().child_sessions.insert(child.clone());
                                    let waiting = ev.params["waitingForDebugger"].as_bool().unwrap_or(false);
                                    let (c, shared) = (conn.clone(), state.clone());
                                    let (ch, kd) = (child.clone(), kind.clone());
                                    tokio::spawn(async move {
                                        // A paused worker only answers Network.enable once resumed, so send the resume
                                        // together with it; a frame does its page/runtime setup before resuming.
                                        if matches!(kd.as_str(), "iframe" | "page" | "webview") {
                                            let _ = c.call("Network.enable", json!({}), Some(&ch)).await;
                                            let _ = c.call("Page.enable", json!({}), Some(&ch)).await;
                                            let _ = c.call("Runtime.enable", json!({}), Some(&ch)).await;
                                            if guarded {
                                                // Before the frame runs: a press on it must find it unarmed.
                                                for (method, params) in guard_calls() {
                                                    let _ = c.call(method, params, Some(&ch)).await;
                                                }
                                            }
                                            if let Ok(tree) = c.call("Page.getFrameTree", json!({}), Some(&ch)).await {
                                                if let Some(fid) = tree["frameTree"]["frame"]["id"].as_str() {
                                                    shared.lock().unwrap().frame_sessions.insert(fid.to_string(), ch.clone());
                                                }
                                            }
                                            let _ = c.call("Target.setAutoAttach", json!({"autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true}), Some(&ch)).await;
                                            if waiting {
                                                let _ = c.call("Runtime.runIfWaitingForDebugger", json!({}), Some(&ch)).await;
                                            }
                                        } else if waiting {
                                            let net = c.call("Network.enable", json!({}), Some(&ch));
                                            let resume = c.call("Runtime.runIfWaitingForDebugger", json!({}), Some(&ch));
                                            let _ = tokio::join!(net, resume);
                                        } else {
                                            let _ = c.call("Network.enable", json!({}), Some(&ch)).await;
                                        }
                                    });
                                }
                            } else if ev.method == "Target.detachedFromTarget" {
                                if let Some(child) = ev.params["sessionId"].as_str() {
                                    state.lock().unwrap().child_sessions.remove(child);
                                }
                            }
                            {
                                let mut st = state.lock().unwrap();
                                apply_event(&mut st, &session, &target, &ev, Instant::now());
                            }
                            net.send_modify(|n| *n = n.wrapping_add(1));
                            if end {
                                break;
                            }
                        }
                        Err(broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(_) => break,
                    }
                }
            });
        }
        Page { inner: Arc::new(PageInner { browser: browser.clone(), ctx, target: target.clone(), session, state, net, cast: Mutex::default() }) }
    }

    pub(crate) fn ctx(&self) -> Option<&String> {
        self.inner.ctx.as_ref()
    }

    pub(crate) fn cast_slot(&self) -> &Mutex<Option<Arc<crate::cast::Slot>>> {
        &self.inner.cast
    }

    pub(crate) fn engine(&self) -> Engine {
        self.inner.browser.engine
    }

    pub(crate) fn is_session(&self, id: Option<&str>) -> bool {
        id == Some(self.inner.session.as_str())
    }

    pub(crate) fn events_of_browser(&self) -> broadcast::Receiver<Event> {
        self.inner.browser.conn.subscribe()
    }

    pub(crate) fn is_closed(&self) -> bool {
        self.inner.state.lock().unwrap().closed || self.inner.browser.conn.is_closed()
    }

    /// One protocol call on this page's session.
    pub(crate) async fn cdp(&self, method: &str, params: Value) -> Result<Value> {
        self.inner.browser.conn.call(method, params, Some(&self.inner.session)).await
    }

    fn timeout(&self) -> Duration {
        self.inner.browser.opts.timeout
    }

    pub fn id(&self) -> String {
        self.inner.target.clone()
    }

    /// Navigates and waits for the load event (or `document.readyState == complete`).
    pub async fn goto(&self, url: &str) -> Result<()> {
        self.goto_with_response(url).await.map(|_| ())
    }

    /// `goto`, except that a redirect of the document to an address `held` names is not requested: the navigation
    /// fails with [`Error::Held`]. It works through the request filter, so only where one is installed.
    pub async fn goto_held(&self, url: &str, held: fn(&str) -> bool) -> Result<Option<NavigationResponse>> {
        // Released on drop, so a call that is cancelled holds nothing afterwards.
        struct Hold<'a>(&'a Page);
        impl Drop for Hold<'_> {
            fn drop(&mut self) {
                self.0.inner.state.lock().unwrap().holds.pop();
            }
        }
        {
            let mut state = self.inner.state.lock().unwrap();
            state.held = None;
            state.holds.push(held);
        }
        let _hold = Hold(self);
        let went = self.goto_with_response(url).await;
        match self.inner.state.lock().unwrap().held.take() {
            Some(to) => Err(Error::Held(to)),
            None => went,
        }
    }

    /// Like `goto`, and returns the main document response when the engine reported one.
    pub async fn goto_with_response(&self, url: &str) -> Result<Option<NavigationResponse>> {
        let rx = self.inner.browser.conn.subscribe();
        self.inner.state.lock().unwrap().layout = None;
        let r = self.cdp("Page.navigate", json!({"url": url})).await?;
        if let Some(err) = r["errorText"].as_str().filter(|e| !e.is_empty()) {
            return Err(Error::protocol(format!("navigation failed: {err}")));
        }
        if r.get("loaderId").is_none() {
            return Ok(None); // same-document navigation: no load event follows
        }
        self.wait_load(rx).await
    }

    async fn wait_load(&self, mut rx: broadcast::Receiver<Event>) -> Result<Option<NavigationResponse>> {
        let deadline = tokio::time::Instant::now() + self.timeout();
        let mut poll_from = tokio::time::Instant::now() + Duration::from_millis(500);
        let mut response: Option<NavigationResponse> = None;
        loop {
            let now = tokio::time::Instant::now();
            if now >= deadline {
                return Err(Error::Timeout("page did not finish loading".into()));
            }
            let wake = if now >= poll_from { now + Duration::from_millis(200) } else { poll_from };
            match tokio::time::timeout_at(wake.min(deadline), rx.recv()).await {
                Ok(Ok(ev)) => {
                    if ev.method == CLOSED_EVENT {
                        return Err(Error::Closed);
                    }
                    if ev.session_id.as_deref() == Some(self.inner.session.as_str()) {
                        if ev.method == "Network.responseReceived" && ev.params["type"] == "Document" {
                            let r = &ev.params["response"];
                            let status = r["status"].as_u64().unwrap_or(0) as u16;
                            let mut headers: Vec<(String, String)> = r["headers"]
                                .as_object()
                                .map(|h| h.iter().map(|(k, v)| (k.to_ascii_lowercase(), v.as_str().unwrap_or("").to_string())).collect())
                                .unwrap_or_default();
                            headers.sort();
                            response = Some(NavigationResponse { url: r["url"].as_str().unwrap_or("").to_string(), status, headers });
                        }
                        if ev.method == "Page.loadEventFired" || (ev.method == "Page.lifecycleEvent" && ev.params["name"] == "load") {
                            return Ok(response);
                        }
                    }
                }
                Ok(Err(broadcast::error::RecvError::Lagged(_))) => {}
                Ok(Err(_)) => return Err(Error::Closed),
                Err(_) => {
                    if tokio::time::Instant::now() >= poll_from && matches!(self.evaluate("document.readyState").await, Ok(Value::String(s)) if s == "complete") {
                        return Ok(response);
                    }
                    poll_from = tokio::time::Instant::now() + Duration::from_millis(200);
                }
            }
        }
    }

    pub async fn url(&self) -> Result<String> {
        Ok(self.evaluate("location.href").await?.as_str().unwrap_or("").to_string())
    }

    /// The id of the main frame (cached once fetched).
    pub async fn main_frame_id(&self) -> Result<String> {
        if let Some(id) = self.inner.state.lock().unwrap().main_frame.clone() {
            return Ok(id);
        }
        let r = self.cdp("Page.getFrameTree", json!({})).await?;
        let id = r["frameTree"]["frame"]["id"].as_str().ok_or_else(|| Error::protocol("getFrameTree returned no frame id"))?.to_string();
        self.inner.state.lock().unwrap().main_frame = Some(id.clone());
        Ok(id)
    }

    /// Workers currently attached to this page: `(target id, url)`, sorted by id.
    pub fn workers(&self) -> Vec<(String, String)> {
        let st = self.inner.state.lock().unwrap();
        let mut v: Vec<(String, String)> = st.workers.iter().map(|(k, u)| (k.clone(), u.clone())).collect();
        v.sort();
        v
    }

    /// Evaluates `expression` in the frame `frame_id` (the main frame when `None` or empty). Out-of-process
    /// frames are reached through their auto-attached child session.
    pub async fn evaluate_in_frame(&self, frame_id: Option<&str>, expression: &str) -> Result<Value> {
        let Some(frame_id) = frame_id.filter(|f| !f.is_empty()) else { return self.evaluate(expression).await };
        if self.main_frame_id().await.map(|m| m == frame_id).unwrap_or(false) {
            return self.evaluate(expression).await;
        }
        let cached = self.inner.state.lock().unwrap().frame_sessions.get(frame_id).cloned();
        let mut candidates: Vec<String> = Vec::new();
        if let Some(s) = cached {
            candidates.push(s);
        }
        candidates.push(self.inner.session.clone());
        {
            let st = self.inner.state.lock().unwrap();
            for child in &st.child_sessions {
                if !candidates.contains(child) {
                    candidates.push(child.clone());
                }
            }
        }
        let mut ctx: Option<(String, i64)> = None;
        for sess in candidates {
            let call = json!({"frameId": frame_id, "worldName": "periscope-test", "grantUniveralAccess": true});
            match self.inner.browser.conn.call("Page.createIsolatedWorld", call, Some(&sess)).await {
                Ok(r) => {
                    if let Some(id) = r["executionContextId"].as_i64() {
                        if sess != self.inner.session {
                            self.inner.state.lock().unwrap().frame_sessions.insert(frame_id.to_string(), sess.clone());
                        }
                        ctx = Some((sess, id));
                        break;
                    }
                }
                Err(_) => continue,
            }
        }
        let Some((sess, context_id)) = ctx else {
            return Err(Error::protocol(format!("frame not found: {frame_id}")));
        };
        let params = json!({"expression": expression, "contextId": context_id, "awaitPromise": true, "returnByValue": true, "userGesture": true});
        let r = self.inner.browser.conn.call("Runtime.evaluate", params, Some(&sess)).await?;
        match script_result(r) {
            Err(Error::Script(_)) => Err(Error::Script(SCRIPT_FAILED.to_string())),
            other => other,
        }
    }
    pub async fn title(&self) -> Result<String> {
        Ok(self.evaluate("document.title").await?.as_str().unwrap_or("").to_string())
    }

    /// Evaluates a JS expression (promises are awaited) and returns its JSON value. Exception text comes from the
    /// page and is never passed on: the caller only learns that the script failed.
    pub async fn evaluate(&self, expression: &str) -> Result<Value> {
        match self.evaluate_raw(expression).await {
            Err(Error::Script(_)) => Err(Error::Script(SCRIPT_FAILED.to_string())),
            other => other,
        }
    }

    /// `evaluate` for a caller that owns the page it drives (a test of its own app): a script error keeps the page's
    /// own message and stack text, which is what the person reading a failed test needs. Never use it on a page the
    /// caller does not control, where that text is untrusted. `timeout` bounds this one call, so a wait written in
    /// page script can run as long as the caller allows.
    pub async fn evaluate_trusted(&self, expression: &str, timeout: Duration) -> Result<Value> {
        let params = json!({"expression": expression, "awaitPromise": true, "returnByValue": true, "userGesture": true});
        let r = self.inner.browser.conn.call_timeout("Runtime.evaluate", params, Some(&self.inner.session), timeout).await?;
        script_result(r)
    }

    /// Runs `source` in the current document and in every document this page loads afterwards, before the page's
    /// own scripts. CDP only: the BiDi preload script call is not wired.
    pub async fn add_init_script(&self, source: &str) -> Result<()> {
        if self.inner.browser.engine.protocol() == Protocol::Bidi {
            return Err(Error::Unsupported("init scripts are not wired for WebDriver BiDi".into()));
        }
        self.cdp("Page.addScriptToEvaluateOnNewDocument", json!({"source": source})).await?;
        self.evaluate_trusted(source, self.timeout()).await.map(|_| ())
    }

    /// Registers `source` for every document this page loads afterwards, before the page's own scripts, and leaves
    /// the current document alone. CDP only.
    pub async fn add_init_script_for_new_documents(&self, source: &str) -> Result<()> {
        if self.inner.browser.engine.protocol() == Protocol::Bidi {
            return Err(Error::Unsupported("init scripts are not wired for WebDriver BiDi".into()));
        }
        self.cdp("Page.addScriptToEvaluateOnNewDocument", json!({"source": source})).await.map(|_| ())
    }

    /// One raw protocol call on this page's session, for a caller that owns the page (a test of its own app). Not
    /// reached from any agent path: those go through the typed calls above. CDP only.
    pub async fn protocol_call(&self, method: &str, params: Value) -> Result<Value> {
        if self.inner.browser.engine.protocol() == Protocol::Bidi {
            return Err(Error::Unsupported("raw protocol calls are CDP only".into()));
        }
        self.cdp(method, params).await
    }

    /// How many calls the page's browser was sent so far, by every page of it. For tests that keep an action from
    /// growing more round trips.
    pub fn calls_sent(&self) -> u64 {
        self.inner.browser.conn.calls_sent()
    }

    /// The protocol events of this page's session from now on, with the page's own close as the end of the stream.
    pub fn events(&self) -> PageEvents {
        PageEvents { rx: self.inner.browser.conn.subscribe(), session: self.inner.session.clone(), progress: Arc::default() }
    }

    async fn evaluate_raw(&self, expression: &str) -> Result<Value> {
        let r = self
            .cdp("Runtime.evaluate", json!({"expression": expression, "awaitPromise": true, "returnByValue": true, "userGesture": true}))
            .await?;
        script_result(r)
    }

    /// Calls `<walker>.<op>(args)`. The script is injected on every call and never looked up on the page, where a
    /// hostile page could have put its own object.
    async fn walker(&self, op: &str, args: &[Value]) -> Result<Value> {
        let a = args.iter().map(Value::to_string).collect::<Vec<_>>().join(",");
        let expr = format!("{WALKER_JS}.{op}({a})");
        match self.evaluate_raw(&expr).await {
            Err(Error::Script(m)) => Err(known_script_error(&m, args.first().and_then(Value::as_str).unwrap_or(""))),
            other => other,
        }
    }

    pub async fn snapshot(&self) -> Result<Snapshot> {
        Snapshot::from_walker(self.walker("snapshot", &[]).await?)
    }

    /// The ref of the interactive element at a viewport point, stamped by the last snapshot.
    pub async fn ref_at(&self, x: f64, y: f64) -> Result<Option<String>> {
        Ok(self.walker("refAt", &[json!(x), json!(y)]).await?.as_str().map(str::to_string))
    }

    /// The ref of the element that has the focus, stamped by the last snapshot.
    pub async fn active_ref(&self) -> Result<Option<String>> {
        Ok(self.walker("activeRef", &[]).await?.as_str().map(str::to_string))
    }

    /// The addresses of the frames in the page, through open shadow roots and same-origin frames. A cross-origin
    /// frame gives the address its element names, not where it went since.
    pub async fn frame_urls(&self) -> Result<Vec<String>> {
        let found = self.evaluate(FRAMES_JS).await?;
        serde_json::from_value(found).map_err(|e| Error::protocol(format!("bad frame list: {e}")))
    }

    /// The names of the files the page holds in its file inputs: a submit sends them.
    pub async fn chosen_files(&self) -> Result<Vec<String>> {
        let found = self.evaluate(FILES_JS).await?;
        serde_json::from_value(found).map_err(|e| Error::protocol(format!("bad file list: {e}")))
    }

    /// Whether coordinate input is used for this document.
    async fn use_layout(&self) -> Result<bool> {
        match self.inner.browser.opts.layout {
            LayoutMode::Real => return Ok(true),
            LayoutMode::Dom => return Ok(false),
            LayoutMode::Auto => {}
        }
        self.has_layout().await
    }

    async fn require_layout(&self) -> Result<()> {
        if self.use_layout().await? {
            Ok(())
        } else {
            Err(Error::Unsupported("page has no layout: use ref actions (click, type_text, select, submit)".into()))
        }
    }

    pub async fn click(&self, reference: &str) -> Result<()> {
        if self.use_layout().await? {
            let r = self.walker("rect", &[json!(reference)]).await?;
            if r["w"].as_f64().unwrap_or(0.0) > 0.0 && r["h"].as_f64().unwrap_or(0.0) > 0.0 {
                return self.mouse_click(r["x"].as_f64().unwrap_or(0.0), r["y"].as_f64().unwrap_or(0.0)).await;
            }
        }
        self.walker("domClick", &[json!(reference)]).await.map(|_| ())
    }

    /// Replaces the field's content with `text`.
    pub async fn type_text(&self, reference: &str, text: &str) -> Result<()> {
        if self.use_layout().await? {
            self.walker("focus", &[json!(reference), json!(true)]).await?;
            // A focus() that did not take leaves the keys going to whatever was focused before, e.g. a password field.
            if self.walker("focused", &[json!(reference)]).await?.as_bool() != Some(true) {
                return Err(known_script_error(&format!("NOT_EDITABLE {reference}"), reference));
            }
            let real = if text.is_empty() { self.key("Delete").await } else { self.insert_text(text).await };
            match real {
                Err(Error::Protocol { .. }) | Err(Error::Unsupported(_)) => {}
                Err(e) => return Err(e),
                // An engine may acknowledge key input it never applied, so the field is read back before trusting it.
                Ok(()) => {
                    if self.walker("holds", &[json!(reference), json!(text)]).await.map(|v| v.as_bool().unwrap_or(true)).unwrap_or(true) {
                        return Ok(());
                    }
                }
            }
        }
        self.walker("domType", &[json!(reference), json!(text)]).await.map(|_| ())
    }

    /// Selects the option whose value or visible label equals `value`.
    pub async fn select(&self, reference: &str, value: &str) -> Result<()> {
        self.walker("domSelect", &[json!(reference), json!(value)]).await.map(|_| ())
    }

    /// The acts of an agent. Each goes ahead only if `reference` is still what `seal` (from the snapshot the act was
    /// judged on) says, checked and done in one evaluation: the page cannot move or change in between. Their events
    /// are made in the page, not sent by the engine, which would deliver them to whatever is there by then.
    /// Where the element lies in the picture of the page, for a person to see; `None` when none of it shows. It fails
    /// like an act when the element is no longer what the seal says.
    pub async fn element_box(&self, reference: &str, seal: &Seal) -> Result<Option<ElementBox>> {
        // Lightpanda draws nothing: it gives boxes, and no picture they are true of.
        if self.engine() == Engine::Lightpanda {
            return Ok(None);
        }
        let found = self.walker("box", &[json!(reference), json!(seal)]).await?;
        serde_json::from_value(found).map_err(|e| Error::protocol(format!("the box of an element: {e}")))
    }

    pub async fn click_sealed(&self, reference: &str, seal: &Seal) -> Result<()> {
        if self.engine() == Engine::Chromium && self.use_layout().await? {
            return self.click_guarded(reference, seal).await;
        }
        self.act(reference, seal, "click", "").await
    }

    /// Runs `expression` in the world the top document's guard lives in (js/guard.js). For the tests of the guard.
    #[doc(hidden)]
    pub async fn in_guard_world(&self, expression: &str) -> Result<Value> {
        let world = self.cdp("Page.createIsolatedWorld", json!({"frameId": self.inner.target, "worldName": GUARD_WORLD})).await?;
        let r = self.cdp("Runtime.evaluate", json!({"expression": expression, "contextId": world["executionContextId"], "returnByValue": true})).await?;
        if r.get("exceptionDetails").is_some() {
            return Err(Error::Script(SCRIPT_FAILED.to_string()));
        }
        Ok(r["result"]["value"].clone())
    }

    /// A click as engine input. The check runs in the page; the element it checked is handed to the guard's world,
    /// which arms that one document for one press on it (js/guard.js). Wherever else the press lands it does nothing.
    /// The step is reported as changed only where the guard says it held the press. Where nothing says either way, a
    /// held press in a document that was never armed included, the click may have happened.
    async fn click_guarded(&self, reference: &str, seal: &Seal) -> Result<()> {
        static TOKEN: AtomicU64 = AtomicU64::new(0);
        let token = TOKEN.fetch_add(1, Ordering::Relaxed).to_string();
        let changed = || Error::PageChanged(reference.to_string());
        let aim = format!("{WALKER_JS}.aim({},{})", json!(reference), json!(seal));
        let r = self.cdp("Runtime.evaluate", json!({"expression": aim})).await?;
        known(r.clone(), reference)?;
        let element = r["result"]["objectId"].as_str().ok_or_else(changed)?;
        let node = self.cdp("DOM.describeNode", json!({"objectId": element})).await?["node"]["backendNodeId"].clone();
        // A page target's main frame carries the target's id.
        let world = self.cdp("Page.createIsolatedWorld", json!({"frameId": self.inner.target, "worldName": GUARD_WORLD})).await?;
        // The engine refuses a node whose document has gone.
        let there = self.cdp("DOM.resolveNode", json!({"backendNodeId": node, "executionContextId": world["executionContextId"]})).await.map_err(|_| changed())?;
        let arm = format!("function(ref, seal, token) {{ return {WALKER_JS}.arm(this, ref, seal, token) }}");
        let args = json!([{"value": reference}, {"value": seal}, {"value": token}]);
        let call = json!({"objectId": there["object"]["objectId"], "functionDeclaration": arm, "arguments": args, "returnByValue": true, "userGesture": true});
        let at = known(self.cdp("Runtime.callFunctionOn", call).await?, reference)?;
        let (Some(x), Some(y)) = (at["x"].as_f64(), at["y"].as_f64()) else {
            return Ok(()); // done in the page: no pointer can reach it
        };
        let pressed = self.press_as_agent(reference, x, y, &token).await;
        if pressed.is_err() {
            // A press that went elsewhere leaves the document armed, and no later press may use that.
            let disarm = "function() { this[Symbol.for('periscope.armed')]?.arm(null) }";
            let _ = self.cdp("Runtime.callFunctionOn", json!({"objectId": there["object"]["objectId"], "functionDeclaration": disarm})).await;
        }
        pressed
    }

    /// One press and release of the engine's own mouse, marked as an agent's (js/guard.js).
    async fn press_as_agent(&self, reference: &str, x: f64, y: f64, token: &str) -> Result<()> {
        let mut said = self.events_of_browser();
        let press = async {
            for (kind, buttons) in [("mousePressed", 1), ("mouseReleased", 0)] {
                // The person's held modifiers stay out of it. Tilt and twist mark the press.
                let params = json!({"type": kind, "x": x, "y": y, "button": "left", "buttons": buttons, "clickCount": 1, "pointerType": "mouse", "tiltX": -47, "tiltY": 43, "twist": 271});
                self.cdp("Input.dispatchMouseEvent", params).await?;
            }
            Ok::<(), Error>(())
        };
        // The guard says what it did with the press: let it through, or held it. That is read while the press is sent:
        // the page's handlers run in between, and what they raise can push the report out of the channel pages share.
        let held = format!("held {token}");
        let through = async {
            loop {
                match said.recv().await {
                    Ok(e) if e.method == "Runtime.bindingCalled" && self.is_session(e.session_id.as_deref()) && e.params["name"] == CLICKED => {
                        if e.params["payload"] == token {
                            return Some(true);
                        }
                        if e.params["payload"] == held.as_str() {
                            return Some(false);
                        }
                    }
                    Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => return None,
                }
            }
        };
        tokio::pin!(press, through);
        // The report and the engine's answers travel apart, so either may come first. The press is always seen to its
        // end; how that ends does not say what the page got, so only the report does.
        let through = tokio::select! {
            biased;
            said = &mut through => {
                let _ = press.await;
                said
            }
            _ = &mut press => tokio::time::timeout(REPORT_WAIT, through).await.ok().flatten(),
        };
        match through {
            Some(true) => Ok(()),
            Some(false) => Err(Error::PageChanged(reference.to_string())),
            None => Err(Error::ClickUnconfirmed(reference.to_string())),
        }
    }

    /// Replaces the field's content with `text`.
    pub async fn type_sealed(&self, reference: &str, seal: &Seal, text: &str) -> Result<()> {
        self.act(reference, seal, "type", text).await
    }

    pub async fn select_sealed(&self, reference: &str, seal: &Seal, value: &str) -> Result<()> {
        self.act(reference, seal, "select", value).await
    }

    async fn act(&self, reference: &str, seal: &Seal, kind: &str, value: &str) -> Result<()> {
        let layout = self.use_layout().await?;
        self.walker("act", &[json!(reference), json!(seal), json!(kind), json!(value), json!(layout)]).await.map(|_| ())
    }

    /// Submits the form of the element, unless it is no longer the one `seal` names.
    pub async fn submit_sealed(&self, reference: &str, seal: &Seal) -> Result<()> {
        self.act(reference, seal, "submit", "").await
    }

    /// `form.requestSubmit()` on the form of (or the element itself, if it is) a form.
    pub async fn submit(&self, reference: &str) -> Result<()> {
        self.walker("domSubmit", &[json!(reference)]).await.map(|_| ())
    }

    /// A key name (`Enter`, `Tab`, `Escape`, `ArrowDown`, `a`) with optional modifiers: `Control+a`.
    pub async fn key(&self, key: &str) -> Result<()> {
        let (mods, name) = input::parse_key(key)?;
        if input::uses_clipboard(mods, &name) {
            return Ok(());
        }
        if !self.use_layout().await? {
            let m = json!({"ctrl": mods.ctrl, "shift": mods.shift, "alt": mods.alt, "meta": mods.meta});
            return self.walker("domKey", &[json!(name), m]).await.map(|_| ());
        }
        let base = self.inner.state.lock().unwrap().mods;
        let mut held = base;
        for m in mods.names() {
            held.set_named(m, true);
            self.cdp("Input.dispatchKeyEvent", input::cdp_key_event("down", held, m)).await?;
        }
        let res = async {
            self.cdp("Input.dispatchKeyEvent", input::cdp_key_event("down", held, &name)).await?;
            self.cdp("Input.dispatchKeyEvent", input::cdp_key_event("up", held, &name)).await.map(|_| ())
        }
        .await;
        for m in mods.names().into_iter().rev() {
            held.set_named(m, false);
            let _ = self.cdp("Input.dispatchKeyEvent", input::cdp_key_event("up", held, m)).await;
        }
        res
    }

    pub async fn key_down(&self, key: &str) -> Result<()> {
        self.require_layout().await?;
        let (mods, name) = input::parse_key(key)?;
        if input::uses_clipboard(mods, &name) {
            return Ok(());
        }
        let held = {
            let mut st = self.inner.state.lock().unwrap();
            if st.mods.set_named(&name, true) { st.mods } else { Mods { ctrl: st.mods.ctrl || mods.ctrl, shift: st.mods.shift || mods.shift, alt: st.mods.alt || mods.alt, meta: st.mods.meta || mods.meta } }
        };
        self.cdp("Input.dispatchKeyEvent", input::cdp_key_event("down", held, &name)).await.map(|_| ())
    }

    pub async fn key_up(&self, key: &str) -> Result<()> {
        self.require_layout().await?;
        let (mods, name) = input::parse_key(key)?;
        if input::uses_clipboard(mods, &name) {
            return Ok(());
        }
        let held = {
            let mut st = self.inner.state.lock().unwrap();
            st.mods.set_named(&name, false);
            st.mods
        };
        self.cdp("Input.dispatchKeyEvent", input::cdp_key_event("up", held, &name)).await.map(|_| ())
    }

    /// Types printable text into whatever has focus, one character at a time, as key events where possible.
    pub async fn keyboard_type(&self, text: &str) -> Result<()> {
        if !self.use_layout().await? {
            return self.insert_text(text).await;
        }
        for c in text.chars() {
            let s = c.to_string();
            if c.is_alphanumeric() || c == ' ' {
                self.key(&s).await?;
            } else {
                self.insert_text(&s).await?;
            }
        }
        Ok(())
    }

    /// Types text into whatever has focus (no ref needed), as real input where possible.
    pub async fn insert_text(&self, text: &str) -> Result<()> {
        if self.use_layout().await? {
            self.cdp("Input.insertText", json!({"text": text})).await.map(|_| ())
        } else {
            self.walker("domInsert", &[json!(text)]).await.map(|_| ())
        }
    }

    async fn mouse(&self, ty: &str, x: f64, y: f64, button: MouseButton, buttons: u32, clicks: u32, extra_mods: u32) -> Result<()> {
        let modifiers = {
            let mut st = self.inner.state.lock().unwrap();
            st.mouse_x = x;
            st.mouse_y = y;
            st.mods.cdp() | extra_mods
        };
        self.cdp(
            "Input.dispatchMouseEvent",
            json!({"type": ty, "x": x, "y": y, "button": if ty == "mouseMoved" && buttons == 0 { "none" } else { input::cdp_button(button) }, "buttons": buttons, "clickCount": clicks, "modifiers": modifiers}),
        )
        .await
        .map(|_| ())
    }

    /// Real mouse click at viewport coordinates. `Unsupported` without layout.
    pub async fn mouse_click(&self, x: f64, y: f64) -> Result<()> {
        self.mouse_click_with(x, y, &[]).await
    }

    /// Real mouse click at viewport coordinates with extra modifier names (`Shift`, `Control`, ...).
    pub async fn mouse_click_with(&self, x: f64, y: f64, modifiers: &[String]) -> Result<()> {
        self.mouse_click_with_options(x, y, MouseButton::Left, 1, 0, modifiers).await
    }

    /// Real mouse click with button, click count (`dblclick` uses 2) and optional delay between clicks.
    pub async fn mouse_click_with_options(&self, x: f64, y: f64, button: MouseButton, click_count: u32, delay_ms: u64, modifiers: &[String]) -> Result<()> {
        self.require_layout().await?;
        let extra = input::from_names(modifiers)?.cdp();
        self.mouse("mouseMoved", x, y, MouseButton::Left, 0, 0, extra).await?;
        self.mouse_click_in_place(x, y, button, click_count, delay_ms, modifiers).await
    }

    /// `mouse_click_with_options` for a pointer that is already on the point: no move is sent.
    pub async fn mouse_click_in_place(&self, x: f64, y: f64, button: MouseButton, click_count: u32, delay_ms: u64, modifiers: &[String]) -> Result<()> {
        self.require_layout().await?;
        let extra = input::from_names(modifiers)?.cdp();
        let clicks = click_count.max(1);
        let delay = Duration::from_millis(delay_ms);
        for cc in 1..=clicks {
            let held = {
                let mut s = self.inner.state.lock().unwrap();
                s.buttons |= input::cdp_buttons(button);
                s.buttons
            };
            self.mouse("mousePressed", x, y, button, held, cc, extra).await?;
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            let held = {
                let mut s = self.inner.state.lock().unwrap();
                s.buttons &= !input::cdp_buttons(button);
                s.buttons
            };
            self.mouse("mouseReleased", x, y, button, held, cc, extra).await?;
            if cc < clicks && !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
        }
        Ok(())
    }

    pub async fn mouse_move(&self, x: f64, y: f64) -> Result<()> {
        self.mouse_move_with(x, y, &[]).await
    }

    /// Moves the pointer with extra modifier names held for the move event.
    pub async fn mouse_move_with(&self, x: f64, y: f64, modifiers: &[String]) -> Result<()> {
        self.require_layout().await?;
        let extra = input::from_names(modifiers)?.cdp();
        let held = self.inner.state.lock().unwrap().buttons;
        self.mouse("mouseMoved", x, y, MouseButton::Left, held, 0, extra).await
    }

    /// Real touch tap at viewport coordinates, as `Input.dispatchTouchEvent` touchStart + touchEnd.
    pub async fn touch_tap(&self, x: f64, y: f64) -> Result<()> {
        self.touch_tap_with(x, y, &[]).await
    }

    pub async fn touch_tap_with(&self, x: f64, y: f64, modifiers: &[String]) -> Result<()> {
        self.require_layout().await?;
        let extra = input::from_names(modifiers)?.cdp();
        let mask = {
            let mut st = self.inner.state.lock().unwrap();
            st.mouse_x = x;
            st.mouse_y = y;
            st.mods.cdp() | extra
        };
        let start = self.cdp("Input.dispatchTouchEvent", json!({"type": "touchStart", "modifiers": mask, "touchPoints": [{"x": x, "y": y}]}));
        let end = self.cdp("Input.dispatchTouchEvent", json!({"type": "touchEnd", "modifiers": mask, "touchPoints": []}));
        let (a, b) = tokio::join!(start, end);
        a?;
        b?;
        Ok(())
    }
    pub async fn mouse_down(&self, x: f64, y: f64, button: MouseButton) -> Result<()> {
        self.require_layout().await?;
        let held = {
            let mut s = self.inner.state.lock().unwrap();
            s.buttons |= input::cdp_buttons(button);
            s.buttons
        };
        self.mouse("mousePressed", x, y, button, held, 1, 0).await
    }
    pub async fn mouse_up(&self, x: f64, y: f64, button: MouseButton) -> Result<()> {
        self.require_layout().await?;
        let held = {
            let mut s = self.inner.state.lock().unwrap();
            s.buttons &= !input::cdp_buttons(button);
            s.buttons
        };
        self.mouse("mouseReleased", x, y, button, held, 1, 0).await
    }

    /// Wheel scroll at the current pointer point by (dx, dy) pixels. Falls back to `window.scrollBy` without layout.
    pub async fn wheel(&self, dx: f64, dy: f64) -> Result<()> {
        let (x, y) = {
            let st = self.inner.state.lock().unwrap();
            (st.mouse_x, st.mouse_y)
        };
        self.scroll(x, y, dx, dy).await
    }

    /// Wheel scroll at viewport point (x, y) by (dx, dy) pixels. Falls back to `window.scrollBy` without layout.
    pub async fn scroll(&self, x: f64, y: f64, dx: f64, dy: f64) -> Result<()> {
        if self.use_layout().await? {
            let modifiers = self.inner.state.lock().unwrap().mods.cdp();
            self.cdp("Input.dispatchMouseEvent", json!({"type": "mouseWheel", "x": x, "y": y, "deltaX": dx, "deltaY": dy, "modifiers": modifiers})).await.map(|_| ())
        } else {
            self.walker("domScroll", &[json!(dx), json!(dy)]).await.map(|_| ())
        }
    }

    pub async fn screenshot_png(&self) -> Result<Vec<u8>> {
        let r = self.cdp("Page.captureScreenshot", json!({"format": "png"})).await?;
        let data = r["data"].as_str().ok_or_else(|| Error::protocol("captureScreenshot returned no data"))?;
        base64::engine::general_purpose::STANDARD.decode(data).map_err(|e| Error::protocol(format!("bad screenshot data: {e}")))
    }

    /// PNG of one rectangle in document coordinates, also when it lies below the fold.
    pub async fn screenshot_clip(&self, x: f64, y: f64, width: f64, height: f64) -> Result<Vec<u8>> {
        let clip = json!({"x": x, "y": y, "width": width, "height": height, "scale": 1});
        let r = self.cdp("Page.captureScreenshot", json!({"format": "png", "clip": clip, "captureBeyondViewport": true})).await?;
        let data = r["data"].as_str().ok_or_else(|| Error::protocol("captureScreenshot returned no data"))?;
        base64::engine::general_purpose::STANDARD.decode(data).map_err(|e| Error::protocol(format!("bad screenshot data: {e}")))
    }

    /// Waits until no request is in flight and none started for a quiet period. Wakes when an event advances
    /// the page state or the current quiet period ends; no polling loop.
    pub async fn wait_network_idle(&self, timeout: Duration) -> Result<()> {
        let deadline = tokio::time::Instant::now() + timeout;
        let mut changed = self.inner.net.subscribe();
        loop {
            let now = Instant::now();
            let (closed, idle, wake_at) = {
                let st = self.inner.state.lock().unwrap();
                let idle = is_network_idle(&st, now);
                let wake_at = if st.inflight.is_empty() {
                    st.last_activity.map(|t| t + quiet_period(&st))
                } else {
                    None
                };
                (st.closed, idle, wake_at)
            };
            if closed {
                return Err(Error::Closed);
            }
            if idle {
                return Ok(());
            }
            let now_tok = tokio::time::Instant::now();
            if now_tok >= deadline {
                return Err(Error::Timeout("network did not become idle".into()));
            }
            let until = wake_at
                .map(tokio::time::Instant::from_std)
                .map(|t| t.max(now_tok))
                .unwrap_or(deadline)
                .min(deadline);
            let _ = tokio::time::timeout_at(until, changed.changed()).await;
        }
    }

    async fn poll_until(&self, what: &str, timeout: Duration, op: &str, arg: &str) -> Result<()> {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            if self.walker(op, &[json!(arg)]).await?.as_bool() == Some(true) {
                return Ok(());
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(Error::Timeout(format!("{what} did not appear")));
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    pub async fn wait_for_text(&self, text: &str, timeout: Duration) -> Result<()> {
        self.poll_until("text", timeout, "hasText", text).await
    }
    pub async fn wait_for_ref(&self, reference: &str, timeout: Duration) -> Result<()> {
        self.poll_until("ref", timeout, "has", reference).await
    }

    /// Navigates back one history entry and waits for the load, returning the new URL. `None` when there is
    /// no entry to go back to (the TypeScript `goBack` resolves null then).
    pub async fn go_back(&self) -> Result<Option<String>> {
        self.history_go(-1).await
    }

    /// Navigates forward one history entry and waits for the load, returning the new URL.
    pub async fn go_forward(&self) -> Result<Option<String>> {
        self.history_go(1).await
    }

    async fn history_go(&self, delta: i64) -> Result<Option<String>> {
        let h = self.cdp("Page.getNavigationHistory", json!({})).await?;
        let cur = h["currentIndex"].as_i64().unwrap_or(0);
        let idx = cur + delta;
        let id = if idx >= 0 { h["entries"].get(idx as usize).and_then(|e| e["id"].as_i64()) } else { None };
        let Some(id) = id else { return Ok(None) };
        let rx = self.inner.browser.conn.subscribe();
        self.inner.state.lock().unwrap().layout = None;
        self.cdp("Page.navigateToHistoryEntry", json!({"entryId": id})).await?;
        self.wait_load(rx).await?;
        self.url().await.map(Some)
    }

    pub async fn back(&self) -> Result<()> {
        let h = self.cdp("Page.getNavigationHistory", json!({})).await?;
        let cur = h["currentIndex"].as_i64().unwrap_or(0);
        let entry = if cur > 0 { h["entries"][(cur - 1) as usize]["id"].as_i64() } else { None };
        let Some(id) = entry else { return Err(Error::protocol("no previous history entry")) };
        let rx = self.inner.browser.conn.subscribe();
        self.inner.state.lock().unwrap().layout = None;
        self.cdp("Page.navigateToHistoryEntry", json!({"entryId": id})).await?;
        self.wait_load(rx).await.map(|_| ())
    }

    /// Uncaught exceptions and console/log errors since the page opened.
    pub async fn js_errors(&self) -> Vec<JsError> {
        self.inner.state.lock().unwrap().errors.clone()
    }

    /// True when the page has real geometry (coordinate input works).
    pub async fn has_layout(&self) -> Result<bool> {
        if let Some(l) = self.inner.state.lock().unwrap().layout {
            return Ok(l);
        }
        let l = self.walker("layout", &[]).await?.as_bool().unwrap_or(false);
        self.inner.state.lock().unwrap().layout = Some(l);
        Ok(l)
    }

    /// Decides every request of this page (navigations, redirects, subresources) before it leaves the browser:
    /// `false` fails it. Fails closed: when interception cannot be enabled the call errors and the page must not be used.
    pub async fn set_request_filter(&self, allow: Arc<dyn Fn(&str) -> bool + Send + Sync>) -> Result<()> {
        let mut rx = self.inner.browser.conn.subscribe();
        self.cdp("Fetch.enable", json!({"patterns": [{"urlPattern": "*"}]})).await?;
        let page = self.clone();
        tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(ev) if ev.method == CLOSED_EVENT => break,
                    Ok(ev) if ev.method == "Fetch.requestPaused" && ev.session_id.as_deref() == Some(page.inner.session.as_str()) => {
                        let (Some(id), Some(url)) = (ev.params["requestId"].as_str(), ev.params["request"]["url"].as_str()) else { continue };
                        if allow(url) {
                            if page.holds_redirect(&ev.params, url).await {
                                let _ = page.cdp("Fetch.failRequest", json!({"requestId": id, "errorReason": "BlockedByClient"})).await;
                                continue;
                            }
                            let _ = page.cdp("Fetch.continueRequest", json!({"requestId": id})).await;
                        } else {
                            page.inner.state.lock().unwrap().blocked.push(url.to_string());
                            let _ = page.cdp("Fetch.failRequest", json!({"requestId": id, "errorReason": "BlockedByClient"})).await;
                        }
                    }
                    Ok(_) => {}
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(_) => break,
                }
                if page.inner.state.lock().unwrap().closed {
                    break;
                }
            }
        });
        Ok(())
    }

    /// Whether this paused request is a redirect of the page's own document that a held navigation stops; notes where.
    async fn holds_redirect(&self, paused: &Value, url: &str) -> bool {
        if paused["redirectedRequestId"].as_str().is_none() || paused["resourceType"].as_str() != Some("Document") {
            return false;
        }
        let holds = self.inner.state.lock().unwrap().holds.clone();
        if !holds.iter().any(|held| held(url)) {
            return false;
        }
        // A frame's own redirect goes where the frame goes; the page stays.
        if self.main_frame_id().await.is_ok_and(|main| paused["frameId"].as_str() != Some(main.as_str())) {
            return false;
        }
        self.inner.state.lock().unwrap().held = Some(url.to_string());
        true
    }

    /// URLs refused by the request filter since the last call.
    pub fn take_blocked(&self) -> Vec<String> {
        std::mem::take(&mut self.inner.state.lock().unwrap().blocked)
    }

    pub async fn close(&self) -> Result<()> {
        self.inner.state.lock().unwrap().closed = true;
        self.inner.browser.pages.lock().unwrap().remove(&self.inner.target);
        match self.inner.browser.conn.call("Target.closeTarget", json!({"targetId": self.inner.target}), None).await {
            Ok(_) | Err(Error::Closed) => Ok(()),
            Err(e) => Err(e),
        }
    }
}

fn script_result(r: Value) -> Result<Value> {
    if let Some(d) = r.get("exceptionDetails") {
        let msg = d["exception"]["description"].as_str().or_else(|| d["exception"]["value"].as_str()).or_else(|| d["text"].as_str()).unwrap_or("exception");
        return Err(Error::Script(msg.to_string()));
    }
    Ok(r["result"].get("value").cloned().unwrap_or(Value::Null))
}

/// `script_result`, with the script's own error codes read.
fn known(r: Value, reference: &str) -> Result<Value> {
    match script_result(r) {
        Err(Error::Script(m)) => Err(known_script_error(&m, reference)),
        other => other,
    }
}

const SCRIPT_FAILED: &str = "the page script failed";

/// Reduces script exception text to the codes our own script throws. Anything else may be page-authored.
fn known_script_error(msg: &str, requested_ref: &str) -> Error {
    if msg.contains("ELEMENT_NOT_FOUND") {
        return Error::ElementNotFound(requested_ref.to_string());
    }
    if msg.contains("PAGE_CHANGED") {
        return Error::PageChanged(requested_ref.to_string());
    }
    if msg.contains("NO_FOCUSED_FIELD") {
        return Error::Script("NO_FOCUSED_FIELD".to_string());
    }
    for code in ["VALUE_NOT_SET", "NOT_EDITABLE"] {
        if let Some(rest) = msg.split(code).nth(1) {
            let r = rest.trim_start().split(|c: char| c.is_whitespace()).next().unwrap_or("");
            if is_ref(r) {
                return Error::Script(format!("{code} {r}"));
            }
        }
    }
    Error::Script(SCRIPT_FAILED.to_string())
}

fn is_ref(r: &str) -> bool {
    r.len() > 1 && r.starts_with('e') && r[1..].bytes().all(|b| b.is_ascii_digit())
}

#[cfg(test)]
mod event_tests {
    use super::*;

    #[tokio::test]
    async fn a_reader_that_is_too_slow_is_told_how_much_it_lost() {
        let (tx, rx) = broadcast::channel(2);
        let mut events = PageEvents { rx, session: "s".into(), progress: Arc::default() };
        let progress = events.progress();
        for n in 0..5 {
            tx.send(Event { method: format!("e{n}"), params: Value::Null, session_id: Some("s".into()) }).unwrap();
        }
        assert_eq!(events.next_or_lost().await.unwrap().unwrap_err(), 3);
        assert_eq!(progress.now(), (3, 5));
        assert_eq!(events.next().await.unwrap().method, "e3");
        assert_eq!(events.next().await.unwrap().method, "e4");
        assert_eq!(progress.now(), (5, 5));
    }
}
