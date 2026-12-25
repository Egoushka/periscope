use std::fmt;
use std::net::IpAddr;
use std::sync::{Arc, Once};
use std::time::Duration;

use periscope_core::wire::{self, TabState};
use reqwest::{Method, StatusCode};
use serde::Deserialize;
use tokio::time::Instant;
use url::{Host, Url};

use crate::device::{DeviceKey, signature};
use periscope::people::valid_person;
use crate::live::{LiveObserver, LiveTab};
use crate::on_runtime;

const TIMEOUT: Duration = Duration::from_secs(10);
/// Far above any tab list. More than this is not a hub's answer.
const ANSWER_MAX: usize = 4 << 20;
/// derive: a sign-in is renewed before it ends, by longer than one request may take
const RENEW_BEFORE: Duration = Duration::from_secs(TIMEOUT.as_secs() * 2);

/// No variant carries a sign-in or an address with a query.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, uniffi::Error)]
#[uniffi(flat_error)]
pub enum HubError {
    #[error("That is not a hub address. Use a name such as hub.example.net.")]
    BadAddress,
    #[error("A hub address must start with https. Your tabs would be readable on the way.")]
    NotEncrypted,
    #[error("The hub does not accept this Mac's key.")]
    Refused,
    #[error("This Mac was removed on the hub. Pair it again to sign in.")]
    Removed,
    #[error("This address does not pass this Mac's own sign-in to the hub. Check how the hub is published.")]
    NotDevice,
    #[error("This Mac's key could not sign. Pair this Mac again.")]
    KeyUnusable,
    #[error("The hub has too many requests waiting. Try again in a few minutes.")]
    Busy,
    #[error("This hub cannot pair a Mac yet. Update the hub.")]
    NoPairing,
    #[error("The hub calls itself {0}. Enter that address.")]
    OtherAddress(String),
    #[error("This address answers, but not as a hub.")]
    NotAHub,
    #[error("The hub can't be reached.")]
    Unreachable,
    #[error("This tab is gone from the hub.")]
    Gone,
    #[error("The hub answered with error {0}.")]
    Failed(u16),
}

/// The hub's origin. HTTPS, except on this Mac itself.
pub fn parse_address(text: &str) -> Result<Url, HubError> {
    let text = text.trim();
    let full = if text.contains("://") {
        text.to_string()
    } else {
        format!("https://{text}")
    };
    let url = Url::parse(&full).map_err(|_| HubError::BadAddress)?;
    let loopback = match url.host().ok_or(HubError::BadAddress)? {
        Host::Domain(d) => d == "localhost",
        Host::Ipv4(ip) => IpAddr::from(ip).is_loopback(),
        Host::Ipv6(ip) => IpAddr::from(ip).is_loopback(),
    };
    match url.scheme() {
        "https" => {}
        "http" if loopback => {}
        "http" => return Err(HubError::NotEncrypted),
        _ => return Err(HubError::BadAddress),
    }
    let bare = url.username().is_empty()
        && url.password().is_none()
        && url.path() == "/"
        && url.query().is_none()
        && url.fragment().is_none();
    if bare {
        Ok(url)
    } else {
        Err(HubError::BadAddress)
    }
}

/// Where a page is, in the parts a window shows; a query never leaves this library. All empty when it is not known.
#[derive(Debug, Clone, Default, PartialEq, Eq, uniffi::Record)]
pub struct Address {
    /// `http://` and the like; empty for https.
    pub scheme: String,
    /// What stands in front of `site`. Only this may be cut to fit.
    pub sub: String,
    /// The registrable domain, with the port.
    pub site: String,
    pub path: String,
}

impl Address {
    pub(crate) fn of(url: &str) -> Self {
        let a = wire::shown_address(url);
        Address {
            scheme: a.scheme,
            sub: a.sub,
            site: a.site,
            path: a.path,
        }
    }
}

/// One tab that runs on the hub.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct HubSession {
    pub id: String,
    pub purpose: String,
    pub state: Drive,
    /// The person holds the tab, so their input is delivered.
    pub yours: bool,
    pub address: Address,
    /// False when the engine has no pictures.
    pub has_picture: bool,
    pub reason: Option<String>,
}

/// Who drives a tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum Drive {
    Starting,
    Agent,
    You,
    NeedsYou,
    Closed,
}

impl From<TabState> for Drive {
    fn from(s: TabState) -> Self {
        match s {
            TabState::Starting => Drive::Starting,
            TabState::Agent => Drive::Agent,
            TabState::Human => Drive::You,
            TabState::NeedsYou => Drive::NeedsYou,
            TabState::Closed => Drive::Closed,
        }
    }
}

impl From<wire::Session> for HubSession {
    fn from(s: wire::Session) -> Self {
        HubSession {
            id: s.id,
            purpose: s.purpose,
            state: s.state.into(),
            yours: s.driver == "human",
            address: Address::of(s.url.as_deref().unwrap_or_default()),
            has_picture: s.viewer != "none",
            reason: s.handoff_reason,
        }
    }
}

/// One TLS configuration for requests and the live socket.
pub(crate) fn tls() -> Arc<rustls::ClientConfig> {
    static PROVIDER: Once = Once::new();
    PROVIDER.call_once(|| {
        // The provider the control plane already links. Its replacement is a second TLS library in C.
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
    let mut roots = rustls::RootCertStore::empty();
    roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
    // Same reason as above: the builder without a named provider takes the one installed here.
    #[allow(deprecated)]
    let config = rustls::ClientConfig::builder()
        .with_root_certificates(roots)
        .with_no_client_auth();
    Arc::new(config)
}

/// A short sign-in, held in memory only and sent only as a header to the hub's origin.
#[derive(Clone)]
pub(crate) struct Signin {
    pub(crate) token: String,
    pub(crate) until: Instant,
}

/// A hub this Mac is paired with. Each sign-in is a signature by the Mac's key over a fresh challenge.
#[derive(uniffi::Object)]
pub struct Hub {
    pub(crate) base: Url,
    pub(crate) tls: Arc<rustls::ClientConfig>,
    http: reqwest::Client,
    device: String,
    key: Arc<dyn DeviceKey>,
    held: tokio::sync::Mutex<Option<Signin>>,
}

/// A client that sends only where the person said: no redirect, no decompression, no proxy for this Mac.
pub(crate) fn client(base: &Url, tls: &Arc<rustls::ClientConfig>) -> Result<reqwest::Client, HubError> {
    let mut http = reqwest::Client::builder()
        .use_preconfigured_tls((**tls).clone())
        // A redirect would carry the request somewhere the person did not name.
        .redirect(reqwest::redirect::Policy::none())
        .timeout(TIMEOUT)
        // Another crate in the app turns decompression on for every client.
        .no_gzip()
        .no_brotli()
        .no_zstd()
        .no_deflate();
    if base.scheme() == "http" {
        // This Mac itself. A proxy from the environment would get the sign-in in the clear.
        http = http.no_proxy();
    }
    http.build().map_err(|_| HubError::Unreachable)
}

/// `/api/<parts>`; each part is one path segment, so an id from the hub cannot leave the path.
pub(crate) fn url_of(base: &Url, parts: &[&str]) -> Url {
    let mut u = base.clone();
    u.path_segments_mut()
        .expect("an http address has a path")
        .clear()
        .push("api")
        .extend(parts);
    u
}

/// An id, challenge or token from the hub that is safe inside a signed message, a path or a header.
pub(crate) fn plain(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

impl fmt::Debug for Hub {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Hub").field("base", &self.base.as_str()).finish_non_exhaustive()
    }
}

impl Hub {
    pub(crate) fn url(&self, parts: &[&str]) -> Url {
        url_of(&self.base, parts)
    }

    /// Signs a fresh challenge. A live socket gets its own; requests share one until it is nearly over. A challenge can
    /// be gone before it is answered (the hub restarted), so one refusal gets a fresh one and the next is believed.
    pub(crate) async fn signin(&self) -> Result<Signin, HubError> {
        match self.answer_a_challenge().await {
            Err(HubError::Refused) => self.answer_a_challenge().await,
            r => r,
        }
    }

    async fn answer_a_challenge(&self) -> Result<Signin, HubError> {
        #[derive(Deserialize)]
        struct Challenge {
            challenge: String,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Token {
            token: String,
            expires_in: u64,
        }
        let post = |path: [&str; 3]| self.http.post(self.url(&path));
        let r = post(["devices", &self.device, "challenge"])
            .send()
            .await
            .map_err(|_| HubError::Unreachable)?;
        match r.status().as_u16() {
            404 => return Err(HubError::Removed),
            429 => return Err(HubError::Busy),
            s => check(s)?,
        }
        let Challenge { challenge } = read(r).await?;
        if !plain(&challenge) {
            return Err(HubError::NotAHub);
        }
        // The origin is the one this app sends to, so a server that relays cannot have it sign for another.
        let origin = self.base.origin().ascii_serialization();
        let message = format!("periscope-device-signin\n{origin}\n{}\n{challenge}", self.device);
        let body = serde_json::json!({"challenge": challenge, "signature": signature(&*self.key, message)?});
        let asked = Instant::now();
        let r = post(["devices", &self.device, "signin"])
            .json(&body)
            .send()
            .await
            .map_err(|_| HubError::Unreachable)?;
        check(r.status().as_u16())?;
        let t: Token = read(r).await?;
        if !plain(&t.token) {
            return Err(HubError::NotAHub);
        }
        Ok(Signin {
            token: t.token,
            until: asked + Duration::from_secs(t.expires_in),
        })
    }

    async fn token(&self) -> Result<String, HubError> {
        let mut held = self.held.lock().await;
        if let Some(s) = held.as_ref().filter(|s| s.until > Instant::now() + RENEW_BEFORE) {
            return Ok(s.token.clone());
        }
        let s = self.signin().await?;
        let token = s.token.clone();
        *held = Some(s);
        Ok(token)
    }

    async fn send(&self, method: Method, parts: &[&str]) -> Result<reqwest::Response, HubError> {
        let mut again = true;
        loop {
            let token = self.token().await?;
            let r = self
                .http
                .request(method.clone(), self.url(parts))
                .bearer_auth(token)
                .send()
                .await
                .map_err(|_| HubError::Unreachable)?;
            // A hub that restarted has forgotten the sign-in; make one more.
            if r.status() == StatusCode::UNAUTHORIZED && std::mem::take(&mut again) {
                *self.held.lock().await = None;
                continue;
            }
            check(r.status().as_u16())?;
            return Ok(r);
        }
    }
}

impl Hub {
    async fn change(self: Arc<Self>, id: String, verb: &'static str) -> Result<HubSession, HubError> {
        on_runtime(async move {
            let r = self.send(Method::POST, &["sessions", &id, verb]).await?;
            let s: wire::Session = read(r).await?;
            Ok(s.into())
        })
        .await
    }
}

/// An answer of a hub's size. The client asks for no compression, so what arrives is what is counted.
pub(crate) async fn read<T: serde::de::DeserializeOwned>(mut r: reqwest::Response) -> Result<T, HubError> {
    let mut body = Vec::new();
    while let Some(part) = r.chunk().await.map_err(|_| HubError::Unreachable)? {
        if body.len() + part.len() > ANSWER_MAX {
            return Err(HubError::NotAHub);
        }
        body.extend_from_slice(&part);
    }
    serde_json::from_slice(&body).map_err(|_| HubError::NotAHub)
}

/// What a status means to the person.
pub(crate) fn check(status: u16) -> Result<(), HubError> {
    match StatusCode::from_u16(status) {
        Ok(s) if s.is_success() => Ok(()),
        // A sign-in page in front of the hub answers with a redirect.
        Ok(s) if s.is_redirection() => Err(HubError::NotAHub),
        Ok(StatusCode::UNAUTHORIZED) => Err(HubError::Refused),
        Ok(StatusCode::FORBIDDEN) => Err(HubError::NotDevice),
        Ok(StatusCode::NOT_FOUND) => Err(HubError::Gone),
        Ok(StatusCode::BAD_GATEWAY | StatusCode::SERVICE_UNAVAILABLE | StatusCode::GATEWAY_TIMEOUT) => {
            Err(HubError::Unreachable)
        }
        _ => Err(HubError::Failed(status)),
    }
}

#[uniffi::export]
impl Hub {
    /// The hub this Mac was paired with as `device`; nothing is sent yet.
    #[uniffi::constructor]
    pub fn new(address: String, device: String, key: Arc<dyn DeviceKey>) -> Result<Arc<Self>, HubError> {
        let base = parse_address(&address)?;
        if !plain(&device) {
            return Err(HubError::Removed);
        }
        let tls = tls();
        let http = client(&base, &tls)?;
        Ok(Arc::new(Hub {
            base,
            tls,
            http,
            device,
            key,
            held: tokio::sync::Mutex::new(None),
        }))
    }

    /// The address to keep and show: scheme, host and port.
    pub fn address(&self) -> String {
        self.base.origin().ascii_serialization()
    }

    /// The first word of the host name, for a chip: `nickel` for `nickel.example.net`.
    pub fn name(&self) -> String {
        match self.base.host() {
            Some(Host::Domain(d)) => d.split('.').next().unwrap_or(d).to_string(),
            Some(h) => h.to_string(),
            None => String::new(),
        }
    }

    /// Proves the key to the hub. Only a device's sign-in is accepted. Returns the person whose sign-in it is.
    pub async fn sign_in(self: Arc<Self>) -> Result<String, HubError> {
        on_runtime(async move {
            let r = match self.send(Method::GET, &["me"]).await {
                Err(HubError::Gone) => return Err(HubError::NotAHub),
                r => r?,
            };
            let me: serde_json::Value = read(r).await?;
            match me["tier"].as_str() {
                Some("device") => me["person"]
                    .as_str()
                    .filter(|p| valid_person(p))
                    .map(String::from)
                    .ok_or(HubError::NotAHub),
                Some(_) => Err(HubError::NotDevice),
                None => Err(HubError::NotAHub),
            }
        })
        .await
    }

    /// Open tabs, oldest first, so a row keeps its place.
    pub async fn sessions(self: Arc<Self>) -> Result<Vec<HubSession>, HubError> {
        on_runtime(async move {
            let r = self.send(Method::GET, &["sessions"]).await?;
            let list: Vec<wire::Session> = read(r).await?;
            Ok(list
                .into_iter()
                .filter(|s| s.state != TabState::Closed)
                .map(HubSession::from)
                .collect())
        })
        .await
    }

    pub async fn take_over(self: Arc<Self>, id: String) -> Result<HubSession, HubError> {
        self.change(id, "takeover").await
    }

    pub async fn hand_back(self: Arc<Self>, id: String) -> Result<HubSession, HubError> {
        self.change(id, "handback").await
    }

    /// Opens the live view of a tab. It reconnects on its own until `close` or the tab is gone.
    pub fn watch(self: Arc<Self>, id: String, observer: Arc<dyn LiveObserver>) -> Arc<LiveTab> {
        LiveTab::open(self, id, observer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        let ok = |s: &str| parse_address(s).map(|u| u.origin().ascii_serialization());
        assert_eq!(ok("nickel.example.net").unwrap(), "https://nickel.example.net");
        assert_eq!(ok(" https://hub.test:8443/ ").unwrap(), "https://hub.test:8443");
        assert_eq!(ok("http://127.0.0.1:9000").unwrap(), "http://127.0.0.1:9000");
        assert_eq!(ok("http://hub.test"), Err(HubError::NotEncrypted));
        assert_eq!(ok("http://localhost.evil.test"), Err(HubError::NotEncrypted));
        for bad in [
            "",
            "ftp://hub.test",
            "https://me:pw@hub.test",
            "https://hub.test/x",
            "https://hub.test/?token=1",
            "https://hub.test/#t",
        ] {
            assert_eq!(ok(bad), Err(HubError::BadAddress), "{bad}");
        }
    }

    struct NoKey;

    impl DeviceKey for NoKey {
        fn public_key(&self) -> Vec<u8> {
            Vec::new()
        }
        fn sign(&self, _: Vec<u8>) -> Option<Vec<u8>> {
            None
        }
    }

    #[tokio::test]
    async fn a_sign_in_is_not_printed_and_an_id_stays_one_segment() {
        let new = |device: &str| Hub::new("https://hub.test".into(), device.into(), Arc::new(NoKey));
        let hub = new("dev1").unwrap();
        *hub.held.lock().await = Some(Signin {
            token: "psd_s3cret".into(),
            until: Instant::now(),
        });
        assert!(!format!("{hub:?}").contains("s3cret"));
        assert_eq!(
            hub.url(&["sessions", "../tokens?x#y", "live"]).as_str(),
            "https://hub.test/api/sessions/..%2Ftokens%3Fx%23y/live"
        );
        // A device id goes into a signed message and a path; one that could add a line or a segment is not used.
        for bad in ["", "a\nb", "a/b"] {
            assert_eq!(new(bad).err(), Some(HubError::Removed), "{bad:?}");
        }
    }
}
