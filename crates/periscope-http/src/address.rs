//! What an agent, a log or a notification may see of an address: credentials in the query, the path, the user
//! info and the fragment are taken out. The control plane reaches these through `safety` and `handoff`.
use url::Url;

// Short tokens would match inside ordinary words, so they must be a whole token.
const EXACT_TOKENS: &[&str] = &["pwd", "cvv", "cvc", "csc", "otp", "totp", "passwd"];
// Long patterns are compared against the name with separators removed.
const CONTAINS: &[&str] = &[
    "password",
    "passcode",
    "onetime",
    "cardnumber",
    "creditcard",
    "ccnumber",
    "cardnum",
    "securitycode",
    "verificationcode",
    "cardcode",
    "cardverification",
];

fn tokens(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut prev_lower = false;
    for ch in s.chars() {
        if !ch.is_alphanumeric() {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
            prev_lower = false;
            continue;
        }
        if ch.is_uppercase() && prev_lower && !cur.is_empty() {
            out.push(std::mem::take(&mut cur));
        }
        prev_lower = ch.is_lowercase();
        cur.extend(ch.to_lowercase());
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

pub fn name_is_sensitive(s: &str) -> bool {
    let toks = tokens(s);
    if toks.iter().any(|t| EXACT_TOKENS.contains(&t.as_str())) {
        return true;
    }
    let joined: String = toks.concat();
    CONTAINS.iter().any(|p| joined.contains(p))
}

// Names that carry a credential in a URL query. These are not applied to form fields: a field named
// `code` or `key` is ordinary, a query parameter of that name is usually not.
const URL_EXACT_TOKENS: &[&str] = &[
    "token",
    "code",
    "key",
    "secret",
    "sig",
    "signature",
    "session",
    "sid",
    "auth",
    "oauth",
    "jwt",
    "bearer",
    "apikey",
    "pw",
    "ticket",
    "assertion",
    "nonce",
    "pin",
    "hash",
    "invite",
];
const URL_CONTAINS: &[&str] = &[
    "token",
    "secret",
    "apikey",
    "signature",
    "authorization",
    "session",
    "sessid",
    "auth",
    "pass",
    "credential",
    "otp",
    "saml",
    "ticket",
    "assertion",
    "code",
    "key",
    "hash",
    "invite",
];
pub const URL_MARK: &str = "REDACTED";

fn query_name_is_sensitive(name: &str) -> bool {
    if name_is_sensitive(name) {
        return true;
    }
    let toks = tokens(name);
    toks.iter().any(|t| URL_EXACT_TOKENS.contains(&t.as_str()))
        || URL_CONTAINS.iter().any(|p| toks.concat().contains(p))
}

// Path words after which the next segments are usually a one-use credential (reset, invite and magic links).
// A segment containing one of these is followed by the credential itself, whatever its shape (`/passwordreset/<code>`).
const PATH_CREDENTIAL_STEMS: &[&str] = &[
    "reset",
    "verif",
    "confirm",
    "activat",
    "invit",
    "token",
    "magic",
    "unsubscribe",
    "recover",
    "password",
    "otp",
    "secret",
];
// These also head ordinary pages (`/login/help`), so only a later segment holding a digit is taken for a credential.
const PATH_CREDENTIAL_WORDS: &[&str] =
    &["share", "auth", "login", "signin", "sso", "callback", "key"];

/// One run of letters and digits long enough to be a bearer secret: 16 characters of the URL-safe
/// base64 alphabet hold 96 bits, and shorter runs with both letters and digits are ordinary ids and dates.
fn chunk_is_opaque(chunk: &str) -> bool {
    let (mut digit, mut lower, mut upper) = (false, false, false);
    for c in chunk.chars() {
        digit |= c.is_ascii_digit();
        lower |= c.is_ascii_lowercase();
        upper |= c.is_ascii_uppercase();
    }
    let n = chunk.chars().count();
    (n >= 16 && digit && (lower || upper)) || (n >= 20 && lower && upper)
}

/// Whether a decoded path segment or query value holds something shaped like a random token. Each run of
/// URL-safe base64 characters is judged whole (random tokens contain `-` and `_`), and then by its parts.
/// A lower-case run of words, digits and hyphens is a slug or a date and stays.
fn segment_is_opaque(seg: &str) -> bool {
    let plain = percent_decode(seg);
    plain
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_'))
        .any(|piece| {
            let core: String = piece
                .chars()
                .filter(|c| c.is_ascii_alphanumeric())
                .collect();
            let mixed = core.chars().any(|c| c.is_ascii_lowercase())
                && core.chars().any(|c| c.is_ascii_uppercase());
            piece.starts_with("eyJ")
            || (core.len() >= 16 && mixed && core.chars().any(|c| c.is_ascii_digit()))
            || (core.len() >= 20 && mixed)
            // A UUID or a long hex run split by hyphens is one value, not several short chunks.
            || (core.len() >= 32 && core.chars().all(|c| c.is_ascii_hexdigit()))
            || piece.split(['-', '_']).any(chunk_is_opaque)
        })
}

/// Percent-decoding repeated until nothing changes, so a doubly encoded token is judged as what it is.
pub fn percent_decode(seg: &str) -> String {
    let mut cur = seg.to_string();
    loop {
        let b = cur.as_bytes();
        let mut out = Vec::with_capacity(b.len());
        let mut i = 0;
        while i < b.len() {
            let hex = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
            match (
                b[i],
                b.get(i + 1).copied().and_then(hex),
                b.get(i + 2).copied().and_then(hex),
            ) {
                (b'%', Some(h), Some(l)) => {
                    out.push(h * 16 + l);
                    i += 3;
                }
                (c, _, _) => {
                    out.push(c);
                    i += 1;
                }
            }
        }
        let next = String::from_utf8_lossy(&out).into_owned();
        if next == cur {
            return cur;
        }
        cur = next;
    }
}

/// `name=value` inside a path segment, with a name that reads as a credential.
fn segment_names_a_credential(seg: &str) -> bool {
    percent_decode(seg).split(['&', ',']).any(|pair| {
        pair.split_once('=')
            .is_some_and(|(n, _)| query_name_is_sensitive(n))
    })
}

/// A URL path with what looks like a credential replaced by the mark: path parameters (`;jsessionid=`)
/// are dropped, a segment that looks like a random token is replaced anywhere, and after a word such as
/// `reset` or `invite` every later segment that holds a digit is replaced too.
pub fn redact_path(path: &str) -> String {
    let (mut after_stem, mut after_word) = (false, false);
    // An encoded `/` hides segments from the split below.
    let path = path.replace("%2F", "/").replace("%2f", "/");
    path.split('/')
        .map(|part| {
            let seg = part.split(';').next().unwrap_or("");
            let hide = segment_is_opaque(seg)
                || segment_names_a_credential(seg)
                || (after_stem && !seg.is_empty())
                || (after_word && seg.chars().any(|c| c.is_ascii_digit()));
            let plain = percent_decode(seg).to_ascii_lowercase();
            after_stem |= PATH_CREDENTIAL_STEMS.iter().any(|w| plain.contains(w));
            after_word |= tokens(&plain)
                .iter()
                .any(|t| PATH_CREDENTIAL_WORDS.contains(&t.as_str()));
            if hide {
                URL_MARK.to_string()
            } else {
                seg.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join("/")
}

/// A URL that is safe to show an agent: no fragment, no user info, and the value of every query
/// parameter whose name looks like a credential replaced by a fixed mark. `state` counts as one
/// when a `code` parameter comes with it, and so does a query segment that has no name. The path goes
/// through `redact_path`; a query value that is itself a URL is redacted the same way.
pub fn redact_url(url: &str) -> String {
    let Ok(mut u) = url::Url::parse(url) else {
        return url.split(['#', '?']).next().unwrap_or("").to_string();
    };
    u.set_fragment(None);
    let _ = u.set_username("");
    let _ = u.set_password(None);
    let path = redact_path(u.path());
    u.set_path(&path);
    let Some(q) = u.query().map(str::to_string) else {
        return u.to_string();
    };
    let name_of = |seg: &str| {
        url::form_urlencoded::parse(seg.split('=').next().unwrap_or("").as_bytes())
            .next()
            .map(|(k, _)| k.into_owned())
            .unwrap_or_default()
    };
    // `;` separates pairs on some servers; a segment with no `=` has no name to judge, so it is treated as a value.
    let segs = || q.split_inclusive(['&', ';']);
    let has_code = segs().any(|seg| {
        tokens(&name_of(seg.trim_end_matches(['&', ';'])))
            .iter()
            .any(|t| t == "code")
    });
    let out: String = segs()
        .map(|part| {
            let seg = part.trim_end_matches(['&', ';']);
            let sep = &part[seg.len()..];
            let kept = match seg.split_once('=') {
                Some((raw, _)) => {
                    let name = name_of(seg);
                    if query_name_is_sensitive(&name)
                        || (has_code && name.eq_ignore_ascii_case("state"))
                    {
                        format!("{raw}={URL_MARK}")
                    } else {
                        // A value that is itself an address (`continue=`, `next=`, `redirect_uri=`) carries its own
                        // path and query; any other value is judged by its shape, whatever its name.
                        let value = url::form_urlencoded::parse(seg.as_bytes())
                            .next()
                            .map(|(_, v)| v.into_owned())
                            .unwrap_or_default();
                        let lower = value.to_ascii_lowercase();
                        let enc = |v: &str| {
                            url::form_urlencoded::byte_serialize(v.as_bytes()).collect::<String>()
                        };
                        if lower.starts_with("http://") || lower.starts_with("https://") {
                            format!("{raw}={}", enc(&redact_url(&value)))
                        } else if value.starts_with('/') {
                            const BASE: &str = "https://relative.invalid";
                            let shown = redact_url(&format!("{BASE}{value}"));
                            format!("{raw}={}", enc(shown.strip_prefix(BASE).unwrap_or("/")))
                        } else if segment_is_opaque(&value) {
                            format!("{raw}={URL_MARK}")
                        } else {
                            seg.to_string()
                        }
                    }
                }
                None if seg.is_empty() => String::new(),
                None => URL_MARK.to_string(),
            };
            format!("{kept}{sep}")
        })
        .collect();
    u.set_query(Some(&out));
    u.to_string()
}

/// Scheme, host, port and path as an agent, a log or a notification may see them: query and fragment
/// can hold tokens, and so can the path (a reset or invite link), which goes through `redact_path`.
pub fn origin_path(url: &str) -> String {
    match Url::parse(url) {
        Ok(mut u) => {
            let shown = redact_path(u.path());
            u.set_path(&shown);
            origin_path_raw(u.as_str())
        }
        Err(_) => String::new(),
    }
}

/// Scheme, host and port only: after a sensitive hand-off the path may be a short one-use code that no
/// shape test can tell from an ordinary id.
pub fn origin_only(url: &str) -> String {
    match Url::parse(url) {
        Ok(mut u) => {
            u.set_path("");
            origin_path_raw(u.as_str())
                .trim_end_matches('/')
                .to_string()
        }
        Err(_) => String::new(),
    }
}

/// The same without path redaction, for comparing two addresses; never shown.
pub fn origin_path_raw(url: &str) -> String {
    match Url::parse(url) {
        Ok(u) => {
            let mut s = format!("{}://{}", u.scheme(), u.host_str().unwrap_or(""));
            if let Some(p) = u.port() {
                s.push_str(&format!(":{p}"));
            }
            s.push_str(u.path());
            s
        }
        Err(_) => String::new(),
    }
}
