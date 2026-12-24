//! What must not reach a trace, and the pass that takes it out. Secrets are only collected while a test runs; texts
//! are cleaned at its end, when all of them are known. A text that cannot be cleaned is left out, never written as is.

use std::cell::Cell;
use std::collections::{BTreeSet, HashMap};
use std::sync::OnceLock;
use std::time::Instant;

use aho_corasick::AhoCorasick;
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use periscope_http::address::redact_url;
use regex::{Captures, Regex};
use serde_json::{Map, Value};

pub(crate) const MARK: &str = "[redacted]";
const NO_TIME: &str = "[left out: there was no time to clean it]";
const TOO_MANY: &str = "[left out: there were too many secret values to hide]";
/// A shorter value could be a part of any word. It is hidden where it is a word of its own, a cookie's only together
/// with its name.
const MIN_SENT: usize = 6;
/// So many characters of typed text are taken for its beginning, as a page logs it while it grows.
const BEGINNING: usize = 4;
/// Headers that say nothing secret. The value of any other one is hidden: a service may name its token as it likes.
const HARMLESS: &[&str] = &[
    ":authority", ":method", ":protocol", ":scheme", ":status", "accept", "accept-ch", "accept-charset", "accept-encoding", "accept-language", "accept-patch",
    "accept-post", "accept-ranges", "access-control-allow-credentials", "access-control-allow-headers", "access-control-allow-methods",
    "access-control-allow-origin", "access-control-allow-private-network", "access-control-expose-headers", "access-control-max-age",
    "access-control-request-headers", "access-control-request-method", "access-control-request-private-network", "age", "allow", "alt-svc", "alt-used",
    "cache-control", "cf-cache-status", "cf-ray", "clear-site-data", "connection", "content-disposition", "content-encoding", "content-language",
    "content-length", "content-range", "content-security-policy", "content-security-policy-report-only", "content-type", "cross-origin-embedder-policy",
    "cross-origin-embedder-policy-report-only", "cross-origin-opener-policy", "cross-origin-opener-policy-report-only", "cross-origin-resource-policy", "date",
    "dnt", "document-policy", "etag", "expect", "expires", "host", "if-match", "if-modified-since", "if-none-match", "if-range", "if-unmodified-since",
    "keep-alive", "last-modified", "max-forwards", "nel", "origin", "origin-agent-cluster", "permissions-policy", "pragma", "priority", "proxy-connection",
    "purpose", "range", "referrer-policy", "report-to", "reporting-endpoints", "retry-after", "save-data", "sec-ch-prefers-color-scheme",
    "sec-ch-prefers-reduced-motion", "sec-ch-ua", "sec-ch-ua-arch", "sec-ch-ua-bitness", "sec-ch-ua-full-version", "sec-ch-ua-full-version-list",
    "sec-ch-ua-mobile", "sec-ch-ua-model", "sec-ch-ua-platform", "sec-ch-ua-platform-version", "sec-fetch-dest", "sec-fetch-mode", "sec-fetch-site",
    "sec-fetch-storage-access", "sec-fetch-user", "sec-gpc", "sec-purpose", "sec-websocket-accept", "sec-websocket-extensions", "sec-websocket-key",
    "sec-websocket-version", "server", "server-timing", "service-worker-allowed", "service-worker-navigation-preload", "sourcemap", "strict-transport-security",
    "te", "timing-allow-origin", "traceparent", "trailer", "transfer-encoding", "upgrade", "upgrade-insecure-requests", "user-agent", "vary", "via", "warning",
    "x-cache", "x-cache-hits", "x-content-type-options", "x-dns-prefetch-control", "x-download-options", "x-frame-options",
    "x-permitted-cross-domain-policies", "x-powered-by", "x-request-id", "x-requested-with", "x-robots-tag", "x-served-by", "x-ua-compatible",
    "x-xss-protection",
];
/// Headers that hold an address. What is secret in it is hidden, not the whole.
const ADDRESSES: &[&str] = &[":path", "content-location", "location", "referer", "sec-websocket-location", "x-sourcemap"];
/// So much of a text is kept until it is cleaned.
pub(crate) const MAX_RAW: usize = 64 * 1024;
/// So much of a long secret is looked for. What follows it is compared from there.
const HEAD: usize = 64;
const MAX_VALUES: usize = 5_000;
const MAX_BYTES: usize = 1024 * 1024;
const MAX_FORMS: usize = 4 * 1024 * 1024;

/// Who gave a value. A page can make up as many as it likes, and must not crowd out what the test itself sent.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum From {
    Test,
    Page,
}

#[derive(Default)]
struct Known {
    values: BTreeSet<String>,
    bytes: usize,
    full: bool,
}

impl Known {
    fn add(&mut self, value: &str) {
        if value.is_empty() || self.values.contains(value) {
            return;
        }
        if self.values.len() >= MAX_VALUES || self.bytes + value.len() > MAX_BYTES {
            self.full = true;
            return;
        }
        self.bytes += value.len();
        self.values.insert(value.to_string());
    }
}

/// Values that must not reach the file.
#[derive(Default)]
pub(crate) struct Secrets {
    /// Typed into a password field. The page can log one while it grows, so its beginnings are hidden too.
    typed: Known,
    /// Found in a password field, whoever put it there.
    held: Known,
    /// From cookies, credential headers, and named like a credential in an address, a JSON body or the page's storage.
    test: Known,
    page: Known,
    /// Typed by a call whose field is not known yet.
    unsure: HashMap<u64, String>,
    /// Characters pressed one by one into a password field, by page.
    keys: HashMap<String, String>,
}

/// Whether a value looks like a credential by its name or its shape, by the rule for addresses.
fn looks_secret(name: &str, value: &str) -> bool {
    let pair = url::form_urlencoded::Serializer::new(String::new()).append_pair(name, value).finish();
    !redact_url(&format!("http://x/?{pair}")).ends_with(&pair)
}

impl Secrets {
    fn sent(&mut self, from: From) -> &mut Known {
        match from {
            From::Test => &mut self.test,
            From::Page => &mut self.page,
        }
    }

    pub(crate) fn learn_header(&mut self, from: From, name: &str, value: &str) {
        match name.to_ascii_lowercase().as_str() {
            "authorization" | "proxy-authorization" => {
                self.sent(from).add(value);
                if let Some((scheme, token)) = value.split_once(' ') {
                    self.sent(from).add(token.trim());
                    let pair = STANDARD.decode(token.trim()).ok().filter(|_| scheme.eq_ignore_ascii_case("basic")).and_then(|b| String::from_utf8(b).ok());
                    if let Some((_, password)) = pair.as_deref().and_then(|p| p.split_once(':')) {
                        self.sent(from).add(password);
                    }
                }
            }
            "cookie" => value.split(';').for_each(|c| self.learn_cookie(from, c)),
            // Several arrive as one value with a line each.
            "set-cookie" => value.lines().for_each(|c| self.learn_cookie(from, c.split(';').next().unwrap_or(""))),
            name if HARMLESS.contains(&name) => {}
            name if ADDRESSES.contains(&name) => value.lines().for_each(|v| self.learn_url(from, v)),
            // Several arrive as one value with a line each.
            _ => value.lines().for_each(|v| self.learn_whole(from, name, v.trim())),
        }
    }

    /// The value of a header nobody knows, and the parts that may stand without the rest.
    fn learn_whole(&mut self, from: From, name: &str, value: &str) {
        if value.chars().count() < MIN_SENT {
            if !value.is_empty() {
                ["", " "].iter().for_each(|gap| self.sent(from).add(&format!("{name}:{gap}{value}")));
            }
            return;
        }
        self.sent(from).add(value);
        self.learn_named(from, name, value);
        for part in value.split([',', ';', ' ']).map(str::trim).filter(|p| p.len() < value.len()) {
            let part = part.split_once('=').map(|(_, v)| v).filter(|v| !v.trim_matches('=').is_empty()).unwrap_or(part).trim_matches('"');
            if part.chars().count() >= MIN_SENT && !part.eq_ignore_ascii_case("bearer") {
                self.sent(from).add(part);
            }
        }
    }

    pub(crate) fn learn_cookie(&mut self, from: From, pair: &str) {
        let pair = pair.trim();
        let value = pair.split_once('=').map(|(_, v)| v).unwrap_or(pair).trim_matches('"');
        if !value.is_empty() {
            self.sent(from).add(if value.chars().count() >= MIN_SENT { value } else { pair });
        }
    }

    /// Headers as an object, or as a list of pairs.
    pub(crate) fn learn_headers(&mut self, from: From, headers: &Value) {
        for (k, v) in headers.as_object().into_iter().flatten() {
            self.learn_header(from, k, v.as_str().unwrap_or(""));
        }
        for pair in headers.as_array().into_iter().flatten() {
            let of = |i: usize, key: &str| pair.get(i).or(pair.get(key)).and_then(Value::as_str).unwrap_or("").to_string();
            self.learn_header(from, &of(0, "name"), &of(1, "value"));
        }
    }

    /// Cookies as `{name, value}`.
    pub(crate) fn learn_cookies(&mut self, from: From, cookies: &Value) {
        for c in cookies.as_array().into_iter().flatten() {
            self.learn_cookie(from, &format!("{}={}", c["name"].as_str().unwrap_or(""), c["value"].as_str().unwrap_or("")));
        }
    }

    /// `{cookies, origins: [{localStorage}]}`, with entries as pairs or as `{name, value}`.
    pub(crate) fn learn_state(&mut self, from: From, state: &Value) {
        self.learn_cookies(from, &state["cookies"]);
        for entry in state["origins"].as_array().into_iter().flatten().flat_map(|o| o["localStorage"].as_array().into_iter().flatten()) {
            let of = |i: usize, key: &str| entry.get(i).or(entry.get(key)).and_then(Value::as_str).unwrap_or("");
            self.learn_named(from, of(0, "name"), of(1, "value"));
        }
    }

    /// A named value, and what is named inside it when it is JSON.
    pub(crate) fn learn_named(&mut self, from: From, name: &str, value: &str) {
        if value.starts_with(['{', '[']) {
            if let Ok(inside) = serde_json::from_str::<Value>(value) {
                return self.learn_json(from, name, &inside);
            }
        }
        if value.chars().count() >= MIN_SENT && looks_secret(name, value) {
            self.sent(from).add(value);
        }
    }

    pub(crate) fn learn_json(&mut self, from: From, name: &str, v: &Value) {
        match v {
            Value::String(s) => self.learn_named(from, name, s),
            Value::Number(n) => self.learn_named(from, name, &n.to_string()),
            Value::Array(a) => a.iter().for_each(|v| self.learn_json(from, name, v)),
            Value::Object(o) => o.iter().for_each(|(k, v)| self.learn_json(from, k, v)),
            _ => {}
        }
    }

    pub(crate) fn learn_url(&mut self, from: From, url: &str) {
        // The address in a header may have no origin.
        let Ok(u) = url::Url::parse(raw_cut(url)).or_else(|_| url::Url::parse("http://x/").and_then(|x| x.join(raw_cut(url)))) else { return };
        if let Some(password) = u.password() {
            let plain = unescaped(password);
            self.sent(from).add(&plain);
        }
        for (name, value) in u.query_pairs().take(100) {
            self.learn_part(from, &name, &value);
        }
        // `#access_token=...`, `#/route?token=...`, or a token and nothing else.
        let fragment = u.fragment().unwrap_or("");
        for pairs in fragment.split('?') {
            for (name, value) in url::form_urlencoded::parse(pairs.as_bytes()).take(100) {
                match value.is_empty() {
                    true => self.learn_named(from, "", &name),
                    false => self.learn_part(from, &name, &value),
                }
            }
        }
    }

    /// A value in an address. It can be an address too.
    fn learn_part(&mut self, from: From, name: &str, value: &str) {
        self.learn_named(from, name, value);
        if value.starts_with("http://") || value.starts_with("https://") {
            self.learn_url(from, value);
        }
    }

    /// The value of a password field that the test reads or expects.
    pub(crate) fn learn_typed(&mut self, value: &str) {
        self.typed.add(value);
    }

    pub(crate) fn learn_held(&mut self, value: &str) {
        self.held.add(value);
    }

    /// Text typed by an action whose field is not known yet.
    pub(crate) fn typing(&mut self, action: u64, text: &str) {
        self.unsure.insert(action, text.to_string());
    }

    /// The field of an action is known now.
    pub(crate) fn typed(&mut self, action: u64, page: &str, text: &str, secret: bool) {
        self.unsure.remove(&action);
        if secret && text.chars().count() == 1 {
            self.keys.entry(page.to_string()).or_default().push_str(text);
        } else if secret {
            self.typed.add(text);
        } else if let Some(done) = self.keys.remove(page) {
            // What was pressed before went to another field: keep it, and start over.
            self.typed.add(&done);
        }
    }

    pub(crate) fn cleaner(&self) -> Cleaner {
        let mut typed: BTreeSet<&str> = self.typed.values.iter().map(String::as_str).collect();
        typed.extend(self.unsure.values().chain(self.keys.values()).map(String::as_str));

        let mut forms = Forms::default();
        typed.iter().for_each(|s| forms.add(s, true));
        self.held.values.iter().for_each(|s| forms.add(s, false));
        self.test.values.iter().for_each(|s| forms.add(s, false));
        let blind = self.typed.full || self.test.full || forms.bytes > MAX_FORMS;
        if blind {
            forms = Forms::default();
        }
        let own = forms.bytes;
        let mut with_page = forms.clone();
        self.page.values.iter().for_each(|s| with_page.add(s, false));
        let blind_page = blind || self.page.full || self.held.full || with_page.bytes - own > MAX_FORMS;
        let forms = if with_page.bytes - own > MAX_FORMS { forms } else { with_page };
        let firsts = typed.iter().flat_map(|s| (1..MIN_SENT).filter_map(move |n| s.char_indices().nth(n).map(|(at, _)| s[..at].to_string()))).collect();
        let search = (!forms.heads.is_empty()).then(|| AhoCorasick::new(&forms.heads));
        let tiny = (!forms.tiny.is_empty()).then(|| AhoCorasick::new(&forms.tiny));
        let broken = matches!(search, Some(Err(_))) || matches!(tiny, Some(Err(_)));
        Cleaner { search: search.and_then(|s| s.ok()), full: forms.full, tiny: tiny.and_then(|s| s.ok()), firsts, blind: blind || broken, blind_page: blind_page || broken, until: Cell::new(None), left_out: Cell::new(0) }
    }
}

/// How much of a value must be there to hide it.
#[derive(Clone, Copy, PartialEq)]
enum Shape {
    /// All of it, or of a very long one its beginning.
    Whole,
    /// A beginning is enough when a word ends with it.
    Growing,
    /// All of it, as a word of its own.
    Word,
}

/// Every way a secret may be written, by how it begins.
#[derive(Default, Clone)]
struct Forms {
    heads: Vec<String>,
    /// What each head may go on to.
    full: Vec<Vec<(String, Shape)>>,
    /// One character, or a few that are no letters: hidden only where a value stands.
    tiny: BTreeSet<String>,
    at: HashMap<String, usize>,
    bytes: usize,
}

impl Forms {
    fn add(&mut self, secret: &str, grows: bool) {
        let length = secret.chars().count();
        if length == 1 || length < MIN_SENT && !secret.contains(char::is_alphanumeric) {
            return self.tiny.extend(spellings(secret));
        }
        let shape = if length < MIN_SENT { Shape::Word } else if grows { Shape::Growing } else { Shape::Whole };
        for form in spellings(secret) {
            let mut end = if shape == Shape::Growing { form.char_indices().nth(BEGINNING).map_or(form.len(), |(at, _)| at) } else { form.len().min(HEAD) };
            while !form.is_char_boundary(end) {
                end -= 1;
            }
            self.bytes += form.len();
            let at = *self.at.entry(form[..end].to_string()).or_insert_with(|| {
                self.heads.push(form[..end].to_string());
                self.full.push(Vec::new());
                self.heads.len() - 1
            });
            self.full[at].push((form, shape));
        }
    }
}

fn spellings(secret: &str) -> BTreeSet<String> {
    let inside = |quoted: String| quoted[1..quoted.len() - 1].to_string();
    let form: String = url::form_urlencoded::byte_serialize(secret.as_bytes()).collect();
    let percent = form.replace('+', "%20");
    let component = [("%21", "!"), ("%27", "'"), ("%28", "("), ("%29", ")"), ("%7E", "~")].iter().fold(percent.clone(), |s, (a, b)| s.replace(a, b));
    let html = secret.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    let mut all = BTreeSet::from([secret.to_string(), inside(Value::from(secret).to_string()), inside(format!("{secret:?}")), html.replace('"', "&quot;"), html]);
    for encoded in [form, percent, component] {
        static ESCAPE: OnceLock<Regex> = OnceLock::new();
        let escape = ESCAPE.get_or_init(|| Regex::new("%[0-9A-F]{2}").unwrap());
        all.insert(escape.replace_all(&encoded, |c: &Captures| c[0].to_ascii_lowercase()).into_owned());
        all.insert(encoded);
    }
    all
}

/// Whether no word goes on before `start` or after `end`.
fn is_word(text: &str, start: usize, end: usize) -> (bool, bool) {
    let letter = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
    let end = boundary(text, end);
    let found = &text[start..end];
    let before = &text[..start];
    // The letter before may end an escape (`\n`, `%20`, `\u00e9`) or a colour.
    static ESCAPED: OnceLock<Regex> = OnceLock::new();
    let escaped = ESCAPED.get_or_init(|| Regex::new(r"(?:\\[a-z]|\\u[0-9a-fA-F]{4}|%[0-9a-fA-F]{2}|\x1b\[[0-9;]*m)$").unwrap());
    let begins = !letter(found.chars().next()) || !letter(before.chars().next_back()) || escaped.is_match(&before[boundary(before, start.saturating_sub(16))..]);
    (begins, !letter(found.chars().next_back()) || !letter(text[end..].chars().next()))
}

/// Whether what is at `start..end` is all of a value: all of the text or its last word, in quotes, or after `=` or `: `.
fn is_value(text: &str, start: usize, end: usize) -> bool {
    let (before, after) = (&text[..start], &text[end..]);
    let (last, next) = (before.chars().next_back(), after.chars().next());
    if after.trim().is_empty() {
        return is_word(text, start, end).0;
    }
    match last {
        Some(q @ ('"' | '\'' | '`' | '/')) => next == Some(q) || next == Some('\\'),
        Some('=') => next.is_some_and(|c| c.is_whitespace() || ",;&)]}>".contains(c)),
        Some(' ') if before.ends_with(": ") => next.is_some_and(|c| "\r\n,;&)]}>".contains(c)),
        _ => false,
    }
}

/// Takes the secrets out of texts, until its time is up.
pub(crate) struct Cleaner {
    search: Option<AhoCorasick>,
    full: Vec<Vec<(String, Shape)>>,
    tiny: Option<AhoCorasick>,
    /// The first letters of typed texts.
    firsts: BTreeSet<String>,
    blind: bool,
    blind_page: bool,
    until: Cell<Option<Instant>>,
    left_out: Cell<u64>,
}

impl Cleaner {
    pub(crate) fn until(&self, deadline: Instant) {
        self.until.set(Some(deadline));
    }

    pub(crate) fn left_out(&self) -> u64 {
        self.left_out.get()
    }

    fn late(&self) -> bool {
        self.until.get().is_some_and(|t| Instant::now() >= t)
    }

    fn hide(&self, text: &str, page: bool) -> Option<String> {
        let mut pieces = Vec::new();
        for piece in text.split(MARK) {
            pieces.push(self.hide_piece(piece)?);
        }
        // A page's last word that is the first letters of typed text is most likely the field's value while it grows.
        if let Some(last) = pieces.last_mut().filter(|_| page) {
            let tail = last.char_indices().rev().take(MIN_SENT - 1).map(|(at, _)| at).filter(|at| self.firsts.contains(&last[*at..]) && !last[..*at].ends_with(char::is_alphanumeric)).last();
            if let Some(at) = tail {
                last.truncate(at);
                last.push_str(MARK);
            }
        }
        Some(self.hide_tiny(pieces.join(MARK)))
    }

    fn hide_tiny(&self, text: String) -> String {
        let Some(tiny) = &self.tiny else { return text };
        let (mut out, mut kept) = (String::new(), 0);
        for m in tiny.find_overlapping_iter(&text) {
            if m.start() >= kept && is_value(&text, m.start(), m.end()) {
                out.push_str(&text[kept..m.start()]);
                out.push_str(MARK);
                kept = m.end();
            }
        }
        out.push_str(&text[kept..]);
        out
    }

    fn hide_piece(&self, text: &str) -> Option<String> {
        let Some(search) = &self.search else { return Some(text.to_string()) };
        // How far a secret that begins here goes.
        let mut far: Vec<u32> = Vec::new();
        let mut work = 0usize;
        for m in search.find_overlapping_iter(text) {
            if far.is_empty() {
                far = vec![0; text.len()];
            }
            let rest = &text.as_bytes()[m.start()..];
            for (form, shape) in &self.full[m.pattern().as_usize()] {
                let same = m.len() + form.as_bytes()[m.len()..].iter().zip(&rest[m.len()..]).take_while(|(a, b)| a == b).count();
                work += 64 + same - m.len();
                let hides = match shape {
                    Shape::Whole => true,
                    Shape::Growing => same == form.len() || same >= HEAD || is_word(text, m.start(), m.start() + same) == (true, true),
                    Shape::Word => is_word(text, m.start(), m.end()) == (true, true),
                };
                if hides {
                    far[m.start()] = far[m.start()].max((m.start() + same) as u32);
                }
            }
            if work > 1 << 18 {
                work = 0;
                if self.late() {
                    return None;
                }
            }
        }
        if far.is_empty() {
            return Some(text.to_string());
        }
        let (mut out, mut kept, mut at) = (String::with_capacity(text.len()), 0, 0);
        while at < text.len() {
            if far[at] == 0 {
                at += 1;
                continue;
            }
            out.push_str(&text[kept..at]);
            out.push_str(MARK);
            let mut end = far[at] as usize;
            while at < end {
                end = end.max(far[at] as usize);
                at += 1;
            }
            // Only a beginning can end inside a character.
            while !text.is_char_boundary(at) {
                at += 1;
            }
            kept = at;
        }
        out.push_str(&text[kept..]);
        Some(out)
    }

    /// The text without its secrets, and at most so many characters of it.
    pub(crate) fn text(&self, text: &str, page: bool, address: bool, most: usize) -> String {
        let left_out = |why: &str| {
            self.left_out.set(self.left_out.get() + 1);
            why.to_string()
        };
        if text.is_empty() {
            return String::new();
        }
        if self.blind || page && self.blind_page {
            return left_out(TOO_MANY);
        }
        if self.late() {
            return left_out(NO_TIME);
        }
        // A text that was cut may end in the beginning of a secret.
        let was_cut = most != usize::MAX && text.len() > MAX_RAW - 4;
        let whole = if was_cut { &text[..boundary(text, text.len() - HEAD)] } else { text };
        let shown = if address { shown_url(whole) } else { whole.to_string() };
        let Some(out) = self.hide(&shown, page).and_then(|t| self.hide(&redact_text(&t), page)) else { return left_out(NO_TIME) };
        match out.char_indices().nth(most) {
            Some((at, _)) if !was_cut => format!("{}... ({} characters)", &out[..at], out.chars().count()),
            Some((at, _)) => format!("{}... (cut)", &out[..at]),
            None if was_cut => format!("{out}... (cut)"),
            None => out,
        }
    }

    /// Cleans whatever a call was given: names and numbers can be secrets too.
    pub(crate) fn any(&self, v: Value, page: bool, most: usize) -> Value {
        match v {
            Value::String(s) => Value::String(self.text(&s, page, false, most)),
            Value::Number(n) => {
                let (plain, clean) = (n.to_string(), self.text(&n.to_string(), page, false, most));
                if plain == clean { Value::Number(n) } else { Value::String(clean) }
            }
            Value::Array(a) => Value::Array(a.into_iter().map(|v| self.any(v, page, most)).collect()),
            Value::Object(o) => Value::Object(o.into_iter().map(|(k, v)| (self.text(&k, page, false, most), self.any(v, page, most))).collect::<Map<_, _>>()),
            other => other,
        }
    }

    /// Whether bytes that are no text hold a secret, or may.
    pub(crate) fn found_in(&self, bytes: &[u8]) -> bool {
        if self.blind || self.blind_page || self.late() {
            return true;
        }
        let Some(search) = &self.search else { return false };
        search.find_overlapping_iter(bytes).any(|m| self.full[m.pattern().as_usize()].iter().any(|(form, shape)| {
            let letter = |at: Option<usize>| at.and_then(|at| bytes.get(at)).is_some_and(u8::is_ascii_alphanumeric);
            bytes[m.start()..].starts_with(form.as_bytes()) && (*shape != Shape::Word || !letter(m.start().checked_sub(1)) && !letter(Some(m.end())))
        }))
    }
}

fn boundary(text: &str, mut at: usize) -> usize {
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    at
}

/// The beginning of a text that is kept until it is cleaned.
pub(crate) fn raw_cut(text: &str) -> &str {
    if text.len() <= MAX_RAW { text } else { &text[..boundary(text, MAX_RAW)] }
}

fn unescaped(text: &str) -> String {
    let pair = format!("x={}", text.replace('+', "%2B").replace('&', "%26"));
    let value = url::form_urlencoded::parse(pair.as_bytes()).next().map(|(_, v)| v.into_owned());
    value.unwrap_or_default()
}

fn shown_url(url: &str) -> String {
    match url.strip_prefix("data:") {
        Some(rest) => format!("data:{}", rest.split([',', ';']).next().unwrap_or("")),
        None => redact_url(url),
    }
}

/// Free text with every address in it redacted, every credential header or query value removed, and no user's name in
/// a path.
fn redact_text(text: &str) -> String {
    static RULES: OnceLock<[Regex; 7]> = OnceLock::new();
    let [headers, bearers, slashed, urls, escaped, queries, homes] = RULES.get_or_init(|| {
        [
            r#"(?i)\b((?:proxy-)?authorization|(?:set-)?cookie)("?\s*:\s*)[^\r\n]+"#,
            r"(?i)\b(bearer|basic) [A-Za-z0-9+/._~=-]{8,}",
            // An address inside a JSON string: `https:\/\/`.
            r#"\b[A-Za-z][A-Za-z0-9+.-]*:\\/\\/[^\s"'<>`]+"#,
            r#"\b(?:[A-Za-z][A-Za-z0-9+.-]*://|data:[a-z]+/)[^\s"'<>`\\]+"#,
            r#"(?i)\b[a-z][a-z0-9+.-]*%(?:25)*3A%(?:25)*2F%(?:25)*2F[^\s"'<>`\\&]+"#,
            // An address without its origin, as in `/reset?token=...`.
            r#"(^|[\s"'(=])(/[^\s"'<>`\\?#]*[?#][^\s"'<>`\\]*)"#,
            r#"(^|[\s"'(=,\[<]|file://)(/(?:home|Users)/|[A-Za-z]:\\{1,2}Users\\{1,2})[^/\\\s"'():]+"#,
        ]
        .map(|r| Regex::new(r).unwrap())
    });
    let text = headers.replace_all(text, |c: &Captures| format!("{}{}{MARK}", &c[1], &c[2]));
    let text = bearers.replace_all(&text, |c: &Captures| format!("{} {MARK}", &c[1]));
    let text = slashed.replace_all(&text, |c: &Captures| shown_url(&c[0].replace("\\/", "/")));
    let text = urls.replace_all(&text, |c: &Captures| shown_url(&c[0]));
    let text = escaped.replace_all(&text, |c: &Captures| {
        let mut plain = c[0].to_string();
        for _ in 0..4 {
            if plain.contains("://") {
                return shown_url(&plain);
            }
            plain = unescaped(&plain);
        }
        MARK.to_string()
    });
    let text = queries.replace_all(&text, |c: &Captures| {
        let shown = redact_url(&format!("http://x{}", &c[2]));
        format!("{}{}", &c[1], shown.strip_prefix("http://x").unwrap_or(""))
    });
    homes.replace_all(&text, |c: &Captures| format!("{}{}[user]", &c[1], &c[2])).into_owned()
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use serde_json::json;

    use super::*;

    fn hide(s: &Secrets, text: &str) -> String {
        s.cleaner().hide(text, true).unwrap()
    }

    fn typed(text: &str) -> Secrets {
        let mut s = Secrets::default();
        s.typed(1, "p", text, true);
        s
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
    fn an_escaped_address_loses_its_token_too() {
        for text in [r#"{"u":"wss:\/\/x.test\/s?token=LEAKtoken1"}"#, "to https%3A%2F%2Fx.test%2Fs%3Ftoken%3DLEAKtoken1 now", "to https%253a%252f%252fx.test%252fs%253Ftoken%253DLEAKtoken1"] {
            let got = redact_text(text);
            assert!(!got.contains("LEAK") && got.contains("x.test"), "{got}");
        }
    }

    #[test]
    fn a_path_does_not_name_the_user() {
        let got = redact_text("at run (/home/ann/app/a.ts:3:9)\nat file:///Users/ann/b.ts:1:2\nat C:\\Users\\ann\\c.ts");
        assert!(!got.contains("ann") && got.contains("/home/[user]/app/a.ts:3:9") && got.contains("b.ts"), "{got}");
        assert_eq!(redact_text("https://a.test/home/page"), "https://a.test/home/page");
    }

    #[test]
    fn a_typed_secret_is_hidden_in_every_spelling_and_while_it_grows() {
        let mut s = typed("p\"ss w&rd1");
        for text in ["p\"ss w&rd1", "p\\\"ss w&rd1", "p%22ss+w%26rd1", "p%22ss%20w%26rd1", "p\"ss w&amp;rd1", "p\"ss w"] {
            assert_eq!(hide(&s, &format!("<{text}>")), format!("<{MARK}>"), "{text}");
        }
        assert_eq!(hide(&s, &hide(&s, "p\"ss w&rd1")), MARK);
        assert_eq!(hide(&s, "passes"), "passes");
        s.typing(2, "Qwerty");
        assert_eq!(hide(&s, "so far: Qw"), format!("so far: {MARK}"));
        assert_eq!(hide(&s, "so far: xQw, Qw or"), "so far: xQw, Qw or");
        assert_eq!(hide(&typed("пароль%3A"), "це пароль%3A і пар"), format!("це {MARK} і {MARK}"));
        assert_eq!(hide(&typed("a/b/cde"), "to a%2fb%2fcde."), format!("to {MARK}."));
    }

    #[test]
    fn a_very_short_secret_hides_values_and_not_letters() {
        for s in [typed("e"), { let mut s = Secrets::default(); s.learn_held("e"); s }] {
            let c = s.cleaner();
            let error = "expect(locator(\"#pin\")).toHaveValue: Timeout 200ms exceeded.\nExpected: \"e\"\nReceived: \"e\"\nsee e or /e/ or {\\\"p\\\":\\\"e\\\"} or p=e&x and the title";
            let clean = error.replace("\"e\"", "\"[redacted]\"").replace("/e/", "/[redacted]/").replace("\\\"e\\\"", "\\\"[redacted]\\\"").replace("p=e", "p=[redacted]");
            assert_eq!(c.text(error, false, false, 1_000), clean);
            for (text, shown) in [("e", MARK), ("the title", "the title"), ("typed e", "typed [redacted]"), ("Received: e\nthen", "Received: [redacted]\nthen")] {
                assert_eq!(c.text(text, false, false, 100), shown);
            }
        }
        // A few characters are hidden as a word of their own.
        let s = typed("4711");
        assert_eq!(hide(&s, "pin 4711, \\n4711 \u{1b}[31m4711\u{1b}[0m %204711 at 47110 x4711"), format!("pin {MARK}, \\n{MARK} \u{1b}[31m{MARK}\u{1b}[0m %20{MARK} at 47110 x4711"));
        assert!(s.cleaner().found_in(b"\xff4711\0") && !s.cleaner().found_in(b"\xff47110"));
        assert_eq!(hide(&typed("::"), "a::b and '::'"), format!("a::b and '{MARK}'"));
    }

    #[test]
    fn a_beginning_hides_no_part_of_another_word() {
        let mut s = typed("toHaveSecret9");
        s.learn_held("waitForSecret9");
        assert_eq!(hide(&s, "toHaveValue waitForValue waitFor"), "toHaveValue waitForValue waitFor");
        assert_eq!(hide(&s, "now \"toHaveSec\" or toHave."), format!("now \"{MARK}\" or {MARK}."));
        assert_eq!(s.cleaner().text("Plan t", false, false, 100), "Plan t", "only a page logs a field that grows");
    }

    #[test]
    fn a_header_is_learned_unless_its_name_is_harmless() {
        let mut s = Secrets::default();
        s.learn_headers(From::Page, &json!({
            "X-Auth-Token": "firstvalue", "x-session": "id=secondvalue; v=1", "Sec-WebSocket-Protocol": "chat, thirdvalue", "x-own": "Bearer fourthvalue",
            "x-pin": "4711", "Location": "/next?token=fifthvalue#access_token=sixthvalue", ":path": "/dashboard?api_key=seventhvalue",
            "Content-Type": "text/html", "server": "gunicorn", "x-request-id": "eighthvalue",
        }));
        for n in ["first", "second", "third", "fourth", "fifth", "sixth", "seventh"] {
            assert_eq!(hide(&s, &format!("<{n}value>")), format!("<{MARK}>"), "{n}");
        }
        let kept = "text/html gunicorn eighthvalue /dashboard 4711 Bearer x";
        assert_eq!(hide(&s, kept), kept);
        assert_eq!(hide(&s, "x-pin: 4711"), MARK);
    }

    #[test]
    fn a_token_in_a_fragment_is_learned() {
        let mut s = Secrets::default();
        s.learn_url(From::Page, "https://x.test/cb#access_token=firsttoken&state=1&tab=settings");
        s.learn_url(From::Page, "https://x.test/#/reset?token=secondtoken");
        s.learn_url(From::Page, "https://x.test/?next=https%3A%2F%2Fy.test%2F%23id_token%3Dthirdtoken");
        s.learn_url(From::Page, "https://x.test/#section");
        assert_eq!(hide(&s, "firsttoken secondtoken thirdtoken settings section"), format!("{MARK} {MARK} {MARK} settings section"));
    }

    #[test]
    fn a_field_looked_at_while_it_grew_hides_only_the_whole() {
        let mut s = Secrets::default();
        ["P", "Pl", "Plan", "Planted"].iter().for_each(|v| s.learn_held(v));
        assert_eq!(hide(&s, "A Plain Page, Planted"), format!("A Plain Page, {MARK}"));
    }

    #[test]
    fn cookies_and_credential_headers_are_learned() {
        let mut s = Secrets::default();
        s.learn_headers(From::Page, &json!({"Cookie": "sid=0123456789; n=1", "authorization": "Bearer tok-tok-tok", "accept": "text/html"}));
        s.learn_headers(From::Page, &json!([["Set-Cookie", "a=firstvalue; Path=/\nb=othervalue"]]));
        assert_eq!(hide(&s, "0123456789 tok-tok-tok n=1 firstvalue othervalue 1 Path text/html"), format!("{MARK} {MARK} {MARK} {MARK} {MARK} 1 Path text/html"));
        s.learn_headers(From::Test, &json!({"Authorization": "Basic YW5uOmh1bnRlcjIy", "X-Api-Key": "plainwords"}));
        assert_eq!(hide(&s, "hunter22 plainwords"), format!("{MARK} {MARK}"));
    }

    #[test]
    fn a_value_named_like_a_credential_is_learned_and_an_ordinary_one_is_not() {
        let mut s = Secrets::default();
        s.learn_named(From::Test, "answer", r#"{"user":{"name":"Annabel","access_token":"plainwords"},"theme":"midnight"}"#);
        s.learn_url(From::Page, "https://x.test/?token=otherwords&tab=settings");
        s.learn_state(From::Test, &json!({"cookies": [{"name": "a", "value": "cookieval"}], "origins": [{"localStorage": [["jwt_token", "storedval"]]}]}));
        assert_eq!(hide(&s, "Annabel plainwords midnight otherwords settings cookieval storedval"), format!("Annabel {MARK} midnight {MARK} settings {MARK} {MARK}"));
    }

    #[test]
    fn secrets_that_overlap_or_run_long_leave_no_rest() {
        let mut s = Secrets::default();
        let long = "0123456789abcdef".repeat(300);
        s.learn_cookie(From::Page, "a=abcdefgh");
        s.learn_cookie(From::Page, "b=efghijkl");
        s.learn_cookie(From::Page, &format!("c=x{long}"));
        assert_eq!(hide(&s, "<abcdefghijkl>"), format!("<{MARK}>"));
        assert_eq!(hide(&s, &format!("<x{long}>")), format!("<{MARK}>"));
    }

    #[test]
    fn a_text_is_cleaned_before_it_is_cut() {
        let mut s = Secrets::default();
        s.learn_cookie(From::Page, "a=LEAKcutcookie");
        let c = s.cleaner();
        for before in 9_980..10_010 {
            let got = c.text(&format!("{}LEAKcutcookie", "x".repeat(before)), true, false, 10_000);
            assert!(!got.contains("LEAK"), "{before}");
        }
        // The same when the text was already cut on its way in.
        for before in MAX_RAW - 15..MAX_RAW + 2 {
            let raw = format!("{}LEAKcutcookie and more", " ".repeat(before));
            let got = c.text(raw_cut(&raw), true, false, MAX_RAW * 2);
            assert!(!got.contains("LEA") && got.ends_with("(cut)"), "{before}");
        }
    }

    #[test]
    fn what_cannot_be_cleaned_is_left_out() {
        let mut s = Secrets::default();
        s.learn_cookie(From::Test, "a=testcookie");
        (0..=MAX_VALUES).for_each(|n| s.learn_cookie(From::Page, &format!("a=pagecookie{n}")));
        let c = s.cleaner();
        assert_eq!(c.text("pagecookie9999", true, false, 100), TOO_MANY);
        assert_eq!(c.text("a testcookie", false, false, 100), format!("a {MARK}"), "the test's own text is still there");
        (0..=MAX_VALUES).for_each(|n| s.learn_cookie(From::Test, &format!("a=owncookie{n}")));
        assert_eq!(s.cleaner().text("a", false, false, 100), TOO_MANY);

        // Every position of the text begins thousands of matches.
        let mut s = Secrets::default();
        (6..1200).for_each(|n| s.learn_cookie(From::Page, &format!("a={}", "a".repeat(n))));
        let c = s.cleaner();
        assert_eq!(c.text("b", true, false, 100), "b");
        let began = Instant::now();
        c.until(began + Duration::from_millis(200));
        for _ in 0..200 {
            c.text(&"a".repeat(MAX_RAW - 10), true, false, 100);
        }
        assert!(began.elapsed() < Duration::from_secs(3), "{:?}", began.elapsed());
        assert!(c.left_out() > 0);
        assert!(c.found_in(b"anything"), "late: it may hold one");
    }

    #[test]
    fn keys_and_numbers_are_cleaned() {
        let c = typed("4711").cleaner();
        assert_eq!(c.any(json!({"4711": [4711, 5, {"type": "4711"}]}), false, 100), json!({MARK: [MARK, 5, {"type": MARK}]}));
    }
}
