use std::fmt;
use std::net::IpAddr;
use std::sync::{Arc, Once};
use std::time::Duration;

use periscope_core::wire::{self, TabState};
use reqwest::{Method, StatusCode};
use url::{Host, Url};

use crate::live::{LiveObserver, LiveTab};
use crate::on_runtime;

const TIMEOUT: Duration = Duration::from_secs(10);
/// Far above any tab list. More than this is not a hub's answer.
const ANSWER_MAX: usize = 4 << 20;

/// No variant carries the token or an address with a query.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, uniffi::Error)]
#[uniffi(flat_error)]
pub enum HubError {
    #[error("That is not a hub address. Use a name such as hub.example.net.")]
    BadAddress,
    #[error("A hub address must start with https. Your access token would be readable on the way.")]
    NotEncrypted,
    #[error("The access token has a character a token cannot have. Copy it again.")]
    BadToken,
    #[error("The hub does not accept this access token.")]
    Refused,
    #[error(
        "This access token is for agents. It cannot show live tabs; use the hub's owner token."
    )]
    AgentToken,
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

/// A signed-in hub. The token stays in memory here and in the keychain; it is sent only as a header to this origin.
#[derive(uniffi::Object)]
pub struct Hub {
    pub(crate) base: Url,
    pub(crate) token: String,
    pub(crate) tls: Arc<rustls::ClientConfig>,
    http: reqwest::Client,
}

impl fmt::Debug for Hub {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Hub").field("base", &self.base.as_str()).finish_non_exhaustive()
    }
}

impl Hub {
    /// `/api/<parts>`; each part is one path segment, so an id from the hub cannot leave the path.
    pub(crate) fn url(&self, parts: &[&str]) -> Url {
        let mut u = self.base.clone();
        u.path_segments_mut()
            .expect("an http address has a path")
            .clear()
            .push("api")
            .extend(parts);
        u
    }

    async fn send(&self, method: Method, parts: &[&str]) -> Result<reqwest::Response, HubError> {
        let r = self
            .http
            .request(method, self.url(parts))
            .bearer_auth(&self.token)
            .send()
            .await
            .map_err(|_| HubError::Unreachable)?;
        check(r.status().as_u16())?;
        Ok(r)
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
async fn read<T: serde::de::DeserializeOwned>(mut r: reqwest::Response) -> Result<T, HubError> {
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
        Ok(StatusCode::FORBIDDEN) => Err(HubError::AgentToken),
        Ok(StatusCode::NOT_FOUND) => Err(HubError::Gone),
        Ok(StatusCode::BAD_GATEWAY | StatusCode::SERVICE_UNAVAILABLE | StatusCode::GATEWAY_TIMEOUT) => {
            Err(HubError::Unreachable)
        }
        _ => Err(HubError::Failed(status)),
    }
}

#[uniffi::export]
impl Hub {
    /// Checks the address and the token's shape; nothing is sent yet.
    #[uniffi::constructor]
    pub fn new(address: String, token: String) -> Result<Arc<Self>, HubError> {
        let base = parse_address(&address)?;
        let token = token.trim().to_string();
        if token.is_empty() || !token.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(HubError::BadToken);
        }
        let tls = tls();
        let mut http = reqwest::Client::builder()
            .use_preconfigured_tls((*tls).clone())
            // A redirect would carry the request somewhere the person did not name.
            .redirect(reqwest::redirect::Policy::none())
            .timeout(TIMEOUT)
            // Another crate in the app turns decompression on for every client.
            .no_gzip()
            .no_brotli()
            .no_zstd()
            .no_deflate();
        if base.scheme() == "http" {
            // This Mac itself. A proxy from the environment would get the token in the clear.
            http = http.no_proxy();
        }
        let http = http.build().map_err(|_| HubError::Unreachable)?;
        Ok(Arc::new(Hub {
            base,
            token,
            tls,
            http,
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

    /// Proves the token to the hub. An agent's token is refused: it cannot open a live view.
    pub async fn sign_in(self: Arc<Self>) -> Result<(), HubError> {
        on_runtime(async move {
            let r = match self.send(Method::GET, &["me"]).await {
                Err(HubError::Gone) => return Err(HubError::NotAHub),
                r => r?,
            };
            let me: serde_json::Value = read(r).await?;
            match me["tier"].as_str() {
                Some("owner") => Ok(()),
                Some(_) => Err(HubError::AgentToken),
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

    #[test]
    fn the_token_is_not_printed_and_an_id_stays_one_segment() {
        let hub = Hub::new("https://hub.test".into(), "s3cret".into()).unwrap();
        assert!(!format!("{hub:?}").contains("s3cret"));
        assert_eq!(
            hub.url(&["sessions", "../tokens?x#y", "live"]).as_str(),
            "https://hub.test/api/sessions/..%2Ftokens%3Fx%23y/live"
        );
        assert_eq!(
            Hub::new("https://hub.test".into(), "a\r\nb".into()).err(),
            Some(HubError::BadToken)
        );
    }
}
