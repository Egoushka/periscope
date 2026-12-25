//! The trace of one test: what it did, what the page said, what went over the network and what the screen showed
//! around the failure. Everything is held in memory and written once, as JSON lines, when the test ends or its worker
//! is gone: only then are all the secrets known that `scrub` takes out. The last line counts and hashes the ones above
//! it, and `check` tells a whole trace from a broken one. `docs/test/library.md` describes the format.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::fs::{self, File, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use periscope_http::request::audit_method;
use periscope_driver::{PageEvent, Progress};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use crate::error::{Error, Result};
use crate::locator::Locator;
use crate::page::Page;
use crate::scrub::{raw_cut, Cleaner, From, Secrets};

pub const FORMAT: &str = "periscope-trace";
pub const VERSION: u64 = 1;
const FILE: &str = "trace.jsonl";
/// What it is called until it is whole. It stays empty until its text is clean.
const PART: &str = "trace.tmp";
/// A page that is stopped or stuck draws nothing, and the test should not wait long for it.
const SHOT_BEFORE: Duration = Duration::from_secs(3);
const SHOT_AFTER: Duration = Duration::from_secs(5);
/// How old a screenshot may be and still count as "before" for a call that only looks, such as a polled condition.
const SHOT_REUSE: Duration = Duration::from_millis(500);
const MAX_TEXT: usize = 10_000;
const MAX_ADDRESS: usize = 2_000;
const MAX_NAME: usize = 1_000;
const MAX_ATTACHMENT: usize = 5 * 1024 * 1024;
const MAX_SHOT: usize = 4 * 1024 * 1024;
/// How long a page may take to say what its password fields and cookies hold.
const LOOK: Duration = Duration::from_secs(1);
/// How long to wait at the end for the events the browser has already sent.
const CATCH_UP: Duration = Duration::from_secs(3);
/// How often to ask it while the test only looks.
const LOOK_AGAIN: Duration = Duration::from_millis(500);
const MAX_PAGES: usize = 50;
const MAX_FRAMES: usize = 50;

/// Where an event comes from. Each kind has its own room and its own time, so that a page that says too much cannot
/// push out what the test did.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Test,
    Attachment,
    Page,
}

const KINDS: [Kind; 3] = [Kind::Test, Kind::Attachment, Kind::Page];

impl Kind {
    /// The most events and bytes to hold, the most bytes to write, and the time to clean them.
    fn limits(self) -> (u64, usize, usize, Duration) {
        const MB: usize = 1024 * 1024;
        match self {
            Kind::Test => (20_000, 8 * MB, 12 * MB, Duration::from_secs(2)),
            Kind::Attachment => (1_000, 20 * MB, 30 * MB, Duration::from_secs(1)),
            Kind::Page => (10_000, 16 * MB, 16 * MB, Duration::from_secs(2)),
        }
    }
}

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
        "request.fetch" | "page.goto" | "page.setContent" | "page.reload" | "page.goBack" | "page.goForward" | "page.press" | "page.keyDown" | "page.keyUp"
        | "page.keyboardType" | "page.insertText" | "page.mouseMove" | "page.mouseDown" | "page.mouseUp" | "page.mouseWheel" | "page.evaluate"
        | "page.frameEvaluate" | "page.waitForLoadState" | "page.setViewport" | "page.screenshot" | "page.clock" | "page.close" => true,
        m => m.starts_with("locator.") || m.starts_with("expect."),
    }
}

/// Set-up of a held page is sent in one go (`page.resume`), so it must not wait for a screenshot.
fn wants_shot(method: &str) -> bool {
    !matches!(method, "page.setViewport" | "page.clock")
}

/// The steps of one gesture. A swipe is a dozen of them, and a screenshot each would cost more than the gesture.
fn is_pointer(method: &str) -> bool {
    matches!(method, "page.mouseMove" | "page.mouseDown" | "page.mouseUp")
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
    if let Some(html) = p["html"].as_str() {
        out.insert("htmlLength".into(), json!(html.chars().count()));
    }
    if let Some(key) = p["key"].as_str() {
        out.insert("key".into(), if typed_key(key).is_some() || method == "page.keyUp" && key.chars().count() == 1 { json!("(a character)") } else { json!(key) });
    }
    out
}

#[derive(Clone)]
struct Shot {
    page: String,
    at: u64,
    image: std::result::Result<String, String>,
}

/// The last screenshot taken before an action, while it can still stand for the next one.
#[derive(Default)]
struct Recent {
    shot: Option<Shot>,
    /// The last call moved or pressed the pointer.
    pointing: bool,
}

impl Recent {
    /// The screenshot `method` can reuse, or `None` when a new one has to be taken.
    fn before(&mut self, method: &str, page: &str, now: u64) -> Option<Shot> {
        let pointer = is_pointer(method);
        // A gesture changes the page, so what follows it is pictured again.
        if std::mem::replace(&mut self.pointing, pointer) && !pointer {
            self.shot = None;
        }
        self.shot.clone().filter(|s| (only_looks(method) || pointer) && s.page == page && now.saturating_sub(s.at) < SHOT_REUSE.as_millis() as u64)
    }

    fn done(&mut self, method: &str) {
        if !only_looks(method) && !is_pointer(method) {
            self.shot = None;
        }
    }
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
    began: Instant,
    events: Vec<Event>,
    /// Events and bytes held, by kind.
    held: [(u64, usize); 3],
    dropped: u64,
    /// Events of the browser that came too fast to be read.
    lost: u64,
    actions: u64,
    open: BTreeMap<u64, Open>,
    failed: VecDeque<Failed>,
    secrets: Secrets,
    net: HashMap<(String, String), Net>,
    /// How the test answered a routed request, by page and network id, and the network id of each paused one.
    routed: HashMap<(String, String), String>,
    paused: HashMap<(String, String), String>,
    last_page: Option<(String, Page)>,
    recent: Recent,
    /// Pages that did not draw in time. They are not asked again before an action.
    stuck: BTreeSet<String>,
    /// The pages seen, the frames of each, when each last said what it holds, and those that did not answer.
    pages: BTreeMap<String, Page>,
    frames: HashMap<String, BTreeSet<String>>,
    looked: HashMap<String, Instant>,
    silent: BTreeSet<String>,
}

struct Event {
    kind: Kind,
    line: Value,
    /// An attachment that is no text.
    bytes: Option<Vec<u8>>,
}

/// One action being recorded.
pub(crate) struct Started {
    run: u64,
    action: u64,
    method: String,
    began: Instant,
    page: Option<(String, Page)>,
    typed: Option<(String, Option<Locator>, Option<bool>)>,
    /// A field whose value the call reads, and what the test expects in it.
    reads: Option<(Locator, Value)>,
}

#[derive(Default)]
pub(crate) struct Recorder {
    on: AtomicBool,
    runs: Mutex<u64>,
    active: Mutex<Option<Active>>,
    /// How far the readers of the pages' events are.
    readers: Mutex<Vec<Arc<Progress>>>,
}

impl Active {
    fn now(&self) -> u64 {
        self.began.elapsed().as_millis() as u64
    }

    /// Whether there is room for one more event of this size. What there is no room for is counted.
    fn room(&mut self, kind: Kind, size: usize) -> bool {
        let (most, bytes, ..) = kind.limits();
        let held = &mut self.held[kind as usize];
        if held.0 >= most || held.1 + size > bytes {
            self.dropped += 1;
            return false;
        }
        *held = (held.0 + 1, held.1 + size);
        true
    }

    fn write(&mut self, kind: Kind, line: Value) {
        if self.room(kind, line.to_string().len()) {
            self.write_last(kind, line);
        }
    }

    /// Writes an event whose room was taken before, or that a trace cannot do without.
    fn write_last(&mut self, kind: Kind, line: Value) {
        self.events.push(Event { kind, line, bytes: None });
    }

    /// What is named like a credential in a body the test sent or was given.
    fn learn_body(&mut self, body: &str) {
        if body.len() > 1024 * 1024 {
            return;
        }
        match serde_json::from_str::<Value>(body) {
            Ok(v) => self.secrets.learn_json(From::Test, "", &v),
            Err(_) if body.contains('=') && !body.contains(['<', ' ', '\n']) => {
                url::form_urlencoded::parse(body.as_bytes()).take(200).for_each(|(k, v)| self.secrets.learn_named(From::Test, &k, &v));
            }
            Err(_) => {}
        }
    }

    fn learn_base64(&mut self, body: &Value) {
        let bytes = body.as_str().filter(|b| b.len() < 1536 * 1024).and_then(|b| STANDARD.decode(b).ok());
        if let Some(text) = bytes.and_then(|b| String::from_utf8(b).ok()) {
            self.learn_body(&text);
        }
    }

    fn write_shot(&mut self, action: Option<u64>, when: &str, shot: Option<Shot>) {
        let mut line = json!({"type": "screenshot", "action": action, "when": when});
        match shot {
            Some(s) => {
                line["page"] = json!(s.page);
                line["at"] = json!(s.at);
                match s.image {
                    Ok(jpeg) if jpeg.len() > MAX_SHOT => line["missing"] = json!(format!("{} bytes is over the limit of {MAX_SHOT}", jpeg.len())),
                    Ok(jpeg) => line["jpeg"] = json!(jpeg),
                    Err(why) => line["missing"] = json!(why),
                }
            }
            None => line["missing"] = json!("no page was open"),
        }
        self.write_last(Kind::Test, line);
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
        self.write_last(Kind::Page, line);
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

/// The viewport as one pixel per CSS pixel, for a screen denser than that. A phone's own pixels are several times
/// as many, take several times as long to encode, and a picture is taken before most calls.
async fn css_pixels(page: &Page) -> Option<Value> {
    let dense = f64::from_bits(page.inner.scale.load(Ordering::Relaxed));
    if dense <= 1.0 {
        return None;
    }
    let metrics = page.protocol_call("Page.getLayoutMetrics", json!({})).await.ok()?;
    let view = &metrics["cssVisualViewport"];
    let number = |key: &str| view[key].as_f64();
    Some(json!({"x": number("pageX")?, "y": number("pageY")?, "width": number("clientWidth")?, "height": number("clientHeight")?, "scale": number("scale")? / dense}))
}

/// A screenshot of the viewport: `small` before a call, else with every pixel, for what a failure left behind.
async fn shoot(page: &Page, limit: Duration, small: bool) -> std::result::Result<String, String> {
    let shot = async {
        let mut how = json!({"format": "jpeg", "quality": 70});
        if let Some(clip) = if small { css_pixels(page).await } else { None } {
            how["clip"] = clip;
        }
        page.protocol_call("Page.captureScreenshot", how).await
    };
    match tokio::time::timeout(limit, shot).await {
        Ok(Ok(r)) => r["data"].as_str().map(str::to_string).ok_or_else(|| "the browser returned no image".to_string()),
        Ok(Err(e)) => Err(e.to_string()),
        Err(_) => Err(format!("the page did not draw within {} ms", limit.as_millis())),
    }
}

/// What the password fields of a document hold, and what it stored under a name. It runs outside the page's own script,
/// and calls the methods of the prototypes because a form can put its fields in their place.
const LOOK_AROUND: &str = r#"() => {
  const all = (root, css) => (root.host ? DocumentFragment : Document).prototype.querySelectorAll.call(root, css);
  const attr = (el, name) => Element.prototype.getAttribute.call(el, name) || '';
  const fields = new Set(), stored = [], roots = [document];
  let left = 20000, room = 1 << 20;
  for (let i = 0; i < roots.length; i++) {
    for (const el of all(roots[i], 'input, textarea')) {
      if (fields.size >= 500) break;
      if (attr(el, 'type').toLowerCase() !== 'password' && !/password|one-time-code/.test(attr(el, 'autocomplete').toLowerCase())) continue;
      const own = (el.tagName === 'TEXTAREA' ? HTMLTextAreaElement : HTMLInputElement).prototype;
      for (const key of ['value', 'defaultValue']) {
        const value = Object.getOwnPropertyDescriptor(own, key).get.call(el).slice(0, 10000);
        if (value) fields.add(value);
      }
    }
    for (const el of all(roots[i], '*')) {
      if (left-- <= 0) break;
      const root = Object.getOwnPropertyDescriptor(Element.prototype, 'shadowRoot').get.call(el);
      if (root) roots.push(root);
    }
  }
  for (const kind of ['localStorage', 'sessionStorage']) {
    try {
      const store = window[kind];
      for (let i = 0; i < Math.min(store.length, 500); i++) {
        const name = store.key(i), value = store.getItem(name) || '';
        room -= value.length;
        if (room < 0) break;
        stored.push([name.slice(0, 200), value]);
      }
    } catch (e) { /* a page without an origin has none */ }
  }
  return { fields: [...fields], stored };
}"#;

const WATCH: &str = "__periscopeCookies";
/// Tells of each cookie a script sets, also of one that is gone before the page is asked. It runs outside the page's own
/// script, and only where the browser has `cookieStore`: on https and on the local host.
const WATCH_COOKIES: &str = "globalThis.cookieStore?.addEventListener('change', (e) => {
  for (const c of e.changed) __periscopeCookies(JSON.stringify([c.name, c.value]));
});";

fn frames_of(tree: &Value, out: &mut BTreeSet<String>) {
    if let Some(id) = tree["frame"]["id"].as_str().filter(|_| out.len() < MAX_FRAMES) {
        out.insert(id.to_string());
    }
    tree["childFrames"].as_array().into_iter().flatten().for_each(|t| frames_of(t, out));
}

/// Whether a call reads the value of a field, and may say it in its error.
fn reads_value(method: &str, p: &Value) -> bool {
    match method {
        "expect.toHaveValue" | "locator.inputValue" => true,
        "expect.toHaveAttribute" | "locator.getAttribute" => p["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case("value")),
        _ => false,
    }
}

/// The texts in what a test expects: a text, or `{text}` or a pattern with its flags.
fn texts_in(v: &Value) -> Vec<&str> {
    match v {
        Value::String(s) => vec![s],
        Value::Array(a) => a.iter().flat_map(texts_in).collect(),
        Value::Object(o) => o.iter().filter(|(k, _)| !matches!(k.as_str(), "flags" | "kind" | "type")).flat_map(|(_, v)| texts_in(v)).collect(),
        _ => Vec::new(),
    }
}

/// Removes what an earlier run left in a test's directory: the trace and the runner's screenshots, nothing else.
fn forget(dir: &Path) {
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let name = name.to_str().unwrap_or("");
        let shot = name.strip_prefix("test-failed-").or(name.strip_prefix("test-finished-")).and_then(|n| n.strip_suffix(".png"));
        if name == FILE || name == PART || shot.is_some_and(|n| n.parse::<u32>().is_ok()) {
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

/// Makes `dir`, for its owner only, and returns the directories that were not there.
fn make_dirs(dir: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut made: Vec<PathBuf> = dir.ancestors().take_while(|d| !d.as_os_str().is_empty() && !d.exists()).map(Path::to_path_buf).collect();
    made.reverse();
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)?;
    #[cfg(unix)]
    fs::set_permissions(dir, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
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
        create(&dir.join(PART)).map_err(cannot)?;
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
            began: Instant::now(),
            events: Vec::new(),
            held: Default::default(),
            dropped: 0,
            lost: 0,
            actions: 0,
            open: BTreeMap::new(),
            failed: VecDeque::new(),
            secrets: Secrets::default(),
            net: HashMap::new(),
            routed: HashMap::new(),
            paused: HashMap::new(),
            last_page: None,
            recent: Recent::default(),
            stuck: BTreeSet::new(),
            pages: BTreeMap::new(),
            frames: HashMap::new(),
            looked: HashMap::new(),
            silent: BTreeSet::new(),
        };
        active.write_last(Kind::Test, json!({
            "type": "trace",
            "format": FORMAT,
            "version": VERSION,
            "test": {"file": p["test"]["file"], "title": p["test"]["title"], "project": p["test"]["project"]},
            "attempt": attempt,
            "mode": mode.name(),
            "startedAt": SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0),
        }));
        *self.active.lock().unwrap() = Some(active);
        self.on.store(true, Ordering::SeqCst);
        Ok(json!({"file": path, "screenshot": shots}))
    }

    /// Learns the credentials a call carries and how it answers a routed request.
    pub(crate) fn observe(&self, method: &str, p: &Value) {
        self.with(|a| {
            a.secrets.learn_headers(From::Test, &p["headers"]);
            a.secrets.learn_state(From::Test, &p["state"]);
            a.secrets.learn_cookies(From::Test, &p["cookies"]);
            a.secrets.learn_url(From::Test, p["url"].as_str().unwrap_or(""));
            if method == "request.fetch" {
                a.learn_body(p["body"].as_str().unwrap_or(""));
                a.learn_base64(&p["bodyBase64"]);
            }
            if method == "page.handleDialog" {
                // A prompt does not say whether it asks for a password.
                a.secrets.learn_typed(p["promptText"].as_str().unwrap_or(""));
                // A page stands still while its dialog is open, and goes on now.
                let page = p["page"].as_str().unwrap_or("");
                a.silent.remove(page);
                a.stuck.remove(page);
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

    /// Learns the credentials in what the test was answered.
    pub(crate) fn answered(&self, method: &str, answer: &Result<Value>) {
        let Ok(r) = answer else { return };
        self.with(|a| {
            a.secrets.learn_url(From::Test, r["url"].as_str().unwrap_or(""));
            a.secrets.learn_headers(From::Test, &r["headers"]);
            a.secrets.learn_headers(From::Test, &r["response"]["headers"]);
        });
        self.with(|a| match method {
            "context.cookies" => a.secrets.learn_cookies(From::Test, &r["cookies"]),
            "context.storageState" => a.secrets.learn_state(From::Test, &r["state"]),
            "request.fetch" => a.learn_base64(&r["bodyBase64"]),
            _ => {}
        });
    }

    /// Cookies an API request was given. Its answer to the test does not name them.
    pub(crate) fn api_cookies(&self, cookies: &[periscope_driver::Cookie]) {
        self.with(|a| cookies.iter().for_each(|c| a.secrets.learn_cookie(From::Test, &format!("{}={}", c.name, c.value))));
    }

    /// A page the test may never act on, but that can log a secret.
    pub(crate) fn opened(&self, id: &str, page: &Page) {
        self.with(|a| {
            if a.pages.len() < MAX_PAGES {
                a.pages.insert(id.to_string(), page.clone());
            }
            let world = "periscope-trace";
            page.inner.page.post("Runtime.addBinding", json!({"name": WATCH, "executionContextName": world}));
            page.inner.page.post("Page.addScriptToEvaluateOnNewDocument", json!({"source": WATCH_COOKIES, "worldName": world}));
        });
    }

    pub(crate) fn follow(&self, reader: Arc<Progress>) {
        let mut readers = self.readers.lock().unwrap();
        readers.retain(|r| Arc::strong_count(r) > 1);
        readers.push(reader);
    }

    pub(crate) fn lost(&self, events: u64) {
        self.with(|a| a.lost += events);
    }

    /// Waits until the events sent so far are read. What is not read in time is lost.
    async fn catch_up(&self, most: Duration) {
        // A reader that was idle has yet to see that there is something to read.
        tokio::time::sleep(Duration::from_millis(50)).await;
        let until = Instant::now() + most;
        let mut behind: Vec<_> = self.readers.lock().unwrap().iter().map(|r| (r.clone(), r.now().1)).collect();
        loop {
            behind.retain(|(r, sent)| Arc::strong_count(r) > 2 && r.now().0 < *sent);
            if behind.is_empty() {
                // The last one read may not be written yet.
                return tokio::time::sleep(Duration::from_millis(10)).await;
            }
            if Instant::now() >= until {
                return self.lost(behind.iter().map(|(r, sent)| sent - r.now().0).sum());
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    /// Learns what a page holds now: its cookies, password fields and storage.
    async fn look(&self, run: u64, id: &str, page: &Page) {
        let ask = async {
            if let Ok(cookies) = page.inner.context.cookies().await {
                self.during(run, |a| cookies.iter().for_each(|c| a.secrets.learn_cookie(From::Page, &format!("{}={}", c.name, c.value))));
            }
            let mut frames = self.during(run, |a| a.frames.get(id).cloned()).flatten().unwrap_or_default();
            if let Ok(tree) = page.protocol_call("Page.getFrameTree", json!({})).await {
                frames_of(&tree["frameTree"], &mut frames);
            }
            for frame in frames {
                let Ok(found) = page.evaluate_in_frame(Some(&frame), LOOK_AROUND, None, false).await else {
                    // It is gone, or belongs to a page that is.
                    self.during(run, |a| a.frames.get_mut(id).map(|f| f.remove(&frame)));
                    continue;
                };
                self.during(run, |a| {
                    found["fields"].as_array().into_iter().flatten().filter_map(Value::as_str).for_each(|v| a.secrets.learn_held(v));
                    found["stored"].as_array().into_iter().flatten().for_each(|e| a.secrets.learn_named(From::Page, e[0].as_str().unwrap_or(""), e[1].as_str().unwrap_or("")));
                });
            }
        };
        let answered = tokio::time::timeout(LOOK, ask).await.is_ok();
        self.during(run, |a| {
            a.looked.insert(id.to_string(), Instant::now());
            if !answered {
                a.silent.insert(id.to_string());
            }
        });
    }

    /// The same for every page, before one of them goes or the trace ends. Without a trace it does nothing.
    pub(crate) async fn look_everywhere(&self) {
        let Some((run, pages)) = self.with(|a| (a.run, a.pages.clone())) else { return };
        // derive: LOOK for the pages that answer, and LOOK again for the silent ones asked last
        let _ = tokio::time::timeout(2 * LOOK, async {
            // One that did not answer before is asked last.
            let silent = self.during(run, |a| a.silent.clone()).unwrap_or_default();
            for late in [false, true] {
                for (id, page) in pages.iter().filter(|(id, _)| silent.contains(*id) == late) {
                    self.look(run, id, page).await;
                }
            }
        })
        .await;
    }

    pub(crate) async fn begin(&self, method: &str, p: &Value, page: Option<(String, Page)>, locator: Option<Locator>, onto: Option<Locator>) -> Option<Started> {
        let typed = typed_text(method, p).map(str::to_string);
        let mut target = locator.as_ref().map(|l| l.describe());
        if let (Some(from), Some(onto)) = (&target, onto) {
            target = Some(format!("{from} to {}", onto.describe()));
        }
        if method == "request.fetch" {
            target = p["url"].as_str().map(|u| raw_cut(u).to_string());
        }
        let params: Map<_, _> = shown_params(method, p).into_iter().map(|(k, v)| (k, bounded(v))).collect();
        let (run, action, recent, stuck) = self.with(|a| {
            a.actions += 1;
            let action = a.actions;
            if page.is_some() {
                a.last_page = page.clone();
            }
            if let Some((id, page)) = page.as_ref().filter(|_| a.pages.len() < MAX_PAGES) {
                a.pages.insert(id.clone(), page.clone());
            }
            let id = page.as_ref().map(|(id, _)| id.clone());
            let now = a.now();
            a.write(Kind::Test, json!({"type": "begin", "action": action, "at": now, "method": method, "page": id, "target": target, "params": params}));
            if let Some(text) = &typed {
                a.secrets.typing(action, text);
            }
            a.open.insert(action, Open { page: page.clone(), before: None });
            let recent = id.as_ref().and_then(|id| a.recent.before(method, id, now));
            (a.run, action, recent, id.is_some_and(|id| a.stuck.contains(&id)))
        })?;
        if let (Some((id, page)), true) = (&page, wants_shot(method)) {
            let shot = match recent {
                Some(s) => s,
                None => {
                    let image = if stuck { Err("the page did not draw in time for an earlier action".into()) } else { shoot(page, SHOT_BEFORE, true).await };
                    Shot { page: id.clone(), at: self.during(run, |a| a.now())?, image }
                }
            };
            self.during(run, |a| {
                if shot.image.is_err() {
                    a.stuck.insert(id.clone());
                }
                a.recent.shot = Some(shot.clone());
                if let Some(open) = a.open.get_mut(&action) {
                    open.before = Some(shot);
                }
            });
        }
        if let (Some((id, page)), true) = (&page, method == "page.close") {
            self.look(run, id, page).await;
        }
        let reads = locator.clone().filter(|_| reads_value(method, p)).map(|l| (l, p["expected"].clone()));
        let typed = match typed {
            Some(text) => {
                let secret = field_is_secret(page.as_ref().map(|(_, p)| p), locator.as_ref()).await;
                Some((text, locator, secret))
            }
            None => None,
        };
        Some(Started { run, action, method: method.to_string(), began: Instant::now(), page, typed, reads })
    }

    pub(crate) async fn finish(&self, s: Started, answer: &Result<Value>) {
        let took = s.began.elapsed().as_millis() as u64;
        let (now, message) = match self.during(s.run, |a| a.now()) {
            Some(now) => (now, answer.as_ref().err().map(|e| e.message.clone())),
            None => return,
        };
        let after = match (&s.page, &message) {
            (Some((id, page)), Some(_)) => Some(Shot { page: id.clone(), at: now, image: shoot(page, SHOT_AFTER, false).await }),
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
            self.during(s.run, |a| a.secrets.typed(s.action, s.page.as_ref().map(|(id, _)| id.as_str()).unwrap_or(""), text, secret));
        }
        if let Some((locator, expected)) = &s.reads {
            let secret = tokio::time::timeout(LOOK, locator.takes_secret()).await.ok().and_then(|r| r.ok()).flatten();
            if secret != Some(false) {
                self.during(s.run, |a| {
                    texts_in(expected).into_iter().for_each(|t| a.secrets.learn_typed(t));
                    if let Some(value) = answer.as_ref().ok().and_then(|r| r["value"].as_str()) {
                        a.secrets.learn_typed(value);
                    }
                    if let Some((_, got)) = message.as_deref().and_then(|m| m.split_once("\nReceived: ")).filter(|_| secret == Some(true)) {
                        let got = got.lines().next().unwrap_or("");
                        a.secrets.learn_typed(serde_json::from_str::<String>(got).as_deref().unwrap_or(got));
                    }
                });
            }
        }
        if let Some((id, page)) = s.page.as_ref().filter(|_| wants_shot(&s.method)) {
            let soon = |a: &mut Active| a.silent.contains(id) || only_looks(&s.method) && a.looked.get(id).is_some_and(|t| t.elapsed() < LOOK_AGAIN);
            if self.during(s.run, soon) == Some(false) {
                self.look(s.run, id, page).await;
            }
        }
        self.during(s.run, |a| {
            let mut line = json!({"type": "end", "action": s.action, "at": now, "durationMs": took, "ok": answer.is_ok()});
            if let Err(e) = answer {
                line["error"] = json!({"kind": e.kind, "message": raw_cut(&e.message)});
            }
            a.write(Kind::Test, line);
            a.recent.done(&s.method);
            let open = a.open.remove(&s.action);
            if let Some(message) = message {
                a.failed.push_back(Failed { action: s.action, message: raw_cut(&message).to_string(), before: open.and_then(|o| o.before), after });
                if a.failed.len() > 4 {
                    a.failed.pop_front();
                }
            }
            if let (true, Ok(r)) = (s.method == "request.fetch", answer) {
                let t = &r["trace"];
                a.write(Kind::Test, json!({"type": "request", "source": "api", "at": now, "method": t["method"], "url": bounded(t["url"].clone()), "status": t["status"], "durationMs": t["durationMs"], "bytes": t["bytes"]}));
            }
        });
    }

    /// A protocol event of a page.
    pub(crate) fn page_event(&self, page: &str, e: &PageEvent, console: Option<(&str, &str)>) {
        self.with(|a| {
            let p = &e.params;
            let key = (page.to_string(), p["requestId"].as_str().unwrap_or("").to_string());
            let now = a.now();
            // An answer, a redirect and a handshake each have their own, whatever the event is called.
            for of in [p, &p["request"], &p["response"], &p["redirectResponse"]] {
                for key in ["headers", "requestHeaders", "responseHeaders"] {
                    a.secrets.learn_headers(From::Page, &of[key]);
                }
            }
            if let Some(frame) = p["frameId"].as_str() {
                let frames = a.frames.entry(page.to_string()).or_default();
                if frames.len() < MAX_FRAMES {
                    frames.insert(frame.to_string());
                }
            }
            match e.method.as_str() {
                "Runtime.consoleAPICalled" | "Log.entryAdded" | "Runtime.exceptionThrown" => {
                    let Some((level, text)) = console else { return };
                    let kind = if e.method == "Runtime.exceptionThrown" { "pageerror" } else { "console" };
                    a.write(Kind::Page, json!({"type": kind, "at": now, "page": page, "level": level, "text": raw_cut(text)}));
                }
                "Runtime.bindingCalled" if p["name"] == WATCH => {
                    if let Ok((name, value)) = serde_json::from_str::<(String, String)>(p["payload"].as_str().unwrap_or("")) {
                        a.secrets.learn_cookie(From::Page, &format!("{name}={value}"));
                    }
                }
                "Page.frameNavigated" => {
                    a.secrets.learn_url(From::Page, &format!("{}{}", p["frame"]["url"].as_str().unwrap_or(""), p["frame"]["urlFragment"].as_str().unwrap_or("")));
                }
                "Page.navigatedWithinDocument" => a.secrets.learn_url(From::Page, p["url"].as_str().unwrap_or("")),
                "Network.requestWillBeSent" => {
                    let url = p["request"]["url"].as_str().unwrap_or("");
                    a.secrets.learn_url(From::Page, &format!("{url}{}", p["request"]["urlFragment"].as_str().unwrap_or("")));
                    if p["redirectResponse"].is_object() {
                        a.end_request(&key, json!({"status": p["redirectResponse"]["status"]}));
                    }
                    let line = json!({
                        "type": "request",
                        "source": "page",
                        "at": now,
                        "page": page,
                        "method": audit_method(p["request"]["method"].as_str().unwrap_or("")),
                        "url": raw_cut(url),
                        "resource": p["type"],
                    });
                    if a.room(Kind::Page, line.to_string().len()) {
                        a.net.insert(key, Net { line, began: now });
                    }
                }
                "Network.responseReceived" => {
                    if let Some(net) = a.net.get_mut(&key) {
                        net.line["status"] = p["response"]["status"].clone();
                    }
                }
                "Network.loadingFinished" => a.end_request(&key, json!({"bytes": p["encodedDataLength"]})),
                "Network.loadingFailed" => a.end_request(&key, json!({"failure": p["errorText"]})),
                "Network.webSocketCreated" => {
                    let url = p["url"].as_str().unwrap_or("");
                    a.secrets.learn_url(From::Page, url);
                    a.write(Kind::Page, json!({"type": "request", "source": "page", "at": now, "page": page, "method": "GET", "url": raw_cut(url), "resource": "WebSocket"}));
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
            let mut line = json!({"type": "attachment", "at": a.now(), "name": bounded(p["name"].clone()), "contentType": bounded(p["contentType"].clone())});
            let mut kept = None;
            match bytes {
                None => line["omitted"] = json!(raw_cut(p["omitted"].as_str().unwrap_or("no content"))),
                Some(b) if b.len() > MAX_ATTACHMENT => line["omitted"] = json!(format!("{} bytes is over the limit of {MAX_ATTACHMENT}", b.len())),
                Some(b) if !a.room(Kind::Attachment, b.len()) => {
                    a.dropped -= 1;
                    line["omitted"] = json!("the attachments together are over the limit");
                }
                Some(b) => match String::from_utf8(b) {
                    Ok(text) => line["text"] = json!(text),
                    Err(e) => kept = Some(e.into_bytes()),
                },
            }
            if line["omitted"].is_string() {
                a.write(Kind::Test, line);
            } else {
                a.events.push(Event { kind: Kind::Attachment, line, bytes: kept });
            }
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
                let _ = fs::remove_file(a.path.with_file_name(PART));
                for dir in a.made.iter().rev() {
                    let _ = fs::remove_dir(dir);
                }
            }
            return Ok(json!({"file": null}));
        }
        self.look_everywhere().await;
        let known = self.during(run, |a| {
            let line = |f: &Failed| f.message.lines().next().unwrap_or("").trim().to_string();
            a.failed.iter().rev().find(|f| !line(f).is_empty() && error.contains(&line(f))).map(|f| f.action)
        });
        let known = known.flatten().filter(|_| failed && stuck.is_none());
        let end_shot = match (failed && known.is_none(), stuck.as_ref().map(|s| s.1.clone()).unwrap_or(last_page)) {
            (true, Some((id, page))) => {
                let at = self.during(run, |a| a.now()).unwrap_or(0);
                Some(Shot { page: id, at, image: shoot(&page, SHOT_AFTER, false).await })
            }
            _ => None,
        };
        // The browser has sent every event up to here; the tasks that pass them on may still be behind.
        self.catch_up(CATCH_UP).await;
        let Some(mut a) = self.take() else { return Ok(json!({"file": null})) };
        let now = a.now();
        for action in std::mem::take(&mut a.open).into_keys() {
            a.write_last(Kind::Test, json!({"type": "end", "action": action, "at": now, "ok": false, "unfinished": true}));
        }
        for key in a.net.keys().cloned().collect::<Vec<_>>() {
            a.end_request(&key, json!({"unfinished": true}));
        }
        let mut last = json!({"type": "end-of-trace", "status": p["status"], "durationMs": now, "actions": a.actions});
        if failed {
            last["error"] = json!(raw_cut(error));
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
        let path = a.path.clone();
        write_out(a, Some(last)).await?;
        Ok(json!({"file": path}))
    }

    /// Leaves what there is of a trace whose worker is gone: the same as a whole one, without its last line.
    pub(crate) async fn abandon(&self) {
        if self.with(|_| ()).is_none() {
            return;
        }
        let _ = tokio::time::timeout(LOOK, self.look_everywhere()).await;
        self.catch_up(LOOK).await;
        let Some(mut a) = self.take() else { return };
        for key in a.net.keys().cloned().collect::<Vec<_>>() {
            a.end_request(&key, json!({"unfinished": true}));
        }
        if let Err(e) = write_out(a, None).await {
            eprintln!("periscope-test: {}", e.message);
        }
    }

    fn take(&self) -> Option<Active> {
        self.on.store(false, Ordering::SeqCst);
        self.active.lock().unwrap().take()
    }
}

/// A text or a structure of no more than what is cleaned at a time.
fn bounded(v: Value) -> Value {
    match v {
        Value::String(s) if raw_cut(&s).len() < s.len() => json!(raw_cut(&s)),
        Value::Array(_) | Value::Object(_) => {
            let text = v.to_string();
            if raw_cut(&text).len() < text.len() { json!(raw_cut(&text)) } else { v }
        }
        v => v,
    }
}

/// One event without its secrets. Only what is known to be no free text goes in as it is.
fn clean_line(c: &Cleaner, line: Value, page: bool) -> Value {
    let Value::Object(line) = line else { return Value::Null };
    let api = line.get("method").is_some_and(|m| m == "request.fetch");
    let attached = line.get("type").is_some_and(|t| t == "attachment");
    let clean = |k: &str, v: Value| match (k, v) {
        ("type" | "format" | "version" | "mode" | "method" | "when" | "status" | "route" | "page" | "source" | "resource" | "level" | "jpeg", v) => v,
        (_, v @ (Value::Null | Value::Bool(_) | Value::Number(_))) => v,
        ("url", Value::String(s)) => json!(c.text(&s, page, true, MAX_ADDRESS)),
        ("target", Value::String(s)) => json!(c.text(&s, page, api, MAX_ADDRESS)),
        ("text", Value::String(s)) => json!(c.text(&s, page, false, if attached { usize::MAX } else { MAX_TEXT })),
        ("name" | "contentType" | "failure" | "missing" | "omitted" | "reason", Value::String(s)) => json!(c.text(&s, page, false, MAX_NAME)),
        // The names in it are ours.
        ("test", Value::Object(o)) => o.into_iter().map(|(k, v)| (k, c.any(v, page, MAX_NAME))).collect(),
        ("params", Value::Object(o)) => o
            .into_iter()
            .map(|(k, v)| {
                let place = k.to_lowercase().ends_with("position") && v.as_object().is_some_and(|o| o.values().all(Value::is_number));
                let v = match v {
                    // A place, a size or a time, and not a value that a field could hold.
                    v if place || v.is_number() && !matches!(k.as_str(), "expected" | "name") => v,
                    Value::String(s) => json!(c.text(&s, page, k == "url", if k == "url" { MAX_ADDRESS } else { MAX_TEXT })),
                    v => c.any(v, page, MAX_TEXT),
                };
                (k, v)
            })
            .collect(),
        ("error", Value::Object(e)) => json!({"kind": e["kind"], "message": c.any(e["message"].clone(), page, MAX_TEXT)}),
        (_, v) => c.any(v, page, MAX_TEXT),
    };
    Value::Object(line.into_iter().map(|(k, v)| { let v = clean(&k, v); (k, v) }).collect())
}

/// The clean text of a trace. What there is no time to clean is left out and counted.
fn text_of(a: Active, last: Option<Value>) -> String {
    let cleaner = a.secrets.cleaner();
    let (limit, mut dropped, lost) = (|k: Kind| cleaner.until(Instant::now() + k.limits().3), a.dropped, a.lost);
    limit(Kind::Test);
    let last = last.map(|l| clean_line(&cleaner, l, false));
    let mut requests = 0;
    let mut events: Vec<Option<Event>> = a.events.into_iter().map(Some).collect();
    let mut lines: Vec<String> = vec![String::new(); events.len()];
    for kind in KINDS {
        limit(kind);
        let mut room = kind.limits().2;
        // The end is nearest to the failure, so it goes first.
        for (event, out) in events.iter_mut().zip(&mut lines).rev() {
            let Some(e) = event.take_if(|e| e.kind == kind) else { continue };
            // Screenshots have a limit of their own.
            let shot = e.line["jpeg"].is_string();
            let mut line = clean_line(&cleaner, e.line, kind == Kind::Page);
            if let Some(bytes) = e.bytes {
                match cleaner.found_in(&bytes) {
                    true => line["omitted"] = json!("it holds a secret value, or there was no time to look"),
                    false => line["base64"] = json!(STANDARD.encode(bytes)),
                }
            }
            let text = line.to_string();
            if !shot && text.len() > room {
                dropped += 1;
                continue;
            }
            room -= if shot { 0 } else { text.len() };
            requests += u64::from(line["type"] == "request");
            *out = text;
        }
    }
    let count = lines.iter().filter(|l| !l.is_empty()).count();
    let mut body = String::with_capacity(lines.iter().map(|l| l.len() + 1).sum());
    for line in lines.into_iter().filter(|l| !l.is_empty()) {
        body.push_str(&line);
        body.push('\n');
    }
    if let Some(mut last) = last {
        for (key, n) in [("lines", count as u64), ("requests", requests), ("dropped", dropped), ("lost", lost), ("leftOut", cleaner.left_out())] {
            last[key] = json!(n);
        }
        body.push_str(&signed(&body, last).to_string());
        body.push('\n');
    }
    body
}

/// Writes a trace in one step, so that its file is either whole and clean or not there.
async fn write_out(a: Active, last: Option<Value>) -> Result<()> {
    let path = a.path.clone();
    let write = move || {
        let part = a.path.with_file_name(PART);
        let path = a.path.clone();
        let body = text_of(a, last);
        let _ = fs::remove_file(&part);
        let done = create(&part).and_then(|mut f| f.write_all(body.as_bytes())).and_then(|_| fs::rename(&part, &path));
        if done.is_err() {
            let _ = fs::remove_file(&part);
        }
        done
    };
    let done = tokio::task::spawn_blocking(write).await.unwrap_or_else(|e| Err(std::io::Error::other(e)));
    done.map_err(|e| Error::invalid(format!("cannot write the trace {}: {e}", path.display())))
}

/// The last line with the hash of the lines above it and of itself. There is no key in
/// it: it finds damage and careless edits, and anyone who rewrites the trace on purpose can make a new one.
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

/// Codes that move the cursor, colour the terminal or turn the reading order around.
fn is_control(c: char) -> bool {
    c.is_control() || matches!(c, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{fff9}'..='\u{fffb}')
}

/// A value on one line. Any of them can hold control codes, those that should be numbers too.
fn plain(v: &Value) -> String {
    let text = v.as_str().map(str::to_string).unwrap_or_else(|| if v.is_null() { String::new() } else { v.to_string() });
    text.chars().map(|c| if is_control(c) { ' ' } else { c }).collect()
}

fn is_jpeg(b64: &str) -> bool {
    STANDARD.decode(b64).is_ok_and(|b| b.starts_with(&[0xff, 0xd8, 0xff]) && b.ends_with(&[0xff, 0xd9]))
}

pub fn check(bytes: &[u8]) -> Checked {
    let refused = |why: String| Checked { summary: String::new(), problems: vec![why] };
    let mut problems = Vec::new();
    let Ok(text) = std::str::from_utf8(bytes) else { return refused("this is not a periscope trace: it is no text".into()) };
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
        return refused(format!("trace version {} is not one this command reads ({VERSION})", plain(&head["version"])));
    }
    let last = events.last().filter(|e| e["type"] == "end-of-trace").cloned();
    if let Some(last) = &last {
        // Compared as text: a parser forgives spaces and repeated keys.
        let above = text.trim_end_matches('\n').rfind('\n').map(|at| &text[..=at]).unwrap_or("");
        let mut unsigned = last.clone();
        unsigned.as_object_mut().map(|o| o.remove("sha256"));
        if last["lines"] != json!(events.len() - 1) || format!("{above}{}\n", signed(above, unsigned)) != text {
            problems.push("the trace was changed after it was written: its hash does not match".into());
        }
    }

    let of = |kind: &str| events.iter().filter(|e| e["type"] == kind).collect::<Vec<_>>();
    let ends: HashMap<u64, &Value> = of("end").into_iter().filter_map(|e| Some((e["action"].as_u64()?, e))).collect();
    let mut out = vec![format!("{} > {}", plain(&head["test"]["file"]), plain(&head["test"]["title"]))];
    if let Some(project) = head["test"]["project"].as_str().filter(|p| !p.is_empty()) {
        out.push(format!("project {}", plain(&json!(project))));
    }
    out.push(format!("attempt {}, trace {}", plain(&head["attempt"]), plain(&head["mode"])));

    let begins = of("begin");
    out.push(format!("\nActions: {}", begins.len()));
    for b in &begins {
        let end = b["action"].as_u64().and_then(|n| ends.get(&n));
        let how = match end {
            Some(e) if e["ok"] == true => format!("ok, {} ms", plain(&e["durationMs"])),
            Some(e) if e["unfinished"] == true => "still running when the test ended".to_string(),
            Some(e) => format!("FAILED, {} ms: {}", plain(&e["durationMs"]), plain(&json!(e["error"]["message"].as_str().and_then(|m| m.lines().next()).unwrap_or("")))),
            None => "began and never ended".to_string(),
        };
        let what = [plain(&b["target"]), if b["params"]["url"].is_string() && b["target"].is_null() { plain(&b["params"]["url"]) } else { String::new() }].concat();
        out.push(format!("  {:>3} +{} ms {} {what} ({how})", plain(&b["action"]), plain(&b["at"]), plain(&b["method"])));
    }
    let requests = of("request");
    out.push(format!("\nNetwork: {}", requests.len()));
    for r in &requests {
        let mut how = if r["status"].is_null() { "no response".to_string() } else { plain(&r["status"]) };
        for key in ["failure", "route"] {
            if r[key].is_string() {
                how = format!("{how}, {}", plain(&r[key]));
            }
        }
        out.push(format!("  +{} ms {} {} ({how})", plain(&r["at"]), plain(&r["method"]), plain(&r["url"])));
    }
    let said: Vec<_> = events.iter().filter(|e| e["type"] == "console" || e["type"] == "pageerror").collect();
    out.push(format!("\nConsole and page errors: {}", said.len()));
    for e in said {
        out.push(format!("  +{} ms {} {}", plain(&e["at"]), plain(&e["level"]), plain(&e["text"])));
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
        let running: Vec<_> = begins.iter().filter(|b| b["action"].as_u64().is_none_or(|n| !ends.contains_key(&n))).map(|b| plain(&b["action"])).collect();
        let at = if running.is_empty() { format!("after action {}", begins.len()) } else { format!("during action {}", running.join(", ")) };
        problems.push(format!("the trace has no end: the run was killed or the file was cut, {at}"));
        return Checked { summary: out.join("\n"), problems };
    };
    out.push(format!("\nStatus: {} after {} ms", plain(&last["status"]), plain(&last["durationMs"])));
    if last["dropped"].as_u64() != Some(0) {
        problems.push(format!("{} events were over the limit and are not in the trace", plain(&last["dropped"])));
    }
    if !matches!(last["lost"].as_u64(), None | Some(0)) {
        problems.push(format!("up to {} events of the browser came too fast and are not in the trace", plain(&last["lost"])));
    }
    if last["leftOut"].as_u64().is_some_and(|n| n > 0) {
        problems.push(format!("{} texts were left out because they could not be cleaned of secrets", plain(&last["leftOut"])));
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
            Some(b) => out.push(format!("Failing action: {} {} {}", plain(action), plain(&b["method"]), plain(&b["target"]))),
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
                Some(s) if s["jpeg"].as_str().is_some_and(is_jpeg) => out.push(format!("Screenshot {when}: taken at +{} ms", plain(&s["at"]))),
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
    use super::{Recent, Shot};

    #[test]
    fn the_calls_of_one_pointer_gesture_share_a_screenshot() {
        let mut recent = Recent::default();
        // (call, page, when, whether it needs a new screenshot)
        let calls = [
            ("locator.boundingBox", "a", 0, true),
            ("page.mouseMove", "a", 5, false),
            ("page.mouseDown", "a", 10, false),
            ("page.mouseMove", "a", 400, false),
            ("page.mouseMove", "a", 600, true),
            ("page.mouseUp", "a", 610, false),
            ("locator.isVisible", "a", 620, true),
            ("page.mouseMove", "a", 630, false),
            ("page.mouseMove", "b", 640, true),
            ("page.mouseUp", "b", 650, false),
            ("expect.toBeVisible", "b", 660, true),
            ("page.mouseMove", "b", 670, true),
            ("locator.click", "b", 680, true),
            ("page.mouseMove", "b", 690, true),
        ];
        for (method, page, now, new) in calls {
            let kept = recent.before(method, page, now);
            assert_eq!(kept.is_none(), new, "{method} at {now}");
            recent.shot = Some(kept.unwrap_or_else(|| Shot { page: page.into(), at: now, image: Ok(String::new()) }));
            recent.done(method);
        }
    }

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

    struct Dir(PathBuf);

    impl Dir {
        fn new(name: &str) -> Dir {
            let dir = std::env::temp_dir().join(format!("periscope-recorder-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            Dir(dir)
        }

        fn start(&self) -> Recorder {
            let r = Recorder::default();
            r.start(&json!({"trace": "on", "dir": self.0, "test": {"file": "/home/ann/a.spec.ts", "title": "t"}})).unwrap();
            r
        }

        fn all(&self) -> String {
            fs::read_dir(&self.0).unwrap().map(|e| fs::read_to_string(e.unwrap().path()).unwrap()).collect()
        }

        fn trace(&self) -> (String, Vec<Value>) {
            let text = fs::read_to_string(self.0.join(FILE)).unwrap();
            let events = text.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
            (text, events)
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn event(method: &str, params: Value) -> PageEvent {
        PageEvent { method: method.into(), params }
    }

    fn says(r: &Recorder, text: &str) {
        r.page_event("p1", &event("Runtime.consoleAPICalled", json!({})), Some(("log", text)));
    }

    fn sent(cookie: &str) -> PageEvent {
        event("Network.requestWillBeSentExtraInfo", json!({"headers": {"Cookie": cookie}}))
    }

    #[tokio::test]
    async fn a_value_learned_late_is_gone_from_the_lines_before_and_never_was_on_disk() {
        let dir = Dir::new("late");
        let r = dir.start();
        says(&r, "now LEAKcookie1");
        assert!(!dir.all().contains("LEAK"));
        r.page_event("p1", &sent("a=LEAKcookie1"), None);
        r.stop(&json!({"status": "passed"})).await.unwrap();
        let (text, events) = dir.trace();
        assert!(!text.contains("LEAK") && !text.contains("ann"), "{text}");
        assert_eq!(events[1]["text"], "now [redacted]");
        assert!(check(text.as_bytes()).problems.is_empty(), "{:?}", check(text.as_bytes()));

        // A worker that is killed.
        let r = dir.start();
        says(&r, "now LEAKcookie1");
        r.page_event("p1", &sent("a=LEAKcookie1"), None);
        r.abandon().await;
        assert!(!dir.all().contains("LEAK") && dir.trace().1.len() == 2);
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 1);
    }

    #[tokio::test]
    async fn api_cookies_and_what_the_test_was_answered_are_learned() {
        let dir = Dir::new("answers");
        let r = dir.start();
        r.api_cookies(&[serde_json::from_value(json!({"name": "a", "value": "LEAKapi1", "domain": "x", "path": "/"})).unwrap()]);
        r.answered("context.cookies", &Ok(json!({"cookies": [{"name": "a", "value": "LEAKread1"}]})));
        r.answered("context.storageState", &Ok(json!({"state": {"cookies": [{"name": "a", "value": "LEAKstate1"}], "origins": [{"localStorage": [["token", "LEAKlocal1"]]}]}})));
        r.answered("request.fetch", &Ok(json!({"bodyBase64": STANDARD.encode(r#"{"access_token":"LEAKbody1"}"#)})));
        r.observe("context.storageImport", &json!({"state": {"cookies": [{"name": "a", "value": "LEAKgiven1"}]}}));
        r.stop(&json!({"status": "failed", "error": "LEAKapi1 LEAKread1 LEAKstate1 LEAKlocal1 LEAKbody1 LEAKgiven1"})).await.unwrap();
        assert_eq!(dir.trace().1.last().unwrap()["error"], ["[redacted]"; 6].join(" "));
    }

    #[tokio::test]
    async fn credentials_in_headers_are_learned_wherever_headers_come_from() {
        let dir = Dir::new("headers");
        let r = dir.start();
        let of = |n: u32| json!({"x-own-name": format!("LEAKheader{n:02}")});
        r.observe("page.setExtraHeaders", &json!({"headers": of(1)}));
        r.observe("page.routeAnswer", &json!({"action": "fulfill", "headers": [["x-own-name", "LEAKheader02"]]}));
        r.answered("request.fetch", &Ok(json!({"headers": {"x-auth-token": "LEAKheader03", "authorization": "Bearer LEAKheader04"}})));
        r.answered("page.goto", &Ok(json!({"response": {"headers": of(5)}})));
        for (n, (method, params)) in [
            ("Network.requestWillBeSent", json!({"request": {"headers": of(6)}, "redirectResponse": {"headers": of(7), "requestHeaders": of(8)}})),
            ("Network.requestWillBeSentExtraInfo", json!({"headers": of(9)})),
            ("Network.responseReceived", json!({"response": {"headers": of(10), "requestHeaders": of(11)}})),
            ("Network.responseReceivedExtraInfo", json!({"headers": of(12)})),
            ("Network.webSocketWillSendHandshakeRequest", json!({"request": {"headers": of(13)}})),
            ("Network.webSocketHandshakeResponseReceived", json!({"response": {"headers": of(14), "requestHeaders": of(15)}})),
            ("Fetch.requestPaused", json!({"request": {"headers": of(16)}, "responseHeaders": [{"name": "x-own-name", "value": "LEAKheader17"}]})),
        ].into_iter().enumerate() {
            let mut params = params;
            params["requestId"] = json!(n.to_string());
            r.page_event("p1", &event(method, params), None);
        }
        let said: Vec<_> = (1..=17).map(|n| format!("LEAKheader{n:02}")).collect();
        r.stop(&json!({"status": "failed", "error": said.join(" ")})).await.unwrap();
        assert_eq!(dir.trace().1.last().unwrap()["error"], ["[redacted]"; 17].join(" "));
    }

    #[tokio::test]
    async fn tokens_in_the_fragment_of_an_address_are_learned_wherever_it_comes_from() {
        let dir = Dir::new("fragments");
        let r = dir.start();
        r.observe("page.goto", &json!({"url": "http://x.test/#access_token=LEAKtoken1"}));
        r.answered("page.url", &Ok(json!({"url": "http://x.test/#access_token=LEAKtoken2"})));
        r.page_event("p1", &event("Network.requestWillBeSent", json!({"request": {"url": "http://x.test/", "urlFragment": "#access_token=LEAKtoken3"}})), None);
        r.page_event("p1", &event("Page.frameNavigated", json!({"frame": {"url": "http://x.test/", "urlFragment": "#access_token=LEAKtoken4"}})), None);
        r.page_event("p1", &event("Page.navigatedWithinDocument", json!({"url": "http://x.test/#access_token=LEAKtoken5"})), None);
        r.stop(&json!({"status": "failed", "error": "LEAKtoken1 LEAKtoken2 LEAKtoken3 LEAKtoken4 LEAKtoken5"})).await.unwrap();
        assert_eq!(dir.trace().1.last().unwrap()["error"], ["[redacted]"; 5].join(" "));
    }

    #[tokio::test]
    async fn a_very_short_password_leaves_the_trace_readable() {
        let dir = Dir::new("short");
        let r = dir.start();
        r.observe("page.handleDialog", &json!({"promptText": "1"}));
        let s = r.begin("expect.toHaveValue", &json!({"expected": {"text": "1"}, "timeoutMs": 1, "position": {"x": 1, "y": 1}}), None, None, None).await.unwrap();
        let error = "toHaveValue: Timeout 1ms exceeded.\nExpected: \"1\"\nReceived: \"1\"";
        r.finish(s, &Err(Error::invalid(error))).await;
        r.stop(&json!({"status": "failed", "error": error})).await.unwrap();
        let (text, events) = dir.trace();
        assert_eq!(events[0]["test"]["title"], "t");
        assert_eq!(events[1]["params"], json!({"expected": {"text": "[redacted]"}, "timeoutMs": 1, "position": {"x": 1, "y": 1}}));
        let clean = error.replace("\"1\"", "\"[redacted]\"");
        assert_eq!((&events[2]["error"]["message"], &events.last().unwrap()["error"]), (&json!(clean), &json!(clean)));
        assert!(!text.contains("\\\"1\\\""), "{text}");
    }

    #[tokio::test]
    async fn events_that_were_lost_make_a_trace_incomplete() {
        let dir = Dir::new("lost");
        let r = dir.start();
        r.lost(7);
        r.stop(&json!({"status": "passed"})).await.unwrap();
        let (text, events) = dir.trace();
        assert_eq!(events.last().unwrap()["lost"], 7);
        let problems = check(text.as_bytes()).problems;
        assert!(problems.len() == 1 && problems[0].contains("up to 7 events"), "{problems:?}");
    }

    #[tokio::test]
    async fn events_that_are_not_read_at_the_end_count_as_lost() {
        let dir = Dir::new("behind");
        let r = dir.start();
        let (slow, done) = (Arc::new(Progress::new(1, 5)), Arc::new(Progress::new(5, 5)));
        r.follow(slow.clone());
        r.follow(done.clone());
        r.follow(Arc::new(Progress::new(1, 9)));
        r.stop(&json!({"status": "passed"})).await.unwrap();
        assert_eq!(dir.trace().1.last().unwrap()["lost"], 4, "a page that is gone is not waited for");
    }

    #[tokio::test]
    async fn no_field_line_or_file_grows_without_end() {
        let dir = Dir::new("size");
        let r = dir.start();
        let long = "x".repeat(600_000);
        r.begin("expect.toHaveText", &json!({"expected": [long, long], "name": long}), None, None, None).await;
        r.begin("request.fetch", &json!({"url": format!("http://x.test/{long}")}), None, None, None).await;
        r.attach(&json!({"name": long, "contentType": long, "omitted": long})).unwrap();
        for _ in 0..6 {
            r.attach(&json!({"name": "big", "contentType": "text/plain", "base64": STANDARD.encode("y".repeat(MAX_ATTACHMENT))})).unwrap();
        }
        r.page_event("p1", &event("Network.requestWillBeSent", json!({"requestId": "1", "request": {"method": "GET", "url": format!("http://x.test/?q={long}")}})), None);
        says(&r, &long);
        r.stop(&json!({"status": "failed", "error": long})).await.unwrap();
        let (text, events) = dir.trace();
        for e in &events {
            assert!(e["name"] == "big" || e.to_string().len() < 25_000, "{} bytes: {}", e.to_string().len(), &e.to_string()[..200]);
        }
        assert_eq!(events.iter().filter(|e| e["name"] == "big" && e["omitted"].is_string()).count(), 2);
        assert!(text.len() < 32 * 1024 * 1024);
    }

    #[tokio::test]
    async fn a_page_that_says_too_much_does_not_push_out_the_test_or_take_its_time() {
        let dir = Dir::new("loud");
        let r = dir.start();
        for n in 0..150 {
            r.page_event("p1", &sent(&format!("c{n}=LEAK{n}{}", "v".repeat(200))), None);
        }
        for n in 0..12_000 {
            says(&r, &format!("LEAK{}{} {}", n % 150, "v".repeat(200), "\u{1}w ".repeat(1_500)));
        }
        let s = r.begin("locator.click", &json!({}), None, None, None).await.unwrap();
        r.finish(s, &Err(Error::invalid("it failed"))).await;
        let began = Instant::now();
        r.stop(&json!({"status": "failed", "error": "it failed"})).await.unwrap();
        assert!(began.elapsed() < Duration::from_secs(12), "{:?}", began.elapsed());
        let (text, events) = dir.trace();
        assert!(!text.contains("LEAK") && text.len() < 20 * 1024 * 1024, "{} bytes", text.len());
        assert_eq!(events.last().unwrap()["failingAction"], 1);
        assert!(events.last().unwrap()["dropped"].as_u64().unwrap() > 0);
        assert!(check(text.as_bytes()).problems.iter().any(|p| p.contains("over the limit")));
    }

    #[tokio::test]
    async fn check_refuses_an_edited_last_line_and_prints_no_control_codes() {
        let dir = Dir::new("check");
        let r = dir.start();
        r.stop(&json!({"status": "passed"})).await.unwrap();
        let text = dir.trace().0;
        for (from, to) in [("\"lines\":", "\"lines\": "), ("\"status\":\"passed\"", "\"status\":\"failed\",\"status\":\"passed\""), ("}\n", "}\r\n")] {
            let at = text.rfind(from).unwrap();
            let edited = format!("{}{to}{}", &text[..at], &text[at + from.len()..]);
            assert!(!check(edited.as_bytes()).problems.is_empty(), "{to:?} was accepted");
        }
        let bad = "\u{9b}31m\u{1b}[2J\u{202e}";
        let forged = [
            json!({"type": "trace", "format": FORMAT, "version": VERSION, "attempt": bad, "mode": bad, "test": {"file": bad, "title": bad, "project": bad}}),
            json!({"type": "begin", "action": bad, "at": bad, "method": bad, "target": bad}),
            json!({"type": "begin", "action": 1, "at": bad, "method": bad}),
            json!({"type": "end", "action": 1, "ok": true, "durationMs": bad}),
            json!({"type": "request", "at": bad, "method": bad, "url": bad, "status": bad}),
            json!({"type": "console", "at": bad, "level": bad, "text": bad}),
            json!({"type": "end-of-trace", "status": bad, "durationMs": bad, "dropped": bad}),
        ];
        let got = check(forged.map(|l| format!("{l}\n")).concat().as_bytes());
        let said = format!("{}\n{}", got.summary, got.problems.join("\n"));
        assert!(said.contains("Actions: 2") && !said.contains(['\u{9b}', '\u{1b}', '\u{202e}']), "{said:?}");
        assert!(check(json!({"format": FORMAT, "version": bad}).to_string().as_bytes()).problems.iter().all(|p| !p.contains(['\u{9b}', '\u{1b}', '\u{202e}'])));
    }

    #[test]
    fn a_character_key_is_not_named() {
        assert_eq!(shown_params("page.press", &json!({"key": "Shift+K"}))["key"], "(a character)");
        assert_eq!(shown_params("page.press", &json!({"key": "Control+k"}))["key"], "Control+k");
        assert_eq!(shown_params("page.press", &json!({"key": "Enter"}))["key"], "Enter");
        assert_eq!(typed_text("page.press", &json!({"key": "+"})), Some("+"));
    }
}
