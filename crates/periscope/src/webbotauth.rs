//! Prototype opt-in Web Bot Auth identity for the request kernel.
//!
//! One Ed25519 key per (person, agent) principal, private material held only inside `AgentKey`
//! (never serialized, logged or sent), and a signed public key directory document. Outbound
//! requests are signed with RFC 9421 headers `Signature-Agent`, `Signature-Input` and
//! `Signature` carrying the `web-bot-auth` tag. This is honest identity, not anti-bot evasion.
use std::collections::BTreeMap;
use std::fmt;
use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use rand::TryRng;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use url::Url;

pub const DIRECTORY_PATH: &str = "/.well-known/http-message-signatures-directory";
pub const DIRECTORY_CONTENT_TYPE: &str = "application/http-message-signatures-directory+json";
pub const BOT_AUTH_TAG: &str = "web-bot-auth";
pub const DIRECTORY_TAG: &str = "http-message-signatures-directory";
pub const SIGNATURE_TTL_SECS: u64 = 60;
const LABEL: &str = "sig1";
const COVERED: &[&str] = &[
    "@method",
    "@authority",
    "@path",
    "@query",
    "signature-agent",
];

/// Public view of one principal's signing identity. No private material.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AgentKeyView {
    pub person: String,
    pub agent: String,
    pub key_id: String,
    /// Base64url (no padding) Ed25519 public key, as published in the key directory.
    pub public_key: String,
    pub directory_url: String,
    pub origins: Vec<String>,
    pub created_at: u64,
}

/// One signing identity. `Debug` never prints the secret key bytes.
#[derive(Clone)]
pub struct AgentKey {
    person: String,
    agent: String,
    signing: SigningKey,
    public: [u8; 32],
    key_id: String,
    directory_url: String,
    origins: Vec<String>,
    created_at: u64,
}

impl fmt::Debug for AgentKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AgentKey")
            .field("person", &self.person)
            .field("agent", &self.agent)
            .field("key_id", &self.key_id)
            .field("private_key", &"<redacted>")
            .field("directory_url", &self.directory_url)
            .field("origins", &self.origins)
            .field("created_at", &self.created_at)
            .finish()
    }
}

impl AgentKey {
    /// Generate a fresh Ed25519 identity for this principal. `origins` are the exact origins
    /// the owner opted this identity into signing for.
    pub fn generate(
        person: &str,
        agent: &str,
        directory_url: &str,
        origins: &[&str],
        now: u64,
    ) -> Result<Self, String> {
        let mut seed = [0u8; 32];
        rand::rngs::SysRng.try_fill_bytes(&mut seed).expect("the system has randomness");
        Self::from_seed(person, agent, directory_url, origins, seed, now)
    }

    /// Deterministic constructor (for stored seeds/tests). The seed is never exposed.
    pub fn from_seed(
        person: &str,
        agent: &str,
        directory_url: &str,
        origins: &[&str],
        seed: [u8; 32],
        now: u64,
    ) -> Result<Self, String> {
        if person.trim().is_empty() || agent.trim().is_empty() {
            return Err("web bot auth needs a person and agent".into());
        }
        let directory_url = validate_directory_url(directory_url)?;
        let normalized = normalize_origins(origins)?;
        let signing = SigningKey::from_bytes(&seed);
        let public = signing.verifying_key().to_bytes();
        let public_key = URL_SAFE_NO_PAD.encode(public);
        let key_id = jwk_thumbprint(&public_key);
        Ok(AgentKey {
            person: person.to_string(),
            agent: agent.to_string(),
            signing,
            public,
            key_id,
            directory_url,
            origins: normalized,
            created_at: now,
        })
    }

    pub fn person(&self) -> &str {
        &self.person
    }

    pub fn agent(&self) -> &str {
        &self.agent
    }

    pub fn key_id(&self) -> &str {
        &self.key_id
    }

    pub fn directory_url(&self) -> &str {
        &self.directory_url
    }

    pub fn origins(&self) -> &[String] {
        &self.origins
    }

    pub fn public_key_bytes(&self) -> [u8; 32] {
        self.public
    }

    pub fn view(&self) -> AgentKeyView {
        AgentKeyView {
            person: self.person.clone(),
            agent: self.agent.clone(),
            key_id: self.key_id.clone(),
            public_key: URL_SAFE_NO_PAD.encode(self.public),
            directory_url: self.directory_url.clone(),
            origins: self.origins.clone(),
            created_at: self.created_at,
        }
    }

    pub fn allows_origin(&self, url: &Url) -> bool {
        origin_of(url).is_some_and(|o| self.origins.iter().any(|x| x == &o))
    }

    /// Public JWK for the key directory. Only public parameters (`kty`, `crv`, `x`, ...).
    pub fn public_jwk(&self) -> Value {
        let mut m = BTreeMap::new();
        m.insert("kty", "OKP");
        m.insert("crv", "Ed25519");
        let x = URL_SAFE_NO_PAD.encode(self.public);
        m.insert("x", x.as_str());
        m.insert("kid", self.key_id.as_str());
        m.insert("alg", "EdDSA");
        m.insert("use", "sig");
        Value::Object(
            m.into_iter()
                .map(|(k, v)| (k.to_string(), Value::String(v.to_string())))
                .collect(),
        )
    }

    /// Sign one outbound request. Returns `None` when this identity is not opted in for the
    /// target origin, so a key never signs traffic to origins the owner did not grant.
    pub fn sign_request(&self, method: &str, url: &Url, now: u64) -> Option<SignedHeaders> {
        let method = valid_method(method)?;
        if !self.allows_origin(url) {
            return None;
        }
        let authority = authority_of(url);
        let path = path_of(url);
        let query = query_of(url);
        let signature_agent = format!("\"{}\"", self.directory_url);
        let nonce = random_nonce();
        let expires = now.saturating_add(SIGNATURE_TTL_SECS);
        let components = COVERED
            .iter()
            .map(|c| format!("\"{c}\""))
            .collect::<Vec<_>>()
            .join(" ");
        let params = format!(
            "({components});created={now};keyid=\"{}\";alg=\"ed25519\";expires={expires};nonce=\"{nonce}\";tag=\"{BOT_AUTH_TAG}\"",
            self.key_id
        );
        let base = format!(
            "\"@method\": {method}\n\"@authority\": {authority}\n\"@path\": {path}\n\"@query\": {query}\n\"signature-agent\": {signature_agent}\n\"@signature-params\": {params}"
        );
        let signature = self.signing.sign(base.as_bytes());
        Some(SignedHeaders {
            signature_agent,
            signature_input: format!("{LABEL}={params}"),
            signature: format!("{LABEL}=:{}:", STANDARD.encode(signature.to_bytes())),
        })
    }
}

/// Outbound Web Bot Auth headers; header names are lowercase and values are ready to send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedHeaders {
    pub signature_agent: String,
    pub signature_input: String,
    pub signature: String,
}

impl SignedHeaders {
    pub fn pairs(&self) -> [(&'static str, &str); 3] {
        [
            ("signature-agent", &self.signature_agent),
            ("signature-input", &self.signature_input),
            ("signature", &self.signature),
        ]
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedSignature {
    pub key_id: String,
    pub created: u64,
    pub expires: u64,
}

/// Verify a request's Web Bot Auth signature against the public key and expected clock.
pub fn verify_request_signature(
    public_key: &[u8; 32],
    method: &str,
    url: &Url,
    signature_agent: &str,
    signature_input: &str,
    signature: &str,
    now: u64,
) -> Result<VerifiedSignature, String> {
    let method = valid_method(method).ok_or_else(|| "invalid request method".to_string())?;
    let (label, params) = signature_input
        .split_once('=')
        .ok_or_else(|| "invalid Signature-Input".to_string())?;
    if label.is_empty() {
        return Err("invalid Signature-Input label".into());
    }
    let (sig_label, sig_raw) = signature
        .split_once('=')
        .ok_or_else(|| "invalid Signature".to_string())?;
    if sig_label != label {
        return Err("Signature label does not match Signature-Input".into());
    }
    let sig_b64 = sig_raw
        .strip_prefix(':')
        .and_then(|s| s.strip_suffix(':'))
        .ok_or_else(|| "invalid Signature encoding".to_string())?;
    let sig_bytes = STANDARD
        .decode(sig_b64)
        .map_err(|_| "invalid Signature encoding".to_string())?;
    let sig_arr: [u8; 64] = sig_bytes
        .try_into()
        .map_err(|_| "invalid Signature length".to_string())?;

    let inner_end = params
        .find(')')
        .ok_or_else(|| "invalid Signature-Input components".to_string())?;
    if !params.starts_with('(') {
        return Err("invalid Signature-Input components".into());
    }
    let inner = &params[1..inner_end];
    let comps: Vec<&str> = inner
        .split_whitespace()
        .map(|s| s.trim_matches('"'))
        .collect();
    if comps != COVERED {
        return Err("unsupported Signature-Input components".into());
    }
    let parsed = parse_params(params.get(inner_end + 1..).unwrap_or(""))?;
    let created = parsed
        .get("created")
        .and_then(|v| v.parse::<u64>().ok())
        .ok_or_else(|| "missing created".to_string())?;
    let expires = parsed
        .get("expires")
        .and_then(|v| v.parse::<u64>().ok())
        .ok_or_else(|| "missing expires".to_string())?;
    if parsed.get("alg").map(String::as_str) != Some("ed25519") {
        return Err("unsupported signature algorithm".into());
    }
    if parsed.get("tag").map(String::as_str) != Some(BOT_AUTH_TAG) {
        return Err("unexpected signature tag".into());
    }
    let expected_kid = jwk_thumbprint(&URL_SAFE_NO_PAD.encode(public_key));
    if parsed.get("keyid").map(String::as_str) != Some(expected_kid.as_str()) {
        return Err("key id does not match public key".into());
    }
    if parsed.get("nonce").is_none_or(|n| n.is_empty()) {
        return Err("missing nonce".into());
    }
    if now < created {
        return Err("signature is not yet valid".into());
    }
    if now > expires {
        return Err("signature expired".into());
    }
    let agent_value = signature_agent
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .ok_or_else(|| "Signature-Agent must be a quoted string".to_string())?;
    validate_directory_url(agent_value)?;

    let base = format!(
        "\"@method\": {method}\n\"@authority\": {}\n\"@path\": {}\n\"@query\": {}\n\"signature-agent\": {signature_agent}\n\"@signature-params\": {params}",
        authority_of(url),
        path_of(url),
        query_of(url)
    );
    let verifying =
        VerifyingKey::from_bytes(public_key).map_err(|_| "invalid public key".to_string())?;
    let sig = Signature::from_bytes(&sig_arr);
    verifying
        .verify(base.as_bytes(), &sig)
        .map_err(|_| "signature verification failed".to_string())?;
    Ok(VerifiedSignature {
        key_id: expected_kid,
        created,
        expires,
    })
}

/// Public key directory document (JWKS with Ed25519 public keys only).
pub fn directory_document(keys: &[&AgentKey]) -> String {
    let list: Vec<Value> = keys.iter().map(|k| k.public_jwk()).collect();
    serde_json::to_string(&json!({ "keys": list })).unwrap_or_else(|_| "{\"keys\":[]}".into())
}

/// A signed key-directory response. `headers` are ready to send with `body`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectoryResponse {
    pub headers: Vec<(&'static str, String)>,
    pub body: String,
}

impl DirectoryResponse {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

/// Build the key-directory response signed once per key present in the directory body.
pub fn sign_directory_response(
    keys: &[&AgentKey],
    authority: &str,
    now: u64,
) -> Result<DirectoryResponse, String> {
    let authority = validate_authority(authority)?;
    let mut inputs = Vec::new();
    let mut signatures = Vec::new();
    for (idx, key) in keys.iter().enumerate() {
        let label = format!("sig{}", idx + 1);
        let nonce = random_nonce();
        let expires = now.saturating_add(SIGNATURE_TTL_SECS);
        let params = format!(
            "(\"@authority\";req);created={now};expires={expires};keyid=\"{}\";alg=\"ed25519\";nonce=\"{nonce}\";tag=\"{DIRECTORY_TAG}\"",
            key.key_id
        );
        let base = format!("\"@authority\";req: {authority}\n\"@signature-params\": {params}");
        let sig = key.signing.sign(base.as_bytes());
        inputs.push(format!("{label}={params}"));
        signatures.push(format!("{label}=:{}:", STANDARD.encode(sig.to_bytes())));
    }
    let headers = vec![
        ("content-type", DIRECTORY_CONTENT_TYPE.to_string()),
        ("cache-control", "max-age=60".to_string()),
        ("signature-input", inputs.join(", ")),
        ("signature", signatures.join(", ")),
    ];
    Ok(DirectoryResponse {
        headers,
        body: directory_document(keys),
    })
}

/// Verify every signature in a directory response against the supplied public keys.
pub fn verify_directory_response(
    keys: &[&AgentKey],
    authority: &str,
    response: &DirectoryResponse,
    now: u64,
) -> Result<(), String> {
    let authority = validate_authority(authority)?;
    let inputs = response
        .header("signature-input")
        .ok_or_else(|| "missing Signature-Input".to_string())?;
    let signatures = response
        .header("signature")
        .ok_or_else(|| "missing Signature".to_string())?;
    let mut by_id = BTreeMap::new();
    for key in keys {
        by_id.insert(key.key_id.clone(), key.public);
    }
    let sig_entries = split_entries(signatures)?;
    let input_entries = split_entries(inputs)?;
    if input_entries.len() != sig_entries.len() {
        return Err("signature/input count mismatch".into());
    }
    for ((label, params), (sig_label, sig_value)) in input_entries.iter().zip(sig_entries.iter()) {
        if label != sig_label {
            return Err("signature label mismatch".into());
        }
        let parsed = parse_params(
            params
                .get(
                    params
                        .find(')')
                        .ok_or_else(|| "invalid directory Signature-Input".to_string())?
                        + 1..,
                )
                .unwrap_or(""),
        )?;
        if parsed.get("tag").map(String::as_str) != Some(DIRECTORY_TAG) {
            return Err("unexpected directory signature tag".into());
        }
        let key_id = parsed
            .get("keyid")
            .ok_or_else(|| "missing key id".to_string())?;
        let public = by_id
            .get(key_id)
            .ok_or_else(|| "unknown key id in directory response".to_string())?;
        let created = parsed
            .get("created")
            .and_then(|v| v.parse::<u64>().ok())
            .ok_or_else(|| "missing created".to_string())?;
        let expires = parsed
            .get("expires")
            .and_then(|v| v.parse::<u64>().ok())
            .ok_or_else(|| "missing expires".to_string())?;
        if now < created || now > expires {
            return Err("directory signature outside its validity window".into());
        }
        let sig_b64 = sig_value
            .strip_prefix(':')
            .and_then(|s| s.strip_suffix(':'))
            .ok_or_else(|| "invalid directory signature encoding".to_string())?;
        let sig_bytes = STANDARD
            .decode(sig_b64)
            .map_err(|_| "invalid directory signature encoding".to_string())?;
        let sig_arr: [u8; 64] = sig_bytes
            .try_into()
            .map_err(|_| "invalid directory signature length".to_string())?;
        let base = format!("\"@authority\";req: {authority}\n\"@signature-params\": {params}");
        let verifying =
            VerifyingKey::from_bytes(public).map_err(|_| "invalid public key".to_string())?;
        verifying
            .verify(base.as_bytes(), &Signature::from_bytes(&sig_arr))
            .map_err(|_| "directory signature verification failed".to_string())?;
    }
    Ok(())
}

/// RFC 9421 derived `@authority` value: lowercase host plus an explicit non-default port.
pub fn authority_of(url: &Url) -> String {
    url[url::Position::BeforeHost..url::Position::AfterPort].to_string()
}

fn path_of(url: &Url) -> String {
    let p = url.path();
    if p.is_empty() { "/".into() } else { p.into() }
}

fn query_of(url: &Url) -> String {
    match url.query() {
        Some(q) => format!("?{q}"),
        None => "?".into(),
    }
}

fn valid_method(method: &str) -> Option<String> {
    let m = method.trim();
    if m.is_empty()
        || !m.bytes().all(|b| {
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
    {
        return None;
    }
    Some(m.to_ascii_uppercase())
}

fn normalize_origins(origins: &[&str]) -> Result<Vec<String>, String> {
    if origins.is_empty() || origins.len() > 64 {
        return Err("web bot auth needs between 1 and 64 allowed origins".into());
    }
    let mut out = Vec::new();
    for raw in origins {
        let o = normalize_origin(raw)?;
        if !out.contains(&o) {
            out.push(o);
        }
    }
    Ok(out)
}

/// Normalize one exact origin (`scheme://host[:port]`); paths, queries and user info are refused.
pub fn normalize_origin(raw: &str) -> Result<String, String> {
    let u = Url::parse(raw.trim()).map_err(|_| "invalid web bot auth origin".to_string())?;
    if !matches!(u.scheme(), "http" | "https") || u.host_str().is_none() {
        return Err("web bot auth origin must be http or https".into());
    }
    if !u.username().is_empty()
        || u.password().is_some()
        || u.query().is_some()
        || u.fragment().is_some()
        || !matches!(u.path(), "" | "/")
    {
        return Err(
            "web bot auth origin must not carry a path, query, fragment or user info".into(),
        );
    }
    Ok(u.origin().ascii_serialization())
}

pub fn origin_of(url: &Url) -> Option<String> {
    if matches!(url.scheme(), "http" | "https") && url.host_str().is_some() {
        Some(url.origin().ascii_serialization())
    } else {
        None
    }
}

fn validate_directory_url(raw: &str) -> Result<String, String> {
    let u = Url::parse(raw.trim()).map_err(|_| "invalid web bot auth directory url".to_string())?;
    if u.scheme() != "https" || u.host_str().is_none() {
        return Err("web bot auth directory url must be an absolute https url".into());
    }
    if !u.username().is_empty()
        || u.password().is_some()
        || u.query().is_some()
        || u.fragment().is_some()
    {
        return Err(
            "web bot auth directory url must not carry user info, a query or a fragment".into(),
        );
    }
    if raw.bytes().any(|b| b < 0x21 || b == b'"' || b == b'\\') {
        return Err("web bot auth directory url contains unsafe characters".into());
    }
    Ok(u.to_string())
}

fn validate_authority(authority: &str) -> Result<String, String> {
    let a = authority.trim();
    if a.is_empty()
        || a.len() > 255
        || a.bytes()
            .any(|b| b < 0x21 || b >= 0x7f || matches!(b, b'"' | b'\\' | b',' | b';'))
    {
        return Err("invalid directory authority".into());
    }
    Ok(a.to_string())
}

fn jwk_thumbprint(public_x: &str) -> String {
    let canonical = format!("{{\"crv\":\"Ed25519\",\"kty\":\"OKP\",\"x\":\"{public_x}\"}}");
    URL_SAFE_NO_PAD.encode(Sha256::digest(canonical.as_bytes()))
}

fn random_nonce() -> String {
    let mut bytes = [0u8; 32];
    rand::rngs::SysRng.try_fill_bytes(&mut bytes).expect("the system has randomness");
    STANDARD.encode(bytes)
}

fn parse_params(raw: &str) -> Result<BTreeMap<String, String>, String> {
    let mut out = BTreeMap::new();
    for part in raw.trim().trim_start_matches(';').split(';') {
        let p = part.trim();
        if p.is_empty() {
            continue;
        }
        let (k, v) = p
            .split_once('=')
            .ok_or_else(|| "invalid signature parameter".to_string())?;
        let v = v.trim();
        let v = if v.starts_with('"') {
            v.strip_prefix('"')
                .and_then(|x| x.strip_suffix('"'))
                .ok_or_else(|| "invalid signature parameter value".to_string())?
        } else {
            v
        };
        out.insert(k.trim().to_string(), v.to_string());
    }
    Ok(out)
}

fn split_entries(raw: &str) -> Result<Vec<(String, String)>, String> {
    let mut out = Vec::new();
    for part in raw.split(',') {
        let (k, v) = part
            .trim()
            .split_once('=')
            .ok_or_else(|| "invalid structured field entry".to_string())?;
        if k.is_empty() || v.is_empty() {
            return Err("invalid structured field entry".into());
        }
        out.push((k.to_string(), v.to_string()));
    }
    Ok(out)
}

pub fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(seed: u8) -> AgentKey {
        AgentKey::from_seed(
            "owner",
            "helper",
            "https://bot.example.test/.well-known/http-message-signatures-directory",
            &["https://shop.test", "http://127.0.0.1:8080"],
            [seed; 32],
            1_700_000_000,
        )
        .unwrap()
    }

    #[test]
    fn signing_is_opt_in_per_origin_and_verifies_rfc9421_headers() {
        let k = key(7);
        let url = Url::parse("https://shop.test/api/items?q=rust&page=2").unwrap();
        let now = 1_700_000_000;
        let signed = k
            .sign_request("get", &url, now)
            .expect("allowed origin signs");
        assert!(
            signed.signature_agent.starts_with('"') && signed.signature_agent.ends_with('"'),
            "{}",
            signed.signature_agent
        );
        assert!(signed.signature_agent.contains("bot.example.test"));
        assert!(signed.signature_input.starts_with(
            "sig1=(\"@method\" \"@authority\" \"@path\" \"@query\" \"signature-agent\");"
        ));
        assert!(
            signed.signature_input.contains("keyid=\""),
            "{}",
            signed.signature_input
        );
        assert!(signed.signature_input.contains("alg=\"ed25519\""));
        assert!(signed.signature_input.contains("tag=\"web-bot-auth\""));
        assert!(signed.signature.starts_with("sig1=:") && signed.signature.ends_with(':'));
        let verified = verify_request_signature(
            &k.public_key_bytes(),
            "GET",
            &url,
            &signed.signature_agent,
            &signed.signature_input,
            &signed.signature,
            now,
        )
        .unwrap();
        assert_eq!(verified.key_id, k.key_id());
        assert_eq!(verified.expires, now + SIGNATURE_TTL_SECS);

        // A non-granted origin and a non-http scheme never get signed.
        assert!(
            k.sign_request("GET", &Url::parse("https://elsewhere.test/").unwrap(), now)
                .is_none()
        );
        assert!(
            k.sign_request("GET", &Url::parse("ftp://shop.test/file").unwrap(), now)
                .is_none()
        );
        // Temporary local fixture origin was explicitly granted.
        assert!(
            k.sign_request("GET", &Url::parse("http://127.0.0.1:8080/x").unwrap(), now)
                .is_some()
        );
    }

    #[test]
    fn verified_signatures_bind_method_path_query_agent_key_and_time() {
        let k = key(9);
        let url = Url::parse("https://shop.test/api/items?q=rust").unwrap();
        let now = 1_700_000_100;
        let s = k.sign_request("POST", &url, now).unwrap();
        let pk = k.public_key_bytes();
        verify_request_signature(
            &pk,
            "POST",
            &url,
            &s.signature_agent,
            &s.signature_input,
            &s.signature,
            now,
        )
        .unwrap();

        assert!(
            verify_request_signature(
                &pk,
                "GET",
                &url,
                &s.signature_agent,
                &s.signature_input,
                &s.signature,
                now
            )
            .is_err()
        );
        let other = Url::parse("https://shop.test/api/other?q=rust").unwrap();
        assert!(
            verify_request_signature(
                &pk,
                "POST",
                &other,
                &s.signature_agent,
                &s.signature_input,
                &s.signature,
                now
            )
            .is_err()
        );
        let other_query = Url::parse("https://shop.test/api/items?q=go").unwrap();
        assert!(
            verify_request_signature(
                &pk,
                "POST",
                &other_query,
                &s.signature_agent,
                &s.signature_input,
                &s.signature,
                now
            )
            .is_err()
        );
        let other_agent = s
            .signature_agent
            .replace("bot.example.test", "evil.example.test");
        assert!(
            verify_request_signature(
                &pk,
                "POST",
                &url,
                &other_agent,
                &s.signature_input,
                &s.signature,
                now
            )
            .is_err()
        );
        assert!(
            verify_request_signature(
                &k.public_key_bytes(),
                "POST",
                &url,
                &s.signature_agent,
                &s.signature_input,
                &s.signature,
                now + SIGNATURE_TTL_SECS + 1
            )
            .is_err()
        );
        assert!(
            verify_request_signature(
                &key(10).public_key_bytes(),
                "POST",
                &url,
                &s.signature_agent,
                &s.signature_input,
                &s.signature,
                now
            )
            .is_err()
        );
        let tampered_sig = format!("{}x", s.signature.trim_end_matches(':'));
        assert!(
            verify_request_signature(
                &pk,
                "POST",
                &url,
                &s.signature_agent,
                &s.signature_input,
                &tampered_sig,
                now
            )
            .is_err()
        );
        let tampered_input = s.signature_input.replace("alg=\"ed25519\"", "alg=\"rsa\"");
        assert!(
            verify_request_signature(
                &pk,
                "POST",
                &url,
                &s.signature_agent,
                &tampered_input,
                &s.signature,
                now
            )
            .is_err()
        );
    }

    #[test]
    fn directory_contains_only_public_jwks_and_is_signed_per_key() {
        let a = key(1);
        let b = AgentKey::from_seed(
            "alice",
            "reader",
            "https://bot.example.test/.well-known/http-message-signatures-directory",
            &["https://alice.test"],
            [2; 32],
            1_700_000_000,
        )
        .unwrap();
        let body = directory_document(&[&a, &b]);
        let v: Value = serde_json::from_str(&body).unwrap();
        let keys = v["keys"].as_array().unwrap();
        assert_eq!(keys.len(), 2);
        for jwk in keys {
            assert_eq!(jwk["kty"], "OKP");
            assert_eq!(jwk["crv"], "Ed25519");
            assert!(jwk.get("d").is_none());
            assert!(jwk["x"].is_string());
            assert_eq!(jwk["kid"].as_str().map(|s| s.len()), Some(43));
        }
        let pub_x = URL_SAFE_NO_PAD.encode(a.public_key_bytes());
        assert!(body.contains(&pub_x));
        assert!(!body.contains(&URL_SAFE_NO_PAD.encode([1u8; 32])));
        let dbg = format!("{a:?}");
        assert!(dbg.contains("<redacted>") && !dbg.contains(&pub_x));
        assert_eq!(a.view().key_id, jwk_thumbprint(&pub_x));

        let now = 1_700_000_000;
        let resp = sign_directory_response(&[&a, &b], "bot.example.test", now).unwrap();
        assert_eq!(resp.header("content-type"), Some(DIRECTORY_CONTENT_TYPE));
        assert!(resp.body.starts_with("{\"keys\":"));
        let input = resp.header("signature-input").unwrap();
        assert_eq!(
            input
                .matches("tag=\"http-message-signatures-directory\"")
                .count(),
            2,
            "{input}"
        );
        assert!(input.contains("(\"@authority\";req)"));
        assert!(resp.header("signature").unwrap().contains(", sig2=:"));
        verify_directory_response(&[&a, &b], "bot.example.test", &resp, now).unwrap();
        // Tampering authority, dropping a key, or expiry breaks verification.
        assert!(verify_directory_response(&[&a, &b], "other.test", &resp, now).is_err());
        assert!(verify_directory_response(&[&a], "bot.example.test", &resp, now).is_err());
        assert!(
            verify_directory_response(
                &[&a, &b],
                "bot.example.test",
                &resp,
                now + SIGNATURE_TTL_SECS + 1
            )
            .is_err()
        );
    }

    #[test]
    fn key_configuration_rejects_insecure_or_loose_inputs() {
        let err = AgentKey::from_seed(
            "owner",
            "helper",
            "http://bot.example.test/.well-known/x",
            &["https://shop.test"],
            [3; 32],
            0,
        )
        .unwrap_err();
        assert!(err.contains("https"));
        let err = AgentKey::from_seed(
            "owner",
            "helper",
            "https://bot.example.test/.well-known/x",
            &["https://shop.test/path"],
            [3; 32],
            0,
        )
        .unwrap_err();
        assert!(err.contains("origin"));
        let err = AgentKey::from_seed(
            "owner",
            "helper",
            "https://bot.example.test/.well-known/x",
            &[],
            [3; 32],
            0,
        )
        .unwrap_err();
        assert!(err.contains("origins"));
        assert!(
            AgentKey::from_seed(
                "",
                "helper",
                "https://bot.example.test/x",
                &["https://shop.test"],
                [3; 32],
                0
            )
            .is_err()
        );
        let v = key(4).public_jwk();
        assert_eq!(v["use"], "sig");
        assert_eq!(v["alg"], "EdDSA");
    }
}
