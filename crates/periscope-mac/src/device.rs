//! This Mac's key: pairing it with a hub once (docs/specs/2026-12-24-device-key.md). The private key stays with
//! Swift; only the public key and signatures come here.
use std::sync::Arc;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use rand::Rng;
use serde::Deserialize;
use url::Url;

use crate::hub::{HubError, client, check, parse_address, plain, read, tls, url_of};
use crate::on_runtime;

/// The hub's cap on a device name.
const NAME_MAX: usize = 64;
/// derive: the spec's code of eight letters
const CODE_LEN: usize = 8;
/// RFC 8628 section 6.1: no vowels, so a code spells no word.
const LETTERS: &[u8] = b"BCDFGHJKLMNPQRSTVWXZ";

/// The P-256 key Swift holds, in the Secure Enclave where the Mac allows it.
#[uniffi::export(with_foreign)]
pub trait DeviceKey: Send + Sync {
    /// The public key as an uncompressed point (X9.63, 65 bytes).
    fn public_key(&self) -> Vec<u8>;
    /// An ECDSA signature over the SHA-256 of `message`, in DER. `None` when the key cannot sign.
    fn sign(&self, message: Vec<u8>) -> Option<Vec<u8>>;
}

pub(crate) fn signature(key: &dyn DeviceKey, message: String) -> Result<String, HubError> {
    key.sign(message.into_bytes())
        .map(|s| B64.encode(s))
        .ok_or(HubError::KeyUnusable)
}

/// Where a pairing stands.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum Paired {
    Waiting,
    /// The person accepted; `device` is what the hub calls this Mac.
    Accepted { device: String },
    /// The code ran out, or the hub forgot it. Start again.
    Gone,
}

#[derive(Deserialize)]
struct Asked {
    id: String,
    origin: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Status {
    state: String,
    device_id: Option<String>,
}

/// One request to pair, waiting for a person to accept it on the hub's page.
#[derive(uniffi::Object)]
pub struct Pairing {
    base: Url,
    http: reqwest::Client,
    key: Arc<dyn DeviceKey>,
    id: String,
    code: String,
}

/// The Mac's name as the hub takes it: visible characters, at most 64, never empty.
fn shown_name(name: &str) -> String {
    let visible: String = name
        .chars()
        .filter(|c| {
            !c.is_control()
                && !matches!(c, '\u{ad}' | '\u{61c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}')
        })
        .collect();
    let cut: String = visible.trim().chars().take(NAME_MAX).collect();
    match cut.trim() {
        "" => "Mac".into(),
        n => n.into(),
    }
}

#[uniffi::export]
impl Pairing {
    /// Asks the hub to pair `key`. Nothing is granted until a person accepts the code this returns.
    #[uniffi::constructor]
    pub async fn start(address: String, name: String, key: Arc<dyn DeviceKey>) -> Result<Arc<Self>, HubError> {
        on_runtime(async move {
            let base = parse_address(&address)?;
            let http = client(&base, &tls())?;
            let code: String = {
                let mut rng = rand::thread_rng();
                (0..CODE_LEN)
                    .map(|_| char::from(LETTERS[rng.gen_range(0..LETTERS.len())]))
                    .collect()
            };
            let body = serde_json::json!({
                "name": shown_name(&name),
                "publicKey": B64.encode(key.public_key()),
                "code": code,
            });
            let r = http
                .post(url_of(&base, &["devices", "pairings"]))
                .json(&body)
                .send()
                .await
                .map_err(|_| HubError::Unreachable)?;
            match r.status().as_u16() {
                404 | 405 => return Err(HubError::NoPairing),
                429 => return Err(HubError::Busy),
                s => check(s)?,
            }
            let asked: Asked = read(r).await?;
            if !plain(&asked.id) {
                return Err(HubError::NotAHub);
            }
            // The hub accepts signatures for one address only; say which, rather than fail at the next step.
            if asked.origin != base.origin().ascii_serialization() {
                let theirs = parse_address(&asked.origin).map_err(|_| HubError::NotAHub)?;
                return Err(HubError::OtherAddress(theirs.origin().ascii_serialization()));
            }
            Ok(Arc::new(Pairing {
                base,
                http,
                key,
                id: asked.id,
                code,
            }))
        })
        .await
    }

    /// The eight letters the person compares with the hub's page.
    pub fn code(&self) -> String {
        self.code.clone()
    }

    /// The hub page where the person accepts.
    pub fn page(&self) -> String {
        format!("{}/devices", self.base.origin().ascii_serialization())
    }

    pub async fn check(self: Arc<Self>) -> Result<Paired, HubError> {
        on_runtime(async move {
            let origin = self.base.origin().ascii_serialization();
            let proof = signature(&*self.key, format!("periscope-device-pairing\n{origin}\n{}", self.id))?;
            let r = self
                .http
                .get(url_of(&self.base, &["devices", "pairings", &self.id]))
                .header("x-periscope-device-proof", proof)
                .send()
                .await
                .map_err(|_| HubError::Unreachable)?;
            match r.status().as_u16() {
                404 => return Ok(Paired::Gone),
                s => check(s)?,
            }
            let status: Status = read(r).await?;
            match (status.state.as_str(), status.device_id) {
                ("waiting", _) => Ok(Paired::Waiting),
                ("accepted", Some(device)) if plain(&device) => Ok(Paired::Accepted { device }),
                _ => Err(HubError::NotAHub),
            }
        })
        .await
    }
}
