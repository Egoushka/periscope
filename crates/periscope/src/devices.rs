//! The device key of the Mac app (docs/specs/2026-12-24-device-key.md): pairing, the signed challenge, and the short
//! sign-in it earns. Only public keys are written to disk; pairings, challenges and sign-ins live in memory.
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use ring::signature::{ECDSA_P256_SHA256_ASN1, UnparsedPublicKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::time::Instant;

use crate::util::{create_private_dir, iso_now, random_id, write_private};

/// What a device sends as its bearer token starts with this, so it is never taken for another token.
pub const TOKEN_PREFIX: &str = "psd_";
/// derive: the spec gives a person 5 minutes to compare the code and accept
const PAIRING_LIFE: Duration = Duration::from_secs(5 * 60);
/// derive: the spec gives the app 60 s to sign a challenge
const CHALLENGE_LIFE: Duration = Duration::from_secs(60);
/// derive: the spec's 15 minute sign-in
pub const SIGNIN_LIFE: Duration = Duration::from_secs(15 * 60);
/// derive: the spec's cap on pairings that wait
const MAX_WAITING: usize = 5;
const RATE_WINDOW: Duration = Duration::from_secs(60);
/// derive: twice the waiting cap, so a person who accepts and pairs again is not held up
const MAX_PAIRINGS_PER_WINDOW: usize = 2 * MAX_WAITING;
/// derive: an app asks once per 15 minute sign-in and once per reconnect; one try every 2 s covers a flapping link
const MAX_CHALLENGES_PER_WINDOW: usize = 30;
/// derive: one app holds a few connections at once; the oldest goes when another is made
const MAX_PER_DEVICE: usize = 8;
/// derive: 64 characters names any Mac and fits the page's row
const MAX_NAME: usize = 64;
/// derive: fourteen of twenty letters are 60 bits. Whoever relays a request is not bound by its 5 minutes, and can search
/// ten (43 bits) on a few graphics cards.
const CODE_LEN: usize = 14;
/// RFC 8628 section 6.1: no vowels, so a code spells no word.
const CODE_LETTERS: &[u8; 20] = b"BCDFGHJKLMNPQRSTVWXZ";
/// An uncompressed P-256 point, as `SecureEnclave.P256` exports it (X9.63).
const PUBLIC_KEY_LEN: usize = 65;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DeviceError {
    #[error("{0}")]
    Invalid(&'static str),
    #[error("too many requests; wait a few minutes")]
    Busy,
    #[error("not found")]
    NotFound,
    #[error("this hub has no public address; set PERISCOPE_PUBLIC_URL")]
    NoAddress,
    #[error("the signature or the challenge is not accepted")]
    Refused,
    #[error("the device list could not be kept: {0}")]
    Storage(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Record {
    id: String,
    name: String,
    person: String,
    public_key: String,
    paired_at: String,
    last_used: Option<String>,
    /// Removed, but the file does not say so yet: refused like an unknown device, listed so removing can be repeated.
    #[serde(skip)]
    removed: bool,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct File {
    devices: Vec<Record>,
}

/// A paired device as its person sees it.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceView {
    pub id: String,
    pub name: String,
    pub paired_at: String,
    pub last_used: Option<String>,
    /// Signed out, but it would come back after a restart: the person removes it again.
    pub removal_unsaved: bool,
}

/// A pairing that waits for a person, with the code to compare.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WaitingView {
    pub id: String,
    pub name: String,
    pub code: String,
    pub asked_at: String,
}

/// The sign-in a device bearer token stands for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceSignin {
    pub device: String,
    pub person: String,
    pub until: Instant,
}

#[derive(Debug)]
struct Pairing {
    id: String,
    name: String,
    public_key: Vec<u8>,
    asked_at: String,
    until: Instant,
    accepted: Option<String>,
}

#[derive(Debug, Default)]
struct State {
    devices: Vec<Record>,
    pairings: Vec<Pairing>,
    /// Creation times of the last window.
    asked: Vec<Instant>,
    /// Per device id: unused challenges with their expiry.
    challenges: HashMap<String, Vec<(String, Instant)>>,
    /// Per device id: challenge requests of the last window.
    challenged: HashMap<String, Vec<Instant>>,
    /// Digest of a bearer token to its sign-in.
    signins: HashMap<[u8; 32], (String, Instant)>,
}

impl State {
    fn sweep(&mut self, now: Instant) {
        self.pairings.retain(|p| p.until > now);
        self.asked.retain(|t| *t + RATE_WINDOW > now);
        self.signins.retain(|_, (_, until)| *until > now);
    }

    fn device(&self, id: &str) -> Option<&Record> {
        self.devices.iter().find(|d| d.id == id && !d.removed)
    }
}

#[derive(Debug)]
pub struct Devices {
    file: Option<PathBuf>,
    /// The file is there and cannot be read: nothing is written over it.
    damaged: bool,
    state: Mutex<State>,
    /// Ids of devices a person has removed, so their open sockets close.
    removed: tokio::sync::broadcast::Sender<String>,
}

impl Default for Devices {
    fn default() -> Self {
        Devices {
            file: None,
            damaged: false,
            state: Mutex::default(),
            removed: tokio::sync::broadcast::channel(64).0,
        }
    }
}

fn digest(token: &str) -> [u8; 32] {
    Sha256::digest(token.as_bytes()).into()
}

fn signed_by(public_key: &[u8], message: &str, signature: &str) -> bool {
    B64.decode(signature).is_ok_and(|s| {
        UnparsedPublicKey::new(&ECDSA_P256_SHA256_ASN1, public_key)
            .verify(message.as_bytes(), &s)
            .is_ok()
    })
}

/// The code a person compares, made from the public key on both sides: the hub from the key it keeps, the app from its
/// own. A key put in on the way shows another code.
pub fn pairing_code(public_key: &[u8]) -> String {
    let mut hash = Sha256::new();
    hash.update(b"periscope-device-code\n");
    hash.update(public_key);
    let mut first = [0; 16];
    first.copy_from_slice(&hash.finalize()[..16]);
    let mut n = u128::from_be_bytes(first);
    let letters = CODE_LETTERS.len() as u128;
    (0..CODE_LEN)
        .map(|_| {
            let letter = CODE_LETTERS[(n % letters) as usize];
            n /= letters;
            char::from(letter)
        })
        .collect()
}

/// A name a person can compare: visible characters only, so it cannot reorder or hide the text around it.
fn name_ok(name: &str) -> bool {
    let n = name.chars().count();
    (1..=MAX_NAME).contains(&n)
        && name.trim() == name
        && !name.chars().any(|c| {
            c.is_control()
                || matches!(c, '\u{ad}' | '\u{61c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}')
        })
}

impl Devices {
    pub fn load(data_dir: &Path) -> Self {
        let file = data_dir.join("devices.json");
        let (devices, damaged) = match std::fs::read(&file) {
            Ok(b) => match serde_json::from_slice::<File>(&b) {
                Ok(f) => (f.devices, false),
                Err(e) => {
                    tracing::error!("devices.json is damaged; no device signs in: {e}");
                    (Vec::new(), true)
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (Vec::new(), false),
            Err(e) => {
                tracing::error!("devices.json cannot be read; no device signs in: {e}");
                (Vec::new(), true)
            }
        };
        Devices {
            file: Some(file),
            damaged,
            state: Mutex::new(State {
                devices,
                ..State::default()
            }),
            ..Devices::default()
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Temp file, then rename, so a crash leaves the old file or the new one.
    fn save(&self, devices: &[Record]) -> Result<(), DeviceError> {
        let Some(file) = &self.file else {
            return Ok(());
        };
        if self.damaged {
            return Err(DeviceError::Storage(
                "devices.json is damaged; repair or remove it".into(),
            ));
        }
        let io = |e: std::io::Error| DeviceError::Storage(e.to_string());
        let bytes = serde_json::to_vec_pretty(&File {
            devices: devices.iter().filter(|d| !d.removed).cloned().collect(),
        })
        .map_err(|e| DeviceError::Storage(e.to_string()))?;
        if let Some(dir) = file.parent() {
            create_private_dir(dir).map_err(io)?;
        }
        let tmp = file.with_extension("json.tmp");
        write_private(&tmp, &bytes).map_err(io)?;
        std::fs::rename(&tmp, file).map_err(io)
    }

    /// Anyone may ask; nothing is granted until a person accepts. Returns the pairing id. A key that already waits is
    /// the same request again, so no two rows ever show one code.
    pub fn ask(&self, name: &str, public_key: &str) -> Result<String, DeviceError> {
        if !name_ok(name) {
            return Err(DeviceError::Invalid("the name must be 1 to 64 visible characters"));
        }
        let key = B64
            .decode(public_key)
            .ok()
            .filter(|k| k.len() == PUBLIC_KEY_LEN && k[0] == 4)
            .ok_or(DeviceError::Invalid("the public key must be a P-256 point"))?;
        let now = Instant::now();
        let mut s = self.lock();
        s.sweep(now);
        let waiting = |p: &&Pairing| p.accepted.is_none();
        if let Some(p) = s.pairings.iter().filter(waiting).find(|p| p.public_key == key) {
            return Ok(p.id.clone());
        }
        if s.pairings.iter().filter(waiting).count() >= MAX_WAITING || s.asked.len() >= MAX_PAIRINGS_PER_WINDOW {
            return Err(DeviceError::Busy);
        }
        let id = random_id(16);
        s.asked.push(now);
        s.pairings.push(Pairing {
            id: id.clone(),
            name: name.to_string(),
            public_key: key,
            asked_at: iso_now(),
            until: now + PAIRING_LIFE,
            accepted: None,
        });
        Ok(id)
    }

    /// The state of a pairing, told only to the holder of its key: the device id once a person has accepted it.
    pub fn pairing(&self, id: &str, message: &str, proof: &str) -> Result<Option<String>, DeviceError> {
        let mut s = self.lock();
        s.sweep(Instant::now());
        s.pairings
            .iter()
            .find(|p| p.id == id)
            .filter(|p| signed_by(&p.public_key, message, proof))
            .map(|p| p.accepted.clone())
            .ok_or(DeviceError::NotFound)
    }

    pub fn waiting(&self) -> Vec<WaitingView> {
        let mut s = self.lock();
        s.sweep(Instant::now());
        s.pairings
            .iter()
            .filter(|p| p.accepted.is_none())
            .map(|p| WaitingView {
                id: p.id.clone(),
                name: p.name.clone(),
                code: pairing_code(&p.public_key),
                asked_at: p.asked_at.clone(),
            })
            .collect()
    }

    /// Binds the key of a waiting pairing to `person`. Returns the device id.
    pub fn accept(&self, pairing: &str, person: &str) -> Result<String, DeviceError> {
        let mut s = self.lock();
        s.sweep(Instant::now());
        let p = s
            .pairings
            .iter()
            .position(|p| p.id == pairing && p.accepted.is_none())
            .ok_or(DeviceError::NotFound)?;
        let record = Record {
            id: random_id(16),
            name: s.pairings[p].name.clone(),
            person: person.to_string(),
            public_key: B64.encode(&s.pairings[p].public_key),
            paired_at: iso_now(),
            last_used: None,
            removed: false,
        };
        let id = record.id.clone();
        let mut devices = s.devices.clone();
        devices.push(record);
        self.save(&devices)?;
        s.devices = devices;
        s.devices.retain(|d| !d.removed);
        s.pairings[p].accepted = Some(id.clone());
        Ok(id)
    }

    /// Drops a waiting pairing. An accepted one stands for a paired device and is left alone. It takes the lock
    /// `accept` holds throughout, so of the two exactly one finds the pairing waiting.
    pub fn decline(&self, pairing: &str) -> Result<(), DeviceError> {
        let mut s = self.lock();
        s.sweep(Instant::now());
        let p = s
            .pairings
            .iter()
            .position(|p| p.id == pairing && p.accepted.is_none())
            .ok_or(DeviceError::NotFound)?;
        s.pairings.remove(p);
        Ok(())
    }

    pub fn list(&self, person: &str) -> Vec<DeviceView> {
        self.lock()
            .devices
            .iter()
            .filter(|d| d.person == person)
            .map(|d| DeviceView {
                id: d.id.clone(),
                name: d.name.clone(),
                paired_at: d.paired_at.clone(),
                last_used: d.last_used.clone(),
                removal_unsaved: d.removed,
            })
            .collect()
    }

    /// Ends the device's sign-ins and open sockets at once. It holds even when the file cannot be written; the device
    /// then stays listed as removed but not saved, and removing it again writes the file again.
    pub fn remove(&self, id: &str, person: &str) -> Result<(), DeviceError> {
        let mut s = self.lock();
        s.devices
            .iter_mut()
            .find(|d| d.id == id && d.person == person)
            .ok_or(DeviceError::NotFound)?
            .removed = true;
        s.pairings.retain(|p| p.accepted.as_deref() != Some(id));
        s.challenges.remove(id);
        s.challenged.remove(id);
        s.signins.retain(|_, (d, _)| d != id);
        let _ = self.removed.send(id.to_string());
        self.save(&s.devices)?;
        s.devices.retain(|d| !d.removed);
        Ok(())
    }

    /// Fires with the id of each device a person removes.
    pub fn removed(&self) -> tokio::sync::broadcast::Receiver<String> {
        self.removed.subscribe()
    }

    pub fn is_paired(&self, id: &str) -> bool {
        self.lock().device(id).is_some()
    }

    /// A new challenge for a paired device: 32 random bytes, good once.
    pub fn challenge(&self, id: &str) -> Result<String, DeviceError> {
        let now = Instant::now();
        let mut s = self.lock();
        if s.device(id).is_none() {
            return Err(DeviceError::NotFound);
        }
        let asked = s.challenged.entry(id.to_string()).or_default();
        asked.retain(|t| *t + RATE_WINDOW > now);
        if asked.len() >= MAX_CHALLENGES_PER_WINDOW {
            return Err(DeviceError::Busy);
        }
        asked.push(now);
        let challenge = random_id(32);
        // Nothing live is pushed out, or someone else who knows the id could spoil the Mac's challenge. The list stays
        // as short as the limit above, because a challenge lives no longer than the window that limit counts.
        let open = s.challenges.entry(id.to_string()).or_default();
        open.retain(|(_, until)| *until > now);
        open.push((challenge.clone(), now + CHALLENGE_LIFE));
        Ok(challenge)
    }

    /// Checks the signature over `message` and opens a sign-in. The challenge is used up by the attempt.
    /// `allowed` says whether the device's person may sign in at all. Returns the bearer token.
    pub fn sign_in(
        &self,
        id: &str,
        challenge: &str,
        message: &str,
        signature: &str,
        allowed: impl Fn(&str) -> bool,
    ) -> Result<String, DeviceError> {
        let now = Instant::now();
        let mut s = self.lock();
        s.sweep(now);
        let open = s.challenges.get_mut(id).ok_or(DeviceError::Refused)?;
        let at = open
            .iter()
            .position(|(c, _)| c == challenge)
            .ok_or(DeviceError::Refused)?;
        let (_, until) = open.remove(at);
        let d = s
            .devices
            .iter()
            .position(|d| d.id == id && !d.removed)
            .ok_or(DeviceError::Refused)?;
        let key = B64.decode(&s.devices[d].public_key).map_err(|_| DeviceError::Refused)?;
        if until <= now || !allowed(&s.devices[d].person) || !signed_by(&key, message, signature) {
            return Err(DeviceError::Refused);
        }
        let token = format!("{TOKEN_PREFIX}{}", random_id(32));
        let mine: Vec<_> = s
            .signins
            .iter()
            .filter(|(_, (d, _))| d == id)
            .map(|(k, (_, until))| (*until, *k))
            .collect();
        if mine.len() >= MAX_PER_DEVICE
            && let Some((_, oldest)) = mine.iter().min()
        {
            s.signins.remove(oldest);
        }
        s.signins
            .insert(digest(&token), (id.to_string(), now + SIGNIN_LIFE));
        s.devices[d].last_used = Some(iso_now());
        match self.save(&s.devices) {
            Ok(()) => s.devices.retain(|d| !d.removed),
            Err(e) => tracing::warn!("last use of a device was not kept: {e}"),
        }
        Ok(token)
    }

    /// The live sign-in behind a bearer token.
    pub fn signin(&self, token: &str) -> Option<DeviceSignin> {
        let now = Instant::now();
        let s = self.lock();
        let (id, until) = s.signins.get(&digest(token))?;
        let person = s.device(id)?.person.clone();
        (*until > now).then(|| DeviceSignin {
            device: id.clone(),
            person,
            until: *until,
        })
    }
}
