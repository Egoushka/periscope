//! The request kernel: one typed `Request -> Resource` boundary for HTTP, sharing the control
//! plane's network guard, session policy and cookie jar. Every transport (fetch, browser, tests)
//! can build on this instead of each keeping its own fetch path.
use std::collections::{BTreeMap, HashMap};
use std::net::SocketAddr;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use hickory_resolver::TokioResolver;
use periscope_driver::Cookie;
use reqwest::header::{
    CACHE_CONTROL, CONTENT_TYPE, ETAG, LAST_MODIFIED, LINK, LOCATION, SET_COOKIE, VARY,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use url::Url;

use periscope_net::guard::{NetGuard, NetPolicy, resolve_checked, system_resolver};

use crate::address::{origin_path, redact_url};
use crate::html::{Item, parse_html, wrap_untrusted};
use crate::util;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Policy {
    Read,
    Act,
}

/// A page after navigation, script execution and a bounded network-idle wait.
#[derive(Debug, Clone, Default)]
pub struct RenderedPage {
    /// Final URL after redirects, as the browser reports it.
    pub url: String,
    pub status: u16,
    pub content_type: Option<String>,
    /// Serialized rendered DOM (`documentElement.outerHTML`).
    pub html: String,
    /// Response headers as name/value pairs (lower-case names from the driver).
    pub headers: Vec<(String, String)>,
}

/// What a request may do at the network boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    #[default]
    Http,
    Auto,
    Render,
}

impl std::str::FromStr for Mode {
    type Err = RequestError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "http" => Ok(Mode::Http),
            "auto" => Ok(Mode::Auto),
            "render" => Ok(Mode::Render),
            other => Err(RequestError::InvalidMode(other.to_string())),
        }
    }
}

/// Named extraction shape. The default picks the smallest useful representation for the resource kind.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Extract {
    #[default]
    Auto,
    Text,
    Html,
    Json,
    Links,
    Feed,
    Select(String),
    /// Internal: raw bounded body, used by discovery/search adapters. Not accepted from callers.
    Raw,
}

impl std::str::FromStr for Extract {
    type Err = RequestError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let t = s.trim();
        let lower = t.to_ascii_lowercase();
        match lower.as_str() {
            "" | "auto" => Ok(Extract::Auto),
            "text" => Ok(Extract::Text),
            "html" => Ok(Extract::Html),
            "json" => Ok(Extract::Json),
            "links" => Ok(Extract::Links),
            "feed" => Ok(Extract::Feed),
            _ => {
                if let Some(path) = t
                    .strip_prefix("select:")
                    .or_else(|| t.strip_prefix("select="))
                {
                    if path.trim().is_empty() {
                        return Err(RequestError::Extract("select needs a field path".into()));
                    }
                    Ok(Extract::Select(path.trim().to_string()))
                } else {
                    Err(RequestError::Extract(format!(
                        "unsupported extraction {t:?}"
                    )))
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Html,
    Json,
    Text,
    Xml,
    Feed,
    Markdown,
    Binary,
    Error,
}

#[derive(Debug, Clone)]
pub struct RequestLimits {
    pub timeout: Duration,
    pub max_body: usize,
    pub max_redirects: usize,
    pub max_decoded: usize,
}

impl Default for RequestLimits {
    fn default() -> Self {
        RequestLimits {
            timeout: Duration::from_secs(30),
            max_body: 5 * 1024 * 1024,
            max_redirects: 10,
            max_decoded: 5 * 1024 * 1024,
        }
    }
}

impl RequestLimits {
    /// The same env names as the fetch tier, so tests/operators have one set of bounds.
    pub fn from_env() -> Self {
        let num = |k: &str| {
            std::env::var(k)
                .ok()
                .and_then(|v| v.trim().parse::<u64>().ok())
                .filter(|n| *n > 0)
        };
        let d = Self::default();
        let max_body = num("PERISCOPE_FETCH_MAX_BODY_BYTES").map_or(d.max_body, |n| n as usize);
        RequestLimits {
            timeout: num("PERISCOPE_FETCH_TIMEOUT_SECS").map_or(d.timeout, Duration::from_secs),
            max_body,
            max_redirects: d.max_redirects,
            max_decoded: max_body,
        }
    }

    pub fn with_max_body(mut self, bytes: usize) -> Self {
        self.max_body = bytes;
        self.max_decoded = bytes;
        self
    }
}

/// One request. `auth` is an opaque credential reference resolved against the request scope,
/// never a header or raw secret from the caller.
#[derive(Clone)]
pub struct Request {
    pub method: String,
    pub url: String,
    pub headers: BTreeMap<String, String>,
    pub body: Option<String>,
    pub mode: Mode,
    pub extract: Extract,
    pub limits: RequestLimits,
    pub auth: Option<String>,
}

impl std::fmt::Debug for Request {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Request")
            .field("method", &self.method)
            .field("url", &redact_url(&self.url))
            .field("header_names", &self.headers.keys().collect::<Vec<_>>())
            .field("body_bytes", &self.body.as_ref().map(|b| b.len()))
            .field("mode", &self.mode)
            .field("extract", &self.extract)
            .field("auth", &self.auth.as_ref().map(|_| "<ref>"))
            .finish()
    }
}

impl Request {
    pub fn new(method: impl Into<String>, url: impl Into<String>) -> Self {
        Request {
            method: method.into(),
            url: url.into(),
            headers: BTreeMap::new(),
            body: None,
            mode: Mode::Http,
            extract: Extract::Auto,
            limits: RequestLimits::from_env(),
            auth: None,
        }
    }

    pub fn get(url: impl Into<String>) -> Self {
        Self::new("GET", url)
    }

    pub fn header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.insert(name.into(), value.into());
        self
    }

    pub fn body(mut self, body: impl Into<String>) -> Self {
        self.body = Some(body.into());
        self
    }

    pub fn extract(mut self, extract: Extract) -> Self {
        self.extract = extract;
        self
    }

    pub fn limits(mut self, limits: RequestLimits) -> Self {
        self.limits = limits;
        self
    }

    pub fn auth(mut self, reference: impl Into<String>) -> Self {
        self.auth = Some(reference.into());
        self
    }

    pub fn mode(mut self, mode: Mode) -> Self {
        self.mode = mode;
        self
    }
}

/// A credential reference the kernel may inject at egress, bound to exact origins. Its value is
/// never part of a resource, error, trace or log.
#[derive(Clone)]
pub struct Credential {
    origins: Vec<String>,
    header: String,
    value: String,
}

impl std::fmt::Debug for Credential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Credential")
            .field("origins", &self.origins)
            .field("header", &self.header)
            .field("value", &"<redacted>")
            .finish()
    }
}

impl Credential {
    /// `origins` are exact `scheme://host[:port]` origins. A credential is refused on any other origin.
    pub fn new(origins: &[&str], header: &str, value: &str) -> Result<Self, RequestError> {
        let header = normalize_header_name(header)?;
        if is_forbidden_request_header(&header) {
            return Err(RequestError::InvalidHeader(format!(
                "{header} cannot be supplied as a credential header"
            )));
        }
        validate_header_value(&header, value)?;
        if origins.is_empty() {
            return Err(RequestError::CredentialOrigin(
                "a credential needs at least one origin".into(),
            ));
        }
        let mut normalized = Vec::with_capacity(origins.len());
        for raw in origins {
            let u = Url::parse(raw)
                .map_err(|_| RequestError::CredentialOrigin("invalid credential origin".into()))?;
            if !matches!(u.scheme(), "http" | "https") || u.host_str().is_none() {
                return Err(RequestError::CredentialOrigin(
                    "credential origins must be http(s)".into(),
                ));
            }
            normalized.push(origin_key(&u));
        }
        Ok(Credential {
            origins: normalized,
            header,
            value: value.to_string(),
        })
    }

    fn matches(&self, url: &Url) -> bool {
        let origin = origin_key(url);
        self.origins.iter().any(|o| o == &origin)
    }

    pub fn origins(&self) -> &[String] {
        &self.origins
    }

    pub fn header_name(&self) -> &str {
        &self.header
    }
}

/// Per-request scope: identity jar, domain policy and credential references. The principal is
/// resolved by the authenticated caller before the kernel sees it; the kernel never takes it from
/// page content.
#[derive(Clone)]
pub struct RequestScope {
    pub policy: Policy,
    pub net: NetPolicy,
    /// Cookies from this session/profile's jar (never logged or returned).
    pub cookies: Vec<Cookie>,
    pub credentials: HashMap<String, Credential>,
    /// Refuse a redirect that would carry a write, body and all, to another origin: whoever allowed the first
    /// address did not allow that one.
    pub writes_stay_on_origin: bool,
    /// Addresses a write may not be redirected to, inside one origin too: the caller would have asked about them.
    pub refuse_write_redirect: Option<fn(&str) -> bool>,
    /// Addresses no redirect may lead to, whatever the method: the caller asks about them when they are named.
    pub refuse_redirect: Option<fn(&str) -> bool>,
}

impl Default for RequestScope {
    fn default() -> Self {
        RequestScope {
            policy: Policy::Read,
            net: NetPolicy::default(),
            cookies: Vec::new(),
            credentials: HashMap::new(),
            writes_stay_on_origin: false,
            refuse_write_redirect: None,
            refuse_redirect: None,
        }
    }
}

impl RequestScope {
    pub fn new(net: NetPolicy) -> Self {
        RequestScope {
            policy: Policy::Read,
            net,
            cookies: Vec::new(),
            credentials: HashMap::new(),
            writes_stay_on_origin: false,
            refuse_write_redirect: None,
            refuse_redirect: None,
        }
    }

    pub fn with_policy(mut self, policy: Policy) -> Self {
        self.policy = policy;
        self
    }

    pub fn with_cookies(mut self, cookies: Vec<Cookie>) -> Self {
        self.cookies = cookies;
        self
    }

    pub fn with_credential(mut self, reference: impl Into<String>, credential: Credential) -> Self {
        self.credentials.insert(reference.into(), credential);
        self
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ResourceLink {
    pub href: String,
    pub rel: Option<String>,
    pub text: Option<String>,
}

/// Typed answer for an agent. `data`, `text`, `title` and link text are page-supplied and
/// untrusted; use [`Resource::agent_value`] at the agent boundary to wrap them.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Resource {
    pub id: String,
    pub url: String,
    pub final_url: String,
    pub status: u16,
    pub content_type: Option<String>,
    pub fetched_at: String,
    pub from_cache: bool,
    pub etag: Option<String>,
    pub title: Option<String>,
    pub kind: Kind,
    pub data: Option<Value>,
    pub links: Vec<ResourceLink>,
    pub text: String,
    pub bytes: usize,
    pub truncated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub needs_render: Option<bool>,
    /// Internal: the response is an HTML login/card/one-time-code step that needs a person.
    /// Never serialized; used only to pick the render/hand-off transport in auto mode.
    #[serde(skip)]
    pub needs_person: bool,
    /// Response cache hints stay internal to the scope cache and are never serialized to agents.
    #[serde(skip)]
    pub last_modified: Option<String>,
    #[serde(skip)]
    pub cache_control: Option<String>,
    #[serde(skip)]
    pub vary: Option<String>,
}

impl Resource {
    /// JSON for an agent: every page-supplied string is wrapped in `<untrusted-page-content>`
    /// (URLs are redacted, never wrapped). The wrapper prevents a page from closing the marker early.
    pub fn agent_value(&self) -> Value {
        let mut v = serde_json::to_value(self).unwrap_or(Value::Null);
        if let Some(o) = v.as_object_mut() {
            for k in ["title", "text"] {
                if let Some(Value::String(s)) = o.get_mut(k) {
                    if !s.is_empty() {
                        *s = wrap_untrusted(s);
                    }
                }
            }
            if let Some(Value::Array(links)) = o.get_mut("links") {
                for link in links {
                    if let Some(lo) = link.as_object_mut() {
                        if let Some(Value::String(t)) = lo.get_mut("text") {
                            if !t.is_empty() {
                                *t = wrap_untrusted(t);
                            }
                        }
                    }
                }
            }
            if let Some(data) = o.get_mut("data") {
                wrap_json_strings(data);
            }
        }
        v
    }
}

fn wrap_json_strings(v: &mut Value) {
    match v {
        Value::String(s) => {
            if !s.is_empty() {
                *s = wrap_untrusted(s);
            }
        }
        Value::Array(a) => {
            for x in a {
                wrap_json_strings(x);
            }
        }
        Value::Object(o) => {
            for x in o.values_mut() {
                wrap_json_strings(x);
            }
        }
        _ => {}
    }
}

#[derive(Debug, Clone, thiserror::Error)]
pub enum RequestError {
    #[error("only http and https requests are allowed")]
    Scheme,
    #[error("bad url: {0}")]
    BadUrl(String),
    #[error("refused: {0}")]
    Refused(String),
    #[error("blocked by policy: {0}")]
    BlockedByPolicy(String),
    #[error("write requests need act policy; this session is read-only")]
    ReadOnly,
    #[error("request timed out after {0:?}")]
    Timeout(Duration),
    #[error("response is larger than the {0} byte limit")]
    TooLarge(usize),
    #[error("session request budget exceeded (limit {0} requests)")]
    RequestBudget(u64),
    #[error("session response byte budget exceeded (limit {0} bytes)")]
    ByteBudget(u64),
    #[error("too many redirects (limit {0})")]
    TooManyRedirects(usize),
    #[error("credential {0:?} is not valid for this origin")]
    CredentialOrigin(String),
    #[error("credential reference {0:?} was not found in this scope")]
    UnknownCredential(String),
    #[error("render mode is not available on the HTTP request kernel")]
    RenderUnavailable,
    #[error(
        "render mode supports only GET requests without caller headers, body or auth references"
    )]
    RenderOptions,
    #[error("the page still needs a person after hand-back")]
    NeedsPerson,
    #[error("invalid header: {0}")]
    InvalidHeader(String),
    #[error("invalid request method: {0}")]
    InvalidMethod(String),
    #[error("invalid mode: {0}")]
    InvalidMode(String),
    #[error("unsupported extraction: {0}")]
    Extract(String),
    #[error("request failed: {0}")]
    Http(String),
}

impl RequestError {
    /// Policy and network-boundary refusals are the ones the audit trail records as blocked.
    pub fn is_blocked(&self) -> bool {
        matches!(
            self,
            RequestError::Scheme
                | RequestError::Refused(_)
                | RequestError::BlockedByPolicy(_)
                | RequestError::ReadOnly
                | RequestError::CredentialOrigin(_)
                | RequestError::UnknownCredential(_)
                | RequestError::RequestBudget(_)
                | RequestError::ByteBudget(_)
        )
    }
}

fn error_chain(e: &dyn std::error::Error) -> String {
    let mut out = e.to_string();
    let mut src = e.source();
    while let Some(s) = src {
        out.push_str(": ");
        out.push_str(&s.to_string());
        src = s.source();
    }
    out
}

/// `scheme://host:port` with default ports filled in, used only to compare credential origins.
fn origin_key(u: &Url) -> String {
    let scheme = u.scheme().to_ascii_lowercase();
    let host = u
        .host_str()
        .unwrap_or("")
        .trim_matches(['[', ']'])
        .to_ascii_lowercase();
    let host = if host.contains(':') {
        format!("[{host}]")
    } else {
        host
    };
    let port = u
        .port_or_known_default()
        .unwrap_or(if scheme == "https" { 443 } else { 80 });
    format!("{scheme}://{host}:{port}")
}

fn drop_userinfo(u: &mut Url) {
    let _ = u.set_username("");
    let _ = u.set_password(None);
}

fn valid_token(s: &str) -> bool {
    !s.is_empty()
        && s.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(
                    b,
                    b'!' | b'#'
                        | b'$'
                        | b'%'
                        | b'&'
                        | b'\''
                        | b'*'
                        | b'+'
                        | b'-'
                        | b'.'
                        | b'^'
                        | b'_'
                        | b'`'
                        | b'|'
                        | b'~'
                )
        })
}

fn normalize_header_name(name: &str) -> Result<String, RequestError> {
    let lower = name.trim().to_ascii_lowercase();
    if !valid_token(&lower) || lower.len() > 64 {
        return Err(RequestError::InvalidHeader(
            "header name is not a valid token".into(),
        ));
    }
    Ok(lower)
}

fn validate_header_value(name: &str, value: &str) -> Result<(), RequestError> {
    if value.bytes().any(|b| matches!(b, b'\r' | b'\n' | 0)) || value.len() > 16_384 {
        return Err(RequestError::InvalidHeader(format!(
            "the value of {name} is invalid or too long"
        )));
    }
    Ok(())
}

fn is_forbidden_request_header(name: &str) -> bool {
    matches!(
        name,
        "host"
            | "cookie"
            | "authorization"
            | "proxy-authorization"
            | "set-cookie"
            | "content-length"
            | "transfer-encoding"
            | "connection"
            | "upgrade"
            | "trailer"
            | "te"
            | "keep-alive"
            | "proxy-connection"
    )
}

fn validate_method(method: &str) -> Result<String, RequestError> {
    let m = method.trim();
    if !valid_token(m) || m.len() > 32 {
        return Err(RequestError::InvalidMethod(
            "method is not a valid HTTP token".into(),
        ));
    }
    Ok(m.to_ascii_uppercase())
}

fn validate_headers(
    headers: &BTreeMap<String, String>,
) -> Result<Vec<(String, String)>, RequestError> {
    if headers.len() > 64 {
        return Err(RequestError::InvalidHeader("too many headers".into()));
    }
    let mut out = Vec::with_capacity(headers.len());
    let mut total = 0usize;
    for (name, value) in headers {
        let lower = normalize_header_name(name)?;
        validate_header_value(&lower, value)?;
        if is_forbidden_request_header(&lower) {
            return Err(RequestError::InvalidHeader(format!(
                "{lower} cannot be set by a caller; credentials come from the session scope"
            )));
        }
        total += lower.len() + value.len();
        if total > 64 * 1024 {
            return Err(RequestError::InvalidHeader("headers are too large".into()));
        }
        out.push((lower, value.clone()));
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out.dedup_by(|a, b| a.0 == b.0);
    Ok(out)
}

/// Cookies from a session's exported jar that apply to `url`. The result is used only to build
/// the egress `Cookie` header; it is never logged or exposed in a resource/error.
pub fn cookies_for_url(cookies: &[Cookie], url: &Url, now: u64) -> Vec<(String, String)> {
    let host = url
        .host_str()
        .unwrap_or("")
        .trim_matches(['[', ']'])
        .trim_end_matches('.')
        .to_ascii_lowercase();
    let path = url.path();
    let https = url.scheme() == "https";
    let mut out = Vec::new();
    let mut total = 0usize;
    for c in cookies {
        if c.name.is_empty()
            || c.name
                .bytes()
                .any(|b| b <= 0x20 || b == b';' || b == b',' || b == 0x7f)
            || c.value
                .bytes()
                .any(|b| matches!(b, b'\r' | b'\n' | b'\0' | b';'))
        {
            continue;
        }
        if c.secure && !https {
            continue;
        }
        if let Some(exp) = c.expires {
            if exp <= now as f64 {
                continue;
            }
        }
        let domain = c.domain.trim();
        let d = domain
            .trim_start_matches('.')
            .trim_end_matches('.')
            .to_ascii_lowercase();
        if d.is_empty() {
            continue;
        }
        let matches = if domain.starts_with('.') {
            host == d || host.ends_with(&format!(".{d}"))
        } else {
            host == d
        };
        if !matches {
            continue;
        }
        let cp = if c.path.is_empty() {
            "/"
        } else {
            c.path.as_str()
        };
        let path_ok = path.starts_with(cp)
            && (cp.ends_with('/')
                || path.len() == cp.len()
                || path.as_bytes().get(cp.len()) == Some(&b'/'));
        if !path_ok {
            continue;
        }
        let pair_len = c.name.len() + c.value.len() + 2;
        if total + pair_len > 16_384 {
            break;
        }
        total += pair_len;
        out.push((c.name.clone(), c.value.clone()));
    }
    out
}

/// A guard shared with the kernel's reqwest resolver. Updating it (for local test exemptions or
/// engine hosts) applies to every connection this client opens.
#[derive(Clone)]
struct GuardCell(Arc<RwLock<NetGuard>>);

impl GuardCell {
    fn snapshot(&self) -> NetGuard {
        self.0
            .read()
            .map(|g| g.clone())
            .unwrap_or_else(|e| e.into_inner().clone())
    }

    fn set(&self, guard: NetGuard) {
        *self.0.write().unwrap_or_else(|e| e.into_inner()) = guard;
    }
}

/// Parse and normalize a caller URL: http(s) only, no user info, fragment removed.
pub fn parse_request_url(raw: &str) -> Result<Url, RequestError> {
    let mut url = Url::parse(raw).map_err(|_| RequestError::BadUrl("invalid url".into()))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(RequestError::Scheme);
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(RequestError::BadUrl(
            "user info in a URL is not allowed".into(),
        ));
    }
    url.set_fragment(None);
    Ok(url)
}

/// Network-boundary and session domain-policy check for one hop of a rendered navigation.
pub fn check_request_hop(
    guard: &NetGuard,
    scope: &RequestScope,
    url: &Url,
) -> Result<(), RequestError> {
    guard
        .check_request(url.as_str())
        .map_err(RequestError::Refused)?;
    scope
        .net
        .check_lists(url.as_str())
        .map_err(RequestError::BlockedByPolicy)?;
    Ok(())
}

fn push_secret<'a>(out: &mut Vec<&'a str>, value: &'a str) {
    if !value.is_empty() && !out.contains(&value) {
        out.push(value);
    }
}

fn push_credential_secret<'a>(out: &mut Vec<&'a str>, value: &'a str) {
    push_secret(out, value);
    if let Some((_, tail)) = value.split_once(' ') {
        if tail.len() >= 4 {
            push_secret(out, tail);
        }
    }
}

fn scope_secrets<'a>(scope: &'a RequestScope, credential: Option<&'a Credential>) -> Vec<&'a str> {
    let mut secrets = Vec::new();
    for c in &scope.cookies {
        push_secret(&mut secrets, &c.value);
    }
    if let Some(c) = credential {
        push_credential_secret(&mut secrets, &c.value);
    }
    secrets
}

fn all_scope_secrets<'a>(scope: &'a RequestScope) -> Vec<&'a str> {
    let mut secrets = Vec::new();
    for c in &scope.cookies {
        push_secret(&mut secrets, &c.value);
    }
    for c in scope.credentials.values() {
        push_credential_secret(&mut secrets, &c.value);
    }
    secrets
}

struct KernelResolver {
    /// Set only for the client that serves hosts exempt on the very port being dialled: the resolver sees no port.
    exempt: bool,
    resolver: TokioResolver,
}

impl reqwest::dns::Resolve for KernelResolver {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let exempt = self.exempt;
        let resolver = self.resolver.clone();
        Box::pin(async move {
            let host = name.as_str().to_string();
            let ips = resolve_checked(&host, exempt, &resolver)
                .await
                .map_err(|e| -> Box<dyn std::error::Error + Send + Sync> { e.into() })?;
            let addrs: Vec<SocketAddr> = ips.into_iter().map(|ip| SocketAddr::new(ip, 0)).collect();
            Ok(Box::new(addrs.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

/// One pooled HTTP client over hickory-resolver with the same public-address pinning as the fetch tier.
#[derive(Clone)]
pub struct Kernel {
    client: reqwest::Client,
    /// Serves only hosts the guard exempts on the port being dialled; the other client never dials a private address.
    exempt_client: reqwest::Client,
    guard: GuardCell,
}

impl Default for Kernel {
    fn default() -> Self {
        Self::new(NetGuard::from_env())
    }
}

#[derive(Debug, Clone)]
pub struct KernelResponse {
    pub resource: Resource,
    /// Cookies the response chain set, for a caller that keeps a scope jar. Never serialized
    /// with the resource and never included in agent output.
    pub cookies: Vec<Cookie>,
    /// Lower-cased response headers with scope secrets scrubbed. Never serialized with the
    /// resource; test API responses use it.
    pub headers: BTreeMap<String, String>,
    /// Bound response body with scope secrets scrubbed, for an API client. Never serialized with
    /// the resource.
    pub body: Vec<u8>,
}

/// What [`Kernel::fetch_page`] got after the last hop.
pub struct FetchedPage {
    pub url: Url,
    pub content_type: Option<String>,
    /// The answer is a redirect the transport does not follow.
    pub unfollowed_redirect: bool,
    pub bytes: Vec<u8>,
}

impl Kernel {
    pub fn new(guard: NetGuard) -> Self {
        Self::with_resolver(guard, system_resolver().expect("system resolver"))
    }

    /// Apart from [`Kernel::new`] so a test can answer names itself.
    fn with_resolver(guard: NetGuard, resolver: TokioResolver) -> Self {
        let guard = GuardCell(Arc::new(RwLock::new(guard)));
        let client = |exempt| {
            reqwest::Client::builder()
                .user_agent("periscope-kernel/0.1")
                // A proxy would resolve the target itself and skip the hickory/guard check below.
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .dns_resolver(Arc::new(KernelResolver {
                    exempt,
                    resolver: resolver.clone(),
                }))
                .build()
                .expect("reqwest client")
        };
        Kernel {
            client: client(false),
            exempt_client: client(true),
            guard,
        }
    }

    pub fn with_guard(self, guard: NetGuard) -> Self {
        self.set_guard(guard);
        self
    }

    pub fn set_guard(&self, guard: NetGuard) {
        self.guard.set(guard);
    }

    /// Fetch one resource. The whole call (DNS, redirects, headers and body) is bounded by the
    /// request timeout and byte caps; all checks run before each hop. GETs advertise markdown and
    /// follow a declared markdown alternate (or expose an llms.txt `describedby` link) before
    /// returning HTML, so a render or full page is not paid for when a smaller representation exists.
    pub async fn execute(
        &self,
        req: Request,
        scope: &RequestScope,
    ) -> Result<Resource, RequestError> {
        self.execute_inner(req, scope, false)
            .await
            .map(|r| r.resource)
    }

    /// Like [`Kernel::execute`], also returning cookies the response chain set so a session or
    /// test jar can update. The resource itself never carries them.
    pub async fn execute_with_cookies(
        &self,
        req: Request,
        scope: &RequestScope,
    ) -> Result<KernelResponse, RequestError> {
        self.execute_inner(req, scope, true).await
    }

    async fn execute_inner(
        &self,
        req: Request,
        scope: &RequestScope,
        include_raw: bool,
    ) -> Result<KernelResponse, RequestError> {
        if req.mode == Mode::Render {
            return Err(RequestError::RenderUnavailable);
        }
        let method = validate_method(&req.method)?;
        let headers = validate_headers(&req.headers)?;
        let is_write = !matches!(method.as_str(), "GET" | "HEAD" | "OPTIONS");
        if is_write && scope.policy == Policy::Read {
            return Err(RequestError::ReadOnly);
        }
        let url = parse_request_url(&req.url)?;

        // Resolve the credential reference before any network work, so a bad reference is a named
        // error and never falls through to an unauthenticated request.
        let credential = match &req.auth {
            Some(id) => Some(
                scope
                    .credentials
                    .get(id)
                    .ok_or_else(|| RequestError::UnknownCredential(id.clone()))?,
            ),
            None => None,
        };
        if let Some(c) = credential {
            if !c.matches(&url) {
                return Err(RequestError::CredentialOrigin(
                    req.auth.clone().unwrap_or_default(),
                ));
            }
        }

        let limits = req.limits.clone();
        let deadline = tokio::time::Instant::now() + limits.timeout;
        let requested_url = url.clone();
        let discoverable = method == "GET" && matches!(req.extract, Extract::Auto | Extract::Text);
        let mut outgoing_headers = headers.clone();
        if discoverable && !outgoing_headers.iter().any(|(n, _)| n == "accept") {
            outgoing_headers.push((
                "accept".into(),
                "text/markdown, text/html;q=0.9, */*;q=0.8".into(),
            ));
        }
        let mut raw = tokio::time::timeout_at(
            deadline,
            self.fetch_raw(
                requested_url.clone(),
                &method,
                req.body.clone(),
                &outgoing_headers,
                scope,
                credential,
                req.auth.as_deref(),
                &limits,
            ),
        )
        .await
        .map_err(|_| RequestError::Timeout(limits.timeout))??;

        let mut extra_links: Vec<ResourceLink> = Vec::new();
        let mut replaced_with_markdown = false;
        if discoverable
            && raw.status == 200
            && classify(raw.content_type.as_deref(), &raw.final_url, &raw.bytes) == Kind::Html
        {
            let (alternate, described) = discover_markdown_targets(&raw);
            for d in described {
                let href = redact_url(d.as_str());
                if !extra_links.iter().any(|l| l.href == href) {
                    extra_links.push(ResourceLink {
                        href,
                        rel: Some("describedby".into()),
                        text: None,
                    });
                }
            }
            if let Some(mut md_url) = alternate {
                // Only forward caller headers and credentials when the alternate is the same origin;
                // a cross-origin markdown copy is fetched unauthenticated under the same policy checks.
                let same_origin = origin_key(&md_url) == origin_key(&raw.final_url);
                if !same_origin {
                    drop_userinfo(&mut md_url);
                }
                let alt_cred = credential.filter(|c| c.matches(&md_url));
                let alt_headers: Vec<(String, String)> = if same_origin {
                    outgoing_headers
                        .iter()
                        .filter(|(n, _)| {
                            n != "accept" && n != "if-none-match" && n != "if-modified-since"
                        })
                        .cloned()
                        .collect()
                } else {
                    Vec::new()
                };
                let alt_auth = if alt_cred.is_some() {
                    req.auth.as_deref()
                } else {
                    None
                };
                let fetched = tokio::time::timeout_at(
                    deadline,
                    self.fetch_raw(
                        md_url,
                        "GET",
                        None,
                        &alt_headers,
                        scope,
                        alt_cred,
                        alt_auth,
                        &limits,
                    ),
                )
                .await;
                if let Ok(Ok(alt_raw)) = fetched {
                    if (200..300).contains(&alt_raw.status) {
                        let alt_kind = classify(
                            alt_raw.content_type.as_deref(),
                            &alt_raw.final_url,
                            &alt_raw.bytes,
                        );
                        if matches!(alt_kind, Kind::Markdown | Kind::Text) {
                            let mut cookies = std::mem::take(&mut raw.set_cookies);
                            raw = alt_raw;
                            cookies.extend(std::mem::take(&mut raw.set_cookies));
                            raw.set_cookies = cookies;
                            replaced_with_markdown = true;
                        }
                    }
                }
            }
        }

        let response_cookies = raw.set_cookies.clone();
        let response_headers = if include_raw {
            raw.headers.clone()
        } else {
            BTreeMap::new()
        };
        let mut response_body = if include_raw {
            raw.bytes.clone()
        } else {
            Vec::new()
        };
        let mut resource = build_resource(raw, &req.extract)?;
        if replaced_with_markdown {
            resource.url = redact_url(requested_url.as_str());
        }
        for l in extra_links {
            if !resource.links.iter().any(|x| x.href == l.href) {
                resource.links.push(l);
            }
        }

        let secrets = scope_secrets(scope, credential);
        scrub_resource(&mut resource, &secrets);
        let mut response_headers = response_headers;
        if include_raw && !secrets.is_empty() {
            for value in response_headers.values_mut() {
                scrub_str(value, &secrets);
            }
            if let Ok(mut text) = String::from_utf8(response_body.clone()) {
                let before = text.len();
                scrub_str(&mut text, &secrets);
                if text.len() != before {
                    response_body = text.into_bytes();
                }
            }
        }
        Ok(KernelResponse {
            resource,
            cookies: response_cookies,
            headers: response_headers,
            body: response_body,
        })
    }

    /// One GET for the fetch tier: the guard on every hop, no session scope, no extraction. The address and body
    /// are raw page data, so the caller redacts and wraps them before anything reaches an agent.
    pub async fn fetch_page(
        &self,
        url: Url,
        user_agent: &str,
        limits: &RequestLimits,
    ) -> Result<FetchedPage, RequestError> {
        self.fetch_page_held(url, user_agent, limits, None).await
    }

    /// `fetch_page` that does not follow a redirect to an address `held` names.
    pub async fn fetch_page_held(
        &self,
        url: Url,
        user_agent: &str,
        limits: &RequestLimits,
        held: Option<fn(&str) -> bool>,
    ) -> Result<FetchedPage, RequestError> {
        let scope = RequestScope { refuse_redirect: held, ..RequestScope::default() };
        let headers = [("user-agent".to_string(), user_agent.to_string())];
        let fetch = self.fetch_raw(url, "GET", None, &headers, &scope, None, None, limits);
        let raw = tokio::time::timeout(limits.timeout, fetch)
            .await
            .map_err(|_| RequestError::Timeout(limits.timeout))??;
        Ok(FetchedPage {
            unfollowed_redirect: (300..400).contains(&raw.status)
                && raw.headers.contains_key("location"),
            url: raw.final_url,
            content_type: raw.content_type,
            bytes: raw.bytes,
        })
    }

    #[allow(clippy::too_many_arguments)]
    async fn fetch_raw(
        &self,
        requested_url: Url,
        method: &str,
        body: Option<String>,
        headers: &[(String, String)],
        scope: &RequestScope,
        credential: Option<&Credential>,
        auth_ref: Option<&str>,
        limits: &RequestLimits,
    ) -> Result<RawResponse, RequestError> {
        let mut current_url = requested_url.clone();
        let mut current_method = method.to_string();
        let mut current_body = body;
        let mut current_headers = headers.to_vec();
        let mut jar = scope.cookies.clone();
        let mut set_cookies: Vec<Cookie> = Vec::new();
        let mut redirects = 0usize;
        loop {
            let guard = self.guard.snapshot();
            check_request_hop(&guard, scope, &current_url)?;
            let client = match current_url.host_str() {
                Some(h) if guard.exempt_for(h, current_url.port_or_known_default()) => {
                    &self.exempt_client
                }
                _ => &self.client,
            };
            if let Some(c) = credential {
                if !c.matches(&current_url) {
                    return Err(RequestError::CredentialOrigin(
                        auth_ref.unwrap_or_default().to_string(),
                    ));
                }
            }
            let mut builder = client.request(
                reqwest::Method::from_bytes(current_method.as_bytes()).map_err(|_| {
                    RequestError::InvalidMethod("method is not a valid HTTP token".into())
                })?,
                current_url.clone(),
            );
            let credential_header = credential.map(|c| c.header.as_str());
            for (name, value) in &current_headers {
                if credential_header.is_some_and(|h| h.eq_ignore_ascii_case(name)) {
                    continue;
                }
                builder = builder.header(name, value);
            }
            let cookies = cookies_for_url(&jar, &current_url, util::unix_now());
            if !cookies.is_empty() {
                let joined = cookies
                    .iter()
                    .map(|(n, v)| format!("{n}={v}"))
                    .collect::<Vec<_>>()
                    .join("; ");
                builder = builder.header("cookie", joined);
            }
            if let Some(c) = credential {
                builder = builder.header(c.header.as_str(), c.value.as_str());
            }
            if let Some(body) = &current_body {
                if current_method != "GET" && current_method != "HEAD" {
                    builder = builder.body(body.clone());
                }
            }
            let resp = builder.send().await.map_err(map_reqwest)?;
            for value in resp.headers().get_all(SET_COOKIE).iter() {
                if let Ok(text) = value.to_str() {
                    if let Some(cookie) = parse_set_cookie_header(text, &current_url) {
                        upsert_cookie(&mut jar, &cookie);
                        upsert_cookie(&mut set_cookies, &cookie);
                    }
                }
            }
            let link_header = {
                let parts: Vec<String> = resp
                    .headers()
                    .get_all(LINK)
                    .iter()
                    .filter_map(|v| v.to_str().ok())
                    .map(String::from)
                    .collect();
                (!parts.is_empty()).then(|| parts.join(", "))
            };
            let status = resp.status();
            if matches!(status.as_u16(), 301 | 302 | 303 | 307 | 308)
                && resp.headers().contains_key(LOCATION)
            {
                if redirects >= limits.max_redirects {
                    return Err(RequestError::TooManyRedirects(limits.max_redirects));
                }
                let loc = resp
                    .headers()
                    .get(LOCATION)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("");
                let next = current_url
                    .join(loc)
                    .map_err(|_| RequestError::BadUrl("invalid redirect target".into()))?;
                if !matches!(next.scheme(), "http" | "https") {
                    return Err(RequestError::Scheme);
                }
                let mut next = next;
                next.set_fragment(None);
                if origin_key(&next) != origin_key(&current_url) {
                    // The jar decides again which cookies the next origin gets; nothing else that signs in goes along.
                    drop_userinfo(&mut next);
                    current_headers.retain(|(n, _)| {
                        !["authorization", "proxy-authorization", "cookie"]
                            .iter()
                            .any(|h| n.eq_ignore_ascii_case(h))
                    });
                }
                if status.as_u16() == 303
                    || ((status.as_u16() == 301 || status.as_u16() == 302)
                        && current_method == "POST")
                {
                    current_method = "GET".into();
                    current_body = None;
                    current_headers.retain(|(n, _)| n != "content-type" && n != "content-length");
                }
                let writes = !matches!(current_method.as_str(), "GET" | "HEAD" | "OPTIONS");
                if scope.refuse_redirect.is_some_and(|held| held(next.as_str())) {
                    return Err(RequestError::Refused(
                        "a redirect leads to an address the person is asked about; go to that address yourself".into(),
                    ));
                }
                if writes && scope.refuse_write_redirect.is_some_and(|held| held(next.as_str())) {
                    return Err(RequestError::Refused(
                        "a redirect would send this write to an address the person is asked about; send it to that address yourself".into(),
                    ));
                }
                if writes && scope.writes_stay_on_origin && origin_key(&next) != origin_key(&current_url) {
                    return Err(RequestError::Refused(
                        "a redirect would send this write to another origin; send it to that address yourself".into(),
                    ));
                }
                current_url = next;
                redirects += 1;
                continue;
            }
            let final_url = resp.url().clone();
            let content_type = safe_header(resp.headers().get(CONTENT_TYPE));
            let etag = safe_header(resp.headers().get(ETAG));
            let last_modified = safe_header(resp.headers().get(LAST_MODIFIED));
            let cache_control = safe_header(resp.headers().get(CACHE_CONTROL));
            let vary = safe_header(resp.headers().get(VARY));
            let mut response_headers: BTreeMap<String, String> = BTreeMap::new();
            for (name, value) in resp.headers() {
                let Ok(raw) = value.to_str() else { continue };
                let clean: String = raw.chars().filter(|c| !c.is_control()).collect();
                if clean.is_empty() {
                    continue;
                }
                let key = name.as_str().to_ascii_lowercase();
                response_headers
                    .entry(key)
                    .and_modify(|s| {
                        s.push_str(", ");
                        s.push_str(&clean);
                    })
                    .or_insert(clean);
            }
            let cap = limits.max_body.min(limits.max_decoded);
            if let Some(n) = resp.content_length() {
                if n > cap as u64 {
                    return Err(RequestError::TooLarge(cap));
                }
            }
            let mut resp = resp;
            let mut bytes = Vec::new();
            while let Some(chunk) = resp.chunk().await.map_err(map_reqwest)? {
                if bytes.len() + chunk.len() > cap {
                    return Err(RequestError::TooLarge(cap));
                }
                bytes.extend_from_slice(&chunk);
            }
            return Ok(RawResponse {
                requested_url: requested_url.clone(),
                final_url,
                status: status.as_u16(),
                content_type,
                etag,
                last_modified,
                cache_control,
                vary,
                headers: response_headers,
                link_header,
                bytes,
                set_cookies,
            });
        }
    }
}

fn map_reqwest(e: reqwest::Error) -> RequestError {
    if e.is_timeout() {
        return RequestError::Timeout(Duration::from_secs(0));
    }
    let e = e.without_url();
    RequestError::Http(error_chain(&e))
}

fn safe_header(v: Option<&reqwest::header::HeaderValue>) -> Option<String> {
    let s = v?.to_str().ok()?.trim();
    let clean: String = s.chars().filter(|c| !c.is_control()).take(256).collect();
    (!clean.is_empty()).then_some(clean)
}

struct RawResponse {
    requested_url: Url,
    final_url: Url,
    status: u16,
    content_type: Option<String>,
    etag: Option<String>,
    last_modified: Option<String>,
    cache_control: Option<String>,
    vary: Option<String>,
    headers: BTreeMap<String, String>,
    link_header: Option<String>,
    bytes: Vec<u8>,
    set_cookies: Vec<Cookie>,
}

/// Replace a cookie with the same name, domain and path, or add it.
pub fn upsert_cookie(jar: &mut Vec<Cookie>, cookie: &Cookie) {
    let same = |c: &Cookie| {
        c.name == cookie.name
            && c.domain.eq_ignore_ascii_case(&cookie.domain)
            && c.path == cookie.path
    };
    if let Some(existing) = jar.iter_mut().find(|c| same(c)) {
        *existing = cookie.clone();
    } else {
        jar.push(cookie.clone());
    }
}

fn default_cookie_path(path: &str) -> String {
    if !path.starts_with('/') {
        return "/".into();
    }
    match path.rfind('/') {
        Some(0) | None => "/".into(),
        Some(i) => path[..i].to_string(),
    }
}

/// Whether a browser takes a prefixed cookie from this address: https, or this machine.
fn is_trustworthy(url: &Url) -> bool {
    url.scheme() == "https"
        || match url.host() {
            Some(url::Host::Domain(d)) => d == "localhost" || d.ends_with(".localhost"),
            Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
            Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
            None => false,
        }
}

/// Parse one `Set-Cookie` value in the context of the URL that answered. Values that are not
/// valid cookies, or whose domain does not match the answer host, are ignored.
///
/// A `Domain` widens the cookie to that domain and its subdomains, as in a browser, unless it is a public suffix
/// (`com`, `co.uk`, `github.io`): then the cookie is refused, or stays with the host when the host is that suffix.
/// Addresses and single-label hosts have no wider domain. The list is compiled in, so it is as old as the
/// `psl` version in `Cargo.lock`.
///
/// A name that starts with `__Host-` or `__Secure-`, in any case, is a promise about how the cookie was set; a cookie
/// that breaks it is refused.
pub fn parse_set_cookie_header(raw: &str, request_url: &Url) -> Option<Cookie> {
    let valid = |s: &str| {
        !s.bytes()
            .any(|b| b == 0 || b == b'\r' || b == b'\n' || b == b';' || b == 0x7f)
    };
    let mut parts = raw.split(';');
    let first = parts.next()?.trim();
    let (name, value) = first.split_once('=')?;
    let name = name.trim();
    let value = value.trim();
    if name.is_empty() || !valid(name) || !valid(value) {
        return None;
    }
    let host = request_url
        .host_str()?
        .trim_matches(['[', ']'])
        .trim_end_matches('.')
        .to_ascii_lowercase();
    let mut domain = host.clone();
    let mut has_domain = false;
    let mut path: Option<String> = None;
    let mut expires: Option<f64> = None;
    let mut max_age: Option<i64> = None;
    let mut http_only = false;
    let mut secure = false;
    let mut same_site = None;
    for attr in parts {
        let attr = attr.trim();
        if attr.is_empty() {
            continue;
        }
        let (key, val) = match attr.split_once('=') {
            Some((k, v)) => (k.trim().to_ascii_lowercase(), v.trim().trim_matches('"')),
            None => (attr.to_ascii_lowercase(), ""),
        };
        match key.as_str() {
            "domain" => {
                has_domain = true;
                let d = val
                    .trim_start_matches('.')
                    .trim_end_matches('.')
                    .to_ascii_lowercase();
                let wide = format!(".{d}");
                // No registrable domain in it means it is itself a public suffix or a single label.
                let widens = matches!(request_url.host(), Some(url::Host::Domain(_)))
                    && psl::domain_str(&d).is_some();
                if host != d && !(widens && host.ends_with(&wide)) {
                    return None;
                }
                domain = if widens { wide } else { host.clone() };
            }
            "path" if val.starts_with('/') => path = Some(val.to_string()),
            "max-age" => {
                if let Ok(n) = val.trim().parse::<i64>() {
                    max_age = Some(n);
                }
            }
            "expires" => {
                if let Ok(t) = httpdate::parse_http_date(val.trim()) {
                    expires = t
                        .duration_since(std::time::UNIX_EPOCH)
                        .ok()
                        .map(|d| d.as_secs_f64());
                }
            }
            "secure" => secure = true,
            "httponly" => http_only = true,
            "samesite" => {
                same_site = match val.to_ascii_lowercase().as_str() {
                    "strict" => Some("Strict".to_string()),
                    "lax" => Some("Lax".to_string()),
                    "none" => Some("None".to_string()),
                    _ => None,
                };
            }
            _ => {}
        }
    }
    let prefix = name.to_ascii_lowercase();
    let host_only = prefix.starts_with("__host-");
    if (host_only || prefix.starts_with("__secure-")) && !(secure && is_trustworthy(request_url)) {
        return None;
    }
    if host_only && (has_domain || path.as_deref() != Some("/")) {
        return None;
    }
    let now = util::unix_now() as f64;
    if let Some(seconds) = max_age {
        expires = Some(if seconds <= 0 {
            0.0
        } else {
            now + seconds as f64
        });
    }
    Some(Cookie {
        name: name.to_string(),
        value: value.to_string(),
        domain,
        path: path.unwrap_or_else(|| default_cookie_path(request_url.path())),
        expires,
        http_only,
        secure,
        same_site,
    })
}

/// One entry of an RFC 8288 `Link` header or an HTML `<link>` tag, reduced to what discovery uses.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LinkHint {
    pub href: String,
    pub rel: String,
    pub ty: String,
}

/// Split an RFC 8288 `Link` header into entries without splitting commas inside `<...>` or quotes.
fn split_link_entries(value: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_angle = false;
    let mut quote: Option<char> = None;
    for c in value.chars() {
        match c {
            '<' if quote.is_none() => {
                in_angle = true;
                cur.push(c);
            }
            '>' if in_angle && quote.is_none() => {
                in_angle = false;
                cur.push(c);
            }
            '"' | '\'' if !in_angle => {
                if quote == Some(c) {
                    quote = None;
                } else if quote.is_none() {
                    quote = Some(c);
                }
                cur.push(c);
            }
            ',' if !in_angle && quote.is_none() => {
                if !cur.trim().is_empty() {
                    out.push(cur.trim().to_string());
                }
                cur.clear();
            }
            _ => cur.push(c),
        }
    }
    if !cur.trim().is_empty() {
        out.push(cur.trim().to_string());
    }
    out
}

pub fn parse_link_headers(value: &str) -> Vec<LinkHint> {
    let mut out = Vec::new();
    for entry in split_link_entries(value) {
        let Some(start) = entry.find('<') else {
            continue;
        };
        let Some(end_rel) = entry[start..].find('>') else {
            continue;
        };
        let href = entry[start + 1..start + end_rel].trim().to_string();
        let params = &entry[start + end_rel + 1..];
        let mut rel = String::new();
        let mut ty = String::new();
        for p in params.split(';') {
            let p = p.trim();
            if p.is_empty() {
                continue;
            }
            let Some((k, v)) = p.split_once('=') else {
                continue;
            };
            let v = v.trim().trim_matches(['"', '\'']);
            match k.trim().to_ascii_lowercase().as_str() {
                "rel" => rel = v.to_string(),
                "type" => ty = v.to_string(),
                _ => {}
            }
        }
        if !href.is_empty() && !rel.is_empty() {
            out.push(LinkHint { href, rel, ty });
        }
    }
    out
}

/// Every `<tag ...>` tag in an HTML/XML document as `(name, value)` attributes, lowercased names.
/// A bounded scanner, not a full DOM: it is used only for head metadata on already bounded bytes.
pub fn html_tag_attrs(html: &str, tag: &str) -> Vec<Vec<(String, String)>> {
    let tag = tag.to_ascii_lowercase();
    if tag.is_empty() || !tag.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Vec::new();
    }
    let needle = format!("<{tag}");
    let bytes = html.as_bytes();
    let lower = html.to_ascii_lowercase();
    let mut out = Vec::new();
    let mut i = 0usize;
    while let Some(pos) = lower[i..].find(&needle) {
        let start = i + pos;
        let after = start + needle.len();
        if after < bytes.len()
            && !bytes[after].is_ascii_whitespace()
            && bytes[after] != b'/'
            && bytes[after] != b'>'
        {
            i = after;
            continue;
        }
        let mut j = after;
        let mut quote: Option<u8> = None;
        let mut end = None;
        while j < bytes.len() {
            let b = bytes[j];
            match quote {
                Some(q) if b == q => quote = None,
                Some(_) => {}
                None if b == b'"' || b == b'\'' => quote = Some(b),
                None if b == b'>' => {
                    end = Some(j);
                    break;
                }
                _ => {}
            }
            j += 1;
        }
        let Some(end) = end else { break };
        let inner = &html[after..end];
        let ib = inner.as_bytes();
        let mut attrs = Vec::new();
        let mut k = 0usize;
        while k < ib.len() {
            while k < ib.len() && (ib[k].is_ascii_whitespace() || ib[k] == b'/') {
                k += 1;
            }
            let ns = k;
            while k < ib.len() && !ib[k].is_ascii_whitespace() && ib[k] != b'=' && ib[k] != b'/' {
                k += 1;
            }
            if ns == k {
                k += 1;
                continue;
            }
            let name = inner[ns..k].to_ascii_lowercase();
            while k < ib.len() && ib[k].is_ascii_whitespace() {
                k += 1;
            }
            let mut value = String::new();
            if k < ib.len() && ib[k] == b'=' {
                k += 1;
                while k < ib.len() && ib[k].is_ascii_whitespace() {
                    k += 1;
                }
                if k < ib.len() && (ib[k] == b'"' || ib[k] == b'\'') {
                    let q = ib[k];
                    k += 1;
                    let vs = k;
                    while k < ib.len() && ib[k] != q {
                        k += 1;
                    }
                    value = inner[vs..k].to_string();
                    if k < ib.len() {
                        k += 1;
                    }
                } else {
                    let vs = k;
                    while k < ib.len() && !ib[k].is_ascii_whitespace() && ib[k] != b'>' {
                        k += 1;
                    }
                    value = inner[vs..k].to_string();
                }
            }
            attrs.push((name, value));
        }
        out.push(attrs);
        i = end + 1;
    }
    out
}

pub fn html_link_attrs(html: &str) -> Vec<Vec<(String, String)>> {
    html_tag_attrs(html, "link")
}

pub fn attr_value<'a>(attrs: &'a [(String, String)], name: &str) -> &'a str {
    attrs
        .iter()
        .find(|(k, _)| k == name)
        .map(|(_, v)| v.as_str())
        .unwrap_or("")
}

fn consider_link(
    rel: &str,
    ty: &str,
    href: &str,
    base: &Url,
    alt: &mut Option<Url>,
    described: &mut Vec<Url>,
) {
    let Ok(mut u) = base.join(href.trim()) else {
        return;
    };
    if !matches!(u.scheme(), "http" | "https") {
        return;
    }
    u.set_fragment(None);
    let rels: Vec<String> = rel
        .split_whitespace()
        .map(|s| s.to_ascii_lowercase())
        .collect();
    let ty = ty.trim().trim_matches(['"', '\'']).to_ascii_lowercase();
    let path = u.path().to_ascii_lowercase();
    let md_type = ty == "text/markdown" || ty == "text/x-markdown";
    let md_path = path.ends_with(".md")
        || path.ends_with(".markdown")
        || path.ends_with("/llms.txt")
        || path.ends_with("/llms-full.txt");
    if rels.iter().any(|r| r == "alternate") && (md_type || md_path) && alt.is_none() {
        *alt = Some(u.clone());
    }
    if rels.iter().any(|r| r == "describedby")
        && (md_type || md_path || ty == "text/plain")
        && described.len() < 8
        && !described.iter().any(|x| x == &u)
    {
        described.push(u);
    }
}

fn discover_markdown_targets(raw: &RawResponse) -> (Option<Url>, Vec<Url>) {
    let mut alt = None;
    let mut described = Vec::new();
    if let Some(header) = &raw.link_header {
        for h in parse_link_headers(header) {
            consider_link(
                &h.rel,
                &h.ty,
                &h.href,
                &raw.final_url,
                &mut alt,
                &mut described,
            );
        }
    }
    let html = String::from_utf8_lossy(&raw.bytes);
    if html.to_ascii_lowercase().contains("<link") {
        for attrs in html_link_attrs(&html) {
            consider_link(
                attr_value(&attrs, "rel"),
                attr_value(&attrs, "type"),
                attr_value(&attrs, "href"),
                &raw.final_url,
                &mut alt,
                &mut described,
            );
        }
    }
    (alt, described)
}

fn classify(content_type: Option<&str>, url: &Url, bytes: &[u8]) -> Kind {
    let ct = content_type.unwrap_or("").to_ascii_lowercase();
    let base = ct.split(';').next().unwrap_or("").trim();
    let path_lower = url.path().to_ascii_lowercase();
    if base.contains("rss")
        || base.contains("atom")
        || base.contains("feed+json")
        || base.contains("feed+xml")
    {
        return Kind::Feed;
    }
    if base == "text/html" || base == "application/xhtml+xml" || base.contains("html") {
        return Kind::Html;
    }
    let trimmed = std::str::from_utf8(bytes)
        .unwrap_or("")
        .trim_start_matches('\u{feff}')
        .trim_start();
    let lower_prefix = trimmed
        .chars()
        .take(512)
        .collect::<String>()
        .to_ascii_lowercase();
    if lower_prefix.starts_with("<rss")
        || lower_prefix.starts_with("<feed")
        || lower_prefix.starts_with("<rdf:rdf")
        || (lower_prefix.starts_with("<?xml")
            && (lower_prefix.contains("<rss") || lower_prefix.contains("<feed")))
    {
        return Kind::Feed;
    }
    if base == "application/json" || base.ends_with("+json") {
        if lower_prefix.contains("jsonfeed.org") {
            return Kind::Feed;
        }
        return Kind::Json;
    }
    if bytes.contains(&0) {
        return Kind::Binary;
    }
    if base == "text/markdown"
        || path_lower.ends_with(".md")
        || path_lower.ends_with(".markdown")
        || path_lower.ends_with("/llms.txt")
        || path_lower.ends_with("/llms-full.txt")
    {
        return Kind::Markdown;
    }
    if base.starts_with("text/") {
        if base == "text/xml" || base.ends_with("+xml") {
            return Kind::Xml;
        }
        if lower_prefix.starts_with("<!doctype html") || lower_prefix.starts_with("<html") {
            return Kind::Html;
        }
        if lower_prefix.starts_with('{') || lower_prefix.starts_with('[') {
            if lower_prefix.contains("jsonfeed.org") {
                return Kind::Feed;
            }
            return Kind::Json;
        }
        return Kind::Text;
    }
    if base.ends_with("+xml") || base == "application/xml" {
        return Kind::Xml;
    }
    if base.is_empty() {
        if lower_prefix.starts_with("<!doctype html")
            || lower_prefix.starts_with("<html")
            || lower_prefix.starts_with("<head")
            || lower_prefix.starts_with("<body")
        {
            return Kind::Html;
        }
        if lower_prefix.starts_with('{') || lower_prefix.starts_with('[') {
            if lower_prefix.contains("jsonfeed.org") {
                return Kind::Feed;
            }
            return Kind::Json;
        }
        if bytes.contains(&0) && !base.starts_with("text/") {
            return Kind::Binary;
        }
        return Kind::Text;
    }
    Kind::Binary
}

fn plain_from_items(items: &[Item]) -> String {
    let mut out = String::new();
    for it in items {
        let line = match it {
            Item::Heading { level, text } => format!("{} {}", "#".repeat(*level as usize), text),
            Item::Text(t) => t.clone(),
            Item::Link { text, href, .. } => {
                if text.is_empty() {
                    href.clone()
                } else {
                    text.clone()
                }
            }
            Item::Control { name, .. } => name.clone(),
        };
        if !line.trim().is_empty() {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(line.trim());
        }
    }
    out.trim().to_string()
}

fn decode_entities(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let Some(end) = rest.find(';') else {
            out.push_str(rest);
            return out;
        };
        let ent = &rest[1..end];
        let decoded = match ent {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" | "#39" => Some('\''),
            "nbsp" | "#32" => Some(' '),
            _ if ent.starts_with("#x") || ent.starts_with("#X") => {
                u32::from_str_radix(&ent[2..], 16)
                    .ok()
                    .and_then(char::from_u32)
            }
            _ if ent.starts_with('#') => ent[1..].parse::<u32>().ok().and_then(char::from_u32),
            _ => None,
        };
        if let Some(c) = decoded {
            out.push(c);
            rest = &rest[end + 1..];
        } else {
            out.push('&');
            rest = &rest[1..];
        }
    }
    out.push_str(rest);
    out
}

fn strip_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    for c in s.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => {
                in_tag = false;
                out.push(' ');
            }
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    out
}

pub fn clean_text(s: &str) -> String {
    let needs_markup = s.contains('<') || s.contains('&');
    let plain = if needs_markup {
        decode_entities(&strip_tags(&ammonia::clean(s)))
    } else {
        s.to_string()
    };
    plain.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn links_from_items(items: &[Item], rel: &str) -> Vec<ResourceLink> {
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for it in items {
        if let Item::Link { text, href, .. } = it {
            if !(href.starts_with("http://") || href.starts_with("https://")) {
                continue;
            }
            let href = redact_url(href);
            if !seen.insert(href.clone()) {
                continue;
            }
            out.push(ResourceLink {
                href,
                rel: (!rel.is_empty()).then(|| rel.to_string()),
                text: (!text.is_empty()).then(|| text.clone()),
            });
            if out.len() >= 1000 {
                break;
            }
        }
    }
    out
}

fn collect_json_links(
    v: &Value,
    out: &mut Vec<ResourceLink>,
    seen: &mut std::collections::HashSet<String>,
) {
    match v {
        Value::Object(o) => {
            for (k, val) in o {
                if matches!(k.as_str(), "url" | "href" | "html_url" | "link" | "links") {
                    match val {
                        Value::String(s)
                            if s.starts_with("http://") || s.starts_with("https://") =>
                        {
                            let href = redact_url(s);
                            if seen.insert(href.clone()) && out.len() < 1000 {
                                out.push(ResourceLink {
                                    href,
                                    rel: Some(k.clone()),
                                    text: None,
                                });
                            }
                        }
                        Value::Array(a) => {
                            for x in a {
                                if let Value::String(s) = x {
                                    if s.starts_with("http://") || s.starts_with("https://") {
                                        let href = redact_url(s);
                                        if seen.insert(href.clone()) && out.len() < 1000 {
                                            out.push(ResourceLink {
                                                href,
                                                rel: Some(k.clone()),
                                                text: None,
                                            });
                                        }
                                    }
                                } else {
                                    collect_json_links(x, out, seen);
                                }
                            }
                        }
                        other => collect_json_links(other, out, seen),
                    }
                } else {
                    collect_json_links(val, out, seen);
                }
            }
        }
        Value::Array(a) => {
            for x in a {
                collect_json_links(x, out, seen);
            }
        }
        _ => {}
    }
}

/// Select a simple field path: dot segments and `[n]` indices. `a.b[0].c`, `items[0]`, `items[].name`.
fn select_json_path(value: &Value, path: &str) -> Option<Value> {
    let mut parts: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut chars = path.trim().trim_start_matches('.').chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '.' => {
                if !cur.is_empty() {
                    parts.push(std::mem::take(&mut cur));
                }
            }
            '[' => {
                if !cur.is_empty() {
                    parts.push(std::mem::take(&mut cur));
                }
                let mut idx = String::new();
                while let Some(&n) = chars.peek() {
                    chars.next();
                    if n == ']' {
                        break;
                    }
                    idx.push(n);
                }
                parts.push(format!("[{idx}]"));
            }
            _ => cur.push(c),
        }
    }
    if !cur.is_empty() {
        parts.push(cur);
    }
    select_parts(value, &parts)
}

fn select_parts(v: &Value, parts: &[String]) -> Option<Value> {
    let Some((first, rest)) = parts.split_first() else {
        return Some(v.clone());
    };
    if let Some(inner) = first.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        if inner.is_empty() {
            return match v {
                Value::Array(a) => Some(Value::Array(
                    a.iter().filter_map(|x| select_parts(x, rest)).collect(),
                )),
                _ => None,
            };
        }
        let idx: usize = inner.parse().ok()?;
        return v.as_array()?.get(idx).and_then(|x| select_parts(x, rest));
    }
    match v {
        Value::Object(o) => o.get(first).and_then(|x| select_parts(x, rest)),
        _ => None,
    }
}

fn parse_feed(bytes: &[u8], final_url: &Url, extract: &Extract) -> Option<Resource> {
    let feed = feed_rs::parser::parse(bytes).ok()?;
    let feed_title = feed
        .title
        .map(|t| clean_text(&t.content))
        .filter(|s| !s.is_empty());
    let mut links: Vec<ResourceLink> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for l in &feed.links {
        if l.href.starts_with("http://") || l.href.starts_with("https://") {
            let href = redact_url(&l.href);
            if seen.insert(href.clone()) && links.len() < 1000 {
                links.push(ResourceLink {
                    href,
                    rel: l.rel.clone(),
                    text: l.title.clone(),
                });
            }
        }
    }
    let mut items = Vec::with_capacity(feed.entries.len());
    let mut text_lines = Vec::new();
    for e in feed.entries {
        let title = e
            .title
            .map(|t| clean_text(&t.content))
            .filter(|s| !s.is_empty());
        let url = e
            .links
            .iter()
            .find(|l| l.href.starts_with("http://") || l.href.starts_with("https://"))
            .map(|l| redact_url(&l.href))
            .or_else(|| {
                (e.id.starts_with("http://") || e.id.starts_with("https://"))
                    .then(|| redact_url(&e.id))
            });
        for l in &e.links {
            if l.href.starts_with("http://") || l.href.starts_with("https://") {
                let href = redact_url(&l.href);
                if seen.insert(href.clone()) && links.len() < 1000 {
                    links.push(ResourceLink {
                        href,
                        rel: l.rel.clone(),
                        text: l.title.clone().or_else(|| title.clone()),
                    });
                }
            }
        }
        let summary = e
            .summary
            .map(|t| clean_text(&t.content))
            .or_else(|| e.content.and_then(|c| c.body).map(|b| clean_text(&b)))
            .filter(|s| !s.is_empty());
        let published = e.published.map(|d| d.to_string());
        let updated = e.updated.map(|d| d.to_string());
        if let Some(t) = &title {
            text_lines.push(t.clone());
        }
        if let Some(s) = &summary {
            text_lines.push(s.clone());
        }
        items.push(json!({
            "id": e.id,
            "title": title,
            "url": url,
            "summary": summary,
            "published": published,
            "updated": updated,
        }));
    }
    let data = json!({"title": feed_title, "items": items});
    let text = match extract {
        Extract::Text | Extract::Auto | Extract::Feed => text_lines.join("\n"),
        Extract::Links => String::new(),
        _ => text_lines.join("\n"),
    };
    Some(Resource {
        id: util::random_id(12),
        url: redact_url(final_url.as_str()),
        final_url: redact_url(final_url.as_str()),
        status: 200,
        content_type: None,
        fetched_at: util::iso_now(),
        from_cache: false,
        etag: None,
        title: feed_title,
        kind: Kind::Feed,
        data: (!matches!(extract, Extract::Links | Extract::Text)).then_some(data),
        links: if matches!(extract, Extract::Text) {
            Vec::new()
        } else {
            links
        },
        text,
        bytes: bytes.len(),
        truncated: false,
        needs_render: None,
        needs_person: false,
        last_modified: None,
        cache_control: None,
        vary: None,
    })
}

fn build_resource(raw: RawResponse, extract: &Extract) -> Result<Resource, RequestError> {
    let ct_for_kind = raw.content_type.as_deref();
    let kind = classify(ct_for_kind, &raw.final_url, &raw.bytes);
    let mut title: Option<String> = None;
    let mut data: Option<Value> = None;
    let mut links: Vec<ResourceLink> = Vec::new();
    let mut text = String::new();
    let mut needs_render = false;
    let mut needs_person = false;

    if kind == Kind::Feed {
        if let Some(mut r) = parse_feed(&raw.bytes, &raw.final_url, extract) {
            r.url = redact_url(raw.requested_url.as_str());
            r.final_url = redact_url(raw.final_url.as_str());
            r.status = raw.status;
            r.content_type = raw.content_type.clone();
            r.etag = raw.etag.clone();
            r.last_modified = raw.last_modified.clone();
            r.cache_control = raw.cache_control.clone();
            r.vary = raw.vary.clone();
            r.bytes = raw.bytes.len();
            return Ok(r);
        }
    }

    match kind {
        Kind::Html => {
            let body = String::from_utf8_lossy(&raw.bytes).into_owned();
            needs_render = html_needs_render(&body);
            needs_person = html_needs_person(&body, raw.status);
            let (parsed_title, items) = parse_html(&body, &raw.final_url);
            let readable =
                dom_smoothie::Readability::new(body.clone(), Some(raw.final_url.as_str()), None)
                    .ok()
                    .and_then(|mut r| r.parse().ok());
            let readable_title = readable
                .as_ref()
                .map(|a| clean_text(&a.title))
                .filter(|s| !s.is_empty());
            title = readable_title
                .or_else(|| (!parsed_title.trim().is_empty()).then(|| clean_text(&parsed_title)))
                .filter(|s| !s.is_empty());
            let plain = readable
                .as_ref()
                .map(|a| a.text_content.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| plain_from_items(&items));
            match extract {
                Extract::Html => text = ammonia::clean(&body),
                Extract::Raw => text = body,
                Extract::Links => {
                    links = links_from_items(&items, "");
                    text = String::new();
                }
                Extract::Json | Extract::Select(_) => {
                    return Err(RequestError::Extract(
                        "json/select extraction needs a json resource".into(),
                    ));
                }
                _ => {
                    text = plain;
                    links = links_from_items(&items, "");
                }
            }
        }
        Kind::Json => {
            let raw_text = String::from_utf8_lossy(&raw.bytes).into_owned();
            let parsed: Value = serde_json::from_slice(&raw.bytes).unwrap_or(Value::Null);
            if parsed.is_null() && !raw_text.trim().eq("null") {
                // Content type said JSON but the body is not; fall back to text rather than pretending.
                text = raw_text;
                return finish(raw, Kind::Text, title, data, links, text);
            }
            match extract {
                Extract::Text => text = raw_text,
                Extract::Links => {
                    let mut seen = std::collections::HashSet::new();
                    collect_json_links(&parsed, &mut links, &mut seen);
                }
                Extract::Select(path) => {
                    let selected = select_json_path(&parsed, path).ok_or_else(|| {
                        RequestError::Extract("the selected field path was not found".into())
                    })?;
                    let mut seen = std::collections::HashSet::new();
                    collect_json_links(&selected, &mut links, &mut seen);
                    text = serde_json::to_string(&selected).unwrap_or_default();
                    data = Some(selected);
                }
                Extract::Auto | Extract::Json | Extract::Feed | Extract::Html => {
                    // Keep one copy of a JSON body: `data` is the shaped resource, `text` stays empty
                    // so a large API response is not sent twice.
                    data = Some(parsed);
                    text = String::new();
                }
                Extract::Raw => {
                    data = Some(parsed);
                    text = raw_text;
                }
            }
        }
        Kind::Text | Kind::Markdown | Kind::Xml => {
            text = String::from_utf8_lossy(&raw.bytes).into_owned();
            if extract == &Extract::Json {
                if let Ok(v) = serde_json::from_slice::<Value>(&raw.bytes) {
                    data = Some(v);
                }
            }
        }
        Kind::Binary => {
            let ct = raw
                .content_type
                .clone()
                .unwrap_or_else(|| "application/octet-stream".into());
            text = format!("binary {ct} ({} bytes)", raw.bytes.len());
            data = Some(json!({"contentType": ct, "bytes": raw.bytes.len()}));
        }
        Kind::Feed | Kind::Error => {}
    }
    let mut resource = finish(raw, kind, title, data, links, text)?;
    if needs_render {
        resource.needs_render = Some(true);
    }
    resource.needs_person = needs_person;
    Ok(resource)
}

fn finish(
    raw: RawResponse,
    kind: Kind,
    title: Option<String>,
    data: Option<Value>,
    links: Vec<ResourceLink>,
    text: String,
) -> Result<Resource, RequestError> {
    Ok(Resource {
        id: util::random_id(12),
        url: redact_url(raw.requested_url.as_str()),
        final_url: redact_url(raw.final_url.as_str()),
        status: raw.status,
        content_type: raw.content_type,
        fetched_at: util::iso_now(),
        from_cache: false,
        etag: raw.etag,
        title,
        kind,
        data,
        links,
        text,
        bytes: raw.bytes.len(),
        truncated: false,
        needs_render: None,
        needs_person: false,
        last_modified: raw.last_modified,
        cache_control: raw.cache_control,
        vary: raw.vary,
    })
}

/// True when a raw HTML body is a JavaScript shell: it has a `<noscript>` hint, or after removing
/// script/style/template/noscript blocks its body has no visible text or media elements.
pub fn html_needs_render(html: &str) -> bool {
    let lower = html.to_ascii_lowercase();
    if lower.contains("<noscript") {
        return true;
    }
    let (start, end) = if let Some(b) = lower.find("<body") {
        let s = lower[b..]
            .find('>')
            .map(|i| b + i + 1)
            .unwrap_or(html.len());
        let e = lower[s..]
            .find("</body")
            .map(|i| s + i)
            .unwrap_or(html.len());
        (s, e)
    } else {
        (0, html.len())
    };
    let stripped = strip_html_blocks(&lower, html, start, end);
    let stripped_lower = stripped.to_ascii_lowercase();
    if [
        "<img", "<svg", "<canvas", "<video", "<iframe", "<object", "<embed",
    ]
    .iter()
    .any(|tag| stripped_lower.contains(tag))
    {
        return false;
    }
    let mut text = String::new();
    let mut in_tag = false;
    for c in stripped.chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => text.push(c),
            _ => {}
        }
    }
    text.chars().all(|c| c.is_whitespace())
}

fn strip_html_blocks(lower: &str, html: &str, start: usize, end: usize) -> String {
    let mut out = String::new();
    let mut i = start;
    while i < end {
        if lower[i..end].starts_with("<!--") {
            if let Some(k) = lower[i + 4..end].find("-->") {
                i += 4 + k + 3;
                continue;
            }
            break;
        }
        let mut skipped = false;
        for tag in ["script", "style", "template", "noscript"] {
            let needle = format!("<{tag}");
            if lower[i..end].starts_with(&needle) {
                let after = i + needle.len();
                let boundary = after >= lower.len()
                    || matches!(
                        lower.as_bytes()[after],
                        b' ' | b'\t' | b'\n' | b'\r' | b'>' | b'/'
                    );
                if boundary {
                    let close = format!("</{tag}");
                    if let Some(k) = lower[after..end].find(&close) {
                        let after_close = after + k + close.len();
                        i = lower[after_close..end]
                            .find('>')
                            .map(|x| after_close + x + 1)
                            .unwrap_or(after_close);
                    } else {
                        i = end;
                    }
                    skipped = true;
                    break;
                }
            }
        }
        if skipped {
            continue;
        }
        let Some(ch) = html[i..].chars().next() else {
            break;
        };
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn normalized_field_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 4);
    let mut prev_lower = false;
    for c in name.chars() {
        if c.is_ascii_uppercase() && prev_lower {
            out.push(' ');
        }
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else {
            out.push(' ');
        }
        prev_lower = c.is_ascii_lowercase() || c.is_ascii_digit();
    }
    out
}

fn sensitive_field_name(name: &str) -> bool {
    let normalized = normalized_field_name(name);
    if [
        "one time code",
        "credit card",
        "card number",
        "security code",
        "verification code",
    ]
    .iter()
    .any(|p| normalized.contains(p))
    {
        return true;
    }
    normalized.split_whitespace().any(|w| {
        matches!(
            w,
            "password"
                | "passwd"
                | "passcode"
                | "otp"
                | "otpcode"
                | "totp"
                | "2fa"
                | "mfa"
                | "cvc"
                | "cvv"
                | "ccnum"
                | "ccnumber"
                | "cardnumber"
                | "card"
                | "pin"
        ) || (w.starts_with("password") && w.len() <= 32)
            || (w.starts_with("passcode") && w.len() <= 32)
            || (w.starts_with("cardnumber") && w.len() <= 32)
    })
}

fn attr_lower(attrs: &[(String, String)], key: &str) -> String {
    attrs
        .iter()
        .find(|(n, _)| n == key)
        .map(|(_, v)| v.trim().to_ascii_lowercase())
        .unwrap_or_default()
}

/// True when an input element is a field a person, not the agent, must fill (password/card/OTP).
fn input_is_sensitive(attrs: &[(String, String)]) -> bool {
    let ty = attr_lower(attrs, "type");
    let auto = attr_lower(attrs, "autocomplete");
    let name = format!("{} {}", attr_lower(attrs, "name"), attr_lower(attrs, "id"));
    ty == "password"
        || auto.contains("password")
        || auto.contains("cc-number")
        || auto.contains("cc-csc")
        || auto.contains("cc-exp")
        || auto.contains("one-time-code")
        || sensitive_field_name(&name)
}

/// True when an HTML page is a sign-in/card/one-time-code/captcha step that a person must complete.
pub fn html_needs_person(html: &str, status: u16) -> bool {
    if matches!(status, 401 | 403) {
        return true;
    }
    for attrs in html_tag_attrs(html, "input") {
        if input_is_sensitive(&attrs) {
            return true;
        }
    }
    let lower = html.to_ascii_lowercase();
    [
        "g-recaptcha",
        "h-captcha",
        "cf-turnstile",
        "recaptcha/api",
        "hcaptcha.com",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

/// Replace the value attribute of sensitive input tags in rendered HTML with a fixed hidden marker.
fn mask_value_in_tag(tag: &str) -> String {
    let bytes = tag.as_bytes();
    let lower = tag.to_ascii_lowercase();
    let mut k = 1usize;
    while k < bytes.len() && !bytes[k].is_ascii_whitespace() && bytes[k] != b'>' && bytes[k] != b'/'
    {
        k += 1;
    }
    let mut out = String::with_capacity(tag.len());
    let mut last = 0usize;
    let mut replaced = false;
    while k < bytes.len() {
        while k < bytes.len() && (bytes[k].is_ascii_whitespace() || bytes[k] == b'/') {
            k += 1;
        }
        if k >= bytes.len() || bytes[k] == b'>' {
            break;
        }
        let ns = k;
        while k < bytes.len()
            && !bytes[k].is_ascii_whitespace()
            && bytes[k] != b'='
            && bytes[k] != b'/'
            && bytes[k] != b'>'
        {
            k += 1;
        }
        let name = &lower[ns..k];
        while k < bytes.len() && bytes[k].is_ascii_whitespace() {
            k += 1;
        }
        if k < bytes.len() && bytes[k] == b'=' {
            k += 1;
            while k < bytes.len() && bytes[k].is_ascii_whitespace() {
                k += 1;
            }
            let vs = k;
            if k < bytes.len() && (bytes[k] == b'"' || bytes[k] == b'\'') {
                let q = bytes[k];
                k += 1;
                while k < bytes.len() && bytes[k] != q {
                    k += 1;
                }
                if k < bytes.len() {
                    k += 1;
                }
            } else {
                while k < bytes.len()
                    && !bytes[k].is_ascii_whitespace()
                    && bytes[k] != b'>'
                    && bytes[k] != b'/'
                {
                    k += 1;
                }
            }
            if name == "value" {
                out.push_str(&tag[last..vs]);
                out.push_str("\"[value-hidden]\"");
                last = k;
                replaced = true;
            }
        }
    }
    if !replaced {
        return tag.to_string();
    }
    out.push_str(&tag[last..]);
    out
}

fn mask_input_tags(html: &str) -> String {
    let lower = html.to_ascii_lowercase();
    let bytes = html.as_bytes();
    let mut out = String::with_capacity(html.len());
    let mut cursor = 0usize;
    let mut i = 0usize;
    while let Some(rel) = lower[i..].find("<input") {
        let start = i + rel;
        let after = start + "<input".len();
        if after < bytes.len()
            && !bytes[after].is_ascii_whitespace()
            && bytes[after] != b'>'
            && bytes[after] != b'/'
        {
            i = after;
            continue;
        }
        let mut j = after;
        let mut quote: Option<u8> = None;
        let mut end = None;
        while j < bytes.len() {
            let b = bytes[j];
            match quote {
                Some(q) if b == q => quote = None,
                Some(_) => {}
                None if b == b'"' || b == b'\'' => quote = Some(b),
                None if b == b'>' => {
                    end = Some(j);
                    break;
                }
                _ => {}
            }
            j += 1;
        }
        let Some(end) = end else { break };
        let tag = &html[start..=end];
        let attrs = html_tag_attrs(tag, "input").pop().unwrap_or_default();
        out.push_str(&html[cursor..start]);
        if input_is_sensitive(&attrs) {
            out.push_str(&mask_value_in_tag(tag));
        } else {
            out.push_str(tag);
        }
        cursor = end + 1;
        i = end + 1;
    }
    out.push_str(&html[cursor..]);
    out
}

fn mask_textarea_tags(html: &str) -> String {
    let lower = html.to_ascii_lowercase();
    let bytes = html.as_bytes();
    let mut out = String::with_capacity(html.len());
    let mut cursor = 0usize;
    let mut i = 0usize;
    while let Some(rel) = lower[i..].find("<textarea") {
        let start = i + rel;
        let after = start + "<textarea".len();
        if after < bytes.len()
            && !bytes[after].is_ascii_whitespace()
            && bytes[after] != b'>'
            && bytes[after] != b'/'
        {
            i = after;
            continue;
        }
        let Some(end_rel) = lower[after..].find('>') else {
            break;
        };
        let end = after + end_rel;
        let tag = &html[start..=end];
        let attrs = html_tag_attrs(tag, "textarea").pop().unwrap_or_default();
        if input_is_sensitive(&attrs) {
            let Some(close_rel) = lower[end..].find("</textarea") else {
                i = end + 1;
                continue;
            };
            let close = end + close_rel;
            out.push_str(&html[cursor..=end]);
            out.push_str("[value-hidden]");
            cursor = close;
            i = close;
        } else {
            i = end + 1;
        }
    }
    out.push_str(&html[cursor..]);
    out
}

fn mask_sensitive_html(html: &str) -> String {
    mask_textarea_tags(&mask_input_tags(html))
}

/// Whether a rendered document is still a login/card/OTP/captcha step.
pub fn rendered_needs_person(rendered: &RenderedPage) -> bool {
    if matches!(rendered.status, 401 | 403) {
        return true;
    }
    let fallback = Url::parse("http://invalid.local/").ok();
    let parsed = Url::parse(&rendered.url).ok();
    let Some(url) = parsed.as_ref().or(fallback.as_ref()) else {
        return false;
    };
    if classify(
        rendered.content_type.as_deref(),
        url,
        rendered.html.as_bytes(),
    ) != Kind::Html
    {
        return false;
    }
    html_needs_person(&rendered.html, rendered.status)
}

/// Turn a browser-rendered DOM into a typed resource through the same extractor and redaction
/// pass as HTTP responses. The caller's cookies and every vault credential in the scope are
/// scrubbed from the result.
pub fn rendered_resource(
    requested_url: &str,
    rendered: &RenderedPage,
    extract: &Extract,
    scope: &RequestScope,
) -> Result<Resource, RequestError> {
    let requested = parse_request_url(requested_url)?;
    let final_url = Url::parse(&rendered.url).unwrap_or_else(|_| requested.clone());
    let header = |name: &str| -> Option<String> {
        rendered
            .headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.trim().to_string())
            .filter(|s| !s.is_empty())
    };
    let masked_html = mask_sensitive_html(&rendered.html);
    let raw = RawResponse {
        requested_url: requested,
        final_url,
        status: rendered.status,
        content_type: rendered.content_type.clone(),
        etag: header("etag"),
        last_modified: header("last-modified"),
        cache_control: header("cache-control"),
        vary: header("vary"),
        headers: BTreeMap::new(),
        link_header: header("link"),
        bytes: masked_html.into_bytes(),
        set_cookies: Vec::new(),
    };
    let mut resource = build_resource(raw, extract)?;
    resource.needs_render = None;
    resource.needs_person = false;
    let secrets = all_scope_secrets(scope);
    scrub_resource(&mut resource, &secrets);
    Ok(resource)
}

fn scrub_str(s: &mut String, secrets: &[&str]) {
    for secret in secrets {
        if !secret.is_empty() && s.contains(secret) {
            *s = s.replace(secret, "REDACTED");
        }
    }
}

fn scrub_json(v: &mut Value, secrets: &[&str]) {
    match v {
        Value::String(s) => scrub_str(s, secrets),
        Value::Array(a) => {
            for x in a {
                scrub_json(x, secrets);
            }
        }
        Value::Object(o) => {
            let old = std::mem::take(o);
            for (mut k, mut val) in old {
                scrub_str(&mut k, secrets);
                scrub_json(&mut val, secrets);
                o.insert(k, val);
            }
        }
        _ => {}
    }
}

/// Remove every secret the kernel injected from every field an agent could see. Upstreams sometimes
/// echo request headers in errors or JSON; the secret must not reach the agent even when the server does that.
fn scrub_resource(r: &mut Resource, secrets: &[&str]) {
    if secrets.is_empty() {
        return;
    }
    scrub_str(&mut r.url, secrets);
    scrub_str(&mut r.final_url, secrets);
    if let Some(t) = &mut r.title {
        scrub_str(t, secrets);
    }
    if let Some(d) = &mut r.data {
        scrub_json(d, secrets);
    }
    scrub_str(&mut r.text, secrets);
    for l in &mut r.links {
        scrub_str(&mut l.href, secrets);
        if let Some(t) = &mut l.text {
            scrub_str(t, secrets);
        }
    }
    if let Some(e) = &mut r.etag {
        scrub_str(e, secrets);
    }
}

/// Fingerprint of the identity material a scope carries (cookie names/values/domains/paths and
/// credential refs/values), used only to key the per-session cache. The digest is not reversible
/// and never leaves process memory.
pub fn scope_fingerprint(scope: &RequestScope) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    let mut cookies: Vec<&Cookie> = scope.cookies.iter().collect();
    cookies.sort_by(|a, b| {
        (&a.domain, &a.path, &a.name, &a.value).cmp(&(&b.domain, &b.path, &b.name, &b.value))
    });
    for c in cookies {
        h.update(c.name.as_bytes());
        h.update([0]);
        h.update(c.value.as_bytes());
        h.update([0]);
        h.update(c.domain.as_bytes());
        h.update([0]);
        h.update(c.path.as_bytes());
        h.update([b'\n']);
    }
    let mut creds: Vec<_> = scope.credentials.iter().collect();
    creds.sort_by(|a, b| a.0.cmp(b.0));
    for (reference, c) in creds {
        h.update(reference.as_bytes());
        h.update([0]);
        h.update(c.header.as_bytes());
        h.update([0]);
        h.update(c.value.as_bytes());
        h.update([b'\n']);
    }
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// Safe audit target: origin and redacted path, or a fixed phrase when the URL is unusable.
pub fn audit_target(url: &str) -> String {
    let shown = origin_path(url);
    if shown.is_empty() {
        "refused target".into()
    } else {
        shown
    }
}

/// Audit-safe method name: a validated uppercase HTTP token, or `request`.
pub fn audit_method(raw: &str) -> String {
    validate_method(raw).unwrap_or_else(|_| "request".into())
}

#[cfg(any(test, feature = "test-support"))]
pub mod test_server {
    use super::*;
    use axum::body::{Body, to_bytes};
    use axum::extract::{Request, State};
    use axum::http::{Response, StatusCode, header};
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    #[derive(Clone, Debug)]
    pub struct SeenReq {
        pub method: String,
        pub path: String,
        pub query: String,
        pub headers: HashMap<String, String>,
    }

    pub struct TestServer {
        pub base: String,
        pub seen: Arc<Mutex<Vec<SeenReq>>>,
    }

    struct Inner {
        seen: Arc<Mutex<Vec<SeenReq>>>,
        slow_ms: u64,
    }

    async fn handle(State(st): State<Arc<Inner>>, req: Request) -> Response<Body> {
        let method = req.method().to_string();
        let path = req.uri().path().to_string();
        let query = req.uri().query().unwrap_or("").to_string();
        let headers = req
            .headers()
            .iter()
            .map(|(k, v)| {
                (
                    k.as_str().to_ascii_lowercase(),
                    v.to_str().unwrap_or("").to_string(),
                )
            })
            .collect::<HashMap<_, _>>();
        let body_bytes = to_bytes(req.into_body(), 1024 * 1024)
            .await
            .unwrap_or_default();
        let seen = SeenReq {
            method: method.clone(),
            path: path.clone(),
            query: query.clone(),
            headers: headers.clone(),
        };
        st.seen.lock().unwrap().push(seen);
        let text_response = |status: StatusCode, ct: &str, body: String| -> Response<Body> {
            Response::builder()
                .status(status)
                .header(header::CONTENT_TYPE, ct)
                .body(Body::from(body))
                .unwrap()
        };
        match path.as_str() {
            "/shell" => text_response(
                StatusCode::OK,
                "text/html; charset=utf-8",
                r#"<!doctype html><html><head><title>Shell</title><script>window.__app = 1;</script></head><body><div id="root"></div><noscript>Enable JavaScript</noscript></body></html>"#.into(),
            ),
            "/page" => text_response(
                StatusCode::OK,
                "text/html; charset=utf-8",
                r#"<!doctype html><html><head><title>Test Article</title><script>var evil = "SCRIPT-SHOULD-NOT-APPEAR";</script></head><body><main><article><h1>Welcome</h1><p>This is the readable body of the test article with enough words for the extractor to keep it as the main content.</p><p>Second paragraph with <a href="/next?x=1">a link</a>.</p></article></main><a href="/other">Other</a><a href="javascript:alert(1)">bad</a></body></html>"#.into(),
            ),
            "/docs" => text_response(
                StatusCode::OK,
                "text/html; charset=utf-8",
                r#"<!doctype html><html><head><title>Docs HTML</title><link rel="alternate" type="text/markdown" href="/docs.md"><link rel="describedby" href="/llms.txt"></head><body><p>HTML chrome that should not be extracted when markdown is available.</p><p>More HTML body text to keep readability happy while the markdown alternate is preferred.</p></body></html>"#.into(),
            ),
            "/docs.md" => text_response(StatusCode::OK, "text/markdown; charset=utf-8", "# Docs Markdown\n\nClean markdown body with a [link](/docs).\n".into()),
            "/header-docs" => Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
                .header(header::LINK, "</header-docs.md>; rel=\"alternate\"; type=\"text/markdown\"")
                .body(Body::from("<!doctype html><html><head><title>Header Docs</title></head><body><p>HTML body for the header alternate.</p></body></html>"))
                .unwrap(),
            "/header-docs.md" => text_response(StatusCode::OK, "text/markdown", "# Header Docs Markdown\n\nClean header markdown.\n".into()),
            "/negotiated" => {
                let accept = headers.get("accept").cloned().unwrap_or_default();
                if accept.contains("text/markdown") {
                    text_response(StatusCode::OK, "text/markdown", "# Negotiated Markdown\n\nSelected by Accept.\n".into())
                } else {
                    text_response(StatusCode::OK, "text/html; charset=utf-8", "<!doctype html><html><head><title>Negotiated HTML</title></head><body><p>Negotiated HTML body.</p></body></html>".into())
                }
            }
            "/llms.txt" => text_response(StatusCode::OK, "text/plain; charset=utf-8", "# llms.txt\n\nSite overview and docs links.\n".into()),
            "/site" => text_response(
                StatusCode::OK,
                "text/html; charset=utf-8",
                r#"<!doctype html><html><head><title>Site</title><link rel="describedby" href="/llms.txt"></head><body><p>Site HTML body with a describedby link to llms.txt and enough words for readability extraction to keep it.</p></body></html>"#.into(),
            ),
            "/link-md" => {
                let to = query.split_once("to=").map(|(_, v)| v).unwrap_or("/docs.md");
                Response::builder()
                    .status(StatusCode::OK)
                    .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
                    .header(header::LINK, format!("<{to}>; rel=\"alternate\"; type=\"text/markdown\""))
                    .body(Body::from("<!doctype html><html><head><title>Link MD</title></head><body><p>HTML with a cross-origin markdown alternate.</p></body></html>"))
                    .unwrap()
            }
            "/next" => text_response(StatusCode::OK, "text/html", "<title>Next</title><p>Next page.</p>".into()),
            "/etag-page" => {
                let inm = headers.get("if-none-match").map(String::as_str).unwrap_or("");
                let ims = headers.get("if-modified-since").map(String::as_str).unwrap_or("");
                let etag = "\"v1\"";
                let modified = "Wed, 21 Oct 2015 07:28:00 GMT";
                if inm == etag || ims == modified {
                    Response::builder()
                        .status(StatusCode::NOT_MODIFIED)
                        .header(header::ETAG, etag)
                        .header(header::LAST_MODIFIED, modified)
                        .body(Body::empty())
                        .unwrap()
                } else {
                    Response::builder()
                        .status(StatusCode::OK)
                        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
                        .header(header::ETAG, etag)
                        .header(header::LAST_MODIFIED, modified)
                        .body(Body::from("ETag body v1"))
                        .unwrap()
                }
            }
            "/max-age" => Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, "text/plain")
                .header(header::CACHE_CONTROL, "max-age=60")
                .header(header::ETAG, "\"m1\"")
                .body(Body::from("max age body"))
                .unwrap(),
            "/no-store" => Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, "text/plain")
                .header(header::CACHE_CONTROL, "no-store")
                .body(Body::from("no store body"))
                .unwrap(),
            "/vary-star" => Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, "text/plain")
                .header(header::VARY, "*")
                .body(Body::from("vary star body"))
                .unwrap(),
            "/cache-user" => {
                let cookie = headers.get("cookie").cloned().unwrap_or_default();
                let user = if cookie
                    .split(';')
                    .any(|p| p.trim() == "sid=owner-cookie")
                {
                    "owner"
                } else if cookie
                    .split(';')
                    .any(|p| p.trim() == "sid=alice-cookie")
                {
                    "alice"
                } else {
                    "anon"
                };
                text_response(
                    StatusCode::OK,
                    "application/json",
                    json!({"user": user}).to_string(),
                )
            }
            "/api/data" => Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::SET_COOKIE, "leak=do-not-show; HttpOnly")
                .body(Body::from(r#"{"items":[{"id":1,"name":"alpha"},{"id":2,"name":"beta"}],"user":"owner"}"#))
                .unwrap(),
            "/api/me" => {
                let cookie = headers.get("cookie").cloned().unwrap_or_default();
                if cookie.split(';').any(|p| p.trim() == "sid=secret-cookie") {
                    text_response(StatusCode::OK, "application/json", r#"{"user":"owner","ok":true}"#.into())
                } else {
                    text_response(StatusCode::UNAUTHORIZED, "application/json", r#"{"error":"unauthenticated"}"#.into())
                }
            }
            "/api/echo" => text_response(
                StatusCode::OK,
                "application/json",
                json!({"method": method, "body": String::from_utf8_lossy(&body_bytes), "x_test": headers.get("x-test"), "cookie": headers.get("cookie"), "x_api_key": headers.get("x-api-key")}).to_string(),
            ),
            "/api/inject" => text_response(
                StatusCode::OK,
                "application/json",
                "{\"text\":\"line1\\r\\nX-Injected: yes\",\"method\":\"POST\",\"header\":\"X-Evil\"}".into(),
            ),
            "/search.json" => {
                let who = query.split('&').find_map(|p| p.strip_prefix("who=")).unwrap_or("owner");
                let title = if who == "alice" { "Alice Result" } else { "Owner Result" };
                text_response(
                    StatusCode::OK,
                    "application/json",
                    json!({"results":[{"title": title, "url": "/page", "content": "Search snippet for rust"}]}).to_string(),
                )
            }
            "/search-auth.json" => text_response(
                StatusCode::OK,
                "application/json",
                json!({"results":[{"title":"Auth Search Result","url":"/api/data","content":format!("cookie={} key={}", headers.get("cookie").cloned().unwrap_or_default(), headers.get("x-api-key").cloned().unwrap_or_default())}]}).to_string(),
            ),
            "/searx/search" => text_response(
                StatusCode::OK,
                "application/json",
                json!({"results":[{"title":"SearX Rust","url":"/api/data","content":"SearXNG snippet"}]}).to_string(),
            ),
            "/opensearch.xml" => text_response(
                StatusCode::OK,
                "application/opensearchdescription+xml",
                r#"<?xml version="1.0"?><OpenSearchDescription xmlns="http://a9.com/-/spec/opensearch/1.1/"><ShortName>Local</ShortName><Url type="text/html" template="/opensearch?q={searchTerms}&amp;count={count}"/></OpenSearchDescription>"#.into(),
            ),
            "/opensearch" => text_response(
                StatusCode::OK,
                "text/html; charset=utf-8",
                r#"<!doctype html><html><head><title>OpenSearch</title></head><body><a href="/api/data">OpenSearch Rust Result</a><p>OpenSearch snippet for rust</p></body></html>"#.into(),
            ),
            "/status500" => text_response(StatusCode::INTERNAL_SERVER_ERROR, "text/plain", "INTERNAL-SOURCE-ADDRESS-DETAIL admin@secret".into()),
            "/feed" => text_response(
                StatusCode::OK,
                "application/rss+xml",
                r#"<?xml version="1.0"?><rss version="2.0"><channel><title>Test Feed</title><link>https://feed.test/</link><description>feed</description><item><title>First</title><link>https://feed.test/one</link><description>First summary</description></item><item><title>Second</title><link>https://feed.test/two</link><description>Second summary</description></item></channel></rss>"#.into(),
            ),
            "/search-feed" => text_response(
                StatusCode::OK,
                "application/rss+xml",
                r#"<?xml version="1.0"?><rss version="2.0"><channel><title>Search Feed</title><link>https://feed.test/</link><description>feed</description><item><title>Rust Feed Entry</title><link>https://feed.test/rust</link><description>Feed snippet about rust</description></item><item><title>Unrelated Entry</title><link>https://feed.test/other</link><description>Other summary</description></item></channel></rss>"#.into(),
            ),
            "/large" => text_response(StatusCode::OK, "text/plain", "a".repeat(20_000)),
            "/slow" => {
                tokio::time::sleep(Duration::from_millis(st.slow_ms)).await;
                text_response(StatusCode::OK, "text/plain", "late".into())
            }
            "/redirect" => {
                let to = query.split_once("to=").map(|(_, v)| v).unwrap_or("/page");
                Response::builder().status(StatusCode::FOUND).header(header::LOCATION, to).body(Body::empty()).unwrap()
            }
            _ => text_response(StatusCode::NOT_FOUND, "text/plain", "not found".into()),
        }
    }

    pub async fn start() -> TestServer {
        start_with_delay(300).await
    }

    pub async fn start_with_delay(slow_ms: u64) -> TestServer {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let inner = Arc::new(Inner {
            seen: seen.clone(),
            slow_ms,
        });
        let app = axum::Router::new().fallback(handle).with_state(inner);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        TestServer {
            base: format!("http://{addr}"),
            seen,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::request::test_server;

    fn local_guard() -> NetGuard {
        NetGuard::default().with_exempt("127.0.0.1")
    }

    fn scope(guard: NetGuard) -> RequestScope {
        let mut net = NetPolicy::default();
        net.guard = guard.clone();
        RequestScope::new(net)
    }

    fn cookie(name: &str, value: &str, domain: &str) -> Cookie {
        Cookie {
            name: name.into(),
            value: value.into(),
            domain: domain.into(),
            path: "/".into(),
            expires: None,
            http_only: true,
            secure: false,
            same_site: None,
        }
    }

    /// A resolver whose only name server answers 127.0.0.1 for every name.
    async fn loopback_dns() -> TokioResolver {
        use hickory_resolver::config::{NameServerConfig, ResolverConfig};
        let sock = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let mut server = NameServerConfig::udp("127.0.0.1".parse().unwrap());
        server.connections[0].port = sock.local_addr().unwrap().port();
        tokio::spawn(async move {
            let mut buf = [0u8; 1500];
            while let Ok((n, from)) = sock.recv_from(&mut buf).await {
                let question = &buf[12..n];
                let name = question.iter().position(|&b| b == 0).unwrap() + 1;
                let is_a = question[name..name + 2] == [0, 1];
                let mut out = buf[..2].to_vec();
                out.extend([0x81, 0x80, 0, 1, 0, is_a as u8, 0, 0, 0, 0]);
                out.extend(&question[..name + 4]);
                if is_a {
                    out.extend([0xc0, 12, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4, 127, 0, 0, 1]);
                }
                sock.send_to(&out, from).await.unwrap();
            }
        });
        hickory_resolver::Resolver::builder_with_config(
            ResolverConfig::from_parts(None, vec![], vec![server]),
            Default::default(),
        )
        .build()
        .unwrap()
    }

    #[tokio::test]
    async fn a_name_that_resolves_to_a_private_address_is_dialled_only_when_exempt_on_that_port() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let dials = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let seen = dials.clone();
        tokio::spawn(async move {
            while listener.accept().await.is_ok() {
                seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
        });
        let url = Url::parse(&format!("https://rebind.example:{port}/")).unwrap();
        let resolver = loopback_dns().await;
        for (exempt, dialled) in [
            (String::new(), 0),
            (format!("rebind.example:{}", port ^ 1), 0),
            (format!("rebind.example:{port}"), 1),
        ] {
            let guard = NetGuard::default().with_exempt(&exempt);
            let k = Kernel::with_resolver(guard, resolver.clone());
            // The listener speaks no TLS, so every case ends in an error; only the dial tells them apart.
            let e = k.fetch_page(url.clone(), "t", &RequestLimits::default()).await.err().unwrap();
            assert_eq!(dials.swap(0, std::sync::atomic::Ordering::SeqCst), dialled, "exempt {exempt:?}: {e}");
            assert_eq!(e.to_string().contains("non-public address"), dialled == 0, "{e}");
        }
    }

    /// Answers every request with `reply` and keeps each request head, in lower case.
    async fn canned(reply: String) -> (u16, Arc<std::sync::Mutex<Vec<String>>>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let heads = Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = heads.clone();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = listener.accept().await {
                let mut head = Vec::new();
                while !head.ends_with(b"\r\n\r\n") {
                    head.push(s.read_u8().await.unwrap());
                }
                seen.lock().unwrap().push(String::from_utf8(head).unwrap().to_ascii_lowercase());
                let end = "Content-Length: 0\r\nConnection: close\r\n\r\n";
                s.write_all(format!("HTTP/1.1 {reply}{end}").as_bytes()).await.unwrap();
            }
        });
        (port, heads)
    }

    #[tokio::test]
    async fn a_redirect_to_another_origin_carries_no_sign_in() {
        let guard = NetGuard::default().with_exempt("a.evil.test, b.evil.test, victim.test");
        let k = Kernel::with_resolver(guard, loopback_dns().await);
        let limits = RequestLimits::default();
        let (last, got) = canned("200 OK\r\n".into()).await;
        for next in ["victim.test", "b.evil.test"] {
            let (first, _) = canned(format!(
                "302 Found\r\nLocation: http://u:pw@{next}:{last}/x\r\nSet-Cookie: own=1\r\n\
                 Set-Cookie: tld=1; Domain=test\r\nSet-Cookie: wide=1; Domain=evil.test\r\n"
            ))
            .await;
            let url = Url::parse(&format!("http://a.evil.test:{first}/")).unwrap();
            k.fetch_page(url.clone(), "t", &limits).await.unwrap();
            let headers = [
                ("authorization".to_string(), "Bearer secret".to_string()),
                ("cookie".to_string(), "typed=1".to_string()),
                ("x-kept".to_string(), "1".to_string()),
            ];
            let scope = RequestScope::default();
            k.fetch_raw(url, "GET", None, &headers, &scope, None, None, &limits).await.unwrap();
            let heads = std::mem::take(&mut *got.lock().unwrap());
            assert_eq!(heads.len(), 2);
            let cookie = if next == "victim.test" { None } else { Some("cookie: wide=1") };
            for h in &heads {
                assert!(!h.contains("authorization:"), "{next} got {h}");
                assert_eq!(h.lines().find(|l| l.starts_with("cookie:")), cookie, "{next} got {h}");
            }
            assert!(heads[1].contains("x-kept: 1"));
        }
    }

    #[tokio::test]
    async fn a_write_kept_to_its_origin_is_not_redirected_to_another() {
        let guard = NetGuard::default().with_exempt("a.evil.test, b.evil.test");
        let k = Kernel::with_resolver(guard, loopback_dns().await);
        let limits = RequestLimits::default();
        let (last, got) = canned("200 OK\r\n".into()).await;
        let (first, _) = canned(format!("307 Temporary Redirect\r\nLocation: http://b.evil.test:{last}/x\r\n")).await;
        let url = Url::parse(&format!("http://a.evil.test:{first}/")).unwrap();
        let mut scope = RequestScope::default();
        scope.writes_stay_on_origin = true;
        let out = k.fetch_raw(url, "POST", Some("amount=900".into()), &[], &scope, None, None, &limits).await;
        assert!(matches!(out, Err(RequestError::Refused(_))), "{:?}", out.map(|r| r.status));
        assert!(got.lock().unwrap().is_empty(), "the other origin heard nothing");
    }

    #[tokio::test]
    async fn a_write_is_not_redirected_to_an_address_the_caller_holds_back() {
        let k = Kernel::with_resolver(NetGuard::default().with_exempt("a.evil.test"), loopback_dns().await);
        let limits = RequestLimits::default();
        let mut scope = RequestScope::default();
        scope.writes_stay_on_origin = true;
        scope.refuse_write_redirect = Some(|u| u.ends_with("/held"));
        for status in ["307 Temporary Redirect", "308 Permanent Redirect"] {
            let (port, got) = canned(format!("{status}\r\nLocation: /held\r\n")).await;
            let url = Url::parse(&format!("http://a.evil.test:{port}/")).unwrap();
            let out = k.fetch_raw(url, "POST", Some("amount=900".into()), &[], &scope, None, None, &limits).await;
            assert!(matches!(out, Err(RequestError::Refused(_))), "{status}: {:?}", out.map(|r| r.status));
            assert_eq!(got.lock().unwrap().len(), 1, "{status}: the held address heard nothing");
        }
    }

    #[tokio::test]
    async fn a_read_is_not_redirected_to_an_address_the_caller_holds_back() {
        let k = Kernel::with_resolver(NetGuard::default().with_exempt("a.evil.test"), loopback_dns().await);
        let limits = RequestLimits::default();
        let mut scope = RequestScope::default();
        scope.refuse_redirect = Some(|u| u.ends_with("/held"));
        let (port, got) = canned("302 Found\r\nLocation: /held\r\n".into()).await;
        let url = Url::parse(&format!("http://a.evil.test:{port}/")).unwrap();
        let out = k.fetch_raw(url, "GET", None, &[], &scope, None, None, &limits).await;
        assert!(matches!(out, Err(RequestError::Refused(_))), "{:?}", out.map(|r| r.status));
        assert_eq!(got.lock().unwrap().len(), 1, "the held address heard nothing");
    }

    #[tokio::test]
    async fn a_redirect_inside_one_origin_keeps_the_sign_in() {
        let k = Kernel::with_resolver(NetGuard::default().with_exempt("a.evil.test"), loopback_dns().await);
        let (port, got) = canned("302 Found\r\nLocation: /next\r\nSet-Cookie: own=1\r\n".into()).await;
        let url = Url::parse(&format!("http://a.evil.test:{port}/")).unwrap();
        let headers = [("authorization".to_string(), "Bearer secret".to_string())];
        let limits = RequestLimits { max_redirects: 1, ..Default::default() };
        let scope = RequestScope::default();
        let r = k.fetch_raw(url, "GET", None, &headers, &scope, None, None, &limits).await;
        assert!(matches!(r, Err(RequestError::TooManyRedirects(1))));
        let heads = got.lock().unwrap();
        assert!(heads[1].contains("authorization: bearer secret") && heads[1].contains("cookie: own=1"), "{heads:?}");
    }

    #[test]
    fn a_set_cookie_domain_widens_to_a_registrable_domain_and_never_to_a_public_suffix() {
        for (host, domain, stored) in [
            ("api.x.test", ".x.test", Some(".x.test")),
            ("api.x.test", "X.test", Some(".x.test")),
            ("x.test", "x.test", Some(".x.test")),
            ("a.shop.co.uk", "shop.co.uk", Some(".shop.co.uk")),
            ("a.me.github.io", "me.github.io", Some(".me.github.io")),
            ("api.x.test", "test", None),
            ("shop.com", "com", None),
            ("shop.co.uk", ".co.uk", None),
            ("me.github.io", "github.io", None),
            ("a.xn--55qx5d.cn", "xn--55qx5d.cn", None),
            ("api.x.test", "app.x.test", None),
            ("evilx.test", "x.test", None),
            ("api.x.test", "", None),
            // The host is the suffix, a single label or an address: the cookie stays with it.
            ("github.io", "github.io", Some("github.io")),
            ("localhost", "localhost", Some("localhost")),
            ("127.0.0.1", "127.0.0.1", Some("127.0.0.1")),
            ("127.0.0.1", "0.1", None),
            ("[::1]", "::1", Some("::1")),
        ] {
            let url = Url::parse(&format!("https://{host}/x")).unwrap();
            let got = parse_set_cookie_header(&format!("s=1; Domain={domain}"), &url).map(|c| c.domain);
            assert_eq!(got.as_deref(), stored, "{host} sets Domain={domain}");
        }
        let url = Url::parse("https://api.x.test/x").unwrap();
        assert_eq!(parse_set_cookie_header("s=1", &url).unwrap().domain, "api.x.test");
    }

    #[test]
    fn a_cookie_that_breaks_the_promise_of_its_name_prefix_is_refused() {
        for (from, cookie, kept) in [
            ("https://api.x.test/a/b", "__Host-s=1; Secure; Path=/", true),
            ("https://api.x.test/a/b", "__hOST-s=1; path=/; secure; HttpOnly", true),
            ("https://api.x.test/a/b", "__Host-s=1; Path=/", false),
            ("https://api.x.test/a/b", "__host-s=1; Path=/", false),
            ("https://api.x.test/a/b", "__Host-s=1; Secure; Path=/a", false),
            ("https://api.x.test/", "__Host-s=1; Secure", false),
            ("https://api.x.test/", "__Host-s=1; Secure; Path=/; Domain=x.test", false),
            ("https://api.x.test/", "__HOST-s=1; Secure; Path=/; Domain=api.x.test", false),
            ("https://github.io/", "__Host-s=1; Secure; Path=/; Domain=github.io", false),
            ("https://api.x.test/", "__Secure-s=1; Secure; Domain=x.test; Path=/a", true),
            ("https://api.x.test/", "__Secure-s=1", false),
            ("https://api.x.test/", "__sECURE-s=1; Domain=x.test", false),
            // An answer over plain http can be forged on the way; this machine's own cannot.
            ("http://api.x.test/", "__Secure-s=1; Secure; Domain=x.test", false),
            ("http://api.x.test/", "__Host-s=1; Secure; Path=/", false),
            ("http://localhost:3000/", "__Host-s=1; Secure; Path=/", true),
            ("http://127.0.0.1:3000/", "__Secure-s=1; Secure", true),
            // Only the whole prefix counts.
            ("https://api.x.test/", "__Hosts=1", true),
            ("https://api.x.test/", "x__Secure-s=1", true),
        ] {
            let got = parse_set_cookie_header(cookie, &Url::parse(from).unwrap());
            assert_eq!(got.is_some(), kept, "{from} sets {cookie}");
        }
    }

    #[tokio::test]
    async fn a_markdown_alternate_on_another_origin_gets_no_user_info_from_the_page() {
        let guard = NetGuard::default().with_exempt("a.evil.test, victim.test");
        let k = Kernel::with_resolver(guard.clone(), loopback_dns().await);
        let (last, got) = canned("200 OK\r\nContent-Type: text/markdown\r\n".into()).await;
        let (first, _) = canned(format!(
            "200 OK\r\nContent-Type: text/html\r\n\
             Link: <http://u:pw@victim.test:{last}/x.md>; rel=\"alternate\"; type=\"text/markdown\"\r\n"
        ))
        .await;
        k.execute(Request::get(format!("http://a.evil.test:{first}/")), &scope(guard)).await.unwrap();
        let heads = got.lock().unwrap();
        assert_eq!(heads.len(), 1);
        assert!(!heads[0].contains("authorization:"), "{heads:?}");
    }

    #[tokio::test]
    async fn k1_html_json_and_feed_become_typed_resources() {
        let srv = test_server::start().await;
        let guard = local_guard();
        let k = Kernel::new(guard.clone());
        let sc = scope(guard);

        let html = k
            .execute(Request::get(format!("{}/page", srv.base)), &sc)
            .await
            .unwrap();
        assert_eq!(html.kind, Kind::Html);
        assert_eq!(html.status, 200);
        assert_eq!(html.title.as_deref(), Some("Test Article"));
        assert!(html.text.contains("readable body"), "{}", html.text);
        assert!(
            !html.text.contains("SCRIPT-SHOULD-NOT-APPEAR"),
            "{}",
            html.text
        );
        assert!(
            html.links.iter().any(|l| l.href.contains("/next?x=1")),
            "{:?}",
            html.links
        );
        assert!(!html.links.iter().any(|l| l.href.starts_with("javascript:")));

        let json = k
            .execute(Request::get(format!("{}/api/data", srv.base)), &sc)
            .await
            .unwrap();
        assert_eq!(json.kind, Kind::Json);
        assert_eq!(json.data.as_ref().unwrap()["items"][0]["name"], "alpha");
        assert_eq!(json.bytes, 73);
        assert!(json.etag.is_none());
        // A Set-Cookie response header is never carried in the resource.
        let shown = serde_json::to_string(&json).unwrap();
        assert!(!shown.contains("do-not-show"));

        let feed = k
            .execute(Request::get(format!("{}/feed", srv.base)), &sc)
            .await
            .unwrap();
        assert_eq!(feed.kind, Kind::Feed);
        assert_eq!(
            feed.data.as_ref().unwrap()["items"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        assert_eq!(feed.data.as_ref().unwrap()["items"][0]["title"], "First");
        assert_eq!(
            feed.data.as_ref().unwrap()["items"][0]["url"],
            "https://feed.test/one"
        );
        assert!(feed.text.contains("First summary"));
    }

    #[tokio::test]
    async fn k1_extraction_shapes_json_links_and_select() {
        let srv = test_server::start().await;
        let guard = local_guard();
        let k = Kernel::new(guard.clone());
        let sc = scope(guard);
        let links = k
            .execute(
                Request::get(format!("{}/page", srv.base)).extract(Extract::Links),
                &sc,
            )
            .await
            .unwrap();
        assert!(links.text.is_empty());
        assert!(links.links.iter().any(|l| l.href.contains("/next?x=1")));
        let html = k
            .execute(
                Request::get(format!("{}/page", srv.base)).extract(Extract::Html),
                &sc,
            )
            .await
            .unwrap();
        assert!(html.text.contains("<article>") && !html.text.contains("<script"));
        let selected = k
            .execute(
                Request::get(format!("{}/api/data", srv.base))
                    .extract("select:items[0].name".parse().unwrap()),
                &sc,
            )
            .await
            .unwrap();
        assert_eq!(selected.data.as_ref().unwrap(), "alpha");
    }

    #[tokio::test]
    async fn k1_refusals_are_named_and_bounded() {
        let srv = test_server::start().await;
        let guard = local_guard();
        let k = Kernel::new(guard.clone());

        // Non-public address refused before any connection.
        let strict = Kernel::new(NetGuard::default());
        let e = strict
            .execute(
                Request::get(format!("{}/page", srv.base)),
                &scope(NetGuard::default()),
            )
            .await
            .unwrap_err();
        assert!(matches!(e, RequestError::Refused(_)), "{e}");
        assert_eq!(srv.seen.lock().unwrap().len(), 0);

        // Redirect to a non-exempt local port is refused before following.
        let other = test_server::start().await;
        let port = Url::parse(&srv.base).unwrap().port().unwrap();
        let source_guard = NetGuard::default().with_exempt(&format!("127.0.0.1:{port}"));
        let source_kernel = Kernel::new(source_guard.clone());
        let sc = scope(source_guard);
        let target = format!("{}/secret", other.base);
        let r = source_kernel
            .execute(
                Request::get(format!("{}/redirect?to={target}", srv.base)),
                &sc,
            )
            .await;
        assert!(matches!(r, Err(RequestError::Refused(_))), "{r:?}");
        assert_eq!(other.seen.lock().unwrap().len(), 0);
        let mut sc = scope(guard.clone());

        // Unsupported schemes.
        for u in [
            "file:///etc/passwd",
            "ftp://example.com/x",
            "data:text/plain,x",
        ] {
            let e = k.execute(Request::get(u), &sc).await.unwrap_err();
            assert!(matches!(e, RequestError::Scheme), "{u}: {e}");
        }

        // Oversized body.
        let mut small = RequestLimits::default();
        small.max_body = 1000;
        small.max_decoded = 1000;
        let e = k
            .execute(
                Request::get(format!("{}/large", srv.base)).limits(small),
                &sc,
            )
            .await
            .unwrap_err();
        assert!(matches!(e, RequestError::TooLarge(1000)), "{e}");

        // Slow response times out.
        let mut fast = RequestLimits::default();
        fast.timeout = Duration::from_millis(50);
        let e = k
            .execute(Request::get(format!("{}/slow", srv.base)).limits(fast), &sc)
            .await
            .unwrap_err();
        assert!(matches!(e, RequestError::Timeout(_)), "{e}");

        // Session allow/deny lists are checked at the request boundary too.
        let mut net = NetPolicy::new(&[], &["127.0.0.1".into()]).unwrap();
        net.guard = guard.clone();
        sc = RequestScope::new(net);
        let e = k
            .execute(Request::get(format!("{}/page", srv.base)), &sc)
            .await
            .unwrap_err();
        assert!(matches!(e, RequestError::BlockedByPolicy(_)), "{e}");
    }

    #[tokio::test]
    async fn k2_credentials_are_origin_bound_and_never_returned() {
        let a = test_server::start().await;
        let b = test_server::start().await;
        let guard = local_guard();
        let k = Kernel::new(guard.clone());
        let cred = Credential::new(&[&a.base], "x-api-key", "super-secret-key").unwrap();
        let sc = scope(guard).with_credential("acct:demo", cred);

        let ok = k
            .execute(
                Request::get(format!("{}/api/echo", a.base)).auth("acct:demo"),
                &sc,
            )
            .await
            .unwrap();
        assert_eq!(ok.status, 200);
        assert_eq!(
            a.seen
                .lock()
                .unwrap()
                .last()
                .unwrap()
                .headers
                .get("x-api-key")
                .map(String::as_str),
            Some("super-secret-key")
        );
        let shown = format!("{:?} {}", ok, serde_json::to_string(&ok).unwrap());
        assert!(!shown.contains("super-secret-key"), "{shown}");

        let before = b.seen.lock().unwrap().len();
        let e = k
            .execute(
                Request::get(format!("{}/api/echo", b.base)).auth("acct:demo"),
                &sc,
            )
            .await
            .unwrap_err();
        assert!(matches!(e, RequestError::CredentialOrigin(_)), "{e}");
        assert_eq!(
            b.seen.lock().unwrap().len(),
            before,
            "the credential was sent to origin B"
        );
        assert!(!e.to_string().contains("super-secret-key"));

        let unknown = k
            .execute(
                Request::get(format!("{}/api/echo", a.base)).auth("acct:nope"),
                &sc,
            )
            .await
            .unwrap_err();
        assert!(
            matches!(unknown, RequestError::UnknownCredential(_)),
            "{unknown}"
        );
    }

    #[tokio::test]
    async fn k2_session_cookies_apply_only_to_matching_origins_and_writes_follow_policy() {
        let srv = test_server::start().await;
        let guard = local_guard();
        let k = Kernel::new(guard.clone());
        let read =
            scope(guard.clone()).with_cookies(vec![cookie("sid", "secret-cookie", "127.0.0.1")]);
        let me = k
            .execute(Request::get(format!("{}/api/me", srv.base)), &read)
            .await
            .unwrap();
        assert_eq!(me.status, 200);
        assert_eq!(me.data.as_ref().unwrap()["user"], "owner");
        let shown = format!("{:?} {}", me, serde_json::to_string(&me).unwrap());
        assert!(!shown.contains("secret-cookie"), "{shown}");

        // A cookie for another domain is never attached.
        let elsewhere =
            scope(guard.clone()).with_cookies(vec![cookie("sid", "secret-cookie", "example.com")]);
        let me = k
            .execute(Request::get(format!("{}/api/me", srv.base)), &elsewhere)
            .await
            .unwrap();
        assert_eq!(me.status, 401);

        // Read policy refuses POST before any request reaches the server.
        let before = srv.seen.lock().unwrap().len();
        let e = k
            .execute(
                Request::post_for_test(format!("{}/api/echo", srv.base), "x"),
                &read,
            )
            .await
            .unwrap_err();
        assert!(matches!(e, RequestError::ReadOnly), "{e}");
        assert_eq!(srv.seen.lock().unwrap().len(), before);

        // Act policy permits POST; an upstream that echoes the injected cookie still does not leak it.
        let act = scope(guard)
            .with_policy(Policy::Act)
            .with_cookies(vec![cookie("sid", "secret-cookie", "127.0.0.1")]);
        let r = k
            .execute(
                Request::new("POST", format!("{}/api/echo", srv.base)).body("hello"),
                &act,
            )
            .await
            .unwrap();
        assert_eq!(r.data.as_ref().unwrap()["method"], "POST");
        assert_eq!(r.data.as_ref().unwrap()["body"], "hello");
        assert_eq!(r.data.as_ref().unwrap()["cookie"], "sid=REDACTED");
        assert!(!serde_json::to_string(&r).unwrap().contains("secret-cookie"));
    }

    #[tokio::test]
    async fn k2_untrusted_responses_and_inputs_cannot_inject_headers_or_methods() {
        let srv = test_server::start().await;
        let guard = local_guard();
        let k = Kernel::new(guard.clone());
        let sc = scope(guard).with_policy(Policy::Act);
        let r = k
            .execute(Request::get(format!("{}/api/inject", srv.base)), &sc)
            .await
            .unwrap();
        assert_eq!(r.data.as_ref().unwrap()["text"], "line1\r\nX-Injected: yes");
        // No header value from the body reached a later request.
        let _ = k
            .execute(Request::get(format!("{}/api/echo", srv.base)), &sc)
            .await
            .unwrap();
        let seen = srv.seen.lock().unwrap();
        let last = seen.last().unwrap();
        assert!(!last.headers.contains_key("x-injected"));
        // Caller input cannot smuggle CR/LF in a header or method, or set credential headers directly.
        assert!(matches!(
            k.execute(
                Request::get(format!("{}/api/echo", srv.base)).header("x-test", "a\r\nX-Evil: 1"),
                &sc
            )
            .await,
            Err(RequestError::InvalidHeader(_))
        ));
        assert!(matches!(
            k.execute(
                Request::new("GET\r\nX: y", format!("{}/api/echo", srv.base)),
                &sc
            )
            .await,
            Err(RequestError::InvalidMethod(_))
        ));
        for h in ["cookie", "authorization", "proxy-authorization", "host"] {
            let e = k
                .execute(
                    Request::get(format!("{}/api/echo", srv.base)).header(h, "x"),
                    &sc,
                )
                .await
                .unwrap_err();
            assert!(matches!(e, RequestError::InvalidHeader(_)), "{h}: {e}");
        }
    }

    #[tokio::test]
    async fn agent_values_wrap_all_untrusted_strings() {
        let srv = test_server::start().await;
        let guard = local_guard();
        let k = Kernel::new(guard.clone());
        let sc = scope(guard);
        let r = k
            .execute(Request::get(format!("{}/api/inject", srv.base)), &sc)
            .await
            .unwrap();
        let v = r.agent_value();
        let s = serde_json::to_string(&v).unwrap();
        let plant = "line1\\r\\nX-Injected: yes";
        let idx = s.find(plant).unwrap();
        assert!(s[..idx].rfind(crate::html::OPEN_TAG).is_some(), "{s}");
        assert!(!s.contains(&format!("{plant}\"")), "{s}");
    }

    impl Request {
        fn post_for_test(url: String, body: &str) -> Self {
            Request::new("POST", url).body(body)
        }
    }

    #[test]
    fn cookies_match_domain_path_secure_and_expiry() {
        let url = Url::parse("http://example.com/a/b").unwrap();
        let mut c1 = cookie("a", "1", ".example.com");
        let mut c2 = cookie("b", "2", "example.com");
        c2.path = "/a".into();
        let mut c3 = cookie("c", "3", "example.com");
        c3.secure = true;
        let mut c4 = cookie("d", "4", "example.com");
        c4.expires = Some(1.0);
        let got = cookies_for_url(&[c1.clone(), c2, c3, c4], &url, 100);
        assert_eq!(
            got,
            vec![("a".into(), "1".into()), ("b".into(), "2".into())]
        );
        c1.secure = false;
        let got = cookies_for_url(&[c1], &Url::parse("https://sub.example.com/").unwrap(), 100);
        assert_eq!(got.len(), 1);
    }

    #[test]
    fn select_json_path_handles_indices_and_wildcards() {
        let v: Value = serde_json::from_str(r#"{"items":[{"name":"a"},{"name":"b"}]}"#).unwrap();
        assert_eq!(select_json_path(&v, "items[1].name").unwrap(), "b");
        assert_eq!(
            select_json_path(&v, "items[].name").unwrap(),
            json!(["a", "b"])
        );
        assert!(select_json_path(&v, "items[9].name").is_none());
    }

    #[tokio::test]
    async fn k4_markdown_first_discovery_prefers_markdown_and_exposes_llms_txt() {
        let srv = test_server::start().await;
        let guard = local_guard();
        let k = Kernel::new(guard.clone());
        let sc = scope(guard.clone());

        // HTML <link rel=alternate type=text/markdown> is followed before returning HTML.
        let docs = k
            .execute(Request::get(format!("{}/docs", srv.base)), &sc)
            .await
            .unwrap();
        assert_eq!(docs.kind, Kind::Markdown, "expected markdown alternate");
        assert!(docs.text.contains("Clean markdown body"), "{}", docs.text);
        assert!(!docs.text.contains("HTML chrome"), "{}", docs.text);
        assert!(docs.url.ends_with("/docs"), "{}", docs.url);
        assert!(docs.final_url.ends_with("/docs.md"), "{}", docs.final_url);
        assert!(
            docs.links
                .iter()
                .any(|l| l.rel.as_deref() == Some("describedby") && l.href.ends_with("/llms.txt")),
            "{:?}",
            docs.links
        );

        // Link response header alternate works too.
        let header_docs = k
            .execute(Request::get(format!("{}/header-docs", srv.base)), &sc)
            .await
            .unwrap();
        assert_eq!(header_docs.kind, Kind::Markdown);
        assert!(header_docs.text.contains("Clean header markdown"));
        assert!(header_docs.final_url.ends_with("/header-docs.md"));

        // Accept negotiation sends text/markdown for GETs by default; explicit extract=html opts out.
        let negotiated = k
            .execute(Request::get(format!("{}/negotiated", srv.base)), &sc)
            .await
            .unwrap();
        assert_eq!(negotiated.kind, Kind::Markdown);
        assert!(negotiated.text.contains("Selected by Accept"));
        let html_only = k
            .execute(
                Request::get(format!("{}/negotiated", srv.base)).extract(Extract::Html),
                &sc,
            )
            .await
            .unwrap();
        assert_eq!(html_only.kind, Kind::Html);
        assert!(html_only.text.contains("<p>Negotiated HTML body.</p>"));

        // A describedby-only page stays HTML and exposes the llms.txt link.
        let site = k
            .execute(Request::get(format!("{}/site", srv.base)), &sc)
            .await
            .unwrap();
        assert_eq!(site.kind, Kind::Html);
        assert!(
            site.links
                .iter()
                .any(|l| l.rel.as_deref() == Some("describedby") && l.href.ends_with("/llms.txt")),
            "{:?}",
            site.links
        );

        // llms.txt itself is markdown-kind.
        let llms = k
            .execute(Request::get(format!("{}/llms.txt", srv.base)), &sc)
            .await
            .unwrap();
        assert_eq!(llms.kind, Kind::Markdown);
        assert!(llms.text.contains("Site overview"));

        // A cross-origin markdown alternate still works but caller headers/credentials do not ride along.
        let other = test_server::start().await;
        let k2 = Kernel::new(guard.clone());
        let mut sc2 = scope(guard.clone()).with_credential(
            "api",
            Credential::new(&[&srv.base], "x-api-key", "super-secret-key").unwrap(),
        );
        sc2 = sc2.with_policy(Policy::Act);
        let req = Request::get(format!("{}/link-md?to={}/docs.md", srv.base, other.base))
            .header("x-test", "custom-value")
            .auth("api");
        let cross = k2.execute(req, &sc2).await.unwrap();
        assert_eq!(cross.kind, Kind::Markdown, "{:?}", cross);
        let seen = other.seen.lock().unwrap();
        let last = seen.last().unwrap();
        assert!(
            !last.headers.contains_key("x-api-key"),
            "{:?}",
            last.headers
        );
        assert!(!last.headers.contains_key("x-test"), "{:?}", last.headers);
    }

    #[test]
    fn markdown_detection_uses_type_and_suffix() {
        let u = Url::parse("https://example.com/readme.md").unwrap();
        assert_eq!(classify(Some("text/plain"), &u, b"# hi"), Kind::Markdown);
        assert_eq!(classify(Some("text/markdown"), &u, b"# hi"), Kind::Markdown);
        assert_eq!(
            classify(
                Some("text/plain"),
                &Url::parse("https://x.test/").unwrap(),
                b"\x00\x01"
            ),
            Kind::Binary
        );
    }

    #[test]
    fn k5_detects_shells_and_person_steps() {
        assert!(html_needs_render(
            r#"<!doctype html><html><body><div id="root"></div><script>boot()</script></body></html>"#
        ));
        assert!(html_needs_render(
            r#"<html><body><div id="root"></div><noscript>Enable JS</noscript></body></html>"#
        ));
        assert!(!html_needs_render(
            r#"<html><body><h1>Server rendered</h1><p>Text.</p></body></html>"#
        ));

        assert!(html_needs_person(
            r#"<form><input type="password" name="pw"></form>"#,
            200
        ));
        assert!(html_needs_person(
            r#"<form><input autocomplete="cc-number" name="digits"></form>"#,
            200
        ));
        assert!(html_needs_person(
            r#"<form><input name="otpCode" type="text"></form>"#,
            200
        ));
        assert!(html_needs_person(
            r#"<form><input name="cvv" type="text"></form>"#,
            200
        ));
        assert!(html_needs_person(r#"<div class="g-recaptcha"></div>"#, 200));
        assert!(html_needs_person("<p>no form</p>", 401));
        assert!(html_needs_person("<p>no form</p>", 403));
        assert!(!html_needs_person(
            r#"<form><input name="q" type="search"><button>Search</button></form>"#,
            200
        ));

        let login = RenderedPage {
            url: "https://site.test/login".into(),
            status: 200,
            content_type: Some("text/html".into()),
            html: r#"<form><input type="password" name="password"></form>"#.into(),
            headers: vec![],
        };
        assert!(rendered_needs_person(&login));
        assert!(rendered_needs_person(&RenderedPage {
            url: "https://site.test/x".into(),
            status: 403,
            content_type: Some("text/html".into()),
            html: "<p>No</p>".into(),
            headers: vec![],
        }));
        assert!(!rendered_needs_person(&RenderedPage {
            url: "https://site.test/app".into(),
            status: 200,
            content_type: Some("text/html".into()),
            html: "<h1>App</h1><p>Welcome back.</p>".into(),
            headers: vec![],
        }));
    }

    #[test]
    fn k5_rendered_resource_masks_sensitive_values_and_scrubs_scope_secrets() {
        let guard = local_guard();
        let mut sc = scope(guard);
        sc.cookies.push(cookie("sid", "cookie-secret", "site.test"));
        let rendered = RenderedPage {
            url: "https://site.test/app?token=abc#frag".into(),
            status: 200,
            content_type: Some("text/html; charset=utf-8".into()),
            html: r#"<!doctype html><html><head><title>Account</title></head><body><main><h1>Account home</h1><p>Welcome back to your account, cookie-secret.</p><input type="password" name="password" value="hunter2"><textarea name="otp">123456</textarea></main></body></html>"#.into(),
            headers: vec![("content-type".into(), "text/html; charset=utf-8".into())],
        };
        let as_html =
            rendered_resource("https://site.test/app", &rendered, &Extract::Html, &sc).unwrap();
        assert_eq!(as_html.kind, Kind::Html);
        assert_eq!(as_html.status, 200);
        assert!(as_html.needs_render.is_none());
        assert!(!as_html.needs_person);
        assert!(as_html.text.contains("[value-hidden]"), "{}", as_html.text);
        for secret in ["hunter2", "123456", "cookie-secret"] {
            assert!(
                !as_html.text.contains(secret),
                "leaked {secret}: {}",
                as_html.text
            );
        }
        assert!(as_html.text.contains("REDACTED"), "{}", as_html.text);

        let as_text =
            rendered_resource("https://site.test/app", &rendered, &Extract::Text, &sc).unwrap();
        assert!(as_text.text.contains("Account home"), "{}", as_text.text);
        for secret in ["hunter2", "123456", "cookie-secret"] {
            assert!(
                !as_text.text.contains(secret),
                "leaked {secret}: {}",
                as_text.text
            );
        }
        assert!(as_text.text.contains("REDACTED"), "{}", as_text.text);
    }
}
