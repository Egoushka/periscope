//! Saved browser state, encrypted at rest with age. Our own envelope, not a third-party storage-state format.
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::Arc;

use age::secrecy::ExposeSecret;
use age::x25519::Identity;
use periscope_driver::StorageState;
use serde::{Deserialize, Serialize};

use crate::util::iso_from_unix;

#[derive(Debug, thiserror::Error)]
pub enum ProfileError {
    #[error("invalid profile name")]
    BadName,
    #[error("no such profile")]
    NotFound,
    #[error("profile key is not configured")]
    NoKey,
    #[error("profile file is damaged or was not written with this key")]
    Tampered,
    #[error("profile storage: {0}")]
    Io(String),
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ProfileInfo {
    pub name: String,
    pub created_at: String,
}

#[derive(Serialize, Deserialize)]
struct Envelope {
    format: u32,
    name: String,
    /// Bound inside the encryption, so a file copied into another person's directory does not load there.
    #[serde(default)]
    person: String,
    state: StorageState,
}

const FORMAT: u32 = 2;
/// Written before profiles named their person; honoured only for the built-in person, whose directory it was written in.
const FORMAT_UNBOUND: u32 = 1;

pub struct ProfileStore {
    base: PathBuf,
    dir: PathBuf,
    person: String,
    identity: Option<Arc<Identity>>,
}

pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('.')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

impl ProfileStore {
    /// `key` is the `AGE-SECRET-KEY-1...` identity; `None` or an unparsable key leaves the store unusable (fail closed).
    pub fn new(data_dir: impl Into<PathBuf>, key: Option<&str>) -> Self {
        let identity = key.and_then(|k| k.trim().parse::<Identity>().ok());
        let base = data_dir.into();
        ProfileStore {
            dir: base.join("profiles"),
            base,
            person: crate::people::BUILT_IN.into(),
            identity: identity.map(Arc::new),
        }
    }

    pub fn with_identity(data_dir: impl Into<PathBuf>, identity: Identity) -> Self {
        let base = data_dir.into();
        ProfileStore {
            dir: base.join("profiles"),
            base,
            person: crate::people::BUILT_IN.into(),
            identity: Some(Arc::new(identity)),
        }
    }

    /// The store of one person: their own directory under the person's data root, the same key. Every
    /// caller-facing profile call goes through this, so a name can only ever resolve inside the caller's directory.
    pub fn scoped(&self, person: &str) -> ProfileStore {
        ProfileStore {
            base: self.base.clone(),
            dir: crate::people::data_root(&self.base, person).join("profiles"),
            person: person.into(),
            identity: self.identity.clone(),
        }
    }

    pub fn is_configured(&self) -> bool {
        self.identity.is_some()
    }

    fn path(&self, name: &str) -> Result<PathBuf, ProfileError> {
        if !valid_name(name) {
            return Err(ProfileError::BadName);
        }
        Ok(self.dir.join(format!("{name}.age")))
    }

    pub fn save(&self, name: &str, state: &StorageState) -> Result<(), ProfileError> {
        let path = self.path(name)?;
        let id: &Identity = self.identity.as_deref().ok_or(ProfileError::NoKey)?;
        let plain = serde_json::to_vec(&Envelope {
            format: FORMAT,
            name: name.into(),
            person: self.person.clone(),
            state: state.clone(),
        })
        .map_err(|e| ProfileError::Io(e.to_string()))?;
        let recipient = id.to_public();
        let enc =
            age::Encryptor::with_recipients(std::iter::once(&recipient as &dyn age::Recipient))
                .map_err(|e| ProfileError::Io(e.to_string()))?;
        let mut out = Vec::new();
        let mut w = enc.wrap_output(&mut out).map_err(io)?;
        w.write_all(&plain).map_err(io)?;
        w.finish().map_err(io)?;
        crate::util::create_private_dir(&self.dir).map_err(io)?;
        let tmp = self.dir.join(format!(".{name}.tmp"));
        crate::util::write_private(&tmp, &out).map_err(io)?;
        std::fs::rename(&tmp, &path).map_err(io)
    }

    pub fn load(&self, name: &str) -> Result<StorageState, ProfileError> {
        let path = self.path(name)?;
        let id: &Identity = self.identity.as_deref().ok_or(ProfileError::NoKey)?;
        let bytes = std::fs::read(&path).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                ProfileError::NotFound
            } else {
                io(e)
            }
        })?;
        let dec = age::Decryptor::new(&bytes[..]).map_err(|_| ProfileError::Tampered)?;
        let mut r = dec
            .decrypt(std::iter::once(id as &dyn age::Identity))
            .map_err(|_| ProfileError::Tampered)?;
        let mut plain = Vec::new();
        r.read_to_end(&mut plain)
            .map_err(|_| ProfileError::Tampered)?;
        let env: Envelope = serde_json::from_slice(&plain).map_err(|_| ProfileError::Tampered)?;
        // A file renamed to another profile's name, or copied from another person's directory, must not load.
        let bound = (env.format == FORMAT && env.person == self.person)
            || (env.format == FORMAT_UNBOUND && self.person == crate::people::BUILT_IN);
        if !bound || env.name != name {
            return Err(ProfileError::Tampered);
        }
        Ok(env.state)
    }

    pub fn list(&self) -> Result<Vec<ProfileInfo>, ProfileError> {
        let mut out = Vec::new();
        let rd = match std::fs::read_dir(&self.dir) {
            Ok(r) => r,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(out),
            Err(e) => return Err(io(e)),
        };
        for ent in rd.flatten() {
            let fname = ent.file_name().to_string_lossy().into_owned();
            let Some(name) = fname.strip_suffix(".age") else {
                continue;
            };
            if !valid_name(name) {
                continue;
            }
            let secs = ent
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0);
            out.push(ProfileInfo {
                name: name.into(),
                created_at: iso_from_unix(secs),
            });
        }
        out.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(out)
    }

    pub fn delete(&self, name: &str) -> Result<(), ProfileError> {
        std::fs::remove_file(self.path(name)?).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                ProfileError::NotFound
            } else {
                io(e)
            }
        })
    }
}

fn io(e: std::io::Error) -> ProfileError {
    ProfileError::Io(e.to_string())
}

/// Generates a fresh identity string; for operators and tests only.
// The stored profile keys are X25519; a post-quantum identity is another key format and needs a migration.
#[allow(deprecated)]
pub fn generate_key() -> String {
    Identity::generate().to_string().expose_secret().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use periscope_driver::Cookie;

    fn state() -> StorageState {
        StorageState {
            cookies: vec![Cookie {
                name: "sid".into(),
                value: "SECRET-VALUE".into(),
                domain: "a.test".into(),
                path: "/".into(),
                expires: None,
                http_only: true,
                secure: true,
                same_site: None,
            }],
            origins: vec![],
        }
    }

    #[cfg(unix)]
    #[test]
    fn profile_files_and_dir_are_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let s = ProfileStore::new(dir.path(), Some(&generate_key()));
        s.save("work", &state()).unwrap();
        let mode =
            |p: std::path::PathBuf| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(dir.path().join("profiles/work.age")), 0o600);
        assert_eq!(mode(dir.path().join("profiles")), 0o700);
    }

    #[test]
    fn round_trip_encrypted_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        let s = ProfileStore::new(dir.path(), Some(&generate_key()));
        s.save("work", &state()).unwrap();
        let raw = std::fs::read(dir.path().join("profiles/work.age")).unwrap();
        assert!(!String::from_utf8_lossy(&raw).contains("SECRET-VALUE"));
        assert_eq!(s.load("work").unwrap(), state());
        let l = s.list().unwrap();
        assert_eq!(l.len(), 1);
        assert_eq!(l[0].name, "work");
        s.delete("work").unwrap();
        assert!(matches!(s.load("work"), Err(ProfileError::NotFound)));
    }

    #[test]
    fn tamper_fails() {
        let dir = tempfile::tempdir().unwrap();
        let s = ProfileStore::new(dir.path(), Some(&generate_key()));
        s.save("p", &state()).unwrap();
        let path = dir.path().join("profiles/p.age");
        let mut raw = std::fs::read(&path).unwrap();
        let n = raw.len();
        raw[n - 3] ^= 0xff;
        std::fs::write(&path, raw).unwrap();
        assert!(matches!(s.load("p"), Err(ProfileError::Tampered)));
    }

    #[test]
    fn a_profile_copied_to_another_person_does_not_load() {
        let dir = tempfile::tempdir().unwrap();
        let s = ProfileStore::new(dir.path(), Some(&generate_key()));
        s.scoped("anna").save("bank", &state()).unwrap();
        std::fs::create_dir_all(dir.path().join("people/bob/profiles")).unwrap();
        std::fs::copy(
            dir.path().join("people/anna/profiles/bank.age"),
            dir.path().join("people/bob/profiles/bank.age"),
        )
        .unwrap();
        assert!(matches!(
            s.scoped("bob").load("bank"),
            Err(ProfileError::Tampered)
        ));
        assert!(s.scoped("anna").load("bank").is_ok());
        // The built-in person's store does not take another person's file either.
        std::fs::create_dir_all(dir.path().join("profiles")).unwrap();
        std::fs::copy(
            dir.path().join("people/anna/profiles/bank.age"),
            dir.path().join("profiles/bank.age"),
        )
        .unwrap();
        assert!(matches!(s.load("bank"), Err(ProfileError::Tampered)));
    }

    #[test]
    fn wrong_key_and_renamed_file_fail() {
        let dir = tempfile::tempdir().unwrap();
        let key = generate_key();
        let s = ProfileStore::new(dir.path(), Some(&key));
        s.save("a", &state()).unwrap();
        std::fs::copy(
            dir.path().join("profiles/a.age"),
            dir.path().join("profiles/b.age"),
        )
        .unwrap();
        assert!(matches!(s.load("b"), Err(ProfileError::Tampered)));
        let other = ProfileStore::new(dir.path(), Some(&generate_key()));
        assert!(matches!(other.load("a"), Err(ProfileError::Tampered)));
    }

    #[test]
    fn names_and_missing_key() {
        let dir = tempfile::tempdir().unwrap();
        let s = ProfileStore::new(dir.path(), Some(&generate_key()));
        for bad in ["", ".x", "a/b", "..", "a b"] {
            assert!(
                matches!(s.save(bad, &state()), Err(ProfileError::BadName)),
                "{bad}"
            );
        }
        let none = ProfileStore::new(dir.path(), None);
        assert!(!none.is_configured());
        assert!(matches!(none.save("x", &state()), Err(ProfileError::NoKey)));
        let junk = ProfileStore::new(dir.path(), Some("not a key"));
        assert!(!junk.is_configured());
    }
}
