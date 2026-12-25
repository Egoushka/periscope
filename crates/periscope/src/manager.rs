//! Owns the sessions: open, close, hand-off, escalation, profiles, audit. One context per session.
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde::Serialize;
use serde_json::{Value, json};
use periscope_driver::StorageState;
use tokio::sync::{Mutex, Notify, broadcast, watch};
use url::Url;

use crate::adapter::Connector;
use crate::audit::{AuditLog, Entry};
use crate::auth::Tier as Caller;
use crate::capacity::{self, Candidate, Decision};
use crate::driver_seam::{ContextHost, InputEvent, PageDriver};
use crate::escalation::{self, Plan, Signals, Trigger};
use crate::handoff::{self, Blocklist, DoneWhen, Handoff, Readback, State};
use crate::netpolicy::{NetGuard, NetPolicy};
use crate::people;
use crate::profiles::{ProfileError, ProfileInfo, ProfileStore};
use crate::registry::{CostBook, Driver, Engine, EngineInfo, Registry, Tier};
use crate::request::{Credential, Kernel, Mode, Request, RequestError, RequestScope, Resource};
use crate::safety::Policy;
use crate::search::{SearchResult, SearchSource};
use crate::util;

const MB: u64 = 1024 * 1024;

/// Bounds on how long anything may live or wait. Defaults are defined here once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// A session with no agent or owner activity this long is closed.
    pub idle_secs: u64,
    /// The same for a session in a hand-off, and how long an unanswered hand-off is awaited.
    pub handoff_secs: u64,
    /// Upper bound for `wait_for`'s `timeout_ms`.
    pub wait_max_ms: u64,
    /// `request` calls one session may make before the request budget refuses more.
    pub request_budget: u64,
    /// Upstream response bytes one session may fetch before the byte budget refuses more.
    pub request_byte_budget: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            idle_secs: 900,
            handoff_secs: 1800,
            wait_max_ms: 60_000,
            request_budget: 10_000,
            request_byte_budget: 256 * MB,
        }
    }
}

impl Limits {
    pub fn from_env() -> Self {
        let d = Self::default();
        let get = |k: &str, d: u64| {
            std::env::var(k)
                .ok()
                .and_then(|v| v.trim().parse().ok())
                .filter(|v| *v > 0)
                .unwrap_or(d)
        };
        Limits {
            idle_secs: get("PERISCOPE_IDLE_SECS", d.idle_secs),
            handoff_secs: get("PERISCOPE_HANDOFF_SECS", d.handoff_secs),
            wait_max_ms: get("PERISCOPE_WAIT_MAX_MS", d.wait_max_ms),
            request_budget: get("PERISCOPE_REQUEST_BUDGET", d.request_budget),
            request_byte_budget: get("PERISCOPE_REQUEST_BYTE_BUDGET", d.request_byte_budget),
        }
    }
}

#[derive(Debug, Clone, thiserror::Error)]
pub enum ManagerError {
    #[error("no such session")]
    NotFound,
    #[error("{0}")]
    Invalid(String),
    #[error("{0}")]
    Conflict(String),
    #[error("{0}")]
    Capacity(String),
    #[error("{0}")]
    Driver(String),
    #[error("{0}")]
    Profile(String),
    #[error("{0}")]
    Storage(String),
    #[error("{0}")]
    Request(#[from] RequestError),
    #[error("input is accepted only while the person drives this session")]
    NotDriving,
}

impl From<ProfileError> for ManagerError {
    fn from(e: ProfileError) -> Self {
        match e {
            ProfileError::NotFound => ManagerError::Invalid(e.to_string()),
            ProfileError::BadName => ManagerError::Invalid(e.to_string()),
            _ => ManagerError::Profile(e.to_string()),
        }
    }
}

/// Why a session with host rules must not run on `engine`; `None` when it may.
fn host_rules_refusal(engine: Engine, net: &NetPolicy) -> Option<String> {
    (!net.is_empty() && !engine.enforces_host_rules()).then(|| {
        format!(
            "{} cannot enforce a domain policy at the network level; use chromium or engine=auto",
            engine.name()
        )
    })
}

fn drv<E: std::fmt::Display>(e: E) -> ManagerError {
    ManagerError::Driver(e.to_string())
}

#[derive(Debug, Clone)]
pub struct OpenRequest {
    /// `auto` or an engine name.
    pub engine: String,
    pub profile: Option<String>,
    pub purpose: String,
    pub policy: Policy,
    pub driver: Driver,
    pub actor: String,
    /// Sites the session may reach; empty means no restriction.
    pub net: NetPolicy,
    /// Who opened it; later access is checked against these two.
    pub person: String,
    pub owner_tier: Caller,
}

/// The caller of a manager method: whose data it may reach, and with which tier.
/// derive: a page that answers does so in milliseconds; one stuck in script never does, and the person is waiting.
const STOP_URL_WITHIN: std::time::Duration = std::time::Duration::from_secs(2);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Who {
    pub person: String,
    pub tier: Caller,
}

impl Who {
    pub fn new(person: impl Into<String>, tier: Caller) -> Self {
        Who {
            person: person.into(),
            tier,
        }
    }

    /// The built-in person at the owner tier.
    pub fn owner() -> Self {
        Who::new(people::BUILT_IN, Caller::Owner)
    }
}

/// Contract `Session` JSON.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionView {
    pub id: String,
    pub engine: &'static str,
    pub tier: Tier,
    pub profile: Option<String>,
    pub policy: Policy,
    pub purpose: String,
    pub state: State,
    pub driver: &'static str,
    pub url: String,
    pub viewer: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub escalated_from: Option<&'static str>,
    /// Present when the session runs on a weaker engine than it should, or without part of its profile: say it to whoever reads the session.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub degraded: Option<String>,
    pub handoff_reason: Option<String>,
    pub created_at: String,
    pub last_activity_at: String,
    pub context_cost_mb: Option<u64>,
}

/// The one lookup for caller-facing access. A session belongs to one person: another person, an admin
/// included, gets NotFound (never Forbidden, so existence does not leak). Within the person, an Agent sees
/// only Agent-opened sessions. Every public `Manager` method that takes a session id goes through this;
/// the id-only helpers (`record`, `check_done`, `check_break`, `escalate`, `expire_handoff`, `wait_handback`,
/// `blocked_note`, `activity`, `meter`) are called only after a check here in the same handler.
fn visible<'a>(
    sessions: &'a HashMap<String, Session>,
    id: &str,
    who: &Who,
) -> Result<&'a Session, ManagerError> {
    sessions
        .get(id)
        .filter(|s| s.seen_by(who))
        .ok_or(ManagerError::NotFound)
}

fn visible_mut<'a>(
    sessions: &'a mut HashMap<String, Session>,
    id: &str,
    who: &Who,
) -> Result<&'a mut Session, ManagerError> {
    sessions
        .get_mut(id)
        .filter(|s| s.seen_by(who))
        .ok_or(ManagerError::NotFound)
}

struct Session {
    id: String,
    person: String,
    owner_tier: Caller,
    engine: Engine,
    pinned: bool,
    profile: Option<String>,
    policy: Policy,
    purpose: String,
    handoff: Handoff,
    net: Arc<NetPolicy>,
    done_when: Option<DoneWhen>,
    blocks: Blocklist,
    page: Arc<dyn PageDriver>,
    audit: AuditLog,
    created: u64,
    last_activity: u64,
    cost: Option<u64>,
    escalated_from: Option<Engine>,
    /// Set when `auto` had to settle for the fetch tier: what the session lacks and which engines refused it.
    degraded: Option<String>,
    url_at_handoff: String,
    /// Pages the person clicked or typed on since they got control; kept from the agent at hand-back
    /// when the hand-off was sensitive, the person asked for it, or the agent never asked for the take-over.
    acted_on: Vec<String>,
    /// The person took control without the agent asking.
    unasked: bool,
    /// Serializes rendered transports on this session's one page.
    render_lock: Arc<tokio::sync::Mutex<()>>,
    viewers: Arc<AtomicUsize>,
    released: Arc<Notify>,
    events: broadcast::Sender<Value>,
}

impl Session {
    fn seen_by(&self, who: &Who) -> bool {
        // An agent's token sees no session of the person's, and a reader none that acts.
        let may = match who.tier {
            Caller::Owner => true,
            Caller::Act => self.owner_tier != Caller::Owner,
            Caller::Agent => self.owner_tier == Caller::Agent,
            // The routes turn a device into its person before asking; anything else that comes with one sees nothing.
            Caller::Device => false,
        };
        self.person == who.person && may
    }

    /// The caller identity this session was opened with, for work the control plane does on its behalf.
    fn opener(&self) -> Who {
        Who {
            person: self.person.clone(),
            tier: self.owner_tier,
        }
    }
}

/// Counts a live viewer so capacity will not close its session.
pub struct ViewerGuard(Arc<AtomicUsize>);
impl Drop for ViewerGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// What a stop did.
#[derive(Debug, serde::Serialize)]
pub struct Stopped {
    pub stopped: bool,
    pub since: u64,
    pub taken: usize,
    pub closed: usize,
}

pub struct Manager {
    registry: Arc<Registry>,
    connector: Arc<dyn Connector>,
    profiles: ProfileStore,
    costs: Mutex<CostBook>,
    data_dir: std::path::PathBuf,
    guard: NetGuard,
    /// The last answer of the engine probe and when it began, so callers that waited for one probe share it.
    probed: Mutex<Option<(std::time::Instant, HashMap<Engine, String>)>>,
    notify_url: Option<String>,
    approvals: crate::approvals::Approvals,
    script_slots: crate::script::Slots,
    public_url: Option<String>,
    sessions: Mutex<HashMap<String, Session>>,
    /// Per session: the page URL the running token total belongs to, and the total.
    tokens: std::sync::Mutex<HashMap<String, (String, u64)>>,
    /// Last snapshot handed to the agent per session, the base for the next diff. Dropped when the session ends.
    pub(crate) snapshots: Mutex<HashMap<String, periscope_driver::Snapshot>>,
    limits: Limits,
    /// One pooled HTTP client for the request kernel, sharing the same network guard as navigation.
    kernel: Kernel,
    /// Per-person credential references; values are injected at egress and never shown.
    credentials: std::sync::Mutex<HashMap<String, HashMap<String, Credential>>>,
    /// Per-person configured search sources; no built-in third-party source.
    search_sources: std::sync::Mutex<HashMap<String, Vec<SearchSource>>>,
    /// Per-session GET cache: session id -> cache key -> resource + freshness. Dropped when the session ends.
    resource_cache: std::sync::Mutex<HashMap<String, HashMap<String, CacheEntry>>>,
    /// Concurrent identical requests in a session share one upstream call until it answers.
    inflight: std::sync::Mutex<HashMap<String, Arc<Flight>>>,
    /// Per-session request count and upstream response bytes against the configured budgets.
    budgets: std::sync::Mutex<HashMap<String, BudgetUsage>>,
    /// Pending render/hand-off continuations keyed by an opaque per-request token. Dropped with the session.
    continuations: std::sync::Mutex<HashMap<String, Continuation>>,
    /// People an admin has switched off: no new session for them, checked under the same lock that closes theirs.
    barred: std::sync::Mutex<std::collections::HashSet<String>>,
    stops: crate::stop::Stops,
}

/// A request paused for a person: only this descriptor resumes under its token.
struct Continuation {
    session: String,
    request: Request,
}

struct ContinuationGuard<'a> {
    manager: &'a Manager,
    token: String,
}

impl Drop for ContinuationGuard<'_> {
    fn drop(&mut self) {
        self.manager
            .continuations
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.token);
    }
}

fn renderable_request(req: &Request) -> bool {
    req.method.trim().eq_ignore_ascii_case("GET")
        && req.body.is_none()
        && req.auth.is_none()
        && req.headers.is_empty()
}

fn withheld_error() -> ManagerError {
    ManagerError::Conflict("that address is withheld from you after a hand-off".into())
}

/// A cached GET resource plus when it may be served without revalidation (`None` = stale now).
#[derive(Debug, Clone)]
struct CacheEntry {
    resource: Resource,
    fresh_until: Option<tokio::time::Instant>,
}

impl CacheEntry {
    fn is_fresh(&self, now: tokio::time::Instant) -> bool {
        self.fresh_until.is_some_and(|until| now < until)
    }

    fn has_validator(&self) -> bool {
        self.resource.etag.is_some() || self.resource.last_modified.is_some()
    }
}

/// Response cache rules: no-store or `Vary: *` never cache; `no-cache`/`max-age=0` are stale at
/// once; a positive `max-age` is fresh for that long (capped at an hour); otherwise a validator
/// makes the entry stale-at-once (revalidate next time) and a plain response stays fresh briefly.
fn cache_entry_from(resource: Resource, now: tokio::time::Instant) -> Option<CacheEntry> {
    let cc = resource
        .cache_control
        .as_deref()
        .unwrap_or("")
        .to_ascii_lowercase();
    let mut no_store = false;
    let mut no_cache = false;
    let mut max_age: Option<u64> = None;
    for part in cc.split(',') {
        let p = part.trim();
        if p.is_empty() {
            continue;
        }
        let (name, value) = p
            .split_once('=')
            .map(|(k, v)| (k.trim(), v.trim().trim_matches('"')))
            .unwrap_or((p, ""));
        match name {
            "no-store" => no_store = true,
            "no-cache" => no_cache = true,
            "max-age" => {
                if let Ok(secs) = value.parse::<u64>() {
                    max_age = Some(secs);
                }
            }
            _ => {}
        }
    }
    let vary_star = resource
        .vary
        .as_deref()
        .is_some_and(|v| v.split(',').any(|x| x.trim() == "*"));
    if no_store || vary_star {
        return None;
    }
    let validated = resource.etag.is_some() || resource.last_modified.is_some();
    let fresh_until = if no_cache {
        None
    } else if let Some(secs) = max_age {
        if secs == 0 {
            None
        } else {
            Some(now + std::time::Duration::from_secs(secs.min(3600)))
        }
    } else if validated {
        None
    } else {
        Some(now + std::time::Duration::from_secs(300))
    };
    if fresh_until.is_none() && !validated {
        return None;
    }
    Some(CacheEntry {
        resource,
        fresh_until,
    })
}

/// One shared upstream fetch; watch waiters read the same result.
struct Flight {
    tx: watch::Sender<Option<Result<Resource, RequestError>>>,
}

/// Removes the flight entry on every exit path and releases waiters with a named error if the
/// leader is cancelled before it could answer.
struct FlightGuard<'a> {
    manager: &'a Manager,
    key: String,
    finished: bool,
}

impl Drop for FlightGuard<'_> {
    fn drop(&mut self) {
        let mut flights = self
            .manager
            .inflight
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(f) = flights.remove(&self.key) {
            if !self.finished {
                let _ = f.tx.send(Some(Err(RequestError::Http(
                    "the shared request was cancelled".into(),
                ))));
            }
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct BudgetUsage {
    requests: u64,
    bytes: u64,
}

pub use periscope_http::util::estimate_tokens;

/// Cache key for an idempotent GET: method+URL+extract+auth+headers plus the scope's cookie and
/// credential fingerprint, hashed so no header or secret is retained in the key itself.
fn request_cache_key(req: &Request, scope: &RequestScope) -> Option<String> {
    use sha2::Digest as _;
    if !req.method.trim().eq_ignore_ascii_case("GET") || req.body.is_some() {
        return None;
    }
    let mut u = url::Url::parse(&req.url).ok()?;
    u.set_fragment(None);
    if !matches!(u.scheme(), "http" | "https") {
        return None;
    }
    let mut parts = vec![
        format!("GET {}", u.as_str()),
        format!("mode={:?}", req.mode),
        format!("extract={:?}", req.extract),
        format!("auth={}", req.auth.as_deref().unwrap_or("")),
        format!("scope={}", crate::request::scope_fingerprint(scope)),
    ];
    let mut headers: Vec<String> = req
        .headers
        .iter()
        .map(|(k, v)| format!("{}={}", k.to_ascii_lowercase(), v))
        .collect();
    headers.sort();
    parts.extend(headers);
    let digest = sha2::Sha256::digest(parts.join("\n").as_bytes());
    Some(digest.iter().map(|b| format!("{b:02x}")).collect())
}

/// The one sentence a caller gets when `auto` settled for fetch because the browser engines refused.
/// The fixed words for a driver error. A `&'static str`, so nothing from the error itself (an address, a
/// debugging path, a service name) can ride along to an agent.
fn unreachable_why(err: &periscope_driver::Error) -> &'static str {
    match err {
        periscope_driver::Error::Timeout(_) => "it did not answer in time",
        periscope_driver::Error::Closed => "it closed the connection",
        periscope_driver::Error::Connect(m) if m.contains("403") || m.contains("401") => {
            "it refused the control plane"
        }
        periscope_driver::Error::Connect(m) if m.contains("not configured") => {
            "it is not configured"
        }
        _ => "it could not be connected to",
    }
}

/// Opens a page with the saved state. Restoring an origin's storage loads a page of it, so an origin the session's
/// lists refuse is left out, and the second value says which: a session never loads one, and still opens.
async fn open_page(
    host: &dyn ContextHost,
    state: Option<StorageState>,
    net: &NetPolicy,
    for_person: bool,
) -> Result<(Arc<dyn PageDriver>, Option<String>), ManagerError> {
    let mut skipped = Vec::new();
    let state = state.map(|mut s| {
        s.origins.retain(|o| {
            let ok = net.is_empty() || (Url::parse(&o.origin).is_ok() && net.check_lists(&o.origin).is_ok());
            if !ok {
                skipped.push(handoff::origin_only(&o.origin));
            }
            ok
        });
        s
    });
    let page = if for_person {
        host.new_person_page(state.as_ref(), net).await
    } else {
        host.new_page(state.as_ref(), net).await
    }
    .map_err(drv)?;
    let note = (!skipped.is_empty()).then(|| {
        format!(
            "the saved storage of {} was not restored, because this session's allow and deny lists refuse it",
            skipped.join(", ")
        )
    });
    Ok((Arc::from(page), note))
}

fn degraded_note(passed: &[String]) -> String {
    format!(
        "opened on the fetch tier (plain HTTP: no JavaScript, no click or type, no screenshot) because no browser engine took the session: {}",
        passed.join("; ")
    )
}

impl Manager {
    pub fn new(
        registry: Arc<Registry>,
        connector: Arc<dyn Connector>,
        profiles: ProfileStore,
        costs: CostBook,
        data_dir: std::path::PathBuf,
    ) -> Self {
        let guard = NetGuard::from_env().with_services(registry.service_hosts());
        let kernel = Kernel::new(guard.clone());
        let mut search_sources: HashMap<String, Vec<SearchSource>> = HashMap::new();
        if let Ok(raw) = std::env::var("PERISCOPE_SEARCH_SOURCES") {
            if !raw.trim().is_empty() {
                match crate::search::parse_configured_sources(&raw) {
                    Ok(list) => {
                        for (person, source) in list {
                            search_sources.entry(person).or_default().push(source);
                        }
                    }
                    Err(_) => {
                        tracing::warn!("ignoring PERISCOPE_SEARCH_SOURCES: invalid configuration")
                    }
                }
            }
        }
        Self {
            registry,
            connector,
            profiles,
            costs: Mutex::new(costs),
            stops: crate::stop::Stops::new(data_dir.clone()),
            data_dir,
            guard,
            kernel,
            credentials: Default::default(),
            search_sources: std::sync::Mutex::new(search_sources),
            resource_cache: Default::default(),
            inflight: Default::default(),
            budgets: Default::default(),
            continuations: Default::default(),
            probed: Default::default(),
            notify_url: None,
            approvals: Default::default(),
            script_slots: Default::default(),
            public_url: None,
            sessions: Mutex::new(HashMap::new()),
            tokens: Default::default(),
            snapshots: Default::default(),
            limits: Limits::default(),
            barred: Default::default(),
        }
    }

    /// Registers a credential reference scoped to one person and exact origins.
    pub fn add_credential(
        &self,
        person: &str,
        reference: impl Into<String>,
        credential: Credential,
    ) {
        self.credentials
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(person.to_string())
            .or_default()
            .insert(reference.into(), credential);
    }

    /// Registers one search source for a person (replacing an existing source with the same id).
    pub fn add_search_source(&self, person: &str, source: SearchSource) -> Result<(), String> {
        crate::search::validate_source(&source)?;
        let mut all = self
            .search_sources
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let list = all.entry(person.to_string()).or_default();
        if let Some(existing) = list.iter_mut().find(|s| s.id == source.id) {
            *existing = source;
        } else {
            list.push(source);
        }
        Ok(())
    }

    pub fn with_limits(mut self, limits: Limits) -> Self {
        self.limits = limits;
        self
    }

    pub fn limits(&self) -> Limits {
        self.limits
    }

    #[cfg(test)]
    pub(crate) fn has_request_state(&self, id: &str) -> bool {
        let cached = self
            .resource_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(id);
        let budgeted = self
            .budgets
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(id);
        let prefix = format!("{id}\0");
        let flying = self
            .inflight
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .any(|k| k.starts_with(&prefix));
        let continuing = self
            .continuations
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .any(|c| c.session == id);
        cached || budgeted || flying || continuing
    }

    /// Adds `bytes` to the session's running total for the page at `url` (a new URL starts a new
    /// page). Returns (tokens for this result, total for this page), both estimates.
    pub fn meter(&self, id: &str, url: &str, bytes: usize) -> (u64, u64) {
        let t = estimate_tokens(bytes);
        let mut m = self.tokens.lock().unwrap();
        let e = m.entry(id.to_string()).or_default();
        if e.0 != url {
            *e = (url.to_string(), 0);
        }
        e.1 += t;
        (t, e.1)
    }

    /// Charges bytes to the session's current page total without resetting it (for non-navigation
    /// tools like search whose result is not a new page).
    pub fn meter_charge(&self, id: &str, bytes: usize) -> (u64, u64) {
        let t = estimate_tokens(bytes);
        let mut m = self.tokens.lock().unwrap();
        let e = m.entry(id.to_string()).or_default();
        e.1 += t;
        (t, e.1)
    }

    /// Replaces the env-derived guard (tests set the local-fixture exemption here, not through process env).
    pub fn with_private_hosts(mut self, list: &str) -> Self {
        self.guard = NetGuard::default()
            .with_exempt(list)
            .with_services(self.registry.service_hosts());
        self.kernel.set_guard(self.guard.clone());
        self
    }

    /// Builds the per-request scope of a session: exported cookie jar, policy, domain lists and
    /// per-person credential references. Requires the session to belong to the caller and the
    /// agent to be driving; `block_url` additionally checks withholding for that target.
    pub(crate) async fn session_scope(
        &self,
        who: &Who,
        id: &str,
        block_url: Option<&str>,
    ) -> Result<
        (
            Arc<dyn PageDriver>,
            RequestScope,
            Engine,
            Arc<tokio::sync::Mutex<()>>,
        ),
        ManagerError,
    > {
        let (page, policy, net, engine, render_lock) = {
            let sessions = self.sessions.lock().await;
            let s = visible(&sessions, id, who)?;
            if !s.handoff.agent_may_act() {
                return Err(ManagerError::Conflict(format!(
                    "the session is {:?}; the agent may act only while it drives",
                    s.handoff.state()
                )));
            }
            if let Some(url) = block_url {
                if s.blocks.is_blocked(url) {
                    return Err(withheld_error());
                }
            }
            (
                s.page.clone(),
                s.policy,
                s.net.clone(),
                s.engine,
                s.render_lock.clone(),
            )
        };
        let state = page.export_state().await.ok();
        let cookies = state.map(|s| s.cookies).unwrap_or_default();
        let credentials = self
            .credentials
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&who.person)
            .cloned()
            .unwrap_or_default();
        let mut scope = RequestScope::new((*net).clone())
            .with_policy(policy)
            .with_cookies(cookies);
        scope.credentials = credentials;
        // An approval for a write is for the address the agent named.
        scope.writes_stay_on_origin = true;
        scope.refuse_write_redirect = Some(|url| crate::risk::sensitive_address(url).is_some());
        Ok((page, scope, engine, render_lock))
    }

    /// One request on the session's behalf: same cookie jar, domain policy and write policy as the page.
    /// The session must belong to the caller, the agent must be driving, and withheld targets are refused.
    /// HTTP GETs are cached per session (keyed by the jar/credentials so two persons never share),
    /// stale entries revalidate with validators, concurrent identical calls share one upstream request,
    /// and every session has named request-count and response-byte budgets. `auto` escalates a shell
    /// or login step to the session's rendered page; `render` runs the session page directly and
    /// pauses for a person when the page asks for a password, card, one-time code or captcha.
    pub async fn request(
        &self,
        who: &Who,
        id: &str,
        actor: &str,
        req: Request,
    ) -> Result<Resource, ManagerError> {
        let target = crate::request::audit_target(&req.url);
        let refused_target = if self.guard.is_internal(&req.url) || target.is_empty() {
            "refused target".to_string()
        } else {
            target.clone()
        };
        let method = crate::request::audit_method(&req.method);
        let (page, scope, engine, render_lock) =
            self.session_scope(who, id, Some(&req.url)).await?;
        let result = match self.charge_request(id) {
            Err(err) => Err(ManagerError::Request(err)),
            Ok(()) => match req.mode {
                Mode::Http => self
                    .request_http(id, req, &scope)
                    .await
                    .map_err(ManagerError::Request),
                Mode::Auto => {
                    self.request_auto(who, id, actor, req, page, scope, engine, render_lock)
                        .await
                }
                Mode::Render => {
                    self.request_render(who, id, actor, req, page, scope, engine, render_lock)
                        .await
                }
            },
        };
        self.finish_request(id, actor, &method, &target, &refused_target, result)
            .await
    }

    async fn request_http(
        &self,
        id: &str,
        req: Request,
        scope: &RequestScope,
    ) -> Result<Resource, RequestError> {
        match request_cache_key(&req, scope) {
            Some(key) => self.request_cached(id, &key, req, scope).await,
            None => self.request_uncached(id, req, scope).await,
        }
    }

    async fn request_auto(
        &self,
        who: &Who,
        id: &str,
        actor: &str,
        req: Request,
        page: Arc<dyn PageDriver>,
        scope: RequestScope,
        engine: Engine,
        render_lock: Arc<tokio::sync::Mutex<()>>,
    ) -> Result<Resource, ManagerError> {
        let key = request_cache_key(&req, &scope);
        let resource = match &key {
            Some(k) => self
                .request_cached(id, k, req.clone(), &scope)
                .await
                .map_err(ManagerError::Request)?,
            None => self
                .request_uncached(id, req.clone(), &scope)
                .await
                .map_err(ManagerError::Request)?,
        };
        if engine.tier() == Tier::Fetch {
            return Ok(resource);
        }
        let escalate = resource.needs_render == Some(true) || resource.needs_person;
        if !escalate || !renderable_request(&req) {
            return Ok(resource);
        }
        let _lock = render_lock.lock().await;
        if let Some(k) = &key {
            if let Some(mut hit) = self.fresh_cache_hit(id, k) {
                if hit.needs_render != Some(true) && !hit.needs_person {
                    hit.from_cache = true;
                    return Ok(hit);
                }
            }
        }
        let (rendered, fresh_scope) = match self
            .render_transport(who, id, actor, &req, page, &scope, engine)
            .await
        {
            Ok(v) => v,
            Err(ManagerError::Request(RequestError::RenderUnavailable)) => return Ok(resource),
            Err(e) => return Err(e),
        };
        self.store_rendered(id, &req, key.as_deref(), &fresh_scope, &rendered);
        Ok(rendered)
    }

    async fn request_render(
        &self,
        who: &Who,
        id: &str,
        actor: &str,
        req: Request,
        page: Arc<dyn PageDriver>,
        scope: RequestScope,
        engine: Engine,
        render_lock: Arc<tokio::sync::Mutex<()>>,
    ) -> Result<Resource, ManagerError> {
        if engine.tier() == Tier::Fetch {
            return Err(ManagerError::Request(RequestError::RenderUnavailable));
        }
        if !renderable_request(&req) {
            return Err(ManagerError::Request(RequestError::RenderOptions));
        }
        let key = request_cache_key(&req, &scope);
        if let Some(k) = &key {
            if let Some(mut hit) = self.fresh_cache_hit(id, k) {
                hit.from_cache = true;
                return Ok(hit);
            }
        }
        let _lock = render_lock.lock().await;
        if let Some(k) = &key {
            if let Some(mut hit) = self.fresh_cache_hit(id, k) {
                hit.from_cache = true;
                return Ok(hit);
            }
        }
        let (rendered, fresh_scope) = self
            .render_transport(who, id, actor, &req, page, &scope, engine)
            .await?;
        self.store_rendered(id, &req, key.as_deref(), &fresh_scope, &rendered);
        Ok(rendered)
    }

    fn store_rendered(
        &self,
        id: &str,
        req: &Request,
        old_key: Option<&str>,
        fresh_scope: &RequestScope,
        rendered: &Resource,
    ) {
        let new_key = request_cache_key(req, fresh_scope);
        if let (Some(old), Some(new)) = (old_key, new_key.as_deref()) {
            if old != new {
                self.remove_cache(id, old);
            }
        }
        if !(200..300).contains(&rendered.status) {
            return;
        }
        let Some(key) = new_key else {
            return;
        };
        if let Some(entry) = cache_entry_from(rendered.clone(), tokio::time::Instant::now()) {
            self.store_cache(id, &key, entry);
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn render_transport(
        &self,
        who: &Who,
        id: &str,
        actor: &str,
        req: &Request,
        page: Arc<dyn PageDriver>,
        scope: &RequestScope,
        _engine: Engine,
    ) -> Result<(Resource, RequestScope), ManagerError> {
        let requested =
            crate::request::parse_request_url(&req.url).map_err(ManagerError::Request)?;
        crate::request::check_request_hop(&self.guard, scope, &requested)
            .map_err(ManagerError::Request)?;
        let rendered = self
            .render_page_checked(id, &page, &req.url, req.limits.timeout)
            .await?;
        let final_url =
            crate::request::parse_request_url(&rendered.url).map_err(ManagerError::Request)?;
        crate::request::check_request_hop(&self.guard, scope, &final_url)
            .map_err(ManagerError::Request)?;
        if self.is_blocked(who, id, &rendered.url).await? {
            return Err(withheld_error());
        }
        let mut active_scope = scope.clone();
        let rendered = if crate::request::rendered_needs_person(&rendered) {
            let token = util::random_id(16);
            self.continuations
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(
                    token.clone(),
                    Continuation {
                        session: id.to_string(),
                        request: req.clone(),
                    },
                );
            let _guard = ContinuationGuard {
                manager: self,
                token: token.clone(),
            };
            self.request_handoff(
                who,
                id,
                "sign in or complete the step on this page",
                None,
                actor,
            )
            .await?;
            self.wait_for_handback(id).await?;
            let cont = self
                .continuations
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&token)
                .ok_or_else(|| {
                    ManagerError::Conflict("the request continuation was dropped".into())
                })?;
            if cont.session != id
                || cont.request.url != req.url
                || cont.request.method != req.method
                || cont.request.mode != req.mode
                || cont.request.extract != req.extract
                || cont.request.headers != req.headers
                || cont.request.body != req.body
                || cont.request.auth != req.auth
            {
                return Err(ManagerError::Conflict(
                    "the request continuation did not match".into(),
                ));
            }
            let (_p, fresh_scope, _e, _l) = self.session_scope(who, id, Some(&req.url)).await?;
            active_scope = fresh_scope;
            crate::request::check_request_hop(&self.guard, &active_scope, &requested)
                .map_err(ManagerError::Request)?;
            let again = self
                .render_page_checked(id, &page, &req.url, req.limits.timeout)
                .await?;
            let again_url =
                crate::request::parse_request_url(&again.url).map_err(ManagerError::Request)?;
            crate::request::check_request_hop(&self.guard, &active_scope, &again_url)
                .map_err(ManagerError::Request)?;
            if self.is_blocked(who, id, &again.url).await? {
                return Err(withheld_error());
            }
            if crate::request::rendered_needs_person(&again) {
                return Err(ManagerError::Request(RequestError::NeedsPerson));
            }
            again
        } else {
            rendered
        };
        let resource =
            crate::request::rendered_resource(&req.url, &rendered, &req.extract, &active_scope)
                .map_err(ManagerError::Request)?;
        self.charge_bytes(id, resource.bytes)
            .map_err(ManagerError::Request)?;
        Ok((resource, active_scope))
    }

    async fn render_page_checked(
        &self,
        id: &str,
        page: &Arc<dyn PageDriver>,
        url: &str,
        timeout: std::time::Duration,
    ) -> Result<crate::driver_seam::RenderedPage, ManagerError> {
        match page.render_page(url).await {
            Ok(rendered) => {
                let _ = self.blocked_note(id).await;
                Ok(rendered)
            }
            Err(periscope_driver::Error::Unsupported(_)) => {
                Err(ManagerError::Request(RequestError::RenderUnavailable))
            }
            Err(periscope_driver::Error::Timeout(_)) => {
                Err(ManagerError::Request(RequestError::Timeout(timeout)))
            }
            Err(_) => {
                let blocked = self.blocked_note(id).await.ok().flatten().is_some();
                if blocked {
                    Err(ManagerError::Request(RequestError::BlockedByPolicy(
                        "the page request was blocked by the session policy".into(),
                    )))
                } else {
                    Err(ManagerError::Request(RequestError::Http(
                        "the page could not be rendered".into(),
                    )))
                }
            }
        }
    }

    async fn wait_for_handback(&self, id: &str) -> Result<(), ManagerError> {
        let limit = self.limits.handoff_secs;
        let mut deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(limit);
        let mut seen = self.activity(id).await;
        loop {
            let (state, released) = {
                let sessions = self.sessions.lock().await;
                let Some(s) = sessions.get(id) else {
                    return Err(ManagerError::Conflict(
                        "the session was closed while waiting for the person".into(),
                    ));
                };
                (s.handoff.state(), s.released.clone())
            };
            if state == State::Agent {
                return Ok(());
            }
            if !matches!(state, State::NeedsYou | State::Human) {
                return Err(ManagerError::Conflict(
                    "the session was closed while waiting for the person".into(),
                ));
            }
            let _ =
                tokio::time::timeout(std::time::Duration::from_secs(1), released.notified()).await;
            let now_seen = match self.activity(id).await {
                Some(a) => Some(a),
                None => {
                    return Err(ManagerError::Conflict(
                        "the session was closed while waiting for the person".into(),
                    ));
                }
            };
            if now_seen != seen {
                seen = now_seen;
                deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(limit);
            }
            if tokio::time::Instant::now() >= deadline {
                self.expire_handoff(id).await;
                return Err(ManagerError::Conflict(format!(
                    "hand-off timed out: the person did not respond within {limit} s; the session is closed"
                )));
            }
        }
    }

    fn charge_request(&self, id: &str) -> Result<(), RequestError> {
        let limit = self.limits.request_budget;
        let mut budgets = self.budgets.lock().unwrap_or_else(|e| e.into_inner());
        let usage = budgets.entry(id.to_string()).or_default();
        if usage.requests >= limit {
            return Err(RequestError::RequestBudget(limit));
        }
        usage.requests += 1;
        Ok(())
    }

    fn charge_bytes(&self, id: &str, bytes: usize) -> Result<(), RequestError> {
        let limit = self.limits.request_byte_budget;
        let mut budgets = self.budgets.lock().unwrap_or_else(|e| e.into_inner());
        let usage = budgets.entry(id.to_string()).or_default();
        let next = usage.bytes.saturating_add(bytes as u64);
        if next > limit {
            return Err(RequestError::ByteBudget(limit));
        }
        usage.bytes = next;
        Ok(())
    }

    async fn request_uncached(
        &self,
        id: &str,
        req: Request,
        scope: &RequestScope,
    ) -> Result<Resource, RequestError> {
        let resource = self.kernel.execute(req, scope).await?;
        self.charge_bytes(id, resource.bytes)?;
        Ok(resource)
    }

    async fn request_cached(
        &self,
        id: &str,
        key: &str,
        req: Request,
        scope: &RequestScope,
    ) -> Result<Resource, RequestError> {
        if let Some(mut cached) = self.fresh_cache_hit(id, key) {
            cached.from_cache = true;
            return Ok(cached);
        }
        let flight_key = format!("{id}\u{0}{key}");
        let (flight, leader) = {
            let mut flights = self.inflight.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(existing) = flights.get(&flight_key) {
                (existing.clone(), false)
            } else {
                let (tx, _) = watch::channel(None);
                let flight = Arc::new(Flight { tx });
                flights.insert(flight_key.clone(), flight.clone());
                (flight, true)
            }
        };
        if !leader {
            let mut rx = flight.tx.subscribe();
            loop {
                let current = rx.borrow_and_update().clone();
                if let Some(result) = current {
                    return result;
                }
                if rx.changed().await.is_err() {
                    return Err(RequestError::Http(
                        "the shared request ended without a result".into(),
                    ));
                }
            }
        }
        let mut guard = FlightGuard {
            manager: self,
            key: flight_key,
            finished: false,
        };
        let result = self.fetch_and_cache(id, key, req, scope).await;
        let _ = flight.tx.send(Some(result.clone()));
        guard.finished = true;
        drop(guard);
        result
    }

    fn fresh_cache_hit(&self, id: &str, key: &str) -> Option<Resource> {
        let now = tokio::time::Instant::now();
        let cache = self
            .resource_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        cache
            .get(id)
            .and_then(|m| m.get(key))
            .filter(|e| e.is_fresh(now))
            .map(|e| e.resource.clone())
    }

    fn cached_entry(&self, id: &str, key: &str) -> Option<CacheEntry> {
        let cache = self
            .resource_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        cache.get(id).and_then(|m| m.get(key)).cloned()
    }

    fn store_cache(&self, id: &str, key: &str, entry: CacheEntry) {
        self.resource_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(id.to_string())
            .or_default()
            .insert(key.to_string(), entry);
    }

    fn remove_cache(&self, id: &str, key: &str) {
        let mut cache = self
            .resource_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(map) = cache.get_mut(id) {
            map.remove(key);
        }
    }

    async fn fetch_and_cache(
        &self,
        id: &str,
        key: &str,
        req: Request,
        scope: &RequestScope,
    ) -> Result<Resource, RequestError> {
        // Another flight may have filled the cache between the first lookup and leader claim.
        if let Some(mut cached) = self.fresh_cache_hit(id, key) {
            cached.from_cache = true;
            return Ok(cached);
        }
        let stale = self.cached_entry(id, key);
        let mut req = req;
        let mut conditional = false;
        if let Some(entry) = stale.as_ref().filter(|e| e.has_validator()) {
            if let Some(etag) = &entry.resource.etag {
                if !req
                    .headers
                    .keys()
                    .any(|k| k.eq_ignore_ascii_case("if-none-match"))
                {
                    req.headers.insert("If-None-Match".into(), etag.clone());
                    conditional = true;
                }
            }
            if let Some(last_modified) = &entry.resource.last_modified {
                if !req
                    .headers
                    .keys()
                    .any(|k| k.eq_ignore_ascii_case("if-modified-since"))
                {
                    req.headers
                        .insert("If-Modified-Since".into(), last_modified.clone());
                    conditional = true;
                }
            }
        }
        let probe = self.kernel.execute(req, scope).await?;
        if conditional && probe.status == 304 {
            if let Some(entry) = stale {
                let mut cached = entry.resource;
                if let Some(etag) = probe.etag {
                    cached.etag = Some(etag);
                }
                if let Some(last_modified) = probe.last_modified {
                    cached.last_modified = Some(last_modified);
                }
                if let Some(cache_control) = probe.cache_control {
                    cached.cache_control = Some(cache_control);
                }
                if let Some(vary) = probe.vary {
                    cached.vary = Some(vary);
                }
                if let Some(new_entry) =
                    cache_entry_from(cached.clone(), tokio::time::Instant::now())
                {
                    self.store_cache(id, key, new_entry);
                } else {
                    self.remove_cache(id, key);
                }
                let mut out = cached;
                out.from_cache = true;
                return Ok(out);
            }
        }
        self.charge_bytes(id, probe.bytes)?;
        if (200..300).contains(&probe.status) {
            if let Some(entry) = cache_entry_from(probe.clone(), tokio::time::Instant::now()) {
                self.store_cache(id, key, entry);
            } else {
                self.remove_cache(id, key);
            }
        }
        Ok(probe)
    }

    async fn finish_request(
        &self,
        id: &str,
        actor: &str,
        method: &str,
        target: &str,
        refused_target: &str,
        result: Result<Resource, ManagerError>,
    ) -> Result<Resource, ManagerError> {
        match result {
            Ok(resource) => {
                let cached = if resource.from_cache { " cached" } else { "" };
                let outcome = format!(
                    "status={} kind={} bytes={}{cached}",
                    resource.status,
                    serde_json::to_string(&resource.kind).unwrap_or_default(),
                    resource.bytes
                );
                self.record(
                    id,
                    actor,
                    "request",
                    &format!("{method} {target}"),
                    &outcome,
                )
                .await?;
                Ok(resource)
            }
            Err(err) => {
                if let ManagerError::Request(req_err) = &err {
                    if req_err.is_blocked() {
                        let _ = self
                            .record(id, actor, "blocked_request", refused_target, "blocked")
                            .await;
                    }
                }
                Err(err)
            }
        }
    }

    /// Federated search over the person's configured sources (or the named subset). Each source
    /// runs independently under the session's policy/jar; blocked or failed sources are reported
    /// by id and fixed status only, never with their address or error text.
    pub async fn search(
        &self,
        who: &Who,
        id: &str,
        actor: &str,
        query: &str,
        source_ids: Option<Vec<String>>,
        limit: usize,
    ) -> Result<SearchResult, ManagerError> {
        let query = query.trim();
        if query.is_empty() {
            return Err(ManagerError::Request(RequestError::BadUrl(
                "search query must not be empty".into(),
            )));
        }
        if query.len() > 2000 {
            return Err(ManagerError::Request(RequestError::BadUrl(
                "search query is too long".into(),
            )));
        }
        if limit == 0 || limit > 50 {
            return Err(ManagerError::Request(RequestError::BadUrl(
                "search limit must be between 1 and 50".into(),
            )));
        }
        let (_page, scope, _engine, _render_lock) = self.session_scope(who, id, None).await?;
        let configured = self
            .search_sources
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&who.person)
            .cloned()
            .unwrap_or_default();
        let sources: Vec<SearchSource> = match source_ids {
            None => configured,
            Some(ids) => {
                let mut picked = Vec::new();
                let mut seen = std::collections::HashSet::new();
                for id in ids {
                    if !seen.insert(id.clone()) {
                        continue;
                    }
                    let source = configured.iter().find(|s| s.id == id).ok_or_else(|| {
                        ManagerError::Request(RequestError::BadUrl(format!(
                            "unknown search source {id:?}"
                        )))
                    })?;
                    picked.push(source.clone());
                }
                picked
            }
        };
        let result = crate::search::federated(&self.kernel, &scope, &sources, query, limit).await;
        let outcome = format!(
            "hits={} sources={}",
            result.hits.len(),
            result
                .sources
                .iter()
                .map(|s| format!("{}:{}:{}", s.source, s.status, s.hits))
                .collect::<Vec<_>>()
                .join(",")
        );
        self.record(id, actor, "search", "search", &outcome).await?;
        Ok(result)
    }

    pub async fn guard_navigate(&self, url: &str) -> Result<(), String> {
        self.guard.check_navigate(url).await
    }

    pub fn with_notify(mut self, notify_url: Option<String>, public_url: Option<String>) -> Self {
        self.notify_url = notify_url;
        self.public_url = public_url;
        self
    }

    pub fn registry(&self) -> &Registry {
        &self.registry
    }

    /// What can take a session now. Each configured engine is dialled (a live connection is reused), so the
    /// answer and `open` cannot disagree: an engine that would refuse a session is not listed as available.
    pub async fn engines(&self) -> Vec<EngineInfo> {
        // One probe at a time. A caller that waited for a probe which began after it asked takes that answer, so
        // a client asking in a loop cannot make the control plane dial faster than one round at a time.
        let asked = std::time::Instant::now();
        let mut probed = self.probed.lock().await;
        if let Some((began, unreachable)) = probed.as_ref().filter(|(began, _)| *began >= asked) {
            let _ = began;
            return self.registry.infos(&*self.costs.lock().await, unreachable);
        }
        let began = std::time::Instant::now();
        let mut unreachable = HashMap::new();
        for e in crate::registry::ALL {
            if e == Engine::Fetch || !self.registry.configured(e) {
                continue;
            }
            if let Err(err) = self.connector.host(e).await {
                unreachable.insert(e, self.unreachable(e, &err));
            }
        }
        let infos = self.registry.infos(&*self.costs.lock().await, &unreachable);
        *probed = Some((began, unreachable));
        infos
    }

    /// Why an engine cannot be reached, in fixed words. The driver's own error names the engine's address and
    /// its debugging path, which no agent or signed-in reader should see: that text goes to the log only.
    fn unreachable(&self, engine: Engine, err: &periscope_driver::Error) -> String {
        eprintln!("engine {} is unreachable: {err}", engine.name());
        let why = unreachable_why(err);
        format!("{} is unreachable: {why}", engine.name())
    }

    // ---- capacity ----

    async fn decision_for(
        &self,
        sessions: &HashMap<String, Session>,
        engine: Engine,
        exclude: Option<&str>,
        who: &Who,
    ) -> Decision {
        if engine == Engine::Fetch {
            return Decision::Admit;
        }
        let host = match self.connector.host(engine).await {
            Ok(h) => h,
            Err(e) => return Decision::Refuse(self.unreachable(engine, &e)),
        };
        let (rss, limit) = host.stats().await.unwrap_or((None, None));
        let same: Vec<&Session> = sessions
            .values()
            .filter(|s| s.engine == engine && Some(s.id.as_str()) != exclude)
            .collect();
        let free = capacity::free_memory(limit, rss, util::mem_available_bytes());
        let cost = capacity::estimate_cost(self.costs.lock().await.get(engine), rss, same.len());
        let now = util::unix_now();
        // Only the caller's own sessions may be closed to make room; the count above stays global (it is a cost estimate).
        let cands: Vec<Candidate> = same
            .iter()
            .filter(|s| s.seen_by(who))
            .map(|s| Candidate {
                id: s.id.clone(),
                idle_secs: now.saturating_sub(s.last_activity),
                has_viewer: s.viewers.load(Ordering::SeqCst) > 0
                    || s.handoff.state() == State::NeedsYou,
                same_engine: true,
                cost: s.cost,
            })
            .collect();
        capacity::decide(free, cost, &cands)
    }

    async fn close_inner(&self, sessions: &mut HashMap<String, Session>, id: &str, why: &str) {
        self.approvals.forget_session(id);
        if let Some(mut s) = sessions.remove(id) {
            s.handoff.close();
            s.audit.record("control-plane", "close", why, "ok");
            let _ = s.page.close().await;
            let _ = s.events.send(json!({"type": "state", "state": "closed"}));
            s.released.notify_waiters();
        }
        self.snapshots.lock().await.remove(id);
        self.tokens.lock().unwrap().remove(id);
        self.resource_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(id);
        self.budgets
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(id);
        self.continuations
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|_, c| c.session != id);
    }

    pub fn stops(&self) -> &crate::stop::Stops {
        &self.stops
    }

    /// Ends every agent's hold on this person's sessions. The ones an agent was driving become the person's, or close
    /// when the engine gives them nothing to drive; the ones the person drives stay as they are. No agent gets back
    /// in until `release_agents`.
    pub async fn stop_agents(&self, person: &str, actor: &str) -> Result<Stopped, ManagerError> {
        // The latch first: nothing new gets in while the sessions are gone through.
        let remembered = self.stops.stop(person);
        self.approvals.stop(person);
        let (mut pages, mut closing) = (Vec::new(), Vec::new());
        {
            let mut sessions = self.sessions.lock().await;
            for s in sessions.values_mut().filter(|s| s.person == person) {
                let state = s.handoff.state();
                if !(state == State::Agent || (state == State::NeedsYou && !s.handoff.taken_over())) {
                    continue;
                }
                s.handoff.stop();
                s.page.person_drives(true);
                if !s.engine.can_host_input() {
                    closing.push(s.id.clone());
                    continue;
                }
                // Read below, without the lock: a page stuck in its own script must not hold back the stop.
                s.url_at_handoff = String::new();
                s.unasked = true;
                s.done_when = None;
                s.last_activity = util::unix_now();
                // The page is the person's now, as after a take-over. The agent learns nothing of a file from here on.
                s.page.hold_downloads(false).await;
                s.audit.record(actor, "agents_stopped", "the person stopped all agents", "ok");
                let _ = s.events.send(json!({"type": "state", "state": s.handoff.state()}));
                pages.push((s.id.clone(), s.page.clone()));
            }
        }
        let (taken, closed) = (pages.len(), closing.len());
        let addresses = futures_util::future::join_all(pages.iter().map(|(id, page)| async move {
            (id, tokio::time::timeout(STOP_URL_WITHIN, page.url()).await.ok().and_then(Result::ok))
        }))
        .await;
        let mut sessions = self.sessions.lock().await;
        for (id, url) in addresses {
            if let (Some(s), Some(url)) = (sessions.get_mut(id), url)
                && s.handoff.state() == State::Human
            {
                s.url_at_handoff = url;
            }
        }
        for id in &closing {
            self.close_inner(&mut sessions, id, "all agents were stopped").await;
        }
        drop(sessions);
        self.record_admin(person, "agents_stopped", person);
        let since = remembered.map_err(|e| {
            ManagerError::Storage(format!("the agents are stopped now, but that could not be saved ({e}); a restart would let them back"))
        })?;
        Ok(Stopped { stopped: true, since, taken, closed })
    }

    pub fn release_agents(&self, person: &str) -> Result<(), ManagerError> {
        self.stops.release(person).map_err(|e| ManagerError::Storage(format!("the agents stay stopped: {e}")))?;
        self.record_admin(person, "agents_released", person);
        Ok(())
    }

    /// The one place an admin action ends another person's sessions. Returns nothing about them.
    pub async fn close_person(&self, person: &str) {
        let mut sessions = self.sessions.lock().await;
        self.barred
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(person.to_string());
        let ids: Vec<String> = sessions
            .values()
            .filter(|s| s.person == person)
            .map(|s| s.id.clone())
            .collect();
        for id in &ids {
            self.close_inner(&mut sessions, id, "person disabled").await;
        }
    }

    pub fn allow_person(&self, person: &str) {
        self.barred
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(person);
    }

    /// Account-level trail, one line per admin action: who, what, on whom. Nothing else.
    pub fn record_admin(&self, admin: &str, action: &str, target: &str) {
        AuditLog::persisted(&self.data_dir, "admin-actions").record(admin, action, target, "ok");
    }

    /// Closes every session that has been silent past its limit as of `now` (unix seconds).
    /// A session in a hand-off waits for the person, so it gets the hand-off limit instead.
    pub async fn sweep_at(&self, now: u64) -> Vec<String> {
        let mut sessions = self.sessions.lock().await;
        let stale: Vec<String> = sessions
            .values()
            .filter(|s| {
                let limit = if matches!(s.handoff.state(), State::NeedsYou | State::Human) {
                    self.limits.handoff_secs
                } else {
                    self.limits.idle_secs
                };
                now.saturating_sub(s.last_activity) >= limit
            })
            .map(|s| s.id.clone())
            .collect();
        for id in &stale {
            self.close_inner(&mut sessions, id, "idle").await;
        }
        stale
    }

    /// Closes every session and says goodbye to the engines, so a restart of this process does not leave
    /// an engine that allows one client (Firefox) held by a connection nobody owns.
    pub async fn shutdown(&self) {
        let mut sessions = self.sessions.lock().await;
        let ids: Vec<String> = sessions.keys().cloned().collect();
        for id in &ids {
            self.close_inner(&mut sessions, id, "control plane shutdown")
                .await;
        }
        drop(sessions);
        self.connector.shutdown().await;
    }

    /// Runs the idle sweep until the process ends; the period follows the shortest limit.
    pub fn spawn_sweeper(self: &Arc<Self>) {
        let m = self.clone();
        tokio::spawn(async move {
            let period = std::time::Duration::from_secs(
                (m.limits.idle_secs.min(m.limits.handoff_secs) / 4).max(1),
            );
            loop {
                tokio::time::sleep(period).await;
                m.sweep_at(util::unix_now()).await;
            }
        });
    }

    /// Unix time of the last agent or owner action, if the session exists.
    pub async fn activity(&self, id: &str) -> Option<u64> {
        self.sessions.lock().await.get(id).map(|s| s.last_activity)
    }

    /// Ends an unanswered hand-off: control returns to the agent and the log says why.
    /// An unanswered hand-off closes the session. Giving control back would let the agent act on a page
    /// where the person may be half way through typing a card or password.
    pub async fn expire_handoff(&self, id: &str) {
        let mut sessions = self.sessions.lock().await;
        let Some(s) = sessions.get_mut(id) else {
            return;
        };
        s.audit
            .record("control-plane", "handoff", "hand-off timed out", "timeout");
        s.released.notify_waiters();
        self.close_inner(&mut sessions, id, "hand-off timed out")
            .await;
    }

    async fn rss_of(&self, engine: Engine) -> Option<u64> {
        let host = self.connector.host(engine).await.ok()?;
        host.stats().await.ok().and_then(|(r, _)| r)
    }

    // ---- open / close ----

    pub async fn open(&self, req: OpenRequest) -> Result<SessionView, ManagerError> {
        let pinned_engine =
            if req.engine == "auto" {
                None
            } else {
                Some(Engine::parse(&req.engine).ok_or_else(|| {
                    ManagerError::Invalid(format!("unknown engine {}", req.engine))
                })?)
            };
        let state = match &req.profile {
            Some(name) => Some(self.profiles.scoped(&req.person).load(name)?),
            None => None,
        };
        let mut sessions = self.sessions.lock().await;
        if self
            .barred
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&req.person)
        {
            return Err(ManagerError::Conflict("this person is disabled".into()));
        }
        // Looked at under the sessions lock: a stop closes the latch before it takes that lock.
        if req.driver == Driver::Agent && self.stops.since(&req.person).is_some() {
            return Err(ManagerError::Conflict(crate::stop::REFUSAL.into()));
        }
        let order = match pinned_engine {
            Some(e) => {
                if !self.registry.configured(e) {
                    return Err(ManagerError::Invalid(format!(
                        "engine {} is not available",
                        e.name()
                    )));
                }
                vec![e]
            }
            None => self.registry.auto_order(req.driver),
        };
        if order.is_empty() {
            return Err(ManagerError::Invalid("no engine is available".into()));
        }
        // Every engine passed over on the way to the one chosen, with why: `auto` never lands on a weaker
        // engine without saying so (issue 24: all four engines were down and sessions quietly opened on fetch).
        let mut passed: Vec<String> = Vec::new();
        let mut chosen = None;
        for e in order {
            if e.tier() == Tier::Fetch && (req.profile.is_some() || req.driver == Driver::Human) {
                passed.push(
                    "the fetch tier cannot hold a profile or be driven by a person".to_string(),
                );
                continue;
            }
            if let Some(why) = host_rules_refusal(e, &req.net) {
                passed.push(why);
                continue;
            }
            if req.driver == Driver::Human && !e.can_host_input() {
                passed.push(format!("{} cannot show a page to a person", e.name()));
                continue;
            }
            match self
                .decision_for(
                    &sessions,
                    e,
                    None,
                    &Who::new(req.person.clone(), req.owner_tier),
                )
                .await
            {
                Decision::Admit => {
                    chosen = Some((e, vec![]));
                    break;
                }
                Decision::Close(ids) => {
                    chosen = Some((e, ids));
                    break;
                }
                Decision::Refuse(r) => passed.push(r),
            }
        }
        let Some((engine, close)) = chosen else {
            let msg = if passed.is_empty() {
                "no engine could take the session".to_string()
            } else {
                passed.join("; ")
            };
            return Err(if msg.contains("memory") {
                ManagerError::Capacity(msg)
            } else {
                ManagerError::Invalid(msg)
            });
        };
        let degraded =
            (engine == Engine::Fetch && !passed.is_empty()).then(|| degraded_note(&passed));
        for id in close {
            self.close_inner(&mut sessions, &id, "closed to make room for a new session")
                .await;
        }
        let host = self.connector.host(engine).await.map_err(drv)?;
        let before = if engine == Engine::Fetch {
            None
        } else {
            self.rss_of(engine).await
        };
        let mut net = req.net;
        net.guard = self.guard.clone();
        let net = Arc::new(net);
        let (page, skipped) =
            open_page(host.as_ref(), state, &net, req.driver == Driver::Human).await?;
        let degraded = degraded.or(skipped);
        if engine != Engine::Fetch {
            // An engine without a request filter (Firefox) still opens when the session asked for no domain rules:
            // the internal-address rule then holds at navigate time only.
            if let Err(e) = page.set_net_policy(net.clone()).await {
                if !net.is_empty() {
                    let _ = page.close().await;
                    return Err(drv(e));
                }
            }
        }
        let cost = if engine == Engine::Fetch {
            None
        } else {
            CostBook::measure(before, self.rss_of(engine).await)
        };
        if let Some(c) = cost {
            self.costs.lock().await.record(engine, c);
        }
        let id = util::random_id(16);
        let mut handoff = Handoff::new();
        let _ = handoff.ready();
        if req.driver == Driver::Human {
            let _ = handoff.takeover();
            page.person_drives(true);
            page.hold_downloads(false).await;
        }
        let mut audit = AuditLog::persisted(&people::data_root(&self.data_dir, &req.person), &id);
        audit.record(
            &req.actor,
            "session_open",
            format!(
                "engine={} policy={:?} purpose={}",
                engine.name(),
                req.policy,
                req.purpose
            ),
            "ok",
        );
        if let Some(d) = &degraded {
            let what = if engine == Engine::Fetch { "engine_fallback" } else { "profile_import" };
            audit.record(&req.actor, what, d.clone(), "degraded");
            eprintln!("session {id}: {d}");
        }
        if !net.is_empty() {
            audit.record(&req.actor, "net_policy", format!("{net:?}"), "enforced");
        }
        let now = util::unix_now();
        let (events, _) = broadcast::channel(64);
        sessions.insert(
            id.clone(),
            Session {
                id: id.clone(),
                person: req.person,
                owner_tier: req.owner_tier,
                engine,
                pinned: pinned_engine.is_some(),
                profile: req.profile,
                policy: req.policy,
                purpose: req.purpose,
                handoff,
                net,
                done_when: None,
                blocks: Blocklist::default(),
                page,
                audit,
                created: now,
                last_activity: now,
                cost,
                escalated_from: None,
                degraded,
                url_at_handoff: String::new(),
                acted_on: Vec::new(),
                unasked: req.driver == Driver::Human,
                render_lock: Arc::new(tokio::sync::Mutex::new(())),
                viewers: Arc::new(AtomicUsize::new(0)),
                released: Arc::new(Notify::new()),
                events,
            },
        );
        Ok(self.view(sessions.get(&id).unwrap(), req.owner_tier).await)
    }

    pub async fn close(
        &self,
        who: &Who,
        id: &str,
        save_profile: Option<&str>,
        actor: &str,
    ) -> Result<(), ManagerError> {
        self.close_as(false, who, id, save_profile, actor).await
    }

    /// The close an agent asks for. Refused under the sessions lock once the person has stopped the agents, so a call
    /// already under way does not close what has just become theirs.
    pub async fn close_by_agent(
        &self,
        who: &Who,
        id: &str,
        save_profile: Option<&str>,
        actor: &str,
    ) -> Result<(), ManagerError> {
        self.close_as(true, who, id, save_profile, actor).await
    }

    async fn close_as(
        &self,
        by_agent: bool,
        who: &Who,
        id: &str,
        save_profile: Option<&str>,
        actor: &str,
    ) -> Result<(), ManagerError> {
        let mut sessions = self.sessions.lock().await;
        let s = visible_mut(&mut sessions, id, who)?;
        if by_agent && self.stops.since(&s.person).is_some() {
            return Err(ManagerError::Conflict(crate::stop::REFUSAL.into()));
        }
        if let Some(name) = save_profile {
            let st = s.page.export_state().await.map_err(drv)?;
            self.profiles.scoped(&s.person).save(name, &st)?;
            s.audit
                .record(actor, "profile_save", format!("saved as {name}"), "ok");
        }
        self.close_inner(&mut sessions, id, &format!("closed by {actor}"))
            .await;
        Ok(())
    }

    pub async fn save_profile(
        &self,
        who: &Who,
        name: &str,
        id: &str,
        actor: &str,
    ) -> Result<(), ManagerError> {
        let mut sessions = self.sessions.lock().await;
        let s = visible_mut(&mut sessions, id, who)?;
        let st = s.page.export_state().await.map_err(drv)?;
        self.profiles.scoped(&who.person).save(name, &st)?;
        s.audit
            .record(actor, "profile_save", format!("saved as {name}"), "ok");
        Ok(())
    }

    pub fn list_profiles(&self, who: &Who) -> Result<Vec<ProfileInfo>, ManagerError> {
        Ok(self.profiles.scoped(&who.person).list()?)
    }

    pub fn delete_profile(&self, who: &Who, name: &str) -> Result<(), ManagerError> {
        Ok(self.profiles.scoped(&who.person).delete(name)?)
    }

    // ---- views ----

    /// An agent gets the origin and redacted path, and the origin alone for a page the person
    /// is on or that is withheld.
    async fn view(&self, s: &Session, tier: Caller) -> SessionView {
        let url = s.page.url().await.unwrap_or_default();
        let human = matches!(s.handoff.state(), State::Human)
            || (s.handoff.state() == State::NeedsYou && s.handoff.taken_over());
        // A withheld page, or one the person is on, may sit at a one-use address no shape test recognises.
        let url = match tier {
            Caller::Owner => url,
            _ if human || s.handoff.state() == State::NeedsYou || s.blocks.is_blocked(&url) => handoff::origin_only(&url),
            _ => handoff::origin_path(&url),
        };
        SessionView {
            id: s.id.clone(),
            engine: s.engine.name(),
            tier: s.engine.tier(),
            profile: s.profile.clone(),
            policy: s.policy,
            purpose: s.purpose.clone(),
            state: s.handoff.state(),
            driver: if human { "human" } else { "agent" },
            url,
            viewer: if s.engine.tier() == Tier::Fetch {
                "none"
            } else {
                "screencast"
            },
            escalated_from: s.escalated_from.map(|e| e.name()),
            degraded: s.degraded.clone(),
            handoff_reason: s.handoff.reason().map(String::from),
            created_at: util::iso_from_unix(s.created),
            last_activity_at: util::iso_from_unix(s.last_activity),
            context_cost_mb: s.cost.map(|c| c / MB),
        }
    }

    pub async fn get(&self, who: &Who, id: &str) -> Result<SessionView, ManagerError> {
        let sessions = self.sessions.lock().await;
        Ok(self.view(visible(&sessions, id, who)?, who.tier).await)
    }

    pub async fn list(&self, who: &Who) -> Vec<SessionView> {
        let sessions = self.sessions.lock().await;
        let mut v = Vec::new();
        for s in sessions.values().filter(|s| s.seen_by(who)) {
            v.push(self.view(s, who.tier).await);
        }
        v.sort_by(|a, b| a.created_at.cmp(&b.created_at).then(a.id.cmp(&b.id)));
        v
    }

    /// Open sessions per person: counts only, for the admin overview.
    pub async fn session_counts(&self) -> HashMap<String, usize> {
        let mut m = HashMap::new();
        for s in self.sessions.lock().await.values() {
            *m.entry(s.person.clone()).or_insert(0) += 1;
        }
        m
    }

    pub async fn actions(&self, who: &Who, id: &str) -> Result<Vec<Entry>, ManagerError> {
        let sessions = self.sessions.lock().await;
        let s = visible(&sessions, id, who)?;
        if who.tier != Caller::Owner && !s.handoff.agent_may_act() {
            return Err(ManagerError::Conflict(format!(
                "the session is {:?}; the agent may read its log only while it drives",
                s.handoff.state()
            )));
        }
        Ok(s.audit.entries().to_vec())
    }

    /// The questions waiting for a person, and their standing answers.
    pub fn script_slots(&self) -> &crate::script::Slots {
        &self.script_slots
    }

    pub fn approvals(&self) -> &crate::approvals::Approvals {
        &self.approvals
    }

    /// Tells the operator a question is waiting: it is a no in a minute, so nobody can rely on looking by chance.
    pub async fn notify_question(&self, id: &str, why: &str) {
        let sessions = self.sessions.lock().await;
        let Some(s) = sessions.get(id) else { return };
        // One process-wide target belongs to the operator, like hand-offs.
        if let Some(url) = self.notify_url.clone().filter(|_| s.person == people::BUILT_IN) {
            let body = json!({
                "session": id, "reason": format!("approval needed: {why}"),
                "url": self.public_url.as_ref().map(|p| format!("{}/sessions/{id}", p.trim_end_matches('/'))),
            });
            tokio::spawn(async move {
                let _ = reqwest::Client::new().post(url).json(&body).send().await;
            });
        }
    }

    pub async fn record(
        &self,
        id: &str,
        actor: &str,
        tool: &str,
        summary: &str,
        outcome: &str,
    ) -> Result<(), ManagerError> {
        let mut sessions = self.sessions.lock().await;
        let s = sessions.get_mut(id).ok_or(ManagerError::NotFound)?;
        s.last_activity = util::unix_now();
        s.audit.record(actor, tool, summary, outcome);
        Ok(())
    }

    pub async fn screenshot(&self, who: &Who, id: &str) -> Result<Vec<u8>, ManagerError> {
        let page = self.page(who, id).await?;
        page.screenshot_png().await.map_err(drv)
    }

    /// The page handle for reads (snapshot, screenshot, URL). An Agent-tier caller gets it only while
    /// the agent drives, so no route can show it the page a person is typing on.
    pub async fn page(&self, who: &Who, id: &str) -> Result<Arc<dyn PageDriver>, ManagerError> {
        let sessions = self.sessions.lock().await;
        let s = visible(&sessions, id, who)?;
        if who.tier != Caller::Owner && !s.handoff.agent_may_act() {
            return Err(ManagerError::Conflict(format!(
                "the session is {:?}; the agent may read it only while it drives",
                s.handoff.state()
            )));
        }
        Ok(s.page.clone())
    }

    /// For agent tools: the page, the policy, and the blocklist verdict for its current URL.
    pub async fn agent_page(
        &self,
        who: &Who,
        id: &str,
    ) -> Result<(Arc<dyn PageDriver>, Policy), ManagerError> {
        let mut sessions = self.sessions.lock().await;
        let s = visible_mut(&mut sessions, id, who)?;
        if !s.handoff.agent_may_act() {
            return Err(ManagerError::Conflict(format!(
                "the session is {:?}; the agent may act only while it drives",
                s.handoff.state()
            )));
        }
        s.last_activity = util::unix_now();
        Ok((s.page.clone(), s.policy))
    }

    /// Whether a person has driven this session: what was downloaded then is theirs, name included.
    pub async fn person_drove(&self, who: &Who, id: &str) -> Result<bool, ManagerError> {
        let sessions = self.sessions.lock().await;
        Ok(visible(&sessions, id, who)?.handoff.person_drove())
    }

    /// Whether agents can see this session at all.
    pub async fn shared(&self, who: &Who, id: &str) -> Result<bool, ManagerError> {
        let sessions = self.sessions.lock().await;
        Ok(visible(&sessions, id, who)?.owner_tier != Caller::Owner)
    }

    pub async fn is_blocked(&self, who: &Who, id: &str, url: &str) -> Result<bool, ManagerError> {
        let sessions = self.sessions.lock().await;
        Ok(visible(&sessions, id, who)?.blocks.is_blocked(url))
    }

    async fn blocked_by_id(&self, id: &str, url: &str) -> Result<bool, ManagerError> {
        let sessions = self.sessions.lock().await;
        Ok(sessions
            .get(id)
            .ok_or(ManagerError::NotFound)?
            .blocks
            .is_blocked(url))
    }

    // ---- hand-off ----

    pub async fn takeover(
        &self,
        who: &Who,
        id: &str,
        actor: &str,
    ) -> Result<SessionView, ManagerError> {
        {
            let sessions = self.sessions.lock().await;
            let s = visible(&sessions, id, who)?;
            if !s.engine.can_host_input() {
                drop(sessions);
                self.escalate(id, Trigger::TakeOver, None, actor).await?;
            }
        }
        let mut sessions = self.sessions.lock().await;
        let s = visible_mut(&mut sessions, id, who)?;
        s.handoff
            .takeover()
            .map_err(|e| ManagerError::Conflict(e.to_string()))?;
        s.page.person_drives(true);
        s.url_at_handoff = s.page.url().await.unwrap_or_default();
        // Sticky until the hand-back: a `handoff` call made while the person already drives must not turn
        // their own take-over into one the agent asked for.
        s.unasked |= s.handoff.reason().is_none();
        s.last_activity = util::unix_now();
        s.audit.record(actor, "takeover", "person took over", "ok");
        // The page is the person's now: their downloads do not wait, and a question about the agent's step is moot.
        s.page.hold_downloads(false).await;
        self.approvals.withdraw(id);
        let _ = s
            .events
            .send(json!({"type": "state", "state": s.handoff.state()}));
        Ok(self.view(s, who.tier).await)
    }

    /// Agent asks the person to step in.
    pub async fn request_handoff(
        &self,
        who: &Who,
        id: &str,
        reason: &str,
        done_when: Option<DoneWhen>,
        actor: &str,
    ) -> Result<SessionView, ManagerError> {
        let mut sessions = self.sessions.lock().await;
        let s = visible_mut(&mut sessions, id, who)?;
        s.handoff
            .request(reason)
            .map_err(|e| ManagerError::Conflict(e.to_string()))?;
        s.page.person_drives(true);
        s.last_activity = util::unix_now();
        s.done_when = done_when;
        s.url_at_handoff = s.page.url().await.unwrap_or_default();
        let cond = s
            .done_when
            .as_ref()
            .map(|d| format!(" (returns when {})", d.describe()))
            .unwrap_or_default();
        s.audit
            .record(actor, "handoff", format!("{reason}{cond}"), "requested");
        let _ = s
            .events
            .send(json!({"type": "state", "state": s.handoff.state()}));
        let view = self.view(s, who.tier).await;
        // One process-wide target belongs to the operator: only the built-in person's hand-offs go there until a person has their own.
        if let Some(url) = self
            .notify_url
            .clone()
            .filter(|_| s.person == people::BUILT_IN)
        {
            let body = json!({
                "session": view.id, "reason": handoff::scrub_urls(reason),
                "url": self.public_url.as_ref().map(|p| format!("{}/sessions/{}", p.trim_end_matches('/'), view.id)),
            });
            tokio::spawn(async move {
                let _ = reqwest::Client::new().post(url).json(&body).send().await;
            });
        }
        Ok(view)
    }

    pub async fn handback(
        &self,
        who: &Who,
        id: &str,
        actor: &str,
    ) -> Result<(SessionView, Readback), ManagerError> {
        self.handback_as(who, id, actor, false).await
    }

    /// `private`: the person asks that what they did stays from the agent, whatever the reason said.
    pub async fn handback_as(
        &self,
        who: &Who,
        id: &str,
        actor: &str,
        private: bool,
    ) -> Result<(SessionView, Readback), ManagerError> {
        let mut sessions = self.sessions.lock().await;
        let s = visible_mut(&mut sessions, id, who)?;
        self.handback_in(s, actor, who.tier, private).await
    }

    async fn handback_in(
        &self,
        s: &mut Session,
        actor: &str,
        tier: Caller,
        private: bool,
    ) -> Result<(SessionView, Readback), ManagerError> {
        // Under the sessions lock, like the open: nothing goes to an agent while they are stopped.
        if self.stops.since(&s.person).is_some() {
            return Err(ManagerError::Conflict("the agents are stopped; let them back before handing this to one".into()));
        }
        // A take-over the agent did not ask for has no reason: nothing says the agent should see its result.
        let asked = s.handoff.reason().is_some();
        let reason = s.handoff.reason().unwrap_or("").to_string();
        s.done_when = None;
        s.handoff
            .handback()
            .map_err(|e| ManagerError::Conflict(e.to_string()))?;
        s.page.person_drives(false);
        s.page.hold_downloads(true).await;
        let after = s.page.url().await.unwrap_or_default();
        // What the view showed while it was private or the person's stays theirs, or `back` would bring an agent to
        // it. The page handed back is judged by the hand-off rules below.
        for url in s.page.take_committed() {
            if !handoff::same_page(&url, &after) {
                s.blocks.block(&url);
            }
        }
        let before = s.url_at_handoff.clone();
        let acted = std::mem::take(&mut s.acted_on);
        let unasked = std::mem::take(&mut s.unasked);
        if private || !asked || unasked || handoff::is_sensitive_reason(&reason) {
            for url in &acted {
                s.blocks.block(url);
            }
        }
        let readback = handoff::complete_handback(&reason, private, &before, &after, &mut s.blocks);
        s.last_activity = util::unix_now();
        s.audit
            .record(actor, "handback", "person handed back", "ok");
        let _ = s
            .events
            .send(json!({"type": "state", "state": s.handoff.state()}));
        s.released.notify_waiters();
        Ok((self.view(s, tier).await, readback))
    }

    /// The person lets agents see a tab of theirs, or takes that back. A tab an agent is driving when it is
    /// taken back becomes the person's at once: hiding it must not leave an act running on it.
    pub async fn share(&self, who: &Who, id: &str, shared: bool, actor: &str) -> Result<SessionView, ManagerError> {
        if who.tier != Caller::Owner {
            return Err(ManagerError::NotFound);
        }
        let mut sessions = self.sessions.lock().await;
        let s = visible_mut(&mut sessions, id, who)?;
        if !shared {
            if s.handoff.agent_may_act() {
                s.handoff
                    .takeover()
                    .map_err(|e| ManagerError::Conflict(e.to_string()))?;
                s.url_at_handoff = s.page.url().await.unwrap_or_default();
            }
            // A private page is the person's, whoever held it when they took it back: nothing an agent asked for
            // earlier may end that or show it what happens there.
            s.page.person_drives(true);
            s.unasked = true;
            s.done_when = None;
            self.approvals.withdraw(id);
        }
        s.page.set_shared(shared).await;
        s.owner_tier = if shared { Caller::Act } else { Caller::Owner };
        s.last_activity = util::unix_now();
        let what = if shared { "tab_shared" } else { "tab_private" };
        s.audit.record(actor, what, "by the person", "ok");
        let _ = s.events.send(json!({"type": "state", "state": s.handoff.state()}));
        Ok(self.view(s, who.tier).await)
    }

    /// While the person drives, ends the hand-off when its `done_when` holds on the current page.
    /// Returns what was met so the agent can be told why control came back.
    pub async fn check_done(&self, id: &str) -> Result<Option<String>, ManagerError> {
        let (page, cond) = {
            let sessions = self.sessions.lock().await;
            let s = sessions.get(id).ok_or(ManagerError::NotFound)?;
            match (&s.done_when, s.handoff.input_allowed()) {
                (Some(d), true) => (s.page.clone(), d.clone()),
                _ => return Ok(None),
            }
        };
        let url = page.url().await.unwrap_or_default();
        let text = if cond.needs_text() && !self.blocked_by_id(id, &url).await? {
            page.snapshot_text().await.ok()
        } else {
            None
        };
        if !cond.met(&url, text.as_deref()) {
            return Ok(None);
        }
        let what = cond.describe();
        let handed = {
            let mut sessions = self.sessions.lock().await;
            match sessions.get_mut(id) {
                // Taken back, or handed over some other way, while the page was read.
                Some(s) if s.done_when.is_none() || !s.handoff.input_allowed() => return Ok(None),
                Some(s) => self.handback_in(s, "done_when", Caller::Agent, false).await,
                None => Err(ManagerError::NotFound),
            }
        };
        match handed {
            Ok(_) => {
                let _ = self
                    .record(
                        id,
                        "done_when",
                        "handoff",
                        &format!("condition met: {what}"),
                        "ok",
                    )
                    .await;
                Ok(Some(what))
            }
            // The person handed back first.
            Err(ManagerError::Conflict(_)) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Requests the policy refused since the last call: audited, and returned as a note for the agent.
    pub async fn blocked_note(&self, id: &str) -> Result<Option<String>, ManagerError> {
        let mut sessions = self.sessions.lock().await;
        let s = sessions.get_mut(id).ok_or(ManagerError::NotFound)?;
        let urls = s.page.take_blocked();
        Ok(self.note_urls(s, urls))
    }

    /// The same for requests refused on a page of the control plane's own.
    pub async fn note_blocked(&self, id: &str, urls: Vec<String>) -> Result<(), ManagerError> {
        let mut sessions = self.sessions.lock().await;
        self.note_urls(sessions.get_mut(id).ok_or(ManagerError::NotFound)?, urls);
        Ok(())
    }

    fn note_urls(&self, s: &mut Session, urls: Vec<String>) -> Option<String> {
        if urls.is_empty() {
            return None;
        }
        let mut shown = Vec::new();
        for u in &urls {
            // A page chose these targets: an internal one must not tell the agent or the log what exists there.
            let o = if self.guard.is_internal(u) {
                "an internal address".to_string()
            } else {
                handoff::origin_path(u)
            };
            s.audit.record("policy", "blocked_request", &o, "blocked");
            if !shown.contains(&o) {
                shown.push(o);
            }
        }
        Some(format!(
            "note: the session's domain policy blocked {} request(s): {}",
            urls.len(),
            shown.join(", ")
        ))
    }

    /// A throwaway page shown as `device` for the agent's own session, behind the same network rules.
    pub async fn device_page(
        &self,
        who: &Who,
        id: &str,
        device: &periscope_driver::Device,
        state: &periscope_driver::StorageState,
    ) -> Result<Box<dyn PageDriver>, ManagerError> {
        let (page, _) = self.agent_page(who, id).await?;
        let net = visible(&*self.sessions.lock().await, id, who)?.net.clone();
        page.device_page(device, state, net).await.map_err(drv)
    }

    /// Held while the control plane makes pages of its own for one session, so a session has one such job at a time.
    pub async fn render_lock(&self, who: &Who, id: &str) -> Result<Arc<tokio::sync::Mutex<()>>, ManagerError> {
        Ok(visible(&*self.sessions.lock().await, id, who)?.render_lock.clone())
    }

    /// Blocks until the person hands back (or the session closes). Callers bound it with a timeout.
    pub async fn wait_handback(&self, id: &str) -> Result<(), ManagerError> {
        let (n, notified) = {
            let sessions = self.sessions.lock().await;
            let s = sessions.get(id).ok_or(ManagerError::NotFound)?;
            if s.handoff.agent_may_act() {
                return Ok(());
            }
            let n = s.released.clone();
            (n.clone(), n)
        };
        drop(n);
        notified.notified().await;
        Ok(())
    }

    // ---- live ----

    pub async fn subscribe(
        &self,
        who: &Who,
        id: &str,
    ) -> Result<
        (
            broadcast::Receiver<Value>,
            ViewerGuard,
            Arc<dyn PageDriver>,
            Value,
        ),
        ManagerError,
    > {
        let sessions = self.sessions.lock().await;
        let s = visible(&sessions, id, who)?;
        s.viewers.fetch_add(1, Ordering::SeqCst);
        let hello = json!({"type": "state", "state": s.handoff.state()});
        Ok((
            s.events.subscribe(),
            ViewerGuard(s.viewers.clone()),
            s.page.clone(),
            hello,
        ))
    }

    /// Raw input from the live socket; only while the person drives.
    pub async fn input(&self, who: &Who, id: &str, ev: &InputEvent) -> Result<(), ManagerError> {
        let page = {
            let mut sessions = self.sessions.lock().await;
            let s = visible_mut(&mut sessions, id, who)?;
            if !s.handoff.input_allowed() {
                return Err(ManagerError::NotDriving);
            }
            s.last_activity = util::unix_now();
            // The hand-back blocks only the first and last page. Every page the person acts on in between
            // is recorded here, or the agent could go `back` to a page that showed what the person typed.
            (
                s.page.clone(),
                !matches!(ev.kind.as_str(), "move" | "scroll"),
            )
        };
        let (page, record) = page;
        if record {
            // An address that cannot be read cannot be withheld later, so the event is not sent.
            let at = page.url().await.map_err(drv)?;
            let mut sessions = self.sessions.lock().await;
            if let Some(s) = sessions.get_mut(id) {
                if !s.acted_on.contains(&at) {
                    s.acted_on.push(at);
                }
            }
        }
        page.input(ev).await.map_err(drv)
    }

    // ---- escalation ----

    /// Agent-side check after a page load: moves a light session to a full engine when the page is broken.
    pub async fn check_break(
        &self,
        id: &str,
        actor: &str,
    ) -> Result<Option<SessionView>, ManagerError> {
        let (page, engine) = {
            let sessions = self.sessions.lock().await;
            let s = sessions.get(id).ok_or(ManagerError::NotFound)?;
            (s.page.clone(), s.engine)
        };
        let snapshot_empty = if engine == Engine::Fetch {
            page.snapshot_text()
                .await
                .map(|t| t.trim().is_empty())
                .unwrap_or(false)
        } else {
            page.snapshot()
                .await
                .map(|s| escalation::snapshot_looks_empty(&s))
                .unwrap_or(false)
        };
        let js = page.js_exception_count().await.unwrap_or(0);
        let reason = escalation::detect_break(&Signals {
            snapshot_empty,
            js_exceptions: js,
            element_missing_after_retry: false,
        });
        match reason {
            None => Ok(None),
            Some(r) => Ok(self.escalate(id, Trigger::Break, Some(r), actor).await?),
        }
    }

    /// Moves the session to a full engine keeping its id. `Ok(None)` when it stays.
    pub async fn escalate(
        &self,
        id: &str,
        trigger: Trigger,
        reason: Option<&str>,
        actor: &str,
    ) -> Result<Option<SessionView>, ManagerError> {
        let mut sessions = self.sessions.lock().await;
        let (engine, pinned, opener) = {
            let s = sessions.get(id).ok_or(ManagerError::NotFound)?;
            (s.engine, s.pinned, s.opener())
        };
        let mut options = Vec::new();
        let net = sessions.get(id).ok_or(ManagerError::NotFound)?.net.clone();
        for e in self.registry.full_engines() {
            if let Some(why) = host_rules_refusal(e, &net) {
                options.push((e, Decision::Refuse(why)));
                continue;
            }
            options.push((e, self.decision_for(&sessions, e, Some(id), &opener).await));
        }
        match escalation::decide(engine, pinned, trigger, reason, &options) {
            Plan::Stay => Ok(None),
            Plan::Fail(m) => Err(ManagerError::Conflict(m)),
            Plan::Escalate { target, close } => {
                for c in close {
                    self.close_inner(
                        &mut sessions,
                        &c,
                        "closed to make room for an escalated session",
                    )
                    .await;
                }
                let host = self.connector.host(target).await.map_err(drv)?;
                let old = sessions.get(id).ok_or(ManagerError::NotFound)?.page.clone();
                let url = old.url().await.unwrap_or_default();
                let state = old.export_state().await.ok();
                let before = self.rss_of(target).await;
                let (page, skipped) = open_page(host.as_ref(), state, &net, false).await?;
                if target != Engine::Fetch {
                    let ruled = !net.is_empty();
                    if let Err(e) = page.set_net_policy(net).await {
                        if ruled {
                            let _ = page.close().await;
                            return Err(drv(e));
                        }
                    }
                }
                let cost = CostBook::measure(before, self.rss_of(target).await);
                if let Some(c) = cost {
                    self.costs.lock().await.record(target, c);
                }
                if !url.is_empty() && url != "about:blank" {
                    if let Err(why) = self.guard.check_navigate(&url).await {
                        let _ = page.close().await;
                        return Err(ManagerError::Invalid(why));
                    }
                    page.goto(&url).await.map_err(drv)?;
                }
                let s = sessions.get_mut(id).ok_or(ManagerError::NotFound)?;
                s.page = page;
                s.escalated_from = Some(engine);
                s.degraded = skipped;
                s.engine = target;
                s.cost = cost;
                s.last_activity = util::unix_now();
                s.audit.record(
                    actor,
                    "escalate",
                    format!(
                        "{} -> {}: {}",
                        engine.name(),
                        target.name(),
                        reason.unwrap_or("person takeover")
                    ),
                    "ok",
                );
                let _ = s
                    .events
                    .send(json!({"type": "escalated", "from": engine.name(), "to": target.name()}));
                let _ = old.close().await;
                Ok(Some(self.view(s, Caller::Agent).await))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use periscope_driver::Error;

    /// The driver's error carries the engine's pinned address and debugging path. What an agent is told does not.
    #[test]
    fn the_reason_an_engine_is_unreachable_never_carries_the_drivers_own_text() {
        let raw = "ws://10.89.0.7:9222/devtools/browser/3f1c: HTTP error: 403 Forbidden";
        assert_eq!(
            unreachable_why(&Error::Connect(raw.into())),
            "it refused the control plane"
        );
        assert_eq!(
            unreachable_why(&Error::Connect(
                "tcp connect error: periscope-chromium:9222".into()
            )),
            "it could not be connected to"
        );
        assert_eq!(
            unreachable_why(&Error::Timeout(raw.into())),
            "it did not answer in time"
        );
        assert_eq!(unreachable_why(&Error::Closed), "it closed the connection");
        let note = degraded_note(&[format!(
            "chromium is unreachable: {}",
            unreachable_why(&Error::Connect(raw.into()))
        )]);
        assert!(
            !note.contains("10.89") && !note.contains("devtools") && !note.contains("://"),
            "{note}"
        );
    }
}
