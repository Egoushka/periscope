//! The trace of one test: what it did, what the page said, what went over the network and what the screen showed
//! around the failure. One JSON-lines file, written as the test runs, so a killed worker leaves everything up to its
//! last step. The last line counts and hashes the ones above it, and `check` tells a whole trace from a broken one.
//! `docs/test/library.md` describes the format.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::fs::{self, File, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use periscope_http::request::audit_method;
use periscope_http::address::redact_url;
use periscope_driver::PageEvent;
use regex::{Captures, Regex};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use crate::error::{Error, Result};
use crate::locator::Locator;
use crate::page::Page;

pub const FORMAT: &str = "periscope-trace";
pub const VERSION: u64 = 1;
const FILE: &str = "trace.jsonl";
const MARK: &str = "[redacted]";
/// A page that is stopped or stuck draws nothing, and the test should not wait long for it.
const SHOT_BEFORE: Duration = Duration::from_secs(3);
const SHOT_AFTER: Duration = Duration::from_secs(5);
/// How old a screenshot may be and still count as "before" for a call that only looks, such as a polled condition.
const SHOT_REUSE: Duration = Duration::from_millis(500);
const MAX_EVENTS: u64 = 20_000;
const MAX_TEXT: usize = 10_000;
const MAX_ATTACHMENT: usize = 5 * 1024 * 1024;
/// A shorter cookie value is hidden only together with its name: on its own it could be any word.
const MIN_COOKIE: usize = 6;

/// When to record a trace, and when to keep it: Playwright's `trace` values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TraceMode {
    Off,
    On,
    RetainOnFailure,
    OnFirstRetry,
    OnAllRetries,
    RetainOnFirstFailure,
    RetainOnFailureAndRetries,
}

const TRACE_MODES: [(&str, TraceMode); 7] = [
    ("off", TraceMode::Off),
    ("on", TraceMode::On),
    ("retain-on-failure", TraceMode::RetainOnFailure),
    ("on-first-retry", TraceMode::OnFirstRetry),
    ("on-all-retries", TraceMode::OnAllRetries),
    ("retain-on-first-failure", TraceMode::RetainOnFirstFailure),
    ("retain-on-failure-and-retries", TraceMode::RetainOnFailureAndRetries),
];

/// When to save a screenshot of the test's pages at its end: Playwright's `screenshot` values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScreenshotMode {
    Off,
    On,
    OnlyOnFailure,
    OnFirstFailure,
}

const SCREENSHOT_MODES: [(&str, ScreenshotMode); 4] = [
    ("off", ScreenshotMode::Off),
    ("on", ScreenshotMode::On),
    ("only-on-failure", ScreenshotMode::OnlyOnFailure),
    ("on-first-failure", ScreenshotMode::OnFirstFailure),
];

/// A setting is a name, or an object with the name as its `mode`. Nothing at all is `off`.
fn mode<T: Copy>(option: &str, setting: &Value, off: T, known: &[(&str, T)]) -> Result<T> {
    let name = match setting {
        Value::Null | Value::Bool(false) => return Ok(off),
        Value::Object(o) => o.get("mode").unwrap_or(&Value::Null),
        other => other,
    };
    known.iter().find(|(n, _)| name.as_str() == Some(n)).map(|(_, m)| *m).ok_or_else(|| {
        let names: Vec<_> = known.iter().map(|(n, _)| *n).collect();
        Error::invalid(format!("unknown {option} value {name}: use one of {}", names.join(", ")))
    })
}

impl TraceMode {
    pub fn parse(setting: &Value) -> Result<TraceMode> {
        mode("trace", setting, TraceMode::Off, &TRACE_MODES)
    }

    fn name(self) -> &'static str {
        TRACE_MODES.iter().find(|(_, m)| *m == self).map(|(n, _)| *n).unwrap_or("off")
    }

    /// Whether to record this attempt; the first one is 0.
    pub fn records(self, attempt: u64) -> bool {
        match self {
            TraceMode::Off => false,
            TraceMode::On | TraceMode::RetainOnFailure | TraceMode::RetainOnFailureAndRetries => true,
            TraceMode::OnFirstRetry => attempt == 1,
            TraceMode::OnAllRetries => attempt > 0,
            TraceMode::RetainOnFirstFailure => attempt == 0,
        }
    }

    /// Whether a recorded trace stays on disk.
    pub fn keeps(self, attempt: u64, failed: bool) -> bool {
        match self {
            TraceMode::RetainOnFailure | TraceMode::RetainOnFirstFailure => failed,
            TraceMode::RetainOnFailureAndRetries => failed || attempt > 0,
            _ => true,
        }
    }
}

impl ScreenshotMode {
    pub fn parse(setting: &Value) -> Result<ScreenshotMode> {
        mode("screenshot", setting, ScreenshotMode::Off, &SCREENSHOT_MODES)
    }

    /// Whether to take one after this attempt: `(when it passed, when it failed)`.
    pub fn takes(self, attempt: u64) -> (bool, bool) {
        match self {
            ScreenshotMode::Off => (false, false),
            ScreenshotMode::On => (true, true),
            ScreenshotMode::OnlyOnFailure => (false, true),
            ScreenshotMode::OnFirstFailure => (false, attempt == 0),
        }
    }
}

/// The text a call types, if it types any.
fn typed_text<'a>(method: &str, p: &'a Value) -> Option<&'a str> {
    match method {
        "locator.fill" | "locator.type" | "page.keyboardType" | "page.insertText" => p["text"].as_str().filter(|t| !t.is_empty()),
        "locator.press" | "page.press" | "page.keyDown" => p["key"].as_str().and_then(typed_key),
        _ => None,
    }
}

/// The character a key press types: `a` and `Shift+A` do, `Enter` and `Control+a` do not.
fn typed_key(key: &str) -> Option<&str> {
    let last = match key.rsplit_once('+') {
        Some((mods, last)) if !last.is_empty() => {
            if mods.split('+').any(|m| m != "Shift") {
                return None;
            }
            last
        }
        _ => key,
    };
    let last = last.strip_prefix("Key").or(last.strip_prefix("Digit")).filter(|k| k.chars().count() == 1).unwrap_or(last);
    (last.chars().count() == 1).then_some(last)
}

fn is_action(method: &str) -> bool {
    match method {
        "locator.create" => false,
        "request.fetch" | "page.goto" | "page.reload" | "page.goBack" | "page.goForward" | "page.press" | "page.keyDown" | "page.keyUp"
        | "page.keyboardType" | "page.insertText" | "page.mouseMove" | "page.mouseDown" | "page.mouseUp" | "page.mouseWheel" | "page.evaluate"
        | "page.frameEvaluate" | "page.waitForLoadState" | "page.setViewport" | "page.screenshot" | "page.clock" | "page.close" => true,
        m => m.starts_with("locator.") || m.starts_with("expect."),
    }
}

/// Set-up of a held page is sent in one go (`page.resume`), so it must not wait for a screenshot.
fn wants_shot(method: &str) -> bool {
    !matches!(method, "page.setViewport" | "page.clock")
}

/// Calls a test repeats while it waits for something.
fn only_looks(method: &str) -> bool {
    matches!(
        method,
        "page.evaluate" | "page.frameEvaluate" | "locator.textContent" | "locator.innerText" | "locator.innerHTML" | "locator.getAttribute" | "locator.inputValue"
            | "locator.isVisible" | "locator.isChecked" | "locator.isEnabled" | "locator.isDisabled" | "locator.isEditable" | "locator.count" | "locator.boundingBox"
            | "locator.evaluate" | "locator.evaluateAll"
    )
}

/// What to say about a call's arguments. Only what is listed here is written: page script, headers and bodies are
/// not, and typed text shows as its length.
fn shown_params(method: &str, p: &Value) -> Map<String, Value> {
    let mut out = Map::new();
    for key in [
        "url", "button", "clickCount", "modifiers", "position", "sourcePosition", "targetPosition", "force", "trial", "checked", "state", "name", "expected", "not",
        "timeoutMs", "x", "y", "deltaX", "deltaY", "width", "height", "fullPage", "method",
    ] {
        if let Some(v) = p.get(key).filter(|v| !v.is_null() && **v != json!(false)) {
            out.insert(key.into(), v.clone());
        }
    }
    if method == "locator.dispatchEvent" {
        out.insert("event".into(), p["type"].clone());
    }
    if method == "locator.selectOption" {
        out.insert("values".into(), p["values"].clone());
    }
    if let Some(files) = p["files"].as_array() {
        out.insert("files".into(), json!(files.len()));
    }
    if let Some(text) = p["text"].as_str() {
        out.insert("textLength".into(), json!(text.chars().count()));
    }
    if let Some(key) = p["key"].as_str() {
        out.insert("key".into(), if typed_key(key).is_some() || method == "page.keyUp" && key.chars().count() == 1 { json!("(a character)") } else { json!(key) });
    }
    out
}

/// Values that must not reach the file.
#[derive(Default)]
struct Secrets {
    /// Typed into a password field. The page can log one while it grows, so its beginnings are hidden too.
    typed: BTreeSet<String>,
    /// From `Cookie`, `Set-Cookie` and `Authorization`.
    sent: BTreeSet<String>,
    /// Typed by a call whose field is not known yet.
    unsure: HashMap<u64, String>,
    /// Characters pressed one by one into a password field, by page.
    keys: HashMap<String, String>,
}

impl Secrets {
    fn learn_header(&mut self, name: &str, value: &str) {
        match name.to_ascii_lowercase().as_str() {
            "authorization" | "proxy-authorization" => {
                self.sent.insert(value.to_string());
                if let Some((_, token)) = value.split_once(' ') {
                    self.sent.insert(token.trim().to_string());
                }
            }
            "cookie" => value.split(';').for_each(|c| self.learn_cookie(c)),
            // Several arrive as one value with a line each.
            "set-cookie" => value.lines().for_each(|c| self.learn_cookie(c.split(';').next().unwrap_or(""))),
            _ => {}
        }
        self.sent.remove("");
    }

    fn learn_cookie(&mut self, pair: &str) {
        let pair = pair.trim();
        let value = pair.split_once('=').map(|(_, v)| v).unwrap_or(pair).trim_matches('"');
        if value.is_empty() {
            return;
        }
        self.sent.insert(if value.chars().count() >= MIN_COOKIE { value } else { pair }.to_string());
    }

    /// Headers as an object, or as a list of pairs.
    fn learn_headers(&mut self, headers: &Value) {
        if let Some(o) = headers.as_object() {
            for (k, v) in o {
                self.learn_header(k, v.as_str().unwrap_or(""));
            }
        }
        for pair in headers.as_array().into_iter().flatten() {
            self.learn_header(pair[0].as_str().unwrap_or(""), pair[1].as_str().unwrap_or(""));
        }
    }

    fn hide(&self, text: &str) -> String {
        let mut known: Vec<(Vec<char>, usize)> = Vec::new();
        let mut add = |secret: &str, beginnings: bool| {
            let quoted = Value::from(secret).to_string();
            let encoded: String = url::form_urlencoded::byte_serialize(secret.as_bytes()).collect();
            for form in [secret, &quoted[1..quoted.len() - 1], &encoded, &encoded.replace('+', "%20")] {
                let form: Vec<char> = form.chars().collect();
                let enough = if beginnings { form.len().min(4) } else { form.len() };
                if !form.is_empty() && !known.iter().any(|(f, _)| *f == form) {
                    known.push((form, enough));
                }
            }
        };
        self.typed.iter().chain(self.unsure.values()).chain(self.keys.values()).for_each(|s| add(s, true));
        self.sent.iter().for_each(|s| add(s, false));
        if known.is_empty() {
            return text.to_string();
        }
        let (chars, mark): (Vec<char>, Vec<char>) = (text.chars().collect(), MARK.chars().collect());
        // A last word that is the first letters of typed text is most likely the field's value while it grows.
        let firsts: BTreeSet<Vec<char>> = self
            .typed
            .iter()
            .chain(self.unsure.values())
            .chain(self.keys.values())
            .map(|s| s.chars().collect::<Vec<_>>())
            .flat_map(|s| (1..=s.len().min(3)).map(move |n| s[..n].to_vec()))
            .collect();
        let (mut out, mut i) = (String::with_capacity(text.len()), 0);
        while i < chars.len() {
            let rest = &chars[i..];
            if rest.starts_with(&mark) {
                out.push_str(MARK);
                i += mark.len();
                continue;
            }
            let same = |form: &[char]| form.iter().zip(rest).take_while(|(a, b)| a == b).count();
            let lone = i == 0 || !chars[i - 1].is_alphanumeric();
            let hidden = known.iter().map(|(form, enough)| (same(form), *enough)).filter(|(n, enough)| n >= enough || (*n > 0 && lone && firsts.contains(rest))).map(|(n, _)| n).max();
            match hidden {
                Some(n) => {
                    out.push_str(MARK);
                    i += n;
                }
                None => {
                    out.push(chars[i]);
                    i += 1;
                }
            }
        }
        out
    }

    fn clean(&self, text: &str) -> String {
        self.hide(&redact_text(&self.hide(text)))
    }

    /// Cleans every free text in an event.
    fn clean_value(&self, v: Value) -> Value {
        match v {
            Value::String(s) => Value::String(self.clean(&s)),
            Value::Array(a) => Value::Array(a.into_iter().map(|v| self.clean_value(v)).collect()),
            Value::Object(o) => Value::Object(
                o.into_iter()
                    .map(|(k, v)| {
                        let fixed = matches!(k.as_str(), "type" | "format" | "mode" | "method" | "when" | "kind" | "status" | "route" | "page" | "jpeg" | "base64");
                        let v = if fixed { v } else { self.clean_value(v) };
                        (k, v)
                    })
                    .collect(),
            ),
            other => other,
        }
    }

    fn found_in(&self, bytes: &[u8]) -> bool {
        self.typed.iter().chain(&self.sent).any(|s| bytes.windows(s.len()).any(|w| w == s.as_bytes()))
    }
}

fn shown_url(url: &str) -> String {
    match url.strip_prefix("data:") {
        Some(rest) => format!("data:{}", rest.split([',', ';']).next().unwrap_or("")),
        None => redact_url(url),
    }
}

/// Free text with every address in it redacted, and every credential header or query value removed.
fn redact_text(text: &str) -> String {
    static URLS: OnceLock<Regex> = OnceLock::new();
    static QUERIES: OnceLock<Regex> = OnceLock::new();
    static HEADERS: OnceLock<Regex> = OnceLock::new();
    static BEARERS: OnceLock<Regex> = OnceLock::new();
    let urls = URLS.get_or_init(|| Regex::new(r#"\b(?:[A-Za-z][A-Za-z0-9+.-]*://|data:[a-z]+/)[^\s"'<>`\\]+"#).unwrap());
    // An address without its origin, as in `/reset?token=...`.
    let queries = QUERIES.get_or_init(|| Regex::new(r#"(^|[\s"'(=])(/[^\s"'<>`\\?#]*[?#][^\s"'<>`\\]*)"#).unwrap());
    let headers = HEADERS.get_or_init(|| Regex::new(r#"(?i)\b((?:proxy-)?authorization|(?:set-)?cookie)("?\s*:\s*)[^\r\n]+"#).unwrap());
    let bearers = BEARERS.get_or_init(|| Regex::new(r"(?i)\b(bearer|basic) [A-Za-z0-9+/._~=-]{8,}").unwrap());
    let text = headers.replace_all(text, |c: &Captures| format!("{}{}{MARK}", &c[1], &c[2]));
    let text = bearers.replace_all(&text, |c: &Captures| format!("{} {MARK}", &c[1]));
    let text = urls.replace_all(&text, |c: &Captures| shown_url(&c[0]));
    queries
        .replace_all(&text, |c: &Captures| {
            let shown = redact_url(&format!("http://x{}", &c[2]));
            format!("{}{}", &c[1], shown.strip_prefix("http://x").unwrap_or(""))
        })
        .into_owned()
}

fn cut(text: &str, most: usize) -> String {
    match text.char_indices().nth(most) {
        Some((at, _)) => format!("{}... ({} characters)", &text[..at], text.chars().count()),
        None => text.to_string(),
    }
}

#[derive(Clone)]
struct Shot {
    page: String,
    at: u64,
    image: std::result::Result<String, String>,
}

struct Open {
    page: Option<(String, Page)>,
    before: Option<Shot>,
}

struct Failed {
    action: u64,
    message: String,
    before: Option<Shot>,
    after: Option<Shot>,
}

struct Net {
    line: Value,
    began: u64,
}

struct Active {
    run: u64,
    mode: TraceMode,
    attempt: u64,
    path: PathBuf,
    /// The directories made for it, outermost first.
    made: Vec<PathBuf>,
    file: File,
    began: Instant,
    lines: u64,
    dropped: u64,
    actions: u64,
    requests: u64,
    open: BTreeMap<u64, Open>,
    failed: VecDeque<Failed>,
    secrets: Secrets,
    net: HashMap<(String, String), Net>,
    /// How the test answered a routed request, by page and network id, and the network id of each paused one.
    routed: HashMap<(String, String), String>,
    paused: HashMap<(String, String), String>,
    last_page: Option<(String, Page)>,
    last_shot: Option<Shot>,
    /// Pages that did not draw in time. They are not asked again before an action.
    stuck: BTreeSet<String>,
    broken: Option<String>,
}

/// One action being recorded.
pub(crate) struct Started {
    run: u64,
    action: u64,
    method: String,
    began: Instant,
    page: Option<(String, Page)>,
    typed: Option<(String, Option<Locator>, Option<bool>)>,
}

#[derive(Default)]
pub(crate) struct Recorder {
    on: AtomicBool,
    runs: Mutex<u64>,
    active: Mutex<Option<Active>>,
}

impl Active {
    fn now(&self) -> u64 {
        self.began.elapsed().as_millis() as u64
    }

    fn write_raw(&mut self, line: &Value) {
        let mut text = line.to_string();
        text.push('\n');
        match self.file.write_all(text.as_bytes()) {
            Ok(()) => self.lines += 1,
            Err(e) => self.broken = Some(format!("cannot write the trace: {e}")),
        }
    }

    /// Cleans and writes one event. Past the limit only the end of the trace is written.
    fn write(&mut self, line: Value) -> bool {
        if self.lines >= MAX_EVENTS {
            self.dropped += 1;
            return false;
        }
        let line = self.secrets.clean_value(line);
        self.write_raw(&line);
        true
    }

    fn write_last(&mut self, line: Value) {
        let line = self.secrets.clean_value(line);
        self.write_raw(&line);
    }

    fn write_shot(&mut self, action: Option<u64>, when: &str, shot: Option<Shot>) {
        let mut line = json!({"type": "screenshot", "action": action, "when": when});
        match shot {
            Some(s) => {
                line["page"] = json!(s.page);
                line["at"] = json!(s.at);
                match s.image {
                    Ok(jpeg) => line["jpeg"] = json!(jpeg),
                    Err(why) => line["missing"] = json!(why),
                }
            }
            None => line["missing"] = json!("no page was open"),
        }
        self.write_last(line);
    }

    fn end_request(&mut self, key: &(String, String), more: Value) {
        let Some(net) = self.net.remove(key) else { return };
        let mut line = net.line;
        line["durationMs"] = json!(self.now().saturating_sub(net.began));
        if let Some(how) = self.routed.get(key) {
            line["route"] = json!(how);
        }
        for (k, v) in more.as_object().into_iter().flatten() {
            line[k] = v.clone();
        }
        if self.write(line) {
            self.requests += 1;
        }
    }
}

/// What a password field answers to `true`. One that shows its text, or is marked as a one-time code, counts too.
const FOCUS_IS_SECRET: &str = r#"() => {
  let e = document.activeElement;
  while (e && e.shadowRoot && e.shadowRoot.activeElement) e = e.shadowRoot.activeElement;
  if (!e || e === document.body) return false;
  if (e.tagName === 'IFRAME' || e.tagName === 'FRAME') return null;
  return e.type === 'password' || /password|one-time-code/.test((e.getAttribute('autocomplete') || '').toLowerCase());
}"#;

/// Whether the text goes to a password field; `None` when that cannot be told.
async fn field_is_secret(page: Option<&Page>, locator: Option<&Locator>) -> Option<bool> {
    let ask = async {
        match (locator, page) {
            (Some(l), _) => l.takes_secret().await.ok().flatten(),
            (None, Some(p)) => p.evaluate(FOCUS_IS_SECRET, None).await.ok().and_then(|v| v.as_bool()),
            _ => None,
        }
    };
    tokio::time::timeout(SHOT_BEFORE, ask).await.ok().flatten()
}

async fn shoot(page: &Page, limit: Duration) -> std::result::Result<String, String> {
    let shot = page.protocol_call("Page.captureScreenshot", json!({"format": "jpeg", "quality": 70}));
    match tokio::time::timeout(limit, shot).await {
        Ok(Ok(r)) => r["data"].as_str().map(str::to_string).ok_or_else(|| "the browser returned no image".to_string()),
        Ok(Err(e)) => Err(e.to_string()),
        Err(_) => Err(format!("the page did not draw within {} ms", limit.as_millis())),
    }
}

/// Removes what an earlier run left in a test's directory: the trace and the runner's screenshots, nothing else.
fn forget(dir: &Path) {
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let name = name.to_str().unwrap_or("");
        let shot = name.strip_prefix("test-failed-").or(name.strip_prefix("test-finished-")).and_then(|n| n.strip_suffix(".png"));
        if name == FILE || shot.is_some_and(|n| n.parse::<u32>().is_ok()) {
            let _ = fs::remove_file(entry.path());
        }
    }
    let _ = fs::remove_dir(dir);
}

fn forget_retries(dir: &Path) {
    let (Some(parent), Some(name)) = (dir.parent(), dir.file_name().and_then(|n| n.to_str())) else { return };
    let prefix = format!("{name}-retry");
    for entry in fs::read_dir(parent).into_iter().flatten().flatten() {
        if entry.file_name().to_str().and_then(|n| n.strip_prefix(&prefix)).is_some_and(|n| n.parse::<u32>().is_ok()) {
            forget(&entry.path());
        }
    }
}

/// Makes `dir` and returns the directories that were not there.
fn make_dirs(dir: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut made: Vec<PathBuf> = dir.ancestors().take_while(|d| !d.as_os_str().is_empty() && !d.exists()).map(Path::to_path_buf).collect();
    made.reverse();
    fs::create_dir_all(dir)?;
    Ok(made)
}

fn create(path: &Path) -> std::io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)
}

impl Recorder {
    pub(crate) fn wants(&self, method: &str) -> bool {
        self.on.load(Ordering::SeqCst) && is_action(method)
    }

    fn with<T>(&self, f: impl FnOnce(&mut Active) -> T) -> Option<T> {
        if !self.on.load(Ordering::SeqCst) {
            return None;
        }
        self.active.lock().unwrap().as_mut().map(f)
    }

    fn during<T>(&self, run: u64, f: impl FnOnce(&mut Active) -> T) -> Option<T> {
        self.with(|a| (a.run == run).then(|| f(a))).flatten()
    }

    /// Begins the trace of one attempt when its mode records it. `{file, screenshot: {passed, failed}}`.
    pub(crate) fn start(&self, p: &Value) -> Result<Value> {
        let (mode, screenshot) = (TraceMode::parse(&p["trace"])?, ScreenshotMode::parse(&p["screenshot"])?);
        let attempt = p["attempt"].as_u64().unwrap_or(0);
        let (passed, failed) = screenshot.takes(attempt);
        let shots = json!({"passed": passed, "failed": failed});
        self.on.store(false, Ordering::SeqCst);
        *self.active.lock().unwrap() = None;
        let dir = PathBuf::from(p["dir"].as_str().ok_or_else(|| Error::invalid("missing parameter \"dir\""))?);
        let path = dir.join(FILE);
        forget(&dir);
        if attempt == 0 {
            forget_retries(&dir);
        }
        if !mode.records(attempt) {
            return Ok(json!({"file": null, "screenshot": shots}));
        }
        let cannot = |e: std::io::Error| Error::invalid(format!("cannot write a trace to {}: {e}", path.display()));
        let made = make_dirs(&dir).map_err(cannot)?;
        let file = create(&path).map_err(cannot)?;
        let run = {
            let mut runs = self.runs.lock().unwrap();
            *runs += 1;
            *runs
        };
        let mut active = Active {
            run,
            mode,
            attempt,
            path: path.clone(),
            made,
            file,
            began: Instant::now(),
            lines: 0,
            dropped: 0,
            actions: 0,
            requests: 0,
            open: BTreeMap::new(),
            failed: VecDeque::new(),
            secrets: Secrets::default(),
            net: HashMap::new(),
            routed: HashMap::new(),
            paused: HashMap::new(),
            last_page: None,
            last_shot: None,
            stuck: BTreeSet::new(),
            broken: None,
        };
        active.write_last(json!({
            "type": "trace",
            "format": FORMAT,
            "version": VERSION,
            "test": {"file": p["test"]["file"], "title": p["test"]["title"], "project": p["test"]["project"]},
            "attempt": attempt,
            "mode": mode.name(),
            "startedAt": SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0),
        }));
        if let Some(why) = active.broken {
            return Err(Error::invalid(why));
        }
        *self.active.lock().unwrap() = Some(active);
        self.on.store(true, Ordering::SeqCst);
        Ok(json!({"file": path, "screenshot": shots}))
    }

    /// Learns the credentials a call carries and how it answers a routed request.
    pub(crate) fn observe(&self, method: &str, p: &Value) {
        self.with(|a| {
            a.secrets.learn_headers(&p["headers"]);
            for c in p["state"]["cookies"].as_array().into_iter().flatten() {
                a.secrets.learn_cookie(&format!("{}={}", c["name"].as_str().unwrap_or(""), c["value"].as_str().unwrap_or("")));
            }
            if method == "page.routeAnswer" {
                let page = p["page"].as_str().unwrap_or("").to_string();
                if let Some(id) = a.paused.remove(&(page.clone(), p["requestId"].as_str().unwrap_or("").to_string())) {
                    let how = match p["action"].as_str() {
                        Some("fulfill") => "fulfilled",
                        Some("fail") => "aborted",
                        _ => "continued",
                    };
                    a.routed.insert((page, id), how.to_string());
                }
            }
        });
    }

    pub(crate) async fn begin(&self, method: &str, p: &Value, page: Option<(String, Page)>, locator: Option<Locator>, onto: Option<Locator>) -> Option<Started> {
        let typed = typed_text(method, p).map(str::to_string);
        let mut target = locator.as_ref().map(|l| l.describe());
        if let (Some(from), Some(onto)) = (&target, onto) {
            target = Some(format!("{from} to {}", onto.describe()));
        }
        if method == "request.fetch" {
            target = p["url"].as_str().map(shown_url);
        }
        let mut params = shown_params(method, p);
        for (k, v) in params.iter_mut() {
            if let ("url", Some(url)) = (k.as_str(), v.as_str()) {
                *v = json!(shown_url(url));
            }
        }
        let (run, action, recent, stuck) = self.with(|a| {
            a.actions += 1;
            let action = a.actions;
            if page.is_some() {
                a.last_page = page.clone();
            }
            let id = page.as_ref().map(|(id, _)| id.clone());
            let now = a.now();
            a.write(json!({"type": "begin", "action": action, "at": now, "method": method, "page": id, "target": target, "params": params}));
            if let Some(text) = &typed {
                a.secrets.unsure.insert(action, text.clone());
            }
            a.open.insert(action, Open { page: page.clone(), before: None });
            let recent = a.last_shot.clone().filter(|s| only_looks(method) && Some(&s.page) == id.as_ref() && now.saturating_sub(s.at) < SHOT_REUSE.as_millis() as u64);
            (a.run, action, recent, id.is_some_and(|id| a.stuck.contains(&id)))
        })?;
        if let (Some((id, page)), true) = (&page, wants_shot(method)) {
            let shot = match recent {
                Some(s) => s,
                None => {
                    let image = if stuck { Err("the page did not draw in time for an earlier action".into()) } else { shoot(page, SHOT_BEFORE).await };
                    Shot { page: id.clone(), at: self.during(run, |a| a.now())?, image }
                }
            };
            self.during(run, |a| {
                if shot.image.is_err() {
                    a.stuck.insert(id.clone());
                }
                a.last_shot = Some(shot.clone());
                if let Some(open) = a.open.get_mut(&action) {
                    open.before = Some(shot);
                }
            });
        }
        let typed = match typed {
            Some(text) => {
                let secret = field_is_secret(page.as_ref().map(|(_, p)| p), locator.as_ref()).await;
                Some((text, locator, secret))
            }
            None => None,
        };
        Some(Started { run, action, method: method.to_string(), began: Instant::now(), page, typed })
    }

    pub(crate) async fn finish(&self, s: Started, answer: &Result<Value>) {
        let took = s.began.elapsed().as_millis() as u64;
        let (now, message) = match self.during(s.run, |a| a.now()) {
            Some(now) => (now, answer.as_ref().err().map(|e| e.message.clone())),
            None => return,
        };
        let after = match (&s.page, &message) {
            (Some((id, page)), Some(_)) => Some(Shot { page: id.clone(), at: now, image: shoot(page, SHOT_AFTER).await }),
            _ => None,
        };
        if let Some((text, locator, before)) = &s.typed {
            let after = field_is_secret(s.page.as_ref().map(|(_, p)| p), locator.as_ref()).await;
            // Nothing was typed when the field was never there. Anything else unknown is kept secret.
            let never_there = locator.is_some() && s.method == "locator.fill" && message.is_some() && before.is_none() && after.is_none();
            let secret = match (before, after) {
                (Some(true), _) | (_, Some(true)) => true,
                (Some(false), _) | (_, Some(false)) => false,
                _ => !never_there,
            };
            self.during(s.run, |a| {
                let page = s.page.as_ref().map(|(id, _)| id.clone()).unwrap_or_default();
                match secret {
                    true if text.chars().count() == 1 => a.secrets.keys.entry(page).or_default().push_str(text),
                    true => {
                        a.secrets.typed.insert(text.clone());
                    }
                    // What was pressed before went to another field: keep it, and start over.
                    false => {
                        if let Some(done) = a.secrets.keys.remove(&page) {
                            a.secrets.typed.insert(done);
                        }
                    }
                }
            });
        }
        self.during(s.run, |a| {
            let mut line = json!({"type": "end", "action": s.action, "at": now, "durationMs": took, "ok": answer.is_ok()});
            if let Err(e) = answer {
                line["error"] = json!({"kind": e.kind, "message": cut(&e.message, MAX_TEXT)});
            }
            a.secrets.unsure.remove(&s.action);
            a.write(line);
            if !only_looks(&s.method) {
                a.last_shot = None;
            }
            let open = a.open.remove(&s.action);
            if let Some(message) = message {
                a.failed.push_back(Failed { action: s.action, message, before: open.and_then(|o| o.before), after });
                if a.failed.len() > 4 {
                    a.failed.pop_front();
                }
            }
            if let (true, Ok(r)) = (s.method == "request.fetch", answer) {
                let t = &r["trace"];
                if a.write(json!({"type": "request", "source": "api", "at": now, "method": t["method"], "url": t["url"], "status": t["status"], "durationMs": t["durationMs"], "bytes": t["bytes"]})) {
                    a.requests += 1;
                }
            }
        });
    }

    /// A protocol event of a page.
    pub(crate) fn page_event(&self, page: &str, e: &PageEvent, console: Option<(&str, &str)>) {
        self.with(|a| {
            let p = &e.params;
            let key = (page.to_string(), p["requestId"].as_str().unwrap_or("").to_string());
            let now = a.now();
            match e.method.as_str() {
                "Runtime.consoleAPICalled" | "Log.entryAdded" | "Runtime.exceptionThrown" => {
                    let Some((level, text)) = console else { return };
                    let kind = if e.method == "Runtime.exceptionThrown" { "pageerror" } else { "console" };
                    let text = a.secrets.clean(text);
                    a.write(json!({"type": kind, "at": now, "page": page, "level": level, "text": cut(&text, MAX_TEXT)}));
                }
                "Network.requestWillBeSentExtraInfo" | "Network.responseReceivedExtraInfo" => a.secrets.learn_headers(&p["headers"]),
                "Network.requestWillBeSent" => {
                    a.secrets.learn_headers(&p["request"]["headers"]);
                    if p["redirectResponse"].is_object() {
                        a.end_request(&key, json!({"status": p["redirectResponse"]["status"]}));
                    }
                    let line = json!({
                        "type": "request",
                        "source": "page",
                        "at": now,
                        "page": page,
                        "method": audit_method(p["request"]["method"].as_str().unwrap_or("")),
                        "url": shown_url(p["request"]["url"].as_str().unwrap_or("")),
                        "resource": p["type"],
                    });
                    a.net.insert(key, Net { line, began: now });
                }
                "Network.responseReceived" => {
                    a.secrets.learn_headers(&p["response"]["headers"]);
                    if let Some(net) = a.net.get_mut(&key) {
                        net.line["status"] = p["response"]["status"].clone();
                    }
                }
                "Network.loadingFinished" => a.end_request(&key, json!({"bytes": p["encodedDataLength"]})),
                "Network.loadingFailed" => a.end_request(&key, json!({"failure": p["errorText"]})),
                "Network.webSocketCreated" => {
                    let url = shown_url(p["url"].as_str().unwrap_or(""));
                    if a.write(json!({"type": "request", "source": "page", "at": now, "page": page, "method": "GET", "url": url, "resource": "WebSocket"})) {
                        a.requests += 1;
                    }
                }
                "Fetch.requestPaused" => {
                    if let Some(id) = p["networkId"].as_str() {
                        a.paused.insert(key, id.to_string());
                    }
                }
                _ => {}
            }
        });
    }

    /// `{name, contentType, base64}`, or `{name, contentType, omitted}` with the reason.
    pub(crate) fn attach(&self, p: &Value) -> Result<Value> {
        let bytes = p["base64"].as_str().map(|b| STANDARD.decode(b)).transpose().map_err(|e| Error::invalid(format!("parameter \"base64\": {e}")))?;
        self.with(|a| {
            let mut line = json!({"type": "attachment", "at": a.now(), "name": p["name"], "contentType": p["contentType"]});
            match bytes {
                None => line["omitted"] = json!(p["omitted"].as_str().unwrap_or("no content")),
                Some(b) if b.len() > MAX_ATTACHMENT => line["omitted"] = json!(format!("{} bytes is over the limit of {MAX_ATTACHMENT}", b.len())),
                Some(b) => match String::from_utf8(b) {
                    Ok(text) => line["text"] = json!(text),
                    Err(e) => match a.secrets.found_in(e.as_bytes()) {
                        true => line["omitted"] = json!("it holds a secret value"),
                        false => line["base64"] = json!(STANDARD.encode(e.as_bytes())),
                    },
                },
            }
            a.write(line);
        });
        Ok(json!({}))
    }

    /// Ends the trace: `{status, error?, timedOut?}`. Answers the file when it is kept.
    pub(crate) async fn stop(&self, p: &Value) -> Result<Value> {
        let failed = p["status"].as_str() == Some("failed");
        let (timed_out, error) = (p["timedOut"].as_bool().unwrap_or(false), p["error"].as_str().unwrap_or(""));
        let Some((run, keeps, stuck, last_page)) = self.with(|a| {
            // The action the test was in when its time ran out.
            let stuck = a.open.iter().next_back().filter(|_| timed_out).map(|(n, o)| (*n, o.page.clone(), o.before.clone()));
            (a.run, a.mode.keeps(a.attempt, failed), stuck, a.last_page.clone())
        }) else {
            return Ok(json!({"file": null}));
        };
        if !keeps {
            let a = self.take();
            if let Some(a) = a {
                let _ = fs::remove_file(&a.path);
                for dir in a.made.iter().rev() {
                    let _ = fs::remove_dir(dir);
                }
            }
            return Ok(json!({"file": null}));
        }
        let known = self.during(run, |a| {
            let line = |f: &Failed| f.message.lines().next().unwrap_or("").trim().to_string();
            a.failed.iter().rev().find(|f| !line(f).is_empty() && error.contains(&line(f))).map(|f| f.action)
        });
        let known = known.flatten().filter(|_| failed && stuck.is_none());
        let end_shot = match (failed && known.is_none(), stuck.as_ref().map(|s| s.1.clone()).unwrap_or(last_page)) {
            (true, Some((id, page))) => {
                let at = self.during(run, |a| a.now()).unwrap_or(0);
                Some(Shot { page: id, at, image: shoot(&page, SHOT_AFTER).await })
            }
            _ => None,
        };
        // The browser has sent every event up to here; the tasks that pass them on may still be behind.
        tokio::time::sleep(Duration::from_millis(50)).await;
        let Some(mut a) = self.take() else { return Ok(json!({"file": null})) };
        let now = a.now();
        for action in std::mem::take(&mut a.open).into_keys() {
            a.write_last(json!({"type": "end", "action": action, "at": now, "ok": false, "unfinished": true}));
        }
        for key in a.net.keys().cloned().collect::<Vec<_>>() {
            a.end_request(&key, json!({"unfinished": true}));
        }
        let mut last = json!({"type": "end-of-trace", "status": p["status"], "durationMs": now, "actions": a.actions, "requests": a.requests, "dropped": a.dropped});
        if failed {
            last["error"] = json!(cut(&a.secrets.clean(error), MAX_TEXT));
            let action = stuck.as_ref().map(|s| s.0).or(known);
            last["failingAction"] = json!(action);
            if let Some((action, page, before)) = stuck {
                if page.is_some() {
                    a.write_shot(Some(action), "before", before);
                    a.write_shot(Some(action), "after", end_shot);
                }
            } else if let Some(f) = known.and_then(|k| a.failed.iter().position(|f| f.action == k)).and_then(|i| a.failed.remove(i)) {
                // A request made outside a page has no screen to show.
                if f.after.is_some() {
                    a.write_shot(Some(f.action), "before", f.before);
                    a.write_shot(Some(f.action), "after", f.after);
                }
            } else {
                last["reason"] = json!("the error did not come from an action");
                if end_shot.is_some() {
                    a.write_shot(None, "after", end_shot);
                }
            }
        }
        if let Some(why) = a.broken {
            return Err(Error::invalid(why));
        }
        seal(&a.path, &a.secrets, last).map_err(|e| Error::invalid(format!("cannot finish the trace {}: {e}", a.path.display())))?;
        Ok(json!({"file": a.path}))
    }

    fn take(&self) -> Option<Active> {
        self.on.store(false, Ordering::SeqCst);
        self.active.lock().unwrap().take()
    }
}

/// Goes over the file once more with everything learned since each line was written, and adds the last line.
fn seal(path: &Path, secrets: &Secrets, mut last: Value) -> std::io::Result<()> {
    let mut body = String::new();
    let mut lines = 0u64;
    for line in fs::read_to_string(path)?.lines() {
        let mut v = secrets.clean_value(serde_json::from_str(line)?);
        if v["base64"].as_str().and_then(|b| STANDARD.decode(b).ok()).is_some_and(|b| secrets.found_in(&b)) {
            v.as_object_mut().map(|o| o.remove("base64"));
            v["omitted"] = json!("it holds a secret value");
        }
        body.push_str(&v.to_string());
        body.push('\n');
        lines += 1;
    }
    last["lines"] = json!(lines);
    let last = secrets.clean_value(last);
    body.push_str(&signed(&body, last).to_string());
    body.push('\n');
    let whole = path.with_extension("tmp");
    let _ = fs::remove_file(&whole);
    create(&whole)?.write_all(body.as_bytes())?;
    fs::rename(whole, path)
}

/// The last line with the hash of the lines above it and of itself. It finds damage and edits; it proves no author.
fn signed(above: &str, mut last: Value) -> Value {
    let mut hash = Sha256::new();
    hash.update(above.as_bytes());
    hash.update(last.to_string().as_bytes());
    let hex: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    last["sha256"] = json!(hex);
    last
}

/// What `check` found: a summary to read, and why the trace is not whole. No reasons means it is.
#[derive(Debug)]
pub struct Checked {
    pub summary: String,
    pub problems: Vec<String>,
}

/// Page text can hold terminal control codes.
fn plain(v: &Value) -> String {
    let text = v.as_str().map(str::to_string).unwrap_or_else(|| if v.is_null() { String::new() } else { v.to_string() });
    text.chars().map(|c| if c.is_control() { ' ' } else { c }).collect()
}

fn is_jpeg(b64: &str) -> bool {
    STANDARD.decode(b64).is_ok_and(|b| b.starts_with(&[0xff, 0xd8, 0xff]) && b.ends_with(&[0xff, 0xd9]))
}

pub fn check(bytes: &[u8]) -> Checked {
    let refused = |why: String| Checked { summary: String::new(), problems: vec![why] };
    let mut problems = Vec::new();
    let text = String::from_utf8_lossy(bytes);
    let mut events: Vec<Value> = Vec::new();
    for (i, line) in text.lines().enumerate() {
        match serde_json::from_str::<Value>(line) {
            Ok(v) if v.is_object() => events.push(v),
            _ => {
                problems.push(format!("line {} is not a whole event", i + 1));
                break;
            }
        }
    }
    let Some(head) = events.first().filter(|h| h["format"] == FORMAT).cloned() else {
        return refused("this is not a periscope trace".into());
    };
    if head["version"] != VERSION {
        return refused(format!("trace version {} is not one this command reads ({VERSION})", head["version"]));
    }
    let last = events.last().filter(|e| e["type"] == "end-of-trace").cloned();
    if let Some(last) = &last {
        let above = text.trim_end_matches('\n').rfind('\n').map(|at| &text[..=at]).unwrap_or("");
        let mut unsigned = last.clone();
        unsigned.as_object_mut().map(|o| o.remove("sha256"));
        if last["lines"] != json!(events.len() - 1) || signed(above, unsigned) != *last || !text.ends_with('\n') {
            problems.push("the trace was changed after it was written: its hash does not match".into());
        }
    }

    let of = |kind: &str| events.iter().filter(|e| e["type"] == kind).collect::<Vec<_>>();
    let ends: HashMap<u64, &Value> = of("end").into_iter().filter_map(|e| Some((e["action"].as_u64()?, e))).collect();
    let mut out = vec![format!("{} > {}", plain(&head["test"]["file"]), plain(&head["test"]["title"]))];
    if let Some(project) = head["test"]["project"].as_str().filter(|p| !p.is_empty()) {
        out.push(format!("project {}", plain(&json!(project))));
    }
    out.push(format!("attempt {}, trace {}", head["attempt"], plain(&head["mode"])));

    let begins = of("begin");
    out.push(format!("\nActions: {}", begins.len()));
    for b in &begins {
        let end = b["action"].as_u64().and_then(|n| ends.get(&n));
        let how = match end {
            Some(e) if e["ok"] == true => format!("ok, {} ms", e["durationMs"]),
            Some(e) if e["unfinished"] == true => "still running when the test ended".to_string(),
            Some(e) => format!("FAILED, {} ms: {}", e["durationMs"], plain(&json!(e["error"]["message"].as_str().and_then(|m| m.lines().next()).unwrap_or("")))),
            None => "began and never ended".to_string(),
        };
        let what = [plain(&b["target"]), if b["params"]["url"].is_string() && b["target"].is_null() { plain(&b["params"]["url"]) } else { String::new() }].concat();
        out.push(format!("  {:>3} +{} ms {} {what} ({how})", b["action"].to_string(), b["at"], plain(&b["method"])));
    }
    let requests = of("request");
    out.push(format!("\nNetwork: {}", requests.len()));
    for r in &requests {
        let mut how = if r["status"].is_null() { "no response".to_string() } else { r["status"].to_string() };
        for key in ["failure", "route"] {
            if r[key].is_string() {
                how = format!("{how}, {}", plain(&r[key]));
            }
        }
        out.push(format!("  +{} ms {} {} ({how})", r["at"], plain(&r["method"]), plain(&r["url"])));
    }
    let said: Vec<_> = events.iter().filter(|e| e["type"] == "console" || e["type"] == "pageerror").collect();
    out.push(format!("\nConsole and page errors: {}", said.len()));
    for e in said {
        out.push(format!("  +{} ms {} {}", e["at"], plain(&e["level"]), plain(&e["text"])));
    }
    let attached = of("attachment");
    if !attached.is_empty() {
        out.push(format!("\nAttachments: {}", attached.len()));
        for e in attached {
            let why = if e["omitted"].is_null() { String::new() } else { format!(", left out: {}", plain(&e["omitted"])) };
            out.push(format!("  {} ({}{why})", plain(&e["name"]), plain(&e["contentType"])));
        }
    }

    let Some(last) = last else {
        let running: Vec<_> = begins.iter().filter(|b| b["action"].as_u64().is_none_or(|n| !ends.contains_key(&n))).map(|b| b["action"].to_string()).collect();
        let at = if running.is_empty() { format!("after action {}", begins.len()) } else { format!("during action {}", running.join(", ")) };
        problems.push(format!("the trace has no end: the run was killed or the file was cut, {at}"));
        return Checked { summary: out.join("\n"), problems };
    };
    out.push(format!("\nStatus: {} after {} ms", plain(&last["status"]), last["durationMs"]));
    if last["dropped"].as_u64() != Some(0) {
        problems.push(format!("{} events were over the limit and are not in the trace", last["dropped"]));
    }
    if last["requests"] != json!(requests.len()) {
        problems.push("requests are missing".into());
    }
    if last["status"] == "failed" {
        out.push(format!("Error: {}", plain(&json!(last["error"].as_str().and_then(|e| e.lines().next()).unwrap_or("")))));
        let shots = of("screenshot");
        let action = &last["failingAction"];
        let begin = begins.iter().find(|b| !action.is_null() && b["action"] == *action);
        match begin {
            Some(b) => out.push(format!("Failing action: {action} {} {}", plain(&b["method"]), plain(&b["target"]))),
            None if action.is_null() && last["reason"].is_string() => out.push(format!("Failing action: none, {}", plain(&last["reason"]))),
            None => problems.push("the failing action is missing".into()),
        }
        let needed: &[&str] = match begin {
            Some(b) if !b["page"].is_null() => &["before", "after"],
            Some(_) => &[],
            None if shots.is_empty() => &[],
            None => &["after"],
        };
        for when in needed {
            match shots.iter().find(|s| s["when"] == *when && s["action"] == *action) {
                Some(s) if s["jpeg"].as_str().is_some_and(is_jpeg) => out.push(format!("Screenshot {when}: taken at +{} ms", s["at"])),
                Some(s) if s["missing"].is_string() => problems.push(format!("no screenshot {when} the failure: {}", plain(&s["missing"]))),
                _ => problems.push(format!("the screenshot {when} the failure is missing or damaged")),
            }
        }
        if last["error"].as_str().is_none_or(str::is_empty) {
            problems.push("the error is missing".into());
        }
    }
    Checked { summary: out.join("\n"), problems }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mode_is_known_or_refused() {
        assert_eq!(TraceMode::parse(&json!("on-first-retry")).unwrap(), TraceMode::OnFirstRetry);
        assert_eq!(TraceMode::parse(&json!({"mode": "retain-on-failure", "snapshots": true})).unwrap(), TraceMode::RetainOnFailure);
        assert_eq!(TraceMode::parse(&Value::Null).unwrap(), TraceMode::Off);
        assert_eq!(ScreenshotMode::parse(&json!("only-on-failure")).unwrap(), ScreenshotMode::OnlyOnFailure);
        for wrong in [json!("retain-on-fail"), json!(true), json!({"mode": "yes"}), json!({}), json!(1)] {
            assert!(TraceMode::parse(&wrong).unwrap_err().message.contains("use one of off, on, retain-on-failure"), "{wrong}");
            assert!(ScreenshotMode::parse(&wrong).is_err(), "{wrong}");
        }
        assert!(ScreenshotMode::parse(&json!("retain-on-failure")).is_err());
    }

    #[test]
    fn a_mode_picks_the_attempts_it_records_and_keeps() {
        let table = |m: TraceMode| (0..3).map(|n| m.records(n)).collect::<Vec<_>>();
        assert_eq!(table(TraceMode::Off), [false, false, false]);
        assert_eq!(table(TraceMode::On), [true, true, true]);
        assert_eq!(table(TraceMode::OnFirstRetry), [false, true, false]);
        assert_eq!(table(TraceMode::OnAllRetries), [false, true, true]);
        assert_eq!(table(TraceMode::RetainOnFirstFailure), [true, false, false]);
        assert!(!TraceMode::RetainOnFailure.keeps(0, false) && TraceMode::RetainOnFailure.keeps(0, true));
        assert!(TraceMode::OnFirstRetry.keeps(1, false));
        assert!(TraceMode::RetainOnFailureAndRetries.keeps(1, false) && !TraceMode::RetainOnFailureAndRetries.keeps(0, false));
    }

    #[test]
    fn addresses_and_credential_headers_in_text_are_redacted() {
        let got = redact_text("GET https://ann:pw@a.test/x?token=abc123secret&page=2#frag failed\nAuthorization: Bearer abc.def\nat /reset?token=abc123secret");
        for gone in ["ann", "pw@", "abc123secret", "frag", "abc.def"] {
            assert!(!got.contains(gone), "{gone} in {got}");
        }
        assert!(got.contains("a.test/x") && got.contains("page=2") && got.contains("/reset?"), "{got}");
        assert_eq!(redact_text("expected \"Saved\", got \"Save?\""), "expected \"Saved\", got \"Save?\"");
    }

    #[test]
    fn a_typed_secret_is_hidden_in_every_spelling_and_while_it_grows() {
        let mut s = Secrets::default();
        s.typed.insert("p\"ss w&rd1".into());
        for text in ["p\"ss w&rd1", "p\\\"ss w&rd1", "p%22ss+w%26rd1", "p%22ss%20w%26rd1", "p\"ss w"] {
            assert_eq!(s.hide(&format!("<{text}>")), format!("<{MARK}>"), "{text}");
        }
        assert_eq!(s.hide(&s.hide("p\"ss w&rd1")), MARK);
        assert_eq!(s.hide("passes"), "passes");
        s.unsure.insert(1, "Qwerty".into());
        assert_eq!(s.hide("so far: Qw"), format!("so far: {MARK}"));
        assert_eq!(s.hide("so far: xQw, Qw or"), "so far: xQw, Qw or");
    }

    #[test]
    fn cookies_and_authorization_values_are_learned() {
        let mut s = Secrets::default();
        s.learn_headers(&json!({"Cookie": "sid=0123456789; n=1", "authorization": "Bearer tok-tok-tok"}));
        s.learn_headers(&json!([["Set-Cookie", "a=firstvalue; Path=/\nb=othervalue"]]));
        assert_eq!(s.hide("0123456789 tok-tok-tok n=1 firstvalue othervalue 1 Path"), format!("{MARK} {MARK} {MARK} {MARK} {MARK} 1 Path"));
    }

    #[test]
    fn a_character_key_is_not_named() {
        assert_eq!(shown_params("page.press", &json!({"key": "Shift+K"}))["key"], "(a character)");
        assert_eq!(shown_params("page.press", &json!({"key": "Control+k"}))["key"], "Control+k");
        assert_eq!(shown_params("page.press", &json!({"key": "Enter"}))["key"], "Enter");
        assert_eq!(typed_text("page.press", &json!({"key": "+"})), Some("+"));
    }
}
