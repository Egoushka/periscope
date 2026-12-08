//! People: where one person's files live, and their agent tokens (stored as SHA-256 only).
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::util::{create_private_dir, ct_eq, iso_now, random_id, write_private};

/// The person behind PERISCOPE_OWNER_TOKEN, PERISCOPE_AGENT_TOKEN and the cookie sign-in.
/// Its files keep the layout from before people existed.
pub const BUILT_IN: &str = "owner";

/// A person id becomes a directory name, so only plain characters pass; no transformation, so two ids never collapse into one.
pub fn valid_person(p: &str) -> bool {
    !p.is_empty() && p.len() <= 64 && !p.starts_with('.') && p.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '@'))
}

/// Root of one person's profiles and action logs.
pub fn data_root(data_dir: &Path, person: &str) -> PathBuf {
    if person == BUILT_IN {
        data_dir.to_path_buf()
    } else if valid_person(person) {
        data_dir.join("people").join(person)
    } else {
        data_dir.join("people").join("_invalid")
    }
}

fn tokens_file(data_dir: &Path, person: &str) -> PathBuf {
    data_dir.join("people").join(person).join("tokens.json")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Record {
    name: String,
    /// Hex SHA-256 of the token; the token itself is never stored.
    hash: String,
    created: String,
    last_used: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TokenInfo {
    pub name: String,
    pub created: String,
    pub last_used: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum TokenError {
    #[error("{0}")]
    Invalid(String),
    #[error("a token with that name already exists")]
    Exists,
    #[error("tokens cannot be stored: {0}")]
    Storage(String),
}

fn digest(token: &str) -> String {
    Sha256::digest(token.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

#[derive(Debug, Default)]
pub struct TokenStore {
    data_dir: Option<PathBuf>,
    by_person: Mutex<HashMap<String, Vec<Record>>>,
}

impl TokenStore {
    /// Reads `<data_dir>/people/*/tokens.json`. A file that cannot be read stays unread (no token from it works), never open.
    pub fn load(data_dir: &Path) -> Self {
        let mut map = HashMap::new();
        if let Ok(rd) = std::fs::read_dir(data_dir.join("people")) {
            for e in rd.flatten() {
                let person = e.file_name().to_string_lossy().to_string();
                if !valid_person(&person) {
                    continue;
                }
                match std::fs::read(tokens_file(data_dir, &person)).ok().and_then(|b| serde_json::from_slice::<Vec<Record>>(&b).ok()) {
                    Some(v) if !v.is_empty() => {
                        map.insert(person, v);
                    }
                    Some(_) => {}
                    None if tokens_file(data_dir, &person).exists() => tracing::warn!(person, "tokens.json unreadable; its tokens are refused"),
                    None => {}
                }
            }
        }
        TokenStore { data_dir: Some(data_dir.to_path_buf()), by_person: Mutex::new(map) }
    }

    fn save(&self, person: &str, recs: &[Record]) -> Result<(), TokenError> {
        let Some(dir) = &self.data_dir else { return Err(TokenError::Storage("no data directory".into())) };
        let file = tokens_file(dir, person);
        let io = |e: std::io::Error| TokenError::Storage(e.to_string());
        create_private_dir(file.parent().unwrap_or(dir)).map_err(io)?;
        let tmp = file.with_extension("json.tmp");
        write_private(&tmp, &serde_json::to_vec_pretty(recs).map_err(|e| TokenError::Storage(e.to_string()))?).map_err(io)?;
        std::fs::rename(&tmp, &file).map_err(io)
    }

    /// The token is returned here and nowhere else.
    pub fn create(&self, person: &str, name: &str) -> Result<String, TokenError> {
        if !valid_person(person) && person != BUILT_IN {
            return Err(TokenError::Invalid("bad person".into()));
        }
        if !crate::profiles::valid_name(name) || name.len() > 64 {
            return Err(TokenError::Invalid("name: letters, digits, dot, dash and underscore, up to 64".into()));
        }
        let mut map = self.by_person.lock().unwrap_or_else(|e| e.into_inner());
        let recs = map.entry(person.to_string()).or_default();
        if recs.iter().any(|r| r.name == name) {
            return Err(TokenError::Exists);
        }
        let token = format!("pst_{}", random_id(32));
        let mut next = recs.clone();
        next.push(Record { name: name.into(), hash: digest(&token), created: iso_now(), last_used: None });
        self.save(person, &next)?;
        *recs = next;
        Ok(token)
    }

    pub fn list(&self, person: &str) -> Vec<TokenInfo> {
        let map = self.by_person.lock().unwrap_or_else(|e| e.into_inner());
        map.get(person).into_iter().flatten().map(|r| TokenInfo { name: r.name.clone(), created: r.created.clone(), last_used: r.last_used.clone() }).collect()
    }

    /// `Ok(false)` when this person has no token of that name.
    pub fn revoke(&self, person: &str, name: &str) -> Result<bool, TokenError> {
        let mut map = self.by_person.lock().unwrap_or_else(|e| e.into_inner());
        let Some(recs) = map.get_mut(person) else { return Ok(false) };
        let next: Vec<Record> = recs.iter().filter(|r| r.name != name).cloned().collect();
        if next.len() == recs.len() {
            return Ok(false);
        }
        self.save(person, &next)?;
        *recs = next;
        Ok(true)
    }

    /// Owner of a presented token. Every stored hash is compared, with no early exit.
    pub fn find(&self, token: &str) -> Option<String> {
        let want = digest(token);
        let mut map = self.by_person.lock().unwrap_or_else(|e| e.into_inner());
        let mut hit: Option<(String, usize)> = None;
        for (person, recs) in map.iter() {
            for (i, r) in recs.iter().enumerate() {
                if ct_eq(r.hash.as_bytes(), want.as_bytes()) {
                    hit = Some((person.clone(), i));
                }
            }
        }
        let (person, i) = hit?;
        let recs = map.get_mut(&person)?;
        recs[i].last_used = Some(iso_now());
        if let Err(e) = self.save(&person, &recs.clone()) {
            tracing::warn!(person, error = %e, "token last-used time not saved");
        }
        Some(person)
    }

    pub fn counts(&self) -> HashMap<String, usize> {
        self.by_person.lock().unwrap_or_else(|e| e.into_inner()).iter().map(|(p, r)| (p.clone(), r.len())).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn person_ids() {
        for ok in ["owner", "yehor", "a.b-c_d", "x@y.test"] {
            assert!(valid_person(ok), "{ok}");
        }
        for bad in ["", ".hidden", "..", "a/b", "a b", "a\\b", "é", &"x".repeat(65)] {
            assert!(!valid_person(bad), "{bad}");
        }
    }

    #[test]
    fn roots() {
        let d = Path::new("/d");
        assert_eq!(data_root(d, "owner"), PathBuf::from("/d"));
        assert_eq!(data_root(d, "ann"), PathBuf::from("/d/people/ann"));
        assert_eq!(data_root(d, "../x"), PathBuf::from("/d/people/_invalid"));
    }

    #[test]
    fn create_list_find_revoke() {
        let dir = tempfile::tempdir().unwrap();
        let s = TokenStore::load(dir.path());
        let t = s.create("ann", "laptop").unwrap();
        assert!(matches!(s.create("ann", "laptop"), Err(TokenError::Exists)));
        assert!(matches!(s.create("ann", "bad name"), Err(TokenError::Invalid(_))));
        assert!(matches!(s.create("../x", "n"), Err(TokenError::Invalid(_))));
        assert_eq!(s.find(&t).as_deref(), Some("ann"));
        assert_eq!(s.find("pst_wrong"), None);
        assert_eq!(s.find(""), None);
        let l = s.list("ann");
        assert_eq!(l.len(), 1);
        assert!(l[0].last_used.is_some());
        assert!(s.list("bob").is_empty());
        assert!(!s.revoke("bob", "laptop").unwrap());
        assert!(s.revoke("ann", "laptop").unwrap());
        assert_eq!(s.find(&t), None);
        assert!(s.list("ann").is_empty());
    }

    #[test]
    fn file_has_hash_only_and_is_private() {
        let dir = tempfile::tempdir().unwrap();
        let s = TokenStore::load(dir.path());
        let t = s.create("ann", "laptop").unwrap();
        let file = tokens_file(dir.path(), "ann");
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(!text.contains(&t));
        assert!(text.contains(&digest(&t)));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
        }
    }

    #[test]
    fn survives_restart_and_revoke_persists() {
        let dir = tempfile::tempdir().unwrap();
        let t = TokenStore::load(dir.path()).create("ann", "a").unwrap();
        let s = TokenStore::load(dir.path());
        assert_eq!(s.find(&t).as_deref(), Some("ann"));
        s.revoke("ann", "a").unwrap();
        assert_eq!(TokenStore::load(dir.path()).find(&t), None);
    }

    #[test]
    fn unreadable_file_refuses_its_tokens() {
        let dir = tempfile::tempdir().unwrap();
        let t = TokenStore::load(dir.path()).create("ann", "a").unwrap();
        std::fs::write(tokens_file(dir.path(), "ann"), b"not json").unwrap();
        assert_eq!(TokenStore::load(dir.path()).find(&t), None);
    }

    #[test]
    fn without_data_dir_nothing_is_stored() {
        let s = TokenStore::default();
        assert!(matches!(s.create("ann", "a"), Err(TokenError::Storage(_))));
    }
}
