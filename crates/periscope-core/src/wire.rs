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

/// An address cut to what a window may show: host and path. A query or a fragment can carry a token.
pub fn shown_address(url: &str) -> (String, String) {
    match url::Url::parse(url) {
        Ok(u) if u.has_host() => {
            let host = u.host_str().unwrap_or_default().to_string();
            let host = match u.port() {
                Some(p) => format!("{host}:{p}"),
                None => host,
            };
            let path = if u.path() == "/" { "" } else { u.path() };
            (host, path.to_string())
        }
        Ok(u) => (format!("{}:", u.scheme()), String::new()),
        Err(_) => (String::new(), String::new()),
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

    #[test]
    fn a_shown_address_has_no_query_fragment_or_login() {
        assert_eq!(
            shown_address("https://me:pw@shop.test/pay?token=s3cret#s3cret"),
            ("shop.test".into(), "/pay".into())
        );
        assert_eq!(
            shown_address("http://localhost:8080/"),
            ("localhost:8080".into(), String::new())
        );
        assert_eq!(
            shown_address("data:text/html,s3cret"),
            ("data:".into(), String::new())
        );
        assert_eq!(shown_address(""), (String::new(), String::new()));
    }
}
