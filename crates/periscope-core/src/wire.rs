use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Client input on the live socket (contract: click|move|down|up|key|text|scroll).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct InputEvent {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub x: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub y: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dx: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dy: Option<f64>,
}

impl InputEvent {
    /// `click`, `move`, `down` or `up` at a point of the frame.
    pub fn pointer(kind: &str, x: f64, y: f64) -> Self {
        InputEvent {
            kind: kind.into(),
            x: Some(x),
            y: Some(y),
            ..Default::default()
        }
    }

    pub fn scroll(x: f64, y: f64, dx: f64, dy: f64) -> Self {
        InputEvent {
            dx: Some(dx),
            dy: Some(dy),
            ..Self::pointer("scroll", x, y)
        }
    }

    pub fn key(key: &str) -> Self {
        InputEvent {
            kind: "key".into(),
            key: Some(key.into()),
            ..Default::default()
        }
    }

    pub fn text(text: &str) -> Self {
        InputEvent {
            kind: "text".into(),
            text: Some(text.into()),
            ..Default::default()
        }
    }
}

/// Who drives a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TabState {
    Starting,
    Agent,
    Human,
    NeedsYou,
    Closed,
}

/// One row of `GET /api/sessions`, the fields a tab list needs.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Session {
    pub id: String,
    pub purpose: String,
    pub state: TabState,
    /// `human` while the person drives; a tab that asks for them says `needs-you` until they hand it back.
    pub driver: String,
    /// The page's address; empty before the first page.
    #[serde(default)]
    pub url: Option<String>,
    /// `screencast`, or `none` for an engine without pictures.
    pub viewer: String,
    #[serde(default)]
    pub handoff_reason: Option<String>,
}

/// A text message the live socket sends between frames.
#[derive(Debug, Clone, PartialEq)]
pub enum LiveMessage {
    State {
        state: TabState,
        handoff_reason: Option<String>,
    },
    Url(String),
    /// The hub did not deliver an input event.
    Rejected(String),
    /// Known to a newer hub only.
    Other,
}

impl LiveMessage {
    pub fn parse(text: &str) -> Self {
        let Ok(v) = serde_json::from_str::<Value>(text) else {
            return Self::Other;
        };
        let word = |k: &str| v[k].as_str().map(String::from);
        match v["type"].as_str() {
            Some("state") => match TabState::deserialize(&v["state"]) {
                Ok(state) => Self::State {
                    state,
                    handoff_reason: word("handoffReason"),
                },
                Err(_) => Self::Other,
            },
            Some("url") => Self::Url(word("url").unwrap_or_default()),
            Some("rejected") => Self::Rejected(word("reason").unwrap_or_default()),
            _ => Self::Other,
        }
    }
}

/// An address cut to what a window may show. A query, a fragment or a login can carry a secret, so none is here.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ShownAddress {
    /// `http://` and the like; empty for https, which needs no remark.
    pub scheme: String,
    /// The labels in front of `site`, with the last dot. This is the part a narrow window may cut.
    pub sub: String,
    /// The registrable domain (who the page belongs to) or an address of numbers, with the port.
    pub site: String,
    pub path: String,
}

pub fn shown_address(url: &str) -> ShownAddress {
    let Ok(u) = url::Url::parse(url) else {
        return ShownAddress::default();
    };
    let Some(host) = u.host() else {
        return ShownAddress {
            site: format!("{}:", u.scheme()),
            ..Default::default()
        };
    };
    let full = host.to_string();
    let site = match host {
        url::Host::Domain(d) => {
            // The list knows no closing dot, which a browser takes as part of the name.
            let bare = d.strip_suffix('.').unwrap_or(d);
            psl::domain_str(bare).unwrap_or(bare).len() + d.len() - bare.len()
        }
        _ => full.len(),
    };
    let (sub, site) = full.split_at(full.len() - site);
    ShownAddress {
        scheme: match u.scheme() {
            "https" => String::new(),
            s => format!("{s}://"),
        },
        sub: sub.into(),
        site: match u.port() {
            Some(p) => format!("{site}:{p}"),
            None => site.into(),
        },
        path: if u.path() == "/" { String::new() } else { u.path().into() },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_reads_back_as_it_was_written() {
        for ev in [
            InputEvent::pointer("click", 3.0, 4.5),
            InputEvent::scroll(1.0, 2.0, 0.0, -30.0),
            InputEvent::key("Enter"),
            InputEvent::text("Привіт"),
        ] {
            let text = serde_json::to_string(&ev).unwrap();
            assert!(!text.contains("null"), "{text}");
            assert_eq!(serde_json::from_str::<InputEvent>(&text).unwrap(), ev);
        }
    }

    #[test]
    fn live_messages() {
        assert_eq!(
            LiveMessage::parse(r#"{"type":"state","state":"needs-you","handoffReason":"card"}"#),
            LiveMessage::State {
                state: TabState::NeedsYou,
                handoff_reason: Some("card".into())
            }
        );
        assert_eq!(
            LiveMessage::parse(r#"{"type":"rejected","reason":"no"}"#),
            LiveMessage::Rejected("no".into())
        );
        for unknown in [
            "",
            "[]",
            r#"{"type":"state","state":"new"}"#,
            r#"{"type":"escalated"}"#,
        ] {
            assert_eq!(LiveMessage::parse(unknown), LiveMessage::Other);
        }
    }

    fn shown(url: &str) -> [String; 4] {
        let a = shown_address(url);
        [a.scheme, a.sub, a.site, a.path]
    }

    #[test]
    fn a_shown_address_has_no_query_fragment_or_login() {
        assert_eq!(shown("https://me:pw@shop.test/pay?token=s3cret#s3cret"), ["", "", "shop.test", "/pay"]);
        assert_eq!(shown("data:text/html,s3cret"), ["", "", "data:", ""]);
        assert_eq!(shown(""), [""; 4]);
    }

    #[test]
    fn an_address_that_is_not_https_says_so() {
        assert_eq!(shown("http://localhost:8080/"), ["http://", "", "localhost:8080", ""]);
        assert_eq!(shown("https://shop.test:8443/"), ["", "", "shop.test:8443", ""]);
    }

    /// The front of a host is anybody's to choose; only the registrable domain says whose page it is.
    #[test]
    fn the_registrable_domain_is_apart_from_what_stands_in_front_of_it() {
        for (url, sub, site) in [
            ("https://accounts.bank.example.login.evil.co.uk/", "accounts.bank.example.login.", "evil.co.uk"),
            ("https://someone.github.io/", "", "someone.github.io"),
            ("https://www.shop.com./", "www.", "shop.com."),
            ("https://10.0.0.7:81/", "", "10.0.0.7:81"),
            ("https://[::1]/", "", "[::1]"),
            ("https://\u{430}pple.com/", "", "xn--pple-43d.com"),
        ] {
            let a = shown_address(url);
            assert_eq!((a.sub.as_str(), a.site.as_str()), (sub, site), "{url}");
        }
    }
}
