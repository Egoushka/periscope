//! Pure session-driver state machine plus the "withheld pages" rule for card and password hand-offs.
use std::collections::HashSet;

use serde::Serialize;
use url::Url;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum State {
    Starting,
    Agent,
    Human,
    NeedsYou,
    Closed,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("cannot {action} while the session is {state:?}")]
pub struct Invalid {
    pub action: &'static str,
    pub state: State,
}

#[derive(Debug, Clone)]
pub struct Handoff {
    state: State,
    /// In `NeedsYou`, the person has opened the session and may drive.
    taken_over: bool,
    reason: Option<String>,
    /// A person has driven, or was asked to, at least once.
    person_drove: bool,
}

impl Default for Handoff {
    fn default() -> Self {
        Self::new()
    }
}

impl Handoff {
    pub fn new() -> Self {
        Handoff {
            state: State::Starting,
            taken_over: false,
            reason: None,
            person_drove: false,
        }
    }

    pub fn person_drove(&self) -> bool {
        self.person_drove
    }

    pub fn state(&self) -> State {
        self.state
    }

    pub fn reason(&self) -> Option<&str> {
        self.reason.as_deref()
    }

    pub fn taken_over(&self) -> bool {
        self.taken_over
    }

    fn bad<T>(&self, action: &'static str) -> Result<T, Invalid> {
        Err(Invalid {
            action,
            state: self.state,
        })
    }

    pub fn ready(&mut self) -> Result<(), Invalid> {
        match self.state {
            State::Starting => {
                self.state = State::Agent;
                Ok(())
            }
            _ => self.bad("start"),
        }
    }

    /// The person grabs the wheel. While `NeedsYou` the state stays and `taken_over` is set.
    pub fn takeover(&mut self) -> Result<(), Invalid> {
        match self.state {
            State::Agent => {
                self.state = State::Human;
                self.person_drove = true;
                Ok(())
            }
            State::NeedsYou => {
                self.taken_over = true;
                Ok(())
            }
            State::Human => Ok(()),
            _ => self.bad("take over"),
        }
    }

    pub fn handback(&mut self) -> Result<(), Invalid> {
        match self.state {
            State::Human | State::NeedsYou => {
                self.state = State::Agent;
                self.taken_over = false;
                self.reason = None;
                Ok(())
            }
            _ => self.bad("hand back"),
        }
    }

    /// The agent asks for help.
    pub fn request(&mut self, reason: &str) -> Result<(), Invalid> {
        match self.state {
            State::Agent | State::Human => {
                self.state = State::NeedsYou;
                self.person_drove = true;
                self.taken_over = false;
                self.reason = Some(reason.to_string());
                Ok(())
            }
            _ => self.bad("hand off"),
        }
    }

    pub fn close(&mut self) {
        self.state = State::Closed;
    }

    pub fn input_allowed(&self) -> bool {
        matches!(self.state, State::Human | State::NeedsYou)
    }

    /// Agent tools may run only while the agent drives.
    pub fn agent_may_act(&self) -> bool {
        self.state == State::Agent
    }
}

/// A condition under which a hand-off ends by itself. Every condition given must hold.
#[derive(Debug, Clone)]
pub struct DoneWhen {
    url: Option<regex::Regex>,
    text: Option<String>,
}

impl DoneWhen {
    /// `Ok(None)` when no condition is given; an invalid regex is an error.
    pub fn new(
        url_matches: Option<&str>,
        text_contains: Option<&str>,
    ) -> Result<Option<Self>, String> {
        let url = url_matches
            .map(|r| {
                regex::Regex::new(r)
                    .map_err(|e| format!("done_when.url_matches is not a valid regex: {e}"))
            })
            .transpose()?;
        let text = text_contains.filter(|t| !t.is_empty()).map(String::from);
        Ok(if url.is_none() && text.is_none() {
            None
        } else {
            Some(DoneWhen { url, text })
        })
    }

    pub fn needs_text(&self) -> bool {
        self.text.is_some()
    }

    /// `page_text` is `None` when it could not be read; a text condition then does not hold.
    pub fn met(&self, url: &str, page_text: Option<&str>) -> bool {
        self.url.as_ref().map_or(true, |r| r.is_match(url))
            && self
                .text
                .as_ref()
                .map_or(true, |t| page_text.is_some_and(|p| p.contains(t.as_str())))
    }

    pub fn describe(&self) -> String {
        let mut parts = Vec::new();
        if let Some(r) = &self.url {
            parts.push(format!("url matches {}", r.as_str()));
        }
        if let Some(t) = &self.text {
            parts.push(format!("page contains {t:?}"));
        }
        parts.join(" and ")
    }
}

/// Card and password reasons: the pages touched are never read back as text.
pub fn is_sensitive_reason(reason: &str) -> bool {
    let r = reason.to_ascii_lowercase();
    if [
        "credit",
        "password",
        "passcode",
        "one-time",
        "one time",
        "onetime",
        "payment",
        "checkout",
        "billing",
        "bank",
        "passport",
        "sign in",
        "signin",
        "log in",
        "login",
        "security code",
        "verification code",
        "secret",
    ]
    .iter()
    .any(|k| r.contains(k))
    {
        return true;
    }
    // Short words only as whole words ("footprint" contains "otp").
    r.split(|c: char| !c.is_alphanumeric()).any(|w| {
        matches!(
            w,
            "card"
                | "cards"
                | "cvc"
                | "cvv"
                | "otp"
                | "totp"
                | "2fa"
                | "pin"
                | "pay"
                | "iban"
                | "ssn"
                | "mfa"
        )
    })
}

/// Scheme, host, port and path as an agent, a log or a notification may see them: query and fragment
/// can hold tokens, and so can the path (a reset or invite link), which goes through `redact_path`.
pub fn origin_path(url: &str) -> String {
    match Url::parse(url) {
        Ok(mut u) => {
            let shown = crate::safety::redact_path(u.path());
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
fn origin_path_raw(url: &str) -> String {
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

/// Free text with every `scheme://...` token cut down to origin and path, so a URL pasted into a
/// reason, purpose or error message cannot carry its query or fragment into a log or notification.
pub fn scrub_urls(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find("://") {
        let start = rest[..i]
            .rfind(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')))
            .map_or(0, |p| p + 1);
        let end = rest[i..]
            .find(|c: char| {
                c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>' | ')' | ']' | '}' | '`')
            })
            .map_or(rest.len(), |e| i + e);
        out.push_str(&rest[..start]);
        let kept = origin_path(&rest[start..end]);
        out.push_str(if kept.is_empty() { "[url]" } else { &kept });
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

pub const WITHHELD_NOTICE: &str = "This page was handled by the person (card or password hand-off), so its content is withheld. Navigate elsewhere to continue.";

#[derive(Debug, Default, Clone)]
pub struct Blocklist {
    urls: HashSet<String>,
}

impl Blocklist {
    pub fn block(&mut self, url: &str) {
        let k = origin_path_raw(url);
        if !k.is_empty() {
            self.urls.insert(k);
        }
    }

    pub fn is_blocked(&self, url: &str) -> bool {
        !self.urls.is_empty() && self.urls.contains(&origin_path_raw(url))
    }

    /// Call with the session's current URL after every navigation: leaving the blocked pages lifts the block.
    pub fn observe(&mut self, current: &str) {
        if !self.is_blocked(current) {
            self.urls.clear();
        }
    }

    pub fn is_empty(&self) -> bool {
        self.urls.is_empty()
    }
}

/// What a hand-back returns to the agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Readback {
    /// Normal: new URL and a fresh snapshot.
    UrlAndSnapshot,
    /// Sensitive: only this origin+path; no text, and these URLs are now blocked.
    UrlOnly(String),
}

pub fn complete_handback(
    reason: &str,
    private: bool,
    url_before: &str,
    url_after: &str,
    blocks: &mut Blocklist,
) -> Readback {
    if !private && !is_sensitive_reason(reason) {
        return Readback::UrlAndSnapshot;
    }
    blocks.block(url_before);
    blocks.block(url_after);
    Readback::UrlOnly(origin_only(url_after))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn happy_path() {
        let mut h = Handoff::new();
        assert!(!h.input_allowed());
        h.ready().unwrap();
        assert!(h.agent_may_act());
        h.takeover().unwrap();
        assert_eq!(h.state(), State::Human);
        assert!(h.input_allowed() && !h.agent_may_act());
        h.handback().unwrap();
        assert_eq!(h.state(), State::Agent);
    }

    #[test]
    fn needs_you_flow() {
        let mut h = Handoff::new();
        h.ready().unwrap();
        h.request("captcha").unwrap();
        assert_eq!(h.state(), State::NeedsYou);
        assert_eq!(h.reason(), Some("captcha"));
        assert!(h.input_allowed());
        h.takeover().unwrap();
        assert_eq!(h.state(), State::NeedsYou);
        assert!(h.taken_over());
        h.handback().unwrap();
        assert_eq!(h.state(), State::Agent);
        assert!(h.reason().is_none() && !h.taken_over());
    }

    #[test]
    fn invalid_transitions() {
        let mut h = Handoff::new();
        assert!(h.takeover().is_err());
        assert!(h.handback().is_err());
        assert!(h.request("x").is_err());
        h.ready().unwrap();
        assert!(h.ready().is_err());
        assert!(h.handback().is_err());
        h.close();
        assert!(h.takeover().is_err());
        assert!(!h.input_allowed());
    }

    #[test]
    fn sensitive_reasons() {
        assert!(is_sensitive_reason("Enter the card number"));
        assert!(is_sensitive_reason("login password"));
        assert!(is_sensitive_reason("one-time code"));
        assert!(!is_sensitive_reason("solve the captcha"));
        assert!(!is_sensitive_reason("check footprint and discard"));
        assert!(is_sensitive_reason("enter OTP"));
    }

    #[test]
    fn sensitive_handback_returns_no_text_and_blocks() {
        let mut b = Blocklist::default();
        let r = complete_handback(
            "pay with card",
            false,
            "https://shop.test/cart?x=1",
            "https://shop.test/pay?token=abc#f",
            &mut b,
        );
        assert_eq!(r, Readback::UrlOnly("https://shop.test".into()));
        assert!(b.is_blocked("https://shop.test/pay?other=1"));
        assert!(b.is_blocked("https://shop.test/cart"));
        assert!(!b.is_blocked("https://shop.test/home"));
        b.observe("https://shop.test/pay");
        assert!(!b.is_empty());
        b.observe("https://shop.test/home");
        assert!(b.is_empty());
        assert!(!b.is_blocked("https://shop.test/pay"));
    }

    #[test]
    fn plain_handback_reads_back_normally() {
        let mut b = Blocklist::default();
        assert_eq!(
            complete_handback(
                "captcha",
                false,
                "https://a.test/",
                "https://a.test/b",
                &mut b
            ),
            Readback::UrlAndSnapshot
        );
        assert!(b.is_empty());
    }
}
