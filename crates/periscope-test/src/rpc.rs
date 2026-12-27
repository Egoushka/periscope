//! The library as messages. A client in any language sends `{"id", "method", "params"}` and gets back
//! `{"id", "result"}` or `{"id", "error": {"kind", "message"}}`. Pages, contexts and locators are string ids the
//! server hands out; arguments and results are plain JSON. `docs/test/library.md` lists every method.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::Poll;
use std::time::{Duration, Instant};

use base64::Engine as _;
use serde::de::DeserializeOwned;
use serde_json::{json, Value};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};

use crate::browser::{Browser, Context};
use crate::error::{Error, ErrorKind, Result};
use crate::expect::{expect, expect_page};
use crate::drag::DragOptions;
use crate::files::{FileChooser, InputFile};
use crate::locator::{ClickOptions, Locator};
use crate::options::{LaunchOptions, Timeouts};
use crate::page::Page;
use crate::popups::Opened;
use crate::sockets::SocketReport;
use crate::page::LoadState;
use crate::session::RouteAnswer;
use crate::steps::{Step, TextMatch, WaitState};
use crate::trace::{Recorder, Started};
use periscope_http::request::{audit_method, audit_target, upsert_cookie, Extract, Kernel, Mode, Policy, Request as KernelRequest, RequestError, RequestLimits, RequestScope};
use periscope_http::util::estimate_tokens;
use periscope_net::guard::{NetGuard, NetPolicy};
use periscope_driver::{Cookie, PageEvent};

/// A standalone API request jar, optionally linked to a browser context so cookies are shared.
#[derive(Clone, Default)]
struct RequestState {
    jar: Vec<Cookie>,
    context: Option<String>,
}

impl std::fmt::Debug for RequestState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RequestState").field("context", &self.context).field("cookie_count", &self.jar.len()).finish()
    }
}

#[derive(Default)]
struct Registry {
    browser: Option<Browser>,
    contexts: HashMap<String, Context>,
    pages: HashMap<String, Page>,
    locators: HashMap<String, Locator>,
    /// The context each page was made in.
    page_context: HashMap<String, String>,
    /// The kinds of page event (`console`, `pageerror`, `request`, `route`) a client asked to be told about.
    listening: HashMap<String, Arc<Mutex<HashSet<String>>>>,
    requests: HashMap<String, RequestState>,
    /// Contexts whose popups are announced, and the popups not yet let go on.
    announcing: HashSet<String>,
    held: HashMap<String, Arc<Opened>>,
    next: u64,
}

impl Registry {
    fn put<T>(&mut self, prefix: &str, value: T, table: impl FnOnce(&mut Registry) -> &mut HashMap<String, T>) -> String {
        self.next += 1;
        let id = format!("{prefix}{}", self.next);
        table(self).insert(id.clone(), value);
        id
    }
}

/// One browser and everything made from it, driven by messages. Page events the client asked for (`page.listen`)
/// come out of `take_events` as `{"event": "page.console", "page": "p1", ...}` messages.
pub struct Server {
    reg: Arc<Mutex<Registry>>,
    out: UnboundedSender<Value>,
    events: Mutex<Option<UnboundedReceiver<Value>>>,
    kernel: Kernel,
    guard: NetGuard,
    recorder: Arc<Recorder>,
}

impl Default for Server {
    fn default() -> Server {
        let (out, rx) = unbounded_channel();
        if let Some(w) = NetGuard::env_warning() {
            eprintln!("warning: {w}");
        }
        let guard = NetGuard::from_env().with_exempt("127.0.0.1,localhost,::1");
        Server { reg: Arc::default(), out, events: Mutex::new(Some(rx)), kernel: Kernel::new(guard.clone()), guard, recorder: Arc::default() }
    }
}

fn field<'a>(p: &'a Value, key: &str) -> Result<&'a Value> {
    p.get(key).filter(|v| !v.is_null()).ok_or_else(|| Error::invalid(format!("missing parameter \"{key}\"")))
}

fn text<'a>(p: &'a Value, key: &str) -> Result<&'a str> {
    field(p, key)?.as_str().ok_or_else(|| Error::invalid(format!("parameter \"{key}\" must be a string")))
}

fn typed<T: DeserializeOwned>(p: &Value, key: &str) -> Result<T> {
    serde_json::from_value(field(p, key)?.clone()).map_err(|e| Error::invalid(format!("parameter \"{key}\": {e}")))
}

fn flag(p: &Value, key: &str) -> bool {
    p.get(key).and_then(Value::as_bool).unwrap_or(false)
}

fn limit(p: &Value) -> Option<Duration> {
    p.get("timeoutMs").and_then(Value::as_u64).map(Duration::from_millis)
}

fn click_options(p: &Value) -> Result<ClickOptions> {
    let mut o = ClickOptions { force: flag(p, "force"), trial: flag(p, "trial"), ..Default::default() };
    if p.get("modifiers").is_some() {
        o.modifiers = typed(p, "modifiers")?;
    }
    if p.get("button").is_some() {
        o.button = Page::mouse_button(text(p, "button")?)?;
    }
    if p.get("clickCount").is_some() {
        o.click_count = typed(p, "clickCount")?;
    }
    if p.get("delayMs").is_some() {
        o.delay = Duration::from_millis(typed(p, "delayMs")?);
    }
    if let Some(at) = p.get("position") {
        o.position = Some((typed(at, "x")?, typed(at, "y")?));
    }
    Ok(o)
}

/// `files`: each a `{path}` on this machine, or its content as `{name, mimeType, base64}`.
fn input_files(p: &Value) -> Result<Vec<InputFile>> {
    let files: Vec<Value> = typed(p, "files")?;
    files
        .iter()
        .map(|f| match f["path"].as_str() {
            Some(path) => Ok(InputFile::Path(path.into())),
            None => Ok(InputFile::Content {
                name: text(f, "name")?.to_string(),
                mime_type: text(f, "mimeType")?.to_string(),
                bytes: base64::engine::general_purpose::STANDARD.decode(text(f, "base64")?).map_err(|e| Error::invalid(format!("parameter \"base64\": {e}")))?,
            }),
        })
        .collect()
}

/// A bare string means an exact match; an object is a full `TextMatch`.
fn matching(p: &Value, key: &str) -> Result<TextMatch> {
    match field(p, key)? {
        Value::String(s) => Ok(TextMatch::exact(s.as_str())),
        _ => typed(p, key),
    }
}

/// What `console.log(...)` printed, as the page's own text: strings as they are, other values as they read.
fn console_text(args: &Value) -> String {
    let one = |a: &Value| match &a["value"] {
        Value::String(s) => s.clone(),
        Value::Null => a["description"].as_str().or(a["unserializableValue"].as_str()).unwrap_or(if a["type"] == "undefined" { "undefined" } else { "null" }).to_string(),
        other => other.to_string(),
    };
    args.as_array().map(|v| v.iter().map(one).collect::<Vec<_>>().join(" ")).unwrap_or_default()
}

/// An uncaught error's message without the stack or the class name.
fn error_message(details: &Value) -> String {
    let d = &details["exception"]["description"];
    let first = d.as_str().and_then(|s| s.lines().next()).or(details["text"].as_str()).unwrap_or("");
    match first.split_once(": ") {
        Some((class, rest)) if class.chars().all(|c| c.is_ascii_alphanumeric()) && class.ends_with("Error") => rest.to_string(),
        _ => first.to_string(),
    }
}

/// Passes a page's event to the trace, with what a console message or an error says.
fn record_event(recorder: &Recorder, page: &str, e: &PageEvent) {
    let p = &e.params;
    let said = match e.method.as_str() {
        "Runtime.consoleAPICalled" => Some((p["type"].as_str().unwrap_or("log"), console_text(&p["args"]))),
        "Log.entryAdded" => Some((p["entry"]["level"].as_str().unwrap_or("info"), p["entry"]["text"].as_str().unwrap_or("").to_string())),
        "Runtime.exceptionThrown" => Some(("error", error_message(&p["exceptionDetails"]))),
        _ => None,
    };
    recorder.page_event(page, e, said.as_ref().map(|(level, text)| (*level, text.as_str())));
}

fn request_event(r: &Value, resource_type: Option<&Value>) -> Value {
    json!({
        "url": r["url"],
        "method": r["method"],
        "headers": r["headers"],
        "postData": r["postData"],
        "resourceType": resource_type.cloned().unwrap_or(Value::Null),
    })
}

/// Approximate response header bytes from CDP's header map: status line plus `name: value\r\n` per header.
fn response_headers_size(response: &Value) -> u64 {
    let body = response["headers"].as_object().map(|headers| {
        headers
            .iter()
            .map(|(name, value)| name.len() + 2 + value.as_str().unwrap_or("").len() + 2)
            .sum::<usize>()
    });
    body.map(|n| n as u64 + 15).unwrap_or(0)
}

fn headers_from_value(v: Option<&Value>) -> Result<BTreeMap<String, String>> {
    let mut out = BTreeMap::new();
    match v {
        None | Some(Value::Null) => {}
        Some(Value::Object(o)) => {
            for (k, v) in o {
                let value = v.as_str().ok_or_else(|| Error::invalid(format!("header \"{k}\" must be a string")))?;
                out.insert(k.clone(), value.to_string());
            }
        }
        Some(Value::Array(a)) => {
            for pair in a {
                let arr = pair.as_array().filter(|a| a.len() == 2).ok_or_else(|| Error::invalid("header pairs must be [name, value]"))?;
                let k = arr[0].as_str().ok_or_else(|| Error::invalid("header name must be a string"))?;
                let val = arr[1].as_str().ok_or_else(|| Error::invalid("header value must be a string"))?;
                out.insert(k.to_string(), val.to_string());
            }
        }
        Some(_) => return Err(Error::invalid("headers must be an object or pairs")),
    }
    Ok(out)
}

fn status_text(status: u16) -> &'static str {
    match status {
        100 => "Continue",
        101 => "Switching Protocols",
        200 => "OK",
        201 => "Created",
        202 => "Accepted",
        204 => "No Content",
        206 => "Partial Content",
        301 => "Moved Permanently",
        302 => "Found",
        303 => "See Other",
        304 => "Not Modified",
        307 => "Temporary Redirect",
        308 => "Permanent Redirect",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        410 => "Gone",
        415 => "Unsupported Media Type",
        422 => "Unprocessable Entity",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        _ => "",
    }
}

fn request_error(e: RequestError) -> Error {
    let kind = match &e {
        RequestError::Timeout(_) => ErrorKind::Timeout,
        RequestError::BadUrl(_) | RequestError::InvalidHeader(_) | RequestError::InvalidMethod(_) | RequestError::InvalidMode(_) | RequestError::Extract(_) | RequestError::RenderOptions => ErrorKind::Invalid,
        _ => ErrorKind::Browser,
    };
    Error::new(kind, e.to_string())
}

impl Server {
    pub fn new() -> Server {
        Server::default()
    }

    /// The stream of page events; the first caller gets it, later ones get nothing.
    pub fn take_events(&self) -> Option<UnboundedReceiver<Value>> {
        self.events.lock().unwrap().take()
    }

    /// Leaves what there is of a trace, and stops the browser and everything made from it.
    pub async fn shutdown(&self) {
        self.recorder.abandon().await;
        let b = self.reg.lock().unwrap().browser.take();
        if let Some(b) = b {
            let _ = b.close().await;
        }
    }

    fn forward(out: UnboundedSender<Value>, id: String, page: Page, kinds: Arc<Mutex<HashSet<String>>>, recorder: Arc<Recorder>) {
        let mut events = page.events();
        recorder.follow(events.progress());
        tokio::spawn(async move {
            let main_frame = page.main_frame_id().await.unwrap_or_default();
            let mut workers_by_session: HashMap<String, String> = HashMap::new();
            let mut requests: HashMap<String, (Value, Value)> = HashMap::new();
            while let Some(e) = events.next_or_lost().await {
                let e = match e {
                    Ok(e) => e,
                    Err(n) => {
                        recorder.lost(n);
                        continue;
                    }
                };
                record_event(&recorder, &id, &e);
                let (kind, mut body) = match e.method.as_str() {
                    "Runtime.bindingCalled" | "Runtime.executionContextDestroyed" | "Runtime.executionContextsCleared" => match SocketReport::of(&e) {
                        Some(r) => ("wsroute", json!({"document": r.document, "message": r.message})),
                        None => continue,
                    },
                    "Runtime.consoleAPICalled" => {
                        let frame = e.params["stackTrace"]["callFrames"].get(0);
                        let line = frame.and_then(|f| f["lineNumber"].as_u64()).unwrap_or(0);
                        let column = frame.and_then(|f| f["columnNumber"].as_u64()).unwrap_or(0);
                        (
                            "console",
                            json!({
                                "type": e.params["type"],
                                "text": console_text(&e.params["args"]),
                                "url": frame.and_then(|f| f["url"].as_str()).unwrap_or(""),
                                "lineNumber": line,
                                "columnNumber": column,
                            }),
                        )
                    }
                    // Browser-level messages (failed requests, CSP reports) arrive as Log entries, not console API calls.
                    "Log.entryAdded" => {
                        let entry = &e.params["entry"];
                        (
                            "console",
                            json!({
                                "type": entry["level"].clone(),
                                "text": entry["text"].clone(),
                                "url": entry["url"].clone(),
                                "lineNumber": entry["lineNumber"].as_u64().unwrap_or(0),
                                "columnNumber": entry["columnNumber"].as_u64().unwrap_or(0),
                            }),
                        )
                    }
                    "Runtime.exceptionThrown" => ("pageerror", json!({"message": error_message(&e.params["exceptionDetails"])})),
                    "Network.requestWillBeSent" => {
                        let info = request_event(&e.params["request"], e.params.get("type"));
                        if let Some(id) = e.params["requestId"].as_str() {
                            requests.insert(id.to_string(), (info.clone(), Value::Null));
                        }
                        ("request", info)
                    }
                    "Network.responseReceived" => {
                        let response = &e.params["response"];
                        if let Some(id) = e.params["requestId"].as_str() {
                            if let Some((_, stored)) = requests.get_mut(id) {
                                *stored = response.clone();
                            }
                        }
                        (
                            "response",
                            json!({
                                "url": response["url"].clone(),
                                "status": response["status"].clone(),
                                "headers": response["headers"].clone(),
                                "requestId": e.params["requestId"].clone(),
                            }),
                        )
                    }
                    "Network.loadingFinished" => {
                        let id = e.params["requestId"].as_str().unwrap_or("").to_string();
                        let total = e.params["encodedDataLength"].as_u64().unwrap_or(0);
                        let mut b = match requests.remove(&id) {
                            Some((mut info, response)) => {
                                let headers_size = response_headers_size(&response);
                                if response["url"].is_string() {
                                    info["url"] = response["url"].clone();
                                }
                                info["sizes"] = json!({
                                    "requestBodySize": 0,
                                    "requestHeadersSize": 0,
                                    "responseBodySize": total.saturating_sub(headers_size),
                                    "responseHeadersSize": headers_size,
                                });
                                info
                            }
                            None => json!({
                                "url": "",
                                "sizes": {"requestBodySize": 0, "requestHeadersSize": 0, "responseBodySize": total, "responseHeadersSize": 0},
                            }),
                        };
                        b["requestId"] = json!(id);
                        ("requestfinished", b)
                    }
                    "Network.loadingFailed" => {
                        let id = e.params["requestId"].as_str().unwrap_or("").to_string();
                        let mut b = requests.remove(&id).map(|(info, _)| info).unwrap_or_else(|| json!({"url": ""}));
                        b["requestId"] = json!(id);
                        b["failure"] = e.params["errorText"].clone();
                        ("requestfailed", b)
                    }
                    "Fetch.requestPaused" => {
                        let mut b = request_event(&e.params["request"], None);
                        b["requestId"] = e.params["requestId"].clone();
                        b["resourceType"] = e.params["resourceType"].clone();
                        ("route", b)
                    }
                    "Network.webSocketCreated" => (
                        "websocket",
                        json!({"action": "created", "requestId": e.params["requestId"], "url": e.params["url"]}),
                    ),
                    "Network.webSocketFrameSent" => (
                        "websocket",
                        json!({
                            "action": "framesent",
                            "requestId": e.params["requestId"],
                            "payload": e.params["response"]["payloadData"],
                            "opcode": e.params["response"]["opcode"],
                        }),
                    ),
                    "Network.webSocketFrameReceived" => (
                        "websocket",
                        json!({
                            "action": "framereceived",
                            "requestId": e.params["requestId"],
                            "payload": e.params["response"]["payloadData"],
                            "opcode": e.params["response"]["opcode"],
                        }),
                    ),
                    "Network.webSocketClosed" => ("websocket", json!({"action": "close", "requestId": e.params["requestId"]})),
                    "Network.webSocketFrameError" => (
                        "websocket",
                        json!({"action": "socketerror", "requestId": e.params["requestId"], "error": e.params["errorMessage"]}),
                    ),
                    "Page.frameNavigated" => {
                        let f = &e.params["frame"];
                        ("navigation", json!({"frameId": f["id"], "url": f["url"], "main": f.get("parentId").is_none()}))
                    }
                    "Page.loadEventFired" => ("load", json!({})),
                    "Page.domContentEventFired" => ("domcontentloaded", json!({})),
                    "Page.downloadWillBegin" => (
                        "download",
                        json!({"guid": e.params["guid"], "url": e.params["url"], "suggestedFilename": e.params["suggestedFilename"]}),
                    ),
                    // One opened with `showOpenFilePicker` has no input to put files on.
                    "Page.fileChooserOpened" if e.params["backendNodeId"].is_i64() => {
                        ("filechooser", json!({"node": e.params["backendNodeId"], "multiple": e.params["mode"] == "selectMultiple"}))
                    }
                    "Page.navigatedWithinDocument" => (
                        "navigation",
                        json!({
                            "frameId": e.params["frameId"],
                            "url": e.params["url"],
                            "main": e.params["frameId"].as_str().is_some_and(|f| f == main_frame),
                        }),
                    ),
                    "Page.frameDetached" => (
                        "navigation",
                        json!({"frameId": e.params["frameId"], "url": "", "main": false, "detached": true}),
                    ),
                    "Target.attachedToTarget" => {
                        let t = &e.params["targetInfo"];
                        let ty = t["type"].as_str().unwrap_or("");
                        if matches!(ty, "worker" | "service_worker" | "shared_worker") {
                            if let Some(sess) = e.params["sessionId"].as_str() {
                                workers_by_session.insert(sess.to_string(), t["targetId"].as_str().unwrap_or("").to_string());
                            }
                            ("worker", json!({"action": "created", "workerId": t["targetId"], "url": t["url"], "type": ty}))
                        } else {
                            continue;
                        }
                    }
                    "Target.detachedFromTarget" => {
                        match workers_by_session.remove(e.params["sessionId"].as_str().unwrap_or("")) {
                            Some(worker_id) => ("worker", json!({"action": "destroyed", "workerId": worker_id})),
                            None => continue,
                        }
                    }
                    _ => continue,
                };
                if !kinds.lock().unwrap().contains(kind) {
                    continue;
                }
                body["event"] = json!(format!("page.{kind}"));
                body["page"] = json!(id);
                if out.send(body).is_err() {
                    return;
                }
            }
            let _ = out.send(json!({"event": "page.closed", "page": id}));
        });
    }

    /// Answers one request message. Never panics on a bad message: it answers with an `invalid` error.
    pub async fn handle(&self, request: Value) -> Value {
        let id = request.get("id").cloned().unwrap_or(Value::Null);
        let method = request.get("method").and_then(Value::as_str).unwrap_or("").to_string();
        let params = request.get("params").cloned().unwrap_or_else(|| json!({}));
        self.recorder.observe(&method, &params);
        let started = self.begin(&method, &params).await;
        if method == "context.close" {
            self.recorder.look_everywhere().await;
        }
        let answer = self.dispatch(&method, &params).await;
        self.recorder.answered(&method, &answer);
        if let Some(started) = started {
            self.recorder.finish(started, &answer).await;
        }
        match answer {
            Ok(result) => json!({"id": id, "result": result}),
            Err(e) => json!({"id": id, "error": e}),
        }
    }

    /// Notes a call in the test's trace, if there is one.
    async fn begin(&self, method: &str, p: &Value) -> Option<Started> {
        if !self.recorder.wants(method) {
            return None;
        }
        let locator = p.get("locator").and_then(|_| self.locator(p).ok());
        let page = locator.as_ref().map(|l| l.page.clone()).or_else(|| self.page(p).ok());
        let page = page.and_then(|page| {
            let reg = self.reg.lock().unwrap();
            let id = reg.pages.iter().find(|(_, known)| known.id() == page.id()).map(|(id, _)| id.clone())?;
            Some((id, page))
        });
        let onto = p.get("target").and_then(|t| self.locator(&json!({"locator": t})).ok());
        self.recorder.begin(method, p, page, locator, onto).await
    }

    fn put<T>(&self, prefix: &str, value: T, table: impl FnOnce(&mut Registry) -> &mut HashMap<String, T>) -> String {
        self.reg.lock().unwrap().put(prefix, value, table)
    }

    /// Gives a page of `context` its id and starts passing its events on.
    fn enter(reg: &Mutex<Registry>, out: &UnboundedSender<Value>, recorder: &Arc<Recorder>, page: Page, context: &str) -> String {
        let kinds = Arc::new(Mutex::new(HashSet::new()));
        let mut reg = reg.lock().unwrap();
        let id = reg.put("p", page.clone(), |r| &mut r.pages);
        recorder.opened(&id, &page);
        reg.page_context.insert(id.clone(), context.to_string());
        reg.listening.insert(id.clone(), kinds.clone());
        Server::forward(out.clone(), id.clone(), page, kinds, recorder.clone());
        id
    }

    /// Announces every page the context's pages open as `context.page`. The page is held until `page.resume`.
    async fn announce_popups(&self, id: &str, context: Context) -> Result<()> {
        if !self.reg.lock().unwrap().announcing.insert(id.to_string()) {
            return Ok(());
        }
        let mut opened = context.ctx.popups().await?;
        let (reg, out, recorder, id) = (self.reg.clone(), self.out.clone(), self.recorder.clone(), id.to_string());
        tokio::spawn(async move {
            while let Some(popup) = opened.recv().await {
                let opener = popup.opener.clone();
                let new = Arc::new(Opened::new(popup, &context));
                let page = Server::enter(&reg, &out, &recorder, new.page.clone(), &id);
                let opener = {
                    let mut reg = reg.lock().unwrap();
                    reg.held.insert(page.clone(), new);
                    reg.pages.iter().find(|(_, p)| p.id() == opener).map(|(id, _)| id.clone())
                };
                if out.send(json!({"event": "context.page", "context": id, "page": page, "opener": opener})).is_err() {
                    return;
                }
            }
        });
        Ok(())
    }

    /// `handle` for a message inside another one.
    fn handle_boxed(&self, request: Value) -> Pin<Box<dyn Future<Output = Value> + Send + '_>> {
        Box::pin(self.handle(request))
    }

    /// Lets a held page go on once it is set up. The set-up `calls` are sent first, in order, but not waited for:
    /// some of these pages answer nothing until they run.
    async fn resume(&self, held: Arc<Opened>, calls: Vec<Value>) -> Result<Value> {
        let mut calls: Vec<_> = calls.into_iter().map(|c| Some(self.handle_boxed(c))).collect();
        let mut failed = Vec::new();
        std::future::poll_fn(|cx| {
            for slot in &mut calls {
                if let Some(Poll::Ready(v)) = slot.as_mut().map(|f| f.as_mut().poll(cx)) {
                    failed.extend(v.get("error").cloned());
                    *slot = None;
                }
            }
            Poll::Ready(())
        })
        .await;
        let limit = held.page.inner.cfg.timeouts.navigation;
        held.go(limit, async {
            for call in calls.into_iter().flatten() {
                failed.extend(call.await.get("error").cloned());
            }
        })
        .await;
        Ok(json!({"url": held.page.url().await.unwrap_or_default(), "failed": failed}))
    }

    fn browser(&self) -> Result<Browser> {
        self.reg.lock().unwrap().browser.clone().ok_or_else(|| Error::invalid("no browser: call browser.launch first"))
    }

    fn context(&self, p: &Value) -> Result<Context> {
        let id = text(p, "context")?;
        self.reg.lock().unwrap().contexts.get(id).cloned().ok_or_else(|| Error::invalid(format!("unknown context \"{id}\"")))
    }

    fn page(&self, p: &Value) -> Result<Page> {
        let id = text(p, "page")?;
        self.reg.lock().unwrap().pages.get(id).cloned().ok_or_else(|| Error::invalid(format!("unknown page \"{id}\"")))
    }

    /// A locator is named by an id from `locator.create`, or given whole as `{"page": id, "steps": [...]}`.
    fn locator(&self, p: &Value) -> Result<Locator> {
        let l = match field(p, "locator")? {
            Value::String(id) => self.reg.lock().unwrap().locators.get(id).cloned().ok_or_else(|| Error::invalid(format!("unknown locator \"{id}\"")))?,
            whole => Locator::new(self.page(whole)?, typed(whole, "steps")?),
        };
        Ok(match limit(p) {
            Some(t) => l.with_timeout(t),
            None => l,
        })
    }

    async fn dispatch(&self, method: &str, p: &Value) -> Result<Value> {
        match method {
            "trace.start" => self.recorder.start(p),
            "trace.attach" => self.recorder.attach(p),
            "trace.stop" => self.recorder.stop(p).await,
            "browser.launch" => {
                if self.reg.lock().unwrap().browser.is_some() {
                    return Err(Error::invalid("a browser is already running: call browser.close first"));
                }
                let mut o = LaunchOptions::new(typed::<Timeouts>(p, "timeouts")?);
                o.test_id_attribute = p.get("testIdAttribute").and_then(Value::as_str).map(str::to_string);
                o.bin = p.get("bin").and_then(Value::as_str).map(Into::into);
                if p.get("args").is_some() {
                    o.extra_args = typed(p, "args")?;
                }
                let b = Browser::launch(o).await?;
                let version = b.version();
                self.reg.lock().unwrap().browser = Some(b);
                Ok(json!({"version": version}))
            }
            "browser.connect" => {
                let b = Browser::connect(text(p, "endpoint")?, typed(p, "timeouts")?, p.get("testIdAttribute").and_then(Value::as_str).map(str::to_string)).await?;
                let version = b.version();
                self.reg.lock().unwrap().browser = Some(b);
                Ok(json!({"version": version}))
            }
            "browser.close" => {
                let b = self.reg.lock().unwrap().browser.take();
                if let Some(b) = b {
                    b.close().await?;
                }
                let mut reg = self.reg.lock().unwrap();
                reg.contexts.clear();
                reg.pages.clear();
                reg.locators.clear();
                reg.requests.retain(|_, st| st.context.is_none());
                Ok(json!({}))
            }
            "context.new" => {
                let c = self.browser()?.new_context().await?;
                Ok(json!({"context": self.put("c", c, |r| &mut r.contexts)}))
            }
            "context.close" => {
                let cid = text(p, "context")?.to_string();
                self.context(p)?.close().await?;
                let mut reg = self.reg.lock().unwrap();
                reg.contexts.remove(&cid);
                reg.announcing.remove(&cid);
                for st in reg.requests.values_mut() {
                    if st.context.as_deref() == Some(cid.as_str()) {
                        st.context = None;
                    }
                }
                Ok(json!({}))
            }
            "context.cookies" => Ok(json!({"cookies": self.context(p)?.cookies().await?})),
            "context.storageState" => Ok(json!({"state": self.context(p)?.storage_export().await?})),
            "context.storageImport" => {
                let state: periscope_driver::StorageState = typed(p, "state")?;
                self.context(p)?.storage_import(&state).await.map(|_| json!({}))
            }
            "context.grantPermissions" => {
                let permissions: Vec<String> = typed(p, "permissions")?;
                self.context(p)?.grant_permissions(&permissions).await.map(|_| json!({}))
            }
            "request.new" => {
                let context = p.get("context").and_then(Value::as_str).map(|s| s.to_string());
                if let Some(cid) = &context {
                    let known = self.reg.lock().unwrap().contexts.contains_key(cid);
                    if !known {
                        return Err(Error::invalid(format!("unknown context \"{cid}\"")));
                    }
                }
                let st = RequestState { jar: Vec::new(), context };
                Ok(json!({"request": self.put("r", st, |r| &mut r.requests)}))
            }
            "request.dispose" => {
                let id = text(p, "request")?;
                let mut reg = self.reg.lock().unwrap();
                if reg.requests.remove(id).is_none() {
                    return Err(Error::invalid(format!("unknown request \"{id}\"")));
                }
                Ok(json!({}))
            }
            "request.fetch" => self.fetch_request(p).await,
            "page.new" => {
                let page = self.context(p)?.new_page().await?;
                Ok(json!({"page": Server::enter(&self.reg, &self.out, &self.recorder, page, text(p, "context")?)}))
            }
            "context.listen" => {
                let kind = text(p, "kind")?;
                match kind {
                    "page" => self.announce_popups(text(p, "context")?, self.context(p)?).await?,
                    _ => return Err(Error::invalid(format!("unknown context event \"{kind}\""))),
                }
                Ok(json!({}))
            }
            "page.resume" => {
                let id = text(p, "page")?;
                let held = self.reg.lock().unwrap().held.remove(id).ok_or_else(|| Error::invalid(format!("page \"{id}\" is not held")))?;
                Box::pin(self.resume(held, typed(p, "calls")?)).await
            }
            "download.end" => Ok(match self.context(p)?.downloaded(text(p, "guid")?).await? {
                Some(path) => json!({"path": path}),
                None => json!({"failure": "canceled"}),
            }),
            "download.cancel" => {
                self.context(p)?.ctx.cancel_download(text(p, "guid")?).await?;
                Ok(json!({}))
            }
            "filechooser.setFiles" => {
                FileChooser::new(self.page(p)?, typed(p, "node")?, false).set_files(&input_files(p)?).await.map(|_| json!({}))
            }
            "locator.setInputFiles" => self.locator(p)?.set_input_files(&input_files(p)?).await.map(|_| json!({})),
            "page.context" => {
                let id = text(p, "page")?;
                let c = self.reg.lock().unwrap().page_context.get(id).cloned();
                c.map(|c| json!({"context": c})).ok_or_else(|| Error::invalid(format!("unknown page \"{id}\"")))
            }
            "page.close" => {
                self.page(p)?.close().await?;
                let id = text(p, "page")?;
                let mut reg = self.reg.lock().unwrap();
                reg.pages.remove(id);
                reg.page_context.remove(id);
                reg.listening.remove(id);
                Ok(json!({}))
            }
            "page.listen" => {
                let page = self.page(p)?;
                let kind = text(p, "kind")?;
                if !matches!(
                    kind,
                    "console" | "pageerror" | "request" | "route" | "response" | "requestfinished" | "requestfailed" | "websocket" | "wsroute" | "navigation" | "worker"
                        | "load" | "domcontentloaded" | "download" | "filechooser" | "dialog"
                ) {
                    return Err(Error::invalid(format!("unknown page event \"{kind}\"")));
                }
                // First, because a held page answers the calls below only once it runs, and it can cause events at once.
                let set = self.reg.lock().unwrap().listening.get(text(p, "page")?).cloned();
                if let Some(set) = set {
                    set.lock().unwrap().insert(kind.to_string());
                }
                if matches!(kind, "console" | "pageerror") {
                    page.enable_runtime_events().await?;
                }
                if kind == "dialog" {
                    let mut dialogs = page.dialogs();
                    let (out, id) = (self.out.clone(), text(p, "page")?.to_string());
                    tokio::spawn(async move {
                        while let Some(d) = dialogs.recv().await {
                            let _ = out.send(json!({"event": "page.dialog", "page": id, "type": d.kind, "message": d.message, "defaultValue": d.default_value}));
                        }
                    });
                }
                if kind == "download" {
                    page.inner.context.accept_downloads().await?;
                }
                if kind == "filechooser" {
                    page.intercept_file_choosers().await?;
                }
                if kind == "wsroute" {
                    page.stand_in_for_sockets().await?;
                }
                if kind == "websocket" {
                    page.protocol_call("Network.enable", json!({})).await?;
                }
                Ok(json!({}))
            }
            "page.reload" => {
                let url = self.page(p)?.reload_with_url().await?;
                Ok(json!({"url": url}))
            }
            "page.goBack" => Ok(json!({"url": self.page(p)?.go_back().await?})),
            "page.goForward" => Ok(json!({"url": self.page(p)?.go_forward().await?})),
            "page.workers" => {
                let workers: Vec<Value> = self.page(p)?.workers().into_iter().map(|(id, url)| json!({"id": id, "url": url})).collect();
                Ok(json!({"workers": workers}))
            }
            "page.frameEvaluate" => {
                let page = self.page(p)?;
                let frame_id = p.get("frameId").and_then(Value::as_str).map(str::to_string);
                let value = page.evaluate_in_frame(frame_id.as_deref(), text(p, "function")?, p.get("arg").cloned(), flag(p, "expression")).await?;
                Ok(json!({"value": value}))
            }
            "page.waitForLoadState" => self
                .page(p)?
                .wait_for_load_state(typed::<LoadState>(p, "state")?, limit(p))
                .await
                .map(|_| json!({})),
            "page.setContent" => {
                let until = if p["state"] == "commit" { None } else { Some(typed::<LoadState>(p, "state")?) };
                self.page(p)?.set_content(text(p, "html")?, until, limit(p)).await.map(|_| json!({}))
            }
            "page.handleDialog" => {
                let page = self.page(p)?;
                if flag(p, "accept") {
                    page.accept_dialog(p["promptText"].as_str()).await?;
                } else {
                    page.dismiss_dialog().await?;
                }
                Ok(json!({}))
            }
            "page.setViewport" => self
                .page(p)?
                .set_viewport(
                    typed(p, "width")?,
                    typed(p, "height")?,
                    p.get("deviceScaleFactor").and_then(Value::as_f64).unwrap_or(1.0),
                    p.get("mobile").and_then(Value::as_bool).unwrap_or(false),
                    p.get("screenWidth").and_then(Value::as_u64).map(|v| v as u32),
                    p.get("screenHeight").and_then(Value::as_u64).map(|v| v as u32),
                )
                .await
                .map(|_| json!({})),
            "page.setUserAgent" => self.page(p)?.set_user_agent(text(p, "userAgent")?).await.map(|_| json!({})),
            "page.setTouch" => self.page(p)?.set_touch(flag(p, "enabled")).await.map(|_| json!({})),
            "page.setColorScheme" => self.page(p)?.set_color_scheme(text(p, "scheme")?).await.map(|_| json!({})),
            "page.setReducedMotion" => self.page(p)?.set_reduced_motion(text(p, "value")?).await.map(|_| json!({})),
            "page.setJavaScriptEnabled" => self.page(p)?.set_java_script_enabled(flag(p, "enabled")).await.map(|_| json!({})),
            "page.addInitScript" => self.page(p)?.add_init_script(text(p, "source")?).await.map(|_| json!({})),
            "page.press" => self.page(p)?.press_key(text(p, "key")?).await.map(|_| json!({})),
            "page.keyDown" => self.page(p)?.key_down(text(p, "key")?).await.map(|_| json!({})),
            "page.keyUp" => self.page(p)?.key_up(text(p, "key")?).await.map(|_| json!({})),
            "page.keyboardType" => self.page(p)?.keyboard_type(text(p, "text")?).await.map(|_| json!({})),
            "page.insertText" => self.page(p)?.insert_text(text(p, "text")?).await.map(|_| json!({})),
            "page.cdp" => {
                let method = text(p, "method")?;
                let params = p.get("params").cloned().unwrap_or_else(|| json!({}));
                let v = self.page(p)?.protocol_call(method, params).await?;
                Ok(json!({"value": v}))
            }
            "page.clock" => {
                let page = self.page(p)?;
                let steps = crate::clock::checked(typed(p, "steps")?)?;
                if flag(p, "past") {
                    page.catch_up_clock(&steps).await?;
                } else {
                    for step in steps {
                        page.step_clock(step).await?;
                    }
                }
                Ok(json!({}))
            }
            "page.answerSockets" => {
                let messages: Vec<Value> = typed(p, "messages")?;
                self.page(p)?.answer_sockets(typed(p, "document")?, &messages).await.map(|_| json!({}))
            }
            "page.mouseMove" => self.page(p)?.mouse_move(typed(p, "x")?, typed(p, "y")?).await.map(|_| json!({})),
            "page.mouseDown" => self
                .page(p)?
                .mouse_down(typed(p, "x")?, typed(p, "y")?, p.get("button").and_then(Value::as_str).unwrap_or("left"))
                .await
                .map(|_| json!({})),
            "page.mouseUp" => self
                .page(p)?
                .mouse_up(typed(p, "x")?, typed(p, "y")?, p.get("button").and_then(Value::as_str).unwrap_or("left"))
                .await
                .map(|_| json!({})),
            "page.mouseClick" => self
                .page(p)?
                .mouse_click(
                    typed(p, "x")?,
                    typed(p, "y")?,
                    p.get("button").and_then(Value::as_str).unwrap_or("left"),
                    typed(p, "clickCount")?,
                    typed(p, "delay")?,
                )
                .await
                .map(|_| json!({})),
            "page.mouseWheel" => self.page(p)?.mouse_wheel(typed(p, "deltaX")?, typed(p, "deltaY")?).await.map(|_| json!({})),
            "page.routePatterns" => {
                let patterns: Vec<String> = typed(p, "patterns")?;
                self.page(p)?.route_patterns(&patterns).await.map(|_| json!({}))
            }
            "page.routeAnswer" => {
                let pairs = |key: &str| -> Result<Option<Vec<(String, String)>>> {
                    match p.get(key).filter(|v| !v.is_null()) {
                        None => Ok(None),
                        Some(_) => Ok(Some(typed::<Vec<(String, String)>>(p, key)?)),
                    }
                };
                let bytes = |key: &str| -> Result<Option<Vec<u8>>> {
                    match p.get(key).and_then(Value::as_str) {
                        None => Ok(None),
                        Some(b) => base64::engine::general_purpose::STANDARD.decode(b).map(Some).map_err(|e| Error::invalid(format!("parameter \"{key}\": {e}"))),
                    }
                };
                let answer = match text(p, "action")? {
                    "continue" => RouteAnswer::Continue { url: p.get("url").and_then(Value::as_str).map(str::to_string), headers: pairs("headers")?, post_data: bytes("postData")? },
                    "fulfill" => RouteAnswer::Fulfill { status: typed(p, "status")?, headers: pairs("headers")?.unwrap_or_default(), body: bytes("body")?.unwrap_or_default() },
                    "fail" => RouteAnswer::Fail { reason: p.get("reason").and_then(Value::as_str).unwrap_or("Failed").to_string() },
                    other => return Err(Error::invalid(format!("unknown route action \"{other}\""))),
                };
                self.page(p)?.route_answer(text(p, "requestId")?, answer).await.map(|_| json!({}))
            }
            "page.goto" => {
                let r = self.page(p)?.goto_response(text(p, "url")?).await?;
                let url = self.page(p)?.url().await?;
                Ok(json!({"url": url, "response": match r {
                    Some(r) => {
                        let headers: serde_json::Map<String, Value> = r.headers.into_iter().map(|(k, v)| (k, Value::String(v))).collect();
                        json!({"url": r.url, "status": r.status, "headers": headers})
                    }
                    None => Value::Null,
                }}))
            }
            "page.url" => Ok(json!({"url": self.page(p)?.url().await?})),
            "page.title" => Ok(json!({"title": self.page(p)?.title().await?})),
            "page.evaluate" if flag(p, "expression") => Ok(json!({"value": self.page(p)?.evaluate_expression(text(p, "function")?).await?})),
            "page.evaluate" => Ok(json!({"value": self.page(p)?.evaluate(text(p, "function")?, p.get("arg").cloned()).await?})),
            "page.responseBody" => self.page(p)?.response_body(text(p, "requestId")?).await,
            "page.setExtraHeaders" => {
                let headers = p.get("headers").cloned().unwrap_or_else(|| json!({}));
                self.page(p)?.set_extra_headers(&headers).await.map(|_| json!({}))
            }
            "page.setOffline" => self.page(p)?.set_offline(flag(p, "offline")).await.map(|_| json!({})),
            "page.screenshot" => {
                let page = self.page(p)?;
                let png = if flag(p, "fullPage") { page.screenshot_full().await? } else { page.screenshot().await? };
                Ok(json!({"base64": base64::engine::general_purpose::STANDARD.encode(png)}))
            }
            "locator.create" => {
                let step: Step = typed(p, "step")?;
                let parent = text(p, "parent")?;
                let made = {
                    let reg = self.reg.lock().unwrap();
                    match (reg.pages.get(parent), reg.locators.get(parent)) {
                        (Some(page), _) => Locator::new(page.clone(), vec![step]),
                        (None, Some(l)) => l.chain(step),
                        _ => return Err(Error::invalid(format!("unknown page or locator \"{parent}\""))),
                    }
                };
                Ok(json!({"locator": self.put("l", made, |r| &mut r.locators)}))
            }
            "locator.describe" => Ok(json!({"description": self.locator(p)?.describe()})),
            "handle.release" => {
                let id = text(p, "id")?;
                let mut reg = self.reg.lock().unwrap();
                reg.locators.remove(id);
                Ok(json!({}))
            }
            m if m.starts_with("locator.") => self.act(&m["locator.".len()..], p).await,
            m if m.starts_with("expect.") => self.assert(&m["expect.".len()..], p).await,
            other => Err(Error::invalid(format!("unknown method \"{other}\""))),
        }
    }

    async fn fetch_request(&self, p: &Value) -> Result<Value> {
        let rid = text(p, "request")?.to_string();
        let mut state = {
            let reg = self.reg.lock().unwrap();
            reg.requests.get(&rid).cloned().ok_or_else(|| Error::invalid(format!("unknown request \"{rid}\"")))?
        };
        let method = p.get("method").and_then(Value::as_str).unwrap_or("GET").to_string();
        let url = text(p, "url")?.to_string();
        let headers = headers_from_value(p.get("headers"))?;
        let body = if let Some(body) = p.get("body").and_then(Value::as_str) {
            Some(body.to_string())
        } else if let Some(b64) = p.get("bodyBase64").and_then(Value::as_str) {
            let bytes = base64::engine::general_purpose::STANDARD.decode(b64).map_err(|e| Error::invalid(format!("bodyBase64: {e}")))?;
            Some(String::from_utf8_lossy(&bytes).into_owned())
        } else {
            None
        };

        // Browser sign-in cookies are part of the same test identity: merge them into this jar before the call.
        if let Some(cid) = state.context.clone() {
            let ctx = self.reg.lock().unwrap().contexts.get(&cid).cloned();
            if let Some(ctx) = ctx {
                for c in ctx.cookies().await? {
                    upsert_cookie(&mut state.jar, &c);
                }
            }
        }

        let mut limits = RequestLimits::from_env();
        if let Some(t) = limit(p) {
            limits.timeout = t;
        }
        if let Some(n) = p.get("maxRedirects").and_then(Value::as_u64) {
            limits.max_redirects = n as usize;
        }
        let req = KernelRequest {
            method: method.clone(),
            url: url.clone(),
            headers,
            body,
            mode: Mode::Http,
            extract: Extract::Auto,
            limits,
            auth: None,
        };
        let mut policy = NetPolicy::default();
        policy.guard = self.guard.clone();
        let scope = RequestScope::new(policy).with_policy(Policy::Act).with_cookies(state.jar.clone());
        let started = Instant::now();
        let out = self.kernel.execute_with_cookies(req, &scope).await.map_err(request_error)?;
        let duration_ms = started.elapsed().as_millis() as u64;

        self.recorder.api_cookies(&out.cookies);
        for c in &out.cookies {
            upsert_cookie(&mut state.jar, c);
        }
        if !out.cookies.is_empty() {
            if let Some(cid) = state.context.clone() {
                let ctx = self.reg.lock().unwrap().contexts.get(&cid).cloned();
                if let Some(ctx) = ctx {
                    ctx.set_cookies(&out.cookies).await?;
                }
            }
        }
        {
            let mut reg = self.reg.lock().unwrap();
            if let Some(st) = reg.requests.get_mut(&rid) {
                st.jar = state.jar;
            }
        }

        let mut hdrs = serde_json::Map::new();
        for (k, v) in &out.headers {
            if matches!(k.as_str(), "set-cookie" | "set-cookie2") {
                continue;
            }
            hdrs.insert(k.clone(), Value::String(v.clone()));
        }
        let body_len = out.body.len();
        let status = out.resource.status;
        let final_url = out.resource.final_url.clone();
        let shown = audit_target(&final_url);
        let trace_url = if shown.is_empty() { audit_target(&url) } else { shown };
        let target_url = if final_url.is_empty() { url.clone() } else { final_url.clone() };
        Ok(json!({
            "url": target_url,
            "status": status,
            "statusText": status_text(status),
            "ok": (200..300).contains(&status),
            "headers": Value::Object(hdrs),
            "bodyBase64": base64::engine::general_purpose::STANDARD.encode(&out.body),
            "bytes": body_len,
            "trace": {
                "type": "request",
                "method": audit_method(&method),
                "url": trace_url,
                "status": status,
                "durationMs": duration_ms,
                "bytes": body_len,
                "tokens": estimate_tokens(body_len),
                "fromCache": out.resource.from_cache,
            }
        }))
    }

    async fn act(&self, name: &str, p: &Value) -> Result<Value> {
        let l = self.locator(p)?;
        let nothing = |r: Result<()>| r.map(|_| json!({}));
        match name {
            "click" => nothing(l.click_with(&click_options(p)?).await),
            "hover" => nothing(l.hover_with(&click_options(p)?).await),
            "dragTo" => {
                let at = |key: &str| p.get(key).map(|v| Ok::<_, Error>((typed(v, "x")?, typed(v, "y")?))).transpose();
                let options = DragOptions {
                    source_position: at("sourcePosition")?,
                    target_position: at("targetPosition")?,
                    steps: if p.get("steps").is_some() { typed(p, "steps")? } else { 1 },
                    force: flag(p, "force"),
                    trial: flag(p, "trial"),
                };
                let target = self.locator(&json!({"locator": field(p, "target")?}))?;
                nothing(l.drag_to_with(&target, &options).await)
            }
            "tap" => nothing(l.tap_with(&click_options(p)?).await),
            "blur" => nothing(l.blur().await),
            "selectText" => nothing(l.select_text().await),
            "dispatchEvent" => nothing(l.dispatch_event(text(p, "type")?, p.get("init").cloned().unwrap_or(Value::Null)).await),
            "innerHTML" => Ok(json!({"value": l.inner_html().await?})),
            "isEnabled" => Ok(json!({"value": l.is_enabled().await?})),
            "isDisabled" => Ok(json!({"value": l.is_disabled().await?})),
            "isEditable" => Ok(json!({"value": l.is_editable().await?})),
            "fill" => nothing(l.fill(text(p, "text")?).await),
            "type" => nothing(l.type_text(text(p, "text")?).await),
            "press" => nothing(l.press(text(p, "key")?).await),
            "check" => nothing(l.check().await),
            "uncheck" => nothing(l.uncheck().await),
            "setChecked" => nothing(l.set_checked(flag(p, "checked")).await),
            "selectOption" => {
                let values: Vec<Value> = typed(p, "values")?;
                Ok(json!({"values": l.select_option_values(&values).await?}))
            }
            "textContent" => Ok(json!({"value": l.text_content().await?})),
            "innerText" => Ok(json!({"value": l.inner_text().await?})),
            "getAttribute" => Ok(json!({"value": l.get_attribute(text(p, "name")?).await?})),
            "inputValue" => Ok(json!({"value": l.input_value().await?})),
            "isVisible" => Ok(json!({"value": l.is_visible().await?})),
            "isChecked" => Ok(json!({"value": l.is_checked().await?})),
            "count" => Ok(json!({"value": l.count().await?})),
            "evaluate" => Ok(json!({"value": l.evaluate(text(p, "function")?, p.get("arg").cloned()).await?})),
            "screenshot" => Ok(json!({"base64": base64::engine::general_purpose::STANDARD.encode(l.screenshot().await?)})),
            "waitFor" => nothing(l.wait_for(typed::<WaitState>(p, "state")?).await),
            "boundingBox" => Ok(json!({"value": l.bounding_box().await?})),
            "scrollIntoViewIfNeeded" => nothing(l.scroll_into_view_if_needed().await),
            "focus" => nothing(l.focus().await),
            "evaluateAll" => Ok(json!({"value": l.evaluate_all(text(p, "function")?, p.get("arg").cloned()).await?})),
            other => Err(Error::invalid(format!("unknown method \"locator.{other}\""))),
        }
    }

    async fn assert(&self, name: &str, p: &Value) -> Result<Value> {
        if matches!(name, "toHaveUrl" | "toHaveTitle") {
            let mut e = expect_page(&self.page(p)?);
            if flag(p, "not") {
                e = e.not();
            }
            if let Some(t) = limit(p) {
                e = e.timeout(t);
            }
            let want = matching(p, "expected")?;
            let done = if name == "toHaveUrl" { e.to_have_url(want).await } else { e.to_have_title(want).await };
            return done.map(|_| json!({}));
        }
        let mut e = expect(&self.locator(p)?);
        if flag(p, "not") {
            e = e.not();
        }
        if let Some(t) = limit(p) {
            e = e.timeout(t);
        }
        let done = match name {
            "toBeVisible" => e.to_be_visible().await,
            "toBeHidden" => e.to_be_hidden().await,
            "toBeAttached" => e.to_be_attached().await,
            "toBeInViewport" => e.to_be_in_viewport(p.get("ratio").and_then(Value::as_f64)).await,
            "toBeEnabled" => e.to_be_enabled().await,
            "toBeDisabled" => e.to_be_disabled().await,
            "toBeEditable" => e.to_be_editable().await,
            "toBeChecked" => e.to_be_checked().await,
            "toHaveText" | "toContainText" if field(p, "expected")?.is_array() => {
                let want: Vec<TextMatch> = typed::<Vec<Value>>(p, "expected")?
                    .into_iter()
                    .map(|v| match v {
                        Value::String(s) if name == "toContainText" => Ok(TextMatch::contains(s)),
                        Value::String(s) => Ok(TextMatch::exact(s)),
                        other => serde_json::from_value(other).map_err(|e| Error::invalid(format!("parameter \"expected\": {e}"))),
                    })
                    .collect::<Result<_>>()?;
                e.to_have_texts(want, name == "toContainText").await
            }
            "toHaveText" => e.to_have_text(matching(p, "expected")?).await,
            "toContainText" => match field(p, "expected")? {
                Value::String(s) => e.to_contain_text(s).await,
                _ => e.to_have_text(typed::<TextMatch>(p, "expected")?).await,
            },
            "toHaveClass" => e.to_have_class(matching(p, "expected")?).await,
            "toBeFocused" => e.to_be_focused().await,
            "toHaveValue" => e.to_have_value(matching(p, "expected")?).await,
            "toHaveCount" => e.to_have_count(typed(p, "expected")?).await,
            "toHaveAttribute" => e.to_have_attribute(text(p, "name")?, matching(p, "expected")?).await,
            "toHaveCSS" => e.to_have_css(text(p, "name")?, matching(p, "expected")?).await,
            "toHaveAccessibleName" => e.to_have_accessible_name(matching(p, "expected")?).await,
            "toBeEmpty" => e.to_be_empty().await,
            other => return Err(Error::invalid(format!("unknown method \"expect.{other}\""))),
        };
        done.map(|_| json!({}))
    }
}
