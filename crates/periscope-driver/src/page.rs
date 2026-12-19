use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use serde_json::{json, Value};
use tokio::sync::{broadcast, mpsc, watch};

use crate::browser::BrowserInner;
use crate::conn::{Event, CLOSED_EVENT};
use crate::engine::{Engine, Protocol};
use crate::error::{Error, Result};
use crate::input::{self, Mods};
use crate::snapshot::Snapshot;
use crate::types::{Frame, JsError, LayoutMode, MouseButton};

/// The page script as one expression that evaluates to its object (`roleOf` and `nameOf` among its members).
pub const WALKER_JS: &str = include_str!("../js/walker.js");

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
}

#[derive(Default)]
pub(crate) struct PageState {
    pub inflight: HashMap<String, Instant>,
    pub last_activity: Option<Instant>,
    pub max_req_dur: Duration,
    pub errors: Vec<JsError>,
    /// Buttons currently held (for `buttons` on move events).
    pub buttons: u32,
    /// Cached geometry probe of the current document.
    pub layout: Option<bool>,
    pub closed: bool,
    /// URLs the request filter refused, until the owner of the page drains them.
    pub blocked: Vec<String>,
    /// Child target sessions (workers, out-of-process frames) auto-attached from this page.
    pub child_sessions: HashSet<String>,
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

/// Stream of JPEG frames. Dropping it, or `stop()`, ends the screencast.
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
}

impl PageEvents {
    pub async fn next(&mut self) -> Option<PageEvent> {
        loop {
            match self.rx.recv().await {
                Ok(ev) if ev.method == CLOSED_EVENT => return None,
                Ok(ev) if ev.method == "Target.detachedFromTarget" && ev.params["sessionId"] == self.session.as_str() => return None,
                Ok(ev) if ev.session_id.as_deref() == Some(self.session.as_str()) => return Some(PageEvent { method: ev.method, params: ev.params }),
                Ok(_) => {}
                Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(_) => return None,
            }
        }
    }
}

pub struct Screencast {
    rx: mpsc::Receiver<Frame>,
    page: Page,
}

impl Screencast {
    /// `None` when the page or connection closed.
    pub async fn next(&mut self) -> Option<Frame> {
        self.rx.recv().await
    }
    pub async fn stop(self) {
        let _ = self.page.cdp("Page.stopScreencast", json!({})).await;
    }
}

impl Page {
    pub(crate) async fn attach(browser: &Arc<BrowserInner>, ctx: Option<String>, target: String) -> Result<Page> {
        let mut rx = browser.conn.subscribe();
        let r = browser.conn.call("Target.attachToTarget", json!({"targetId": target, "flatten": true}), None).await?;
        let session = r["sessionId"].as_str().ok_or_else(|| Error::protocol("attachToTarget returned no sessionId"))?.to_string();
        let state = Arc::new(Mutex::new(PageState::default()));
        let (net, _net_rx) = watch::channel(0u64);
        {
            let (state, session, target) = (state.clone(), session.clone(), target.clone());
            let net = net.clone();
            let conn = browser.conn.clone();
            tokio::spawn(async move {
                loop {
                    match rx.recv().await {
                        Ok(ev) => {
                            let end = ev.method == CLOSED_EVENT;
                            if ev.method == "Target.attachedToTarget" && ev.session_id.as_deref() == Some(session.as_str()) {
                                if let Some(child) = ev.params["sessionId"].as_str() {
                                    state.lock().unwrap().child_sessions.insert(child.to_string());
                                    let waiting = ev.params["waitingForDebugger"].as_bool().unwrap_or(false);
                                    let (c, child) = (conn.clone(), child.to_string());
                                    tokio::spawn(async move {
                                        let _ = c.call("Network.enable", json!({}), Some(&child)).await;
                                        if waiting {
                                            let _ = c.call("Runtime.runIfWaitingForDebugger", json!({}), Some(&child)).await;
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
        let page = Page { inner: Arc::new(PageInner { browser: browser.clone(), ctx, target: target.clone(), session, state, net }) };
        for m in ["Page.enable", "Runtime.enable", "Network.enable", "Log.enable"] {
            let _ = page.cdp(m, json!({})).await;
        }
        let _ = page.cdp("Page.setLifecycleEventsEnabled", json!({"enabled": true})).await;
        if browser.engine.protocol() == Protocol::Cdp {
            // Worker script requests start on the page session but finish on the worker's session.
            // Attach to child targets before they run so their Network events are seen here.
            let _ = page.cdp("Target.setAutoAttach", json!({"autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true})).await;
        }
        browser.pages.lock().unwrap().insert(target, page.clone());
        Ok(page)
    }

    pub(crate) fn ctx(&self) -> Option<&String> {
        self.inner.ctx.as_ref()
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

    /// The protocol events of this page's session from now on, with the page's own close as the end of the stream.
    pub fn events(&self) -> PageEvents {
        PageEvents { rx: self.inner.browser.conn.subscribe(), session: self.inner.session.clone() }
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
        let mut held = Mods::default();
        for m in mods.names() {
            match m {
                "Control" => held.ctrl = true,
                "Shift" => held.shift = true,
                "Alt" => held.alt = true,
                _ => held.meta = true,
            }
            self.cdp("Input.dispatchKeyEvent", input::cdp_key_event("down", held, m)).await?;
        }
        let res = async {
            self.cdp("Input.dispatchKeyEvent", input::cdp_key_event("down", mods, &name)).await?;
            self.cdp("Input.dispatchKeyEvent", input::cdp_key_event("up", mods, &name)).await.map(|_| ())
        }
        .await;
        for m in mods.names().into_iter().rev() {
            match m {
                "Control" => held.ctrl = false,
                "Shift" => held.shift = false,
                "Alt" => held.alt = false,
                _ => held.meta = false,
            }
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
        self.cdp("Input.dispatchKeyEvent", input::cdp_key_event("down", mods, &name)).await.map(|_| ())
    }

    pub async fn key_up(&self, key: &str) -> Result<()> {
        self.require_layout().await?;
        let (mods, name) = input::parse_key(key)?;
        if input::uses_clipboard(mods, &name) {
            return Ok(());
        }
        self.cdp("Input.dispatchKeyEvent", input::cdp_key_event("up", mods, &name)).await.map(|_| ())
    }

    /// Types text into whatever has focus (no ref needed), as real input where possible.
    pub async fn insert_text(&self, text: &str) -> Result<()> {
        if self.use_layout().await? {
            self.cdp("Input.insertText", json!({"text": text})).await.map(|_| ())
        } else {
            self.walker("domInsert", &[json!(text)]).await.map(|_| ())
        }
    }

    async fn mouse(&self, ty: &str, x: f64, y: f64, button: MouseButton, buttons: u32, clicks: u32) -> Result<()> {
        self.cdp(
            "Input.dispatchMouseEvent",
            json!({"type": ty, "x": x, "y": y, "button": if ty == "mouseMoved" && buttons == 0 { "none" } else { input::cdp_button(button) }, "buttons": buttons, "clickCount": clicks}),
        )
        .await
        .map(|_| ())
    }

    /// Real mouse click at viewport coordinates. `Unsupported` without layout.
    pub async fn mouse_click(&self, x: f64, y: f64) -> Result<()> {
        self.require_layout().await?;
        self.mouse("mouseMoved", x, y, MouseButton::Left, 0, 0).await?;
        self.mouse("mousePressed", x, y, MouseButton::Left, 1, 1).await?;
        self.mouse("mouseReleased", x, y, MouseButton::Left, 0, 1).await
    }
    pub async fn mouse_move(&self, x: f64, y: f64) -> Result<()> {
        self.require_layout().await?;
        let held = self.inner.state.lock().unwrap().buttons;
        self.mouse("mouseMoved", x, y, MouseButton::Left, held, 0).await
    }
    pub async fn mouse_down(&self, x: f64, y: f64, button: MouseButton) -> Result<()> {
        self.require_layout().await?;
        let held = {
            let mut s = self.inner.state.lock().unwrap();
            s.buttons |= input::cdp_buttons(button);
            s.buttons
        };
        self.mouse("mousePressed", x, y, button, held, 1).await
    }
    pub async fn mouse_up(&self, x: f64, y: f64, button: MouseButton) -> Result<()> {
        self.require_layout().await?;
        let held = {
            let mut s = self.inner.state.lock().unwrap();
            s.buttons &= !input::cdp_buttons(button);
            s.buttons
        };
        self.mouse("mouseReleased", x, y, button, held, 1).await
    }

    /// Wheel scroll at viewport point (x, y) by (dx, dy) pixels. Falls back to `window.scrollBy` without layout.
    pub async fn scroll(&self, x: f64, y: f64, dx: f64, dy: f64) -> Result<()> {
        if self.use_layout().await? {
            self.cdp("Input.dispatchMouseEvent", json!({"type": "mouseWheel", "x": x, "y": y, "deltaX": dx, "deltaY": dy})).await.map(|_| ())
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

    /// CDP: `Page.startScreencast` with ack. BiDi (Firefox): polls `browsingContext.captureScreenshot` (JPEG).
    /// `Unsupported` on Lightpanda and on moli without `--layout`.
    pub async fn screencast(&self) -> Result<Screencast> {
        if self.inner.browser.engine == Engine::Lightpanda {
            return Err(Error::Unsupported("Lightpanda has no screencast".into()));
        }
        let mut rx = self.inner.browser.conn.subscribe();
        let (tx, frames) = mpsc::channel::<Frame>(2);
        self.cdp("Page.startScreencast", json!({"format": "jpeg", "quality": 70, "everyNthFrame": 1})).await?;
        let page = self.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = tx.closed() => {
                        let _ = page.cdp("Page.stopScreencast", json!({})).await;
                        break;
                    }
                    ev = rx.recv() => match ev {
                        Ok(ev) if ev.method == "Page.screencastFrame" && ev.session_id.as_deref() == Some(page.inner.session.as_str()) => {
                            if let Some((frame, ack)) = parse_screencast_frame(&ev.params) {
                                // Ack at once so the browser keeps producing; a slow reader loses frames instead of stalling it.
                                let _ = page.cdp("Page.screencastFrameAck", json!({"sessionId": ack})).await;
                                let _ = tx.try_send(frame);
                            }
                        }
                        Ok(ev) if ev.method == CLOSED_EVENT => break,
                        Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                        Err(_) => break,
                    }
                }
            }
        });
        Ok(Screencast { rx: frames, page: self.clone() })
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

const SCRIPT_FAILED: &str = "the page script failed";

/// Reduces script exception text to the codes our own script throws. Anything else may be page-authored.
fn known_script_error(msg: &str, requested_ref: &str) -> Error {
    if msg.contains("ELEMENT_NOT_FOUND") {
        return Error::ElementNotFound(requested_ref.to_string());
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
