//! Bearer tiers for /mcp and /api; browser sign-in (trusted proxy or session cookie) for /api only.
//! A tier with no configured token is refused, never open.
use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use axum::http::{HeaderMap, header};

use crate::devices::{self, DeviceSignin, Devices};
use crate::people::{self, TokenStore};
use crate::safety::Policy;
use crate::util::{ct_eq, random_id};

pub const SESSION_COOKIE: &str = "periscope_session";
const PROXY_SECRET_HEADER: &str = "x-periscope-proxy-secret";
/// Single place for the default sign-in lifetime; `PERISCOPE_LOGIN_SECS` overrides it.
pub const DEFAULT_LOGIN_SECS: u64 = 8 * 3600;
const LOGIN_DELAY_MS: u64 = 250;

/// Identity set by a sign-in proxy in front of periscope. All three parts must be configured.
#[derive(Debug, Clone)]
pub struct ProxyConfig {
    pub user_header: String,
    pub users: Vec<String>,
    /// Subset of `users` with the Admin role.
    pub admins: Vec<String>,
    pub secret: String,
    /// The proxy user who is the built-in person, so their devices and browser show that person's sessions.
    pub owner: Option<String>,
}

impl ProxyConfig {
    pub fn new(user_header: &str, users: &str, secret: &str) -> Option<Self> {
        // A user name becomes a person id and a directory name; "owner" is the built-in person and cannot be claimed by a header.
        let users: Vec<String> = users
            .split(',')
            .map(|u| u.trim().to_string())
            .filter(|u| !u.is_empty())
            .filter(|u| {
                let ok = people::valid_person(u) && u != people::BUILT_IN;
                if !ok {
                    tracing::warn!(user = %u, "proxy user is not a usable person id; ignored");
                }
                ok
            })
            .collect();
        let user_header = user_header.trim();
        if user_header.is_empty() || users.is_empty() || secret.is_empty() {
            return None;
        }
        Some(ProxyConfig {
            user_header: user_header.to_string(),
            users,
            admins: Vec::new(),
            secret: secret.to_string(),
            owner: None,
        })
    }

    pub fn from_env() -> Option<Self> {
        let get = |k: &str| std::env::var(k).unwrap_or_default();
        Self::new(
            &get("PERISCOPE_PROXY_USER_HEADER"),
            &get("PERISCOPE_PROXY_USERS"),
            &get("PERISCOPE_PROXY_SECRET"),
        )
        .map(|p| {
            p.with_admins(&get("PERISCOPE_ADMINS"))
                .with_owner(&get("PERISCOPE_PROXY_OWNER"))
        })
    }

    /// The name of one proxy user; a name that is not one is ignored.
    pub fn with_owner(mut self, owner: &str) -> Self {
        let owner = owner.trim();
        self.owner = self.users.iter().find(|u| *u == owner).cloned();
        if !owner.is_empty() && self.owner.is_none() {
            tracing::warn!(user = %owner, "PERISCOPE_PROXY_OWNER is not a proxy user; ignored");
        }
        self
    }

    /// Comma list; a name that is not also a proxy user is ignored.
    pub fn with_admins(mut self, admins: &str) -> Self {
        self.admins = admins
            .split(',')
            .map(str::trim)
            .filter(|a| self.users.iter().any(|u| u == a))
            .map(String::from)
            .collect();
        self
    }

    /// The configured person the header names, once the secret has matched.
    fn matches(&self, headers: &HeaderMap) -> Option<&str> {
        let secret = headers
            .get(PROXY_SECRET_HEADER)
            .map(|v| v.as_bytes())
            .unwrap_or(b"");
        // The user header is not even read unless the secret matches.
        if secret.is_empty() || !ct_eq(self.secret.as_bytes(), secret) {
            return None;
        }
        let user = headers
            .get(self.user_header.as_str())
            .map(|v| v.as_bytes())?;
        self.users.iter().fold(None, |acc, u| {
            if ct_eq(u.as_bytes(), user) {
                Some(u.as_str())
            } else {
                acc
            }
        })
    }
}

/// How the caller proved who they are. Ambient credentials are sent by a browser on its own, so they need the Origin check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Via {
    Bearer,
    Ambient,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tier {
    /// The owner's own sessions: act and profiles. The person's token, never an agent's.
    Owner,
    /// Agents that act: act sessions over MCP under the approval rules, without a profile and without the REST API.
    Act,
    /// Reader agents: read sessions without a profile.
    Agent,
    /// A paired app: its person's tabs, watch, take over and hand back, and nothing else (`routes::require_auth`).
    Device,
}

/// What a person may do beyond their own things. Admin is not yet used to open anyone else's data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Admin,
    Member,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Admin => "admin",
            Role::Member => "member",
        }
    }
}

/// Who a request is: every way of authenticating ends here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Principal {
    pub person: String,
    pub role: Role,
    pub tier: Tier,
    pub via: Via,
    /// Set when a paired device signed in with its key.
    pub device: Option<DeviceSignin>,
}

impl Principal {
    fn built_in(tier: Tier, via: Via) -> Self {
        Principal {
            person: people::BUILT_IN.into(),
            role: Role::Admin,
            tier,
            via,
            device: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AuthError {
    #[error("missing or invalid bearer token")]
    Unauthorized,
    #[error("{0}")]
    Forbidden(String),
}

#[derive(Debug)]
pub struct Auth {
    owner: Option<String>,
    act: Option<String>,
    agent: Option<String>,
    proxy: Option<ProxyConfig>,
    tokens: TokenStore,
    devices: Devices,
    login_life: Duration,
    public_host: Option<String>,
    /// The configured origin, which a device signs.
    public_origin: Option<String>,
    sessions: Mutex<HashMap<String, Instant>>,
    /// Ids of cookie sign-ins that were ended by logout, so open sockets of that sign-in can close.
    ended: tokio::sync::broadcast::Sender<String>,
    /// Names of people an admin has just switched off, so their open live sockets can close.
    switched_off: tokio::sync::broadcast::Sender<String>,
    failed_logins: AtomicU64,
}

impl Default for Auth {
    fn default() -> Self {
        Self::new(None, None)
    }
}

/// The token of an `Authorization: Bearer` value.
fn bearer(header: Option<&str>) -> Option<&str> {
    let h = header?;
    h.strip_prefix("Bearer ")
        .or_else(|| h.strip_prefix("bearer "))
        .map(str::trim)
}

/// `host[:port]` of an origin or URL such as `https://a.example:8443/x`.
fn authority(url: &str) -> Option<&str> {
    let rest = url.split_once("://")?.1;
    let a = rest.split(['/', '?', '#']).next()?;
    (!a.is_empty()).then_some(a)
}

impl Auth {
    /// Empty strings count as unset.
    pub fn new(owner: Option<String>, agent: Option<String>) -> Self {
        Auth {
            owner: owner.filter(|s| !s.is_empty()),
            act: None,
            agent: agent.filter(|s| !s.is_empty()),
            proxy: None,
            tokens: TokenStore::default(),
            devices: Devices::default(),
            login_life: Duration::from_secs(DEFAULT_LOGIN_SECS),
            public_host: None,
            public_origin: None,
            sessions: Mutex::new(HashMap::new()),
            ended: tokio::sync::broadcast::channel(64).0,
            switched_off: tokio::sync::broadcast::channel(64).0,
            failed_logins: AtomicU64::new(0),
        }
    }

    pub fn from_env() -> Self {
        let secs = std::env::var("PERISCOPE_LOGIN_SECS")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .filter(|v| *v > 0)
            .unwrap_or(DEFAULT_LOGIN_SECS);
        Self::new(
            std::env::var("PERISCOPE_OWNER_TOKEN").ok(),
            std::env::var("PERISCOPE_AGENT_TOKEN").ok(),
        )
        .with_act(std::env::var("PERISCOPE_ACT_TOKEN").ok())
        .with_proxy(ProxyConfig::from_env())
        .with_login_life(Duration::from_secs(secs))
        .with_public_url(std::env::var("PERISCOPE_PUBLIC_URL").ok().as_deref())
    }

    /// The token of an agent that acts; empty counts as unset. One that is also another tier's token is dropped, so
    /// no token gains a right by being written twice.
    pub fn with_act(mut self, token: Option<String>) -> Self {
        let token = token.filter(|t| !t.is_empty());
        if token.is_some() && (token == self.owner || token == self.agent) {
            tracing::warn!("PERISCOPE_ACT_TOKEN is the same as another token; it is ignored");
            return self;
        }
        self.act = token;
        self
    }

    pub fn with_proxy(mut self, p: Option<ProxyConfig>) -> Self {
        self.proxy = p;
        self
    }

    /// Per-person agent tokens and the paired devices live under this directory.
    pub fn with_data_dir(mut self, dir: &std::path::Path) -> Self {
        self.tokens = TokenStore::load(dir);
        self.devices = Devices::load(dir);
        self
    }

    pub fn devices(&self) -> &Devices {
        &self.devices
    }

    pub fn tokens(&self) -> &TokenStore {
        &self.tokens
    }

    pub fn with_login_life(mut self, d: Duration) -> Self {
        self.login_life = d;
        self
    }

    pub fn with_public_url(mut self, url: Option<&str>) -> Self {
        self.public_host = url.and_then(authority).map(|a| a.to_ascii_lowercase());
        self.public_origin = url
            .and_then(|u| url::Url::parse(u.trim()).ok())
            .filter(|u| matches!(u.scheme(), "http" | "https"))
            .map(|u| u.origin().ascii_serialization());
        self
    }

    /// The origin a device's signature must name: the configured public address. Without one only a loopback address
    /// is believed, because a relaying server would have the app sign for the relay's own name.
    pub fn device_origin(&self, headers: &HeaderMap) -> Option<String> {
        if let Some(o) = &self.public_origin {
            return Some(o.clone());
        }
        let host = headers.get(header::HOST)?.to_str().ok()?;
        let url = url::Url::parse(&format!("http://{host}")).ok()?;
        let loopback = match url.host()? {
            url::Host::Domain(d) => d == "localhost",
            url::Host::Ipv4(a) => a.is_loopback(),
            url::Host::Ipv6(a) => a.is_loopback(),
        };
        let bare = url.username().is_empty() && url.password().is_none() && url.path() == "/";
        (loopback && bare).then(|| url.origin().ascii_serialization())
    }

    pub fn login_life(&self) -> Duration {
        self.login_life
    }

    /// Device sign-in, else bearer, then proxy identity, then session cookie. The last two are always Owner tier.
    pub fn authenticate_request(&self, headers: &HeaderMap) -> Result<Principal, AuthError> {
        let authz = headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok());
        // A device token is judged as one and nothing else: an expired or removed one never turns into another identity.
        if let Some(token) = bearer(authz).filter(|t| t.starts_with(devices::TOKEN_PREFIX)) {
            let signin = self
                .devices
                .signin(token)
                .filter(|d| self.may_sign_in(&d.person))
                .ok_or(AuthError::Unauthorized)?;
            return Ok(Principal {
                person: signin.person.clone(),
                role: Role::Member,
                tier: Tier::Device,
                via: Via::Bearer,
                device: Some(signin),
            });
        }
        if let Ok(p) = self.authenticate_bearer(authz) {
            return Ok(p);
        }
        if let Some(user) = self.proxy.as_ref().and_then(|p| {
            p.matches(headers)
                .map(|u| (u, p.admins.iter().any(|a| a == u)))
        }) {
            if self.tokens.is_disabled(user.0) {
                return Err(AuthError::Unauthorized);
            }
            // The proxy user named as the hub's owner is the built-in person.
            if self.proxy.as_ref().is_some_and(|p| p.owner.as_deref() == Some(user.0)) {
                return Ok(Principal::built_in(Tier::Owner, Via::Ambient));
            }
            let role = if user.1 { Role::Admin } else { Role::Member };
            return Ok(Principal {
                person: user.0.to_string(),
                role,
                tier: Tier::Owner,
                via: Via::Ambient,
                device: None,
            });
        }
        if self.session_valid(headers) {
            return Ok(Principal::built_in(Tier::Owner, Via::Ambient));
        }
        Err(AuthError::Unauthorized)
    }

    fn cookie_value(headers: &HeaderMap) -> Option<String> {
        headers
            .get_all(header::COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|c| c.split(';'))
            .find_map(|kv| {
                let (k, v) = kv.trim().split_once('=')?;
                (k == SESSION_COOKIE && !v.is_empty()).then(|| v.to_string())
            })
    }

    pub fn session_valid(&self, headers: &HeaderMap) -> bool {
        let Some(id) = Self::cookie_value(headers) else {
            return false;
        };
        let mut map = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        match map.get(&id) {
            Some(exp) if *exp > Instant::now() => true,
            Some(_) => {
                map.remove(&id);
                false
            }
            None => false,
        }
    }

    /// Owner token in, session id out. Wrong tokens (including the agent token) wait before the answer.
    pub async fn login(&self, token: &str) -> Option<String> {
        let ok = !token.is_empty()
            && self
                .owner
                .as_ref()
                .is_some_and(|t| ct_eq(t.as_bytes(), token.as_bytes()));
        if !ok {
            let n = self.failed_logins.fetch_add(1, Ordering::Relaxed) + 1;
            tracing::warn!(failed_logins = n, "login refused");
            // Delay grows with the log of failures seen since the last success, so it stays bounded.
            tokio::time::sleep(Duration::from_millis(
                LOGIN_DELAY_MS * (1 + u64::from(n.ilog2())),
            ))
            .await;
            return None;
        }
        self.failed_logins.store(0, Ordering::Relaxed);
        let id = random_id(32);
        let now = Instant::now();
        let mut map = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        map.retain(|_, exp| *exp > now);
        map.insert(id.clone(), now + self.login_life);
        Some(id)
    }

    pub fn logout(&self, headers: &HeaderMap) {
        if let Some(id) = Self::cookie_value(headers) {
            self.sessions
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&id);
            let _ = self.ended.send(id);
        }
    }

    /// The cookie sign-in a request carries, with the moment it expires. `None` when it carries none or it is over.
    pub fn cookie_signin(&self, headers: &HeaderMap) -> Option<(String, Instant)> {
        let id = Self::cookie_value(headers)?;
        let exp = *self
            .sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&id)?;
        (exp > Instant::now()).then_some((id, exp))
    }

    /// Whether the cookie sign-in `id` still holds.
    pub fn signin_holds(&self, id: &str) -> bool {
        self.sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .is_some_and(|exp| *exp > Instant::now())
    }

    /// Fires with the id of each cookie sign-in that logout ends.
    pub fn signins_ended(&self) -> tokio::sync::broadcast::Receiver<String> {
        self.ended.subscribe()
    }

    /// Whether a paired device of `person` may still sign in: not switched off, and still the built-in person or one
    /// of the proxy's users.
    pub fn may_sign_in(&self, person: &str) -> bool {
        let known = person == people::BUILT_IN
            || self.proxy.as_ref().is_some_and(|p| p.users.iter().any(|u| u == person));
        known && !self.tokens.is_disabled(person)
    }

    pub fn is_disabled(&self, person: &str) -> bool {
        self.tokens.is_disabled(person)
    }

    /// Refuses the person from now on and tells open sockets. The broadcast goes out even when the write failed, because the refusal already holds.
    pub fn disable_person(&self, person: &str) -> Result<(), crate::people::TokenError> {
        let r = self.tokens.set_disabled(person, true);
        let _ = self.switched_off.send(person.to_string());
        r
    }

    pub fn enable_person(&self, person: &str) -> Result<(), crate::people::TokenError> {
        self.tokens.set_disabled(person, false)
    }

    /// Fires with the name of each person an admin disables.
    pub fn people_disabled(&self) -> tokio::sync::broadcast::Receiver<String> {
        self.switched_off.subscribe()
    }

    /// Cross-site guard for ambient credentials: Origin must name this server.
    pub fn origin_ok(&self, headers: &HeaderMap) -> bool {
        let Some(origin) = headers
            .get(header::ORIGIN)
            .and_then(|v| v.to_str().ok())
            .and_then(authority)
        else {
            return false;
        };
        let want = match &self.public_host {
            Some(h) => h.clone(),
            None => match headers.get(header::HOST).and_then(|v| v.to_str().ok()) {
                Some(h) if !h.is_empty() => h.to_ascii_lowercase(),
                _ => return false,
            },
        };
        origin.eq_ignore_ascii_case(&want)
    }

    /// `header` is the raw `Authorization` value.
    pub fn authenticate(&self, header: Option<&str>) -> Result<Tier, AuthError> {
        self.authenticate_bearer(header).map(|p| p.tier)
    }

    /// Fixed tokens are the built-in person; a per-person token is that person at Agent tier.
    pub fn authenticate_bearer(&self, header: Option<&str>) -> Result<Principal, AuthError> {
        let token = bearer(header).unwrap_or("");
        if token.is_empty() {
            return Err(AuthError::Unauthorized);
        }
        // Every comparison always runs so timing does not reveal which tier exists.
        let owner = self
            .owner
            .as_ref()
            .is_some_and(|t| ct_eq(t.as_bytes(), token.as_bytes()));
        let act = self
            .act
            .as_ref()
            .is_some_and(|t| ct_eq(t.as_bytes(), token.as_bytes()));
        let agent = self
            .agent
            .as_ref()
            .is_some_and(|t| ct_eq(t.as_bytes(), token.as_bytes()));
        let person = self.tokens.find(token);
        if owner {
            Ok(Principal::built_in(Tier::Owner, Via::Bearer))
        } else if act {
            Ok(Principal::built_in(Tier::Act, Via::Bearer))
        } else if agent {
            Ok(Principal::built_in(Tier::Agent, Via::Bearer))
        } else if let Some(person) = person {
            Ok(Principal {
                person,
                role: Role::Member,
                tier: Tier::Agent,
                via: Via::Bearer,
                device: None,
            })
        } else {
            Err(AuthError::Unauthorized)
        }
    }
}

impl Tier {
    pub fn may_open(self, policy: Policy, has_profile: bool) -> Result<(), AuthError> {
        match self {
            Tier::Owner => Ok(()),
            Tier::Agent if policy == Policy::Act => Err(AuthError::Forbidden(
                "this token may only open read sessions".into(),
            )),
            Tier::Act | Tier::Agent if has_profile => Err(AuthError::Forbidden(
                "this token may not use profiles".into(),
            )),
            Tier::Act | Tier::Agent => Ok(()),
            Tier::Device => Err(AuthError::Forbidden(
                "a device may not open sessions".into(),
            )),
        }
    }
}

/// Agent name for the audit trail from `X-Periscope-Agent`; control characters and long values are cut.
pub fn agent_name(header: Option<&str>) -> String {
    let n: String = header
        .unwrap_or("")
        .chars()
        .filter(|c| !c.is_control())
        .take(64)
        .collect();
    if n.trim().is_empty() {
        "agent".into()
    } else {
        n.trim().to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn auth() -> Auth {
        Auth::new(Some("own".into()), Some("rdr".into()))
    }

    #[test]
    fn tiers() {
        assert_eq!(auth().authenticate(Some("Bearer own")), Ok(Tier::Owner));
        assert_eq!(auth().authenticate(Some("Bearer rdr")), Ok(Tier::Agent));
        assert_eq!(
            auth().authenticate(Some("Bearer nope")),
            Err(AuthError::Unauthorized)
        );
        assert_eq!(auth().authenticate(None), Err(AuthError::Unauthorized));
        assert_eq!(
            auth().authenticate(Some("own")),
            Err(AuthError::Unauthorized)
        );
        assert_eq!(
            auth().authenticate(Some("Bearer ")),
            Err(AuthError::Unauthorized)
        );
    }

    #[test]
    fn unconfigured_fails_closed() {
        let a = Auth::new(None, Some(String::new()));
        assert_eq!(
            a.authenticate(Some("Bearer ")),
            Err(AuthError::Unauthorized)
        );
        assert_eq!(
            a.authenticate(Some("Bearer anything")),
            Err(AuthError::Unauthorized)
        );
        let only_agent = Auth::new(None, Some("rdr".into()));
        assert_eq!(only_agent.authenticate(Some("Bearer rdr")), Ok(Tier::Agent));
    }

    #[test]
    fn open_rules() {
        assert!(Tier::Owner.may_open(Policy::Act, true).is_ok());
        assert!(Tier::Agent.may_open(Policy::Read, false).is_ok());
        assert!(Tier::Agent.may_open(Policy::Act, false).is_err());
        assert!(Tier::Agent.may_open(Policy::Read, true).is_err());
    }

    #[test]
    fn origin_rules() {
        let mut h = HeaderMap::new();
        h.insert("host", "a.test:8080".parse().unwrap());
        assert!(!auth().origin_ok(&h));
        h.insert("origin", "http://a.test:8080".parse().unwrap());
        assert!(auth().origin_ok(&h));
        h.insert("origin", "http://evil.test".parse().unwrap());
        assert!(!auth().origin_ok(&h));
        h.insert("origin", "null".parse().unwrap());
        assert!(!auth().origin_ok(&h));
        let pubd = auth().with_public_url(Some("https://p.test/x"));
        h.insert("origin", "https://p.test".parse().unwrap());
        assert!(pubd.origin_ok(&h));
        h.insert("origin", "http://a.test:8080".parse().unwrap());
        assert!(!pubd.origin_ok(&h));
    }

    #[test]
    fn proxy_config_needs_all_three() {
        assert!(ProxyConfig::new("Remote-User", "a,b", "s").is_some());
        assert!(ProxyConfig::new("", "a", "s").is_none());
        assert!(ProxyConfig::new("Remote-User", " , ", "s").is_none());
        assert!(ProxyConfig::new("Remote-User", "a", "").is_none());
    }

    #[test]
    fn names() {
        assert_eq!(agent_name(None), "agent");
        assert_eq!(agent_name(Some("claude\n")), "claude");
    }
}
