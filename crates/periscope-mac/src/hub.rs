use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use periscope_core::wire::{self, TabState};
use hyper::{Method, StatusCode};
use serde::Deserialize;
use tokio::time::Instant;
use url::{Host, Url};

use crate::api::{HubError, JSON, check, parse_address, plain, read, tls, url_of};
use crate::device::{DeviceKey, signature};
use periscope::people::valid_person;
use crate::on_runtime;
use crate::route::{ANSWER, DIAL, LOOKUP, Net, SystemRoutes};

/// derive: a sign-in is renewed before it ends, by longer than one request may take to arrive
const RENEW_BEFORE: Duration = Duration::from_secs(ANSWER.as_secs() * 2);
const _: () = assert!(RENEW_BEFORE.as_secs() > LOOKUP.as_secs() + DIAL.as_secs());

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

/// A short sign-in, held in memory only and sent only as a header to the hub's origin.
#[derive(Clone)]
pub(crate) struct Signin {
    pub(crate) token: String,
    pub(crate) until: Instant,
}

/// A hub this Mac is paired with. Each sign-in is a signature by the Mac's key over a fresh challenge.
#[derive(uniffi::Object)]
pub struct Hub {
    pub(crate) net: Net,
    device: String,
    key: Arc<dyn DeviceKey>,
    held: tokio::sync::Mutex<Option<Signin>>,
}

impl fmt::Debug for Hub {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Hub").field("base", &self.net.base().as_str()).finish_non_exhaustive()
    }
}

impl Hub {
    pub(crate) fn url(&self, parts: &[&str]) -> Url {
        url_of(self.net.base(), parts)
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
        let (status, answer) = self
            .net
            .send(Method::POST, &self.url(&["devices", &self.device, "challenge"]), &[], Vec::new())
            .await?;
        match status {
            404 => return Err(HubError::Removed),
            429 => return Err(HubError::Busy),
            s => check(s)?,
        }
        let Challenge { challenge } = read(&answer)?;
        if !plain(&challenge) {
            return Err(HubError::NotAHub);
        }
        // The origin is the one this app sends to, so a server that relays cannot have it sign for another.
        let origin = self.net.base().origin().ascii_serialization();
        let message = format!("periscope-device-signin\n{origin}\n{}\n{challenge}", self.device);
        let body = serde_json::json!({"challenge": challenge, "signature": signature(&*self.key, message)?});
        let asked = Instant::now();
        let (status, answer) = self
            .net
            .send(
                Method::POST,
                &self.url(&["devices", &self.device, "signin"]),
                &[JSON],
                body.to_string().into_bytes(),
            )
            .await?;
        check(status)?;
        let t: Token = read(&answer)?;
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

    /// An answer with a success, as the person signed in.
    async fn send(&self, method: Method, parts: &[&str]) -> Result<Vec<u8>, HubError> {
        let mut again = true;
        loop {
            let bearer = format!("Bearer {}", self.token().await?);
            let (status, answer) = self
                .net
                .send(method.clone(), &self.url(parts), &[("authorization", &bearer)], Vec::new())
                .await?;
            // A hub that restarted has forgotten the sign-in and has done nothing; make one more.
            if status == StatusCode::UNAUTHORIZED.as_u16() && std::mem::take(&mut again) {
                *self.held.lock().await = None;
                continue;
            }
            check(status)?;
            return Ok(answer);
        }
    }
}

impl Hub {
    async fn change(self: Arc<Self>, id: String, verb: &'static str) -> Result<HubSession, HubError> {
        on_runtime(async move {
            let s: wire::Session = read(&self.send(Method::POST, &["sessions", &id, verb]).await?)?;
            Ok(s.into())
        })
        .await
    }
}

#[uniffi::export]
impl Hub {
    /// The hub this Mac was paired with as `device`; nothing is sent yet.
    #[uniffi::constructor]
    pub fn new(
        address: String,
        device: String,
        key: Arc<dyn DeviceKey>,
        routes: Arc<dyn SystemRoutes>,
    ) -> Result<Arc<Self>, HubError> {
        let base = parse_address(&address)?;
        if !plain(&device) {
            return Err(HubError::Removed);
        }
        Ok(Arc::new(Hub {
            net: Net::new(base, tls(), routes),
            device,
            key,
            held: tokio::sync::Mutex::new(None),
        }))
    }

    /// The address to keep and show: scheme, host and port.
    pub fn address(&self) -> String {
        self.net.base().origin().ascii_serialization()
    }

    /// The first word of the host name, for a chip: `nickel` for `nickel.example.net`.
    pub fn name(&self) -> String {
        match self.net.base().host() {
            Some(Host::Domain(d)) => d.split('.').next().unwrap_or(d).to_string(),
            Some(h) => h.to_string(),
            None => String::new(),
        }
    }

    /// Proves the key to the hub. Only a device's sign-in is accepted. Returns the person whose sign-in it is.
    pub async fn sign_in(self: Arc<Self>) -> Result<String, HubError> {
        on_runtime(async move {
            let answer = match self.send(Method::GET, &["me"]).await {
                Err(HubError::Gone) => return Err(HubError::NotAHub),
                r => r?,
            };
            let me: serde_json::Value = read(&answer)?;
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
            let list: Vec<wire::Session> = read(&self.send(Method::GET, &["sessions"]).await?)?;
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
}

#[cfg(test)]
mod tests {
    use super::*;

    struct NoRoutes;

    impl SystemRoutes for NoRoutes {
        fn routes(&self, _: String) -> Vec<crate::route::Route> {
            Vec::new()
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
        let new = |device: &str| Hub::new("https://hub.test".into(), device.into(), Arc::new(NoKey), Arc::new(NoRoutes));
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
