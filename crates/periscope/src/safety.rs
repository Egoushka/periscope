//! Field refusals and read-policy rules, enforced before any write reaches the page.
use periscope_driver::Node;
use periscope_http::address::name_is_sensitive;

pub use periscope_http::address::{URL_MARK, redact_path, redact_url};
pub use periscope_http::request::Policy;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Write {
    Type,
    FillForm,
    Select,
    Click,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct Refusal(pub String);

const HANDOFF_HINT: &str = "Call handoff(reason) so the person enters it themselves; the page is not read back afterwards.";

fn autocomplete_is_sensitive(ac: &str) -> bool {
    ac.split_whitespace().any(|t| {
        let t = t.to_ascii_lowercase();
        t.starts_with("cc-")
            || t == "current-password"
            || t == "new-password"
            || t == "one-time-code"
    })
}

fn is_field(n: &Node) -> bool {
    n.editable
        || matches!(
            n.tag.to_ascii_lowercase().as_str(),
            "input" | "textarea" | "select"
        )
        || matches!(
            n.role.to_ascii_lowercase().as_str(),
            "textbox" | "combobox" | "searchbox" | "spinbutton"
        )
}

/// A numeric field whose pattern demands 13 to 19 digits is a card number whatever it is called.
fn pattern_is_card(n: &Node) -> bool {
    let numeric = n
        .input_mode
        .as_deref()
        .is_some_and(|m| m.eq_ignore_ascii_case("numeric"));
    let Some(p) = n.pattern.as_deref() else {
        return false;
    };
    numeric
        && p.split('{').skip(1).any(|rest| {
            let lo: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
            lo.parse::<u32>().is_ok_and(|v| (13..=19).contains(&v))
        })
}

/// Why this field must not be typed into by an agent, if it must not.
pub fn sensitive_reason(n: &Node) -> Option<&'static str> {
    if !is_field(n) {
        return None;
    }
    if n.redacted {
        return Some("the page marks its value as hidden");
    }
    if n.input_type
        .as_deref()
        .is_some_and(|t| t.eq_ignore_ascii_case("password"))
    {
        return Some("it is a password field");
    }
    if n.autocomplete
        .as_deref()
        .is_some_and(autocomplete_is_sensitive)
    {
        return Some("its autocomplete hint marks a credential or card field");
    }
    // `name` is the accessible name the walker computed: aria-labelledby, aria-label, label text, placeholder or title.
    let named = [
        Some(&n.name),
        n.field_name.as_ref(),
        n.id.as_ref(),
        n.placeholder.as_ref(),
        n.title.as_ref(),
    ]
    .into_iter()
    .flatten()
    .any(|s| name_is_sensitive(s));
    if named || pattern_is_card(n) {
        return Some("its name looks like a password, card or one-time-code field");
    }
    None
}

/// `node` must come from a snapshot taken right before the write.
/// The page script hides values of fields it can tell are secret by type; a text field merely named "cvv" is only caught here,
/// so its value is dropped before any reader (snapshot, diff, screenshot guard) sees the node.
pub fn mask_sensitive(mut snap: periscope_driver::Snapshot) -> periscope_driver::Snapshot {
    for n in &mut snap.nodes {
        if !n.redacted && sensitive_reason(n).is_some() {
            n.filled = n.value.as_deref().is_some_and(|v| !v.is_empty());
            n.value = None;
            n.redacted = true;
        }
    }
    snap
}

pub fn check_write(policy: Policy, kind: Write, node: &Node) -> Result<(), Refusal> {
    if policy == Policy::Read {
        let submits = node
            .input_type
            .as_deref()
            .is_some_and(|t| matches!(t.to_ascii_lowercase().as_str(), "submit" | "image"));
        let refused = match kind {
            Write::Type | Write::FillForm | Write::Select => true,
            Write::Click => submits,
        };
        if refused {
            return Err(Refusal("this session has policy read: it cannot type, select or submit. Open an act session if that is intended.".into()));
        }
    }
    if matches!(kind, Write::Type | Write::FillForm | Write::Select) {
        if let Some(why) = sensitive_reason(node) {
            return Err(Refusal(format!("Refused: {why}. {HANDOFF_HINT}")));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(ty: &str) -> Node {
        Node {
            tag: "input".into(),
            input_type: Some(ty.into()),
            reference: Some("e1".into()),
            ..Default::default()
        }
    }

    #[test]
    fn password_type_refused_with_handoff_hint() {
        let e = check_write(Policy::Act, Write::Type, &input("password")).unwrap_err();
        assert!(e.0.contains("handoff"));
    }

    #[test]
    fn autocomplete_tokens() {
        for ac in [
            "cc-number",
            "current-password",
            "new-password",
            "one-time-code",
            "section-a cc-csc",
        ] {
            let mut n = input("text");
            n.autocomplete = Some(ac.into());
            assert!(
                check_write(Policy::Act, Write::FillForm, &n).is_err(),
                "{ac}"
            );
        }
        let mut n = input("text");
        n.autocomplete = Some("email".into());
        assert!(check_write(Policy::Act, Write::Type, &n).is_ok());
    }

    #[test]
    fn urls_lose_fragment_user_info_and_credential_values() {
        for (url, want) in [
            (
                "https://a.example/cb#access_token=abc&x=1",
                "https://a.example/cb",
            ),
            (
                "https://a.example/cb?code=abc&state=xyz&page=2",
                "https://a.example/cb?code=REDACTED&state=REDACTED&page=2",
            ),
            (
                "https://a.example/p?state=xyz&page=2",
                "https://a.example/p?state=xyz&page=2",
            ),
            (
                "https://a.example/?access_token=a&id_token=b&refresh_token=c",
                "https://a.example/?access_token=REDACTED&id_token=REDACTED&refresh_token=REDACTED",
            ),
            (
                "https://a.example/?api_key=a&apiKey=b&apikey=c&key=d&secret=e&sig=f&signature=g",
                "https://a.example/?api_key=REDACTED&apiKey=REDACTED&apikey=REDACTED&key=REDACTED&secret=REDACTED&sig=REDACTED&signature=REDACTED",
            ),
            (
                "https://a.example/?session=a&sid=b&auth=c&password=d&user_password=e&cvv=f&otp_code=g&pwd=h&token=i",
                "https://a.example/?session=REDACTED&sid=REDACTED&auth=REDACTED&password=REDACTED&user_password=REDACTED&cvv=REDACTED&otp_code=REDACTED&pwd=REDACTED&token=REDACTED",
            ),
            (
                "https://a.example/?q=monkey&word=x&copy=z",
                "https://a.example/?q=monkey&word=x&copy=z",
            ),
            // The stricter reading wins where a name only resembles a credential: `author` is hidden with `authcode`.
            (
                "https://a.example/?sessionid=a&authcode=b&PHPSESSID=c&author=d&passwd=e",
                "https://a.example/?sessionid=REDACTED&authcode=REDACTED&PHPSESSID=REDACTED&author=REDACTED&passwd=REDACTED",
            ),
            (
                "https://a.example/?a=1;token=b;c=2&sid=d",
                "https://a.example/?a=1;token=REDACTED;c=2&sid=REDACTED",
            ),
            (
                "https://a.example/cb?eyJhbGciOi",
                "https://a.example/cb?REDACTED",
            ),
            (
                "https://a.example/?ticket=a&pass=b&pw=c&otpcode=d&smscode=e&SAMLResponse=f&assertion=g",
                "https://a.example/?ticket=REDACTED&pass=REDACTED&pw=REDACTED&otpcode=REDACTED&smscode=REDACTED&SAMLResponse=REDACTED&assertion=REDACTED",
            ),
            (
                "https://a.example/go?continue=https%3A%2F%2Fb.example%2Fcb%3Fcode%3Dabc%26page%3D2",
                "https://a.example/go?continue=https%3A%2F%2Fb.example%2Fcb%3Fcode%3DREDACTED%26page%3D2",
            ),
            (
                "https://a.example/reset/MQ/c5k-6f2a9b0c1d2e3f4a5b6c7d8e9f0a1b2c/",
                "https://a.example/reset/REDACTED/REDACTED/",
            ),
            (
                "https://a.example/passwordreset/abc",
                "https://a.example/passwordreset/REDACTED",
            ),
            (
                "https://a.example/a/reset%2Fabcdef",
                "https://a.example/a/reset/REDACTED",
            ),
            (
                "https://a.example/login/help",
                "https://a.example/login/help",
            ),
            (
                "https://a.example/invite/482913",
                "https://a.example/invite/REDACTED",
            ),
            (
                "https://a.example/shop;jsessionid=ABC123/cart",
                "https://a.example/shop/cart",
            ),
            (
                "https://a.example/d/3f2b8c1e-9a4d-4e6f-8b7a-1c2d3e4f5a6b/view",
                "https://a.example/d/REDACTED/view",
            ),
            (
                "https://a.example/blog/2026-12-08-a-long-article-title/page/2",
                "https://a.example/blog/2026-12-08-a-long-article-title/page/2",
            ),
            (
                "https://a.example/checkout/complete",
                "https://a.example/checkout/complete",
            ),
            (
                "https://s.example/a/Ab1Cd2Ef3Gh4-Ij5Kl6Mn7Op8_Qr9St0Uv1Wx",
                "https://s.example/a/REDACTED",
            ),
            (
                "https://a.example/x/token=abc",
                "https://a.example/x/REDACTED",
            ),
            (
                "https://a.example/x/%2541b1Cd2Ef3Gh4Ij5Kl6Mn7",
                "https://a.example/x/REDACTED",
            ),
            (
                "https://a.example/?rlkey=a&resourcekey=b&hash=c&invite=d&pin=e&verifycode=f&oobCode=g",
                "https://a.example/?rlkey=REDACTED&resourcekey=REDACTED&hash=REDACTED&invite=REDACTED&pin=REDACTED&verifycode=REDACTED&oobCode=REDACTED",
            ),
            (
                "https://a.example/?t=Ab1Cd2Ef3Gh4Ij5Kl6Mn7&v=2",
                "https://a.example/?t=REDACTED&v=2",
            ),
            (
                "https://a.example/go?next=%2Freset%2F482913%3Fpage%3D2",
                "https://a.example/go?next=%2Freset%2FREDACTED%3Fpage%3D2",
            ),
            (
                "https://a.example/go?u=HTTPS%3A%2F%2Fb.example%2F%3Ftoken%3Dabc",
                "https://a.example/go?u=https%3A%2F%2Fb.example%2F%3Ftoken%3DREDACTED",
            ),
            (
                "https://a.example/?tok%65n=a&flag&q=b%20c",
                "https://a.example/?tok%65n=REDACTED&REDACTED&q=b%20c",
            ),
            (
                "https://user:pw@a.example/x?y=1#frag",
                "https://a.example/x?y=1",
            ),
            ("about:blank", "about:blank"),
            ("", ""),
            ("not a url?token=a#b", "not a url"),
        ] {
            assert_eq!(redact_url(url), want, "{url}");
        }
    }

    #[test]
    fn name_patterns_across_attributes() {
        for (field, expect) in [
            ("cardNumber", true),
            ("card-number", true),
            ("user_password", true),
            ("cvv", true),
            ("otp_code", true),
            ("passcode", true),
            ("pwd", true),
            ("copy", false),
            ("subscription", false),
            ("email", false),
            ("scotp", false),
        ] {
            let mut n = input("text");
            n.field_name = Some(field.into());
            assert_eq!(
                check_write(Policy::Act, Write::Type, &n).is_err(),
                expect,
                "{field}"
            );
        }
        let mut n = input("text");
        n.placeholder = Some("Enter your password".into());
        assert!(check_write(Policy::Act, Write::Type, &n).is_err());
        let mut n = input("text");
        n.id = Some("one-time-code".into());
        assert!(check_write(Policy::Act, Write::Type, &n).is_err());
    }

    #[test]
    fn field_named_like_a_secret_loses_its_value() {
        let cvv = Node {
            tag: "input".into(),
            input_type: Some("text".into()),
            field_name: Some("cvv".into()),
            value: Some("123".into()),
            ..Default::default()
        };
        let plain = Node {
            tag: "input".into(),
            input_type: Some("text".into()),
            field_name: Some("city".into()),
            value: Some("Kyiv".into()),
            ..Default::default()
        };
        let s = mask_sensitive(periscope_driver::Snapshot {
            nodes: vec![cvv, plain],
            ..Default::default()
        });
        assert!(s.nodes[0].redacted && s.nodes[0].filled && s.nodes[0].value.is_none());
        assert!(!s.text().contains("123"));
        assert_eq!(s.nodes[1].value.as_deref(), Some("Kyiv"));
    }

    #[test]
    fn redacted_refused_and_links_never_match() {
        let mut n = input("text");
        n.redacted = true;
        assert!(check_write(Policy::Act, Write::Type, &n).is_err());
        let link = Node {
            tag: "a".into(),
            name: "Reset password".into(),
            field_name: Some("password".into()),
            ..Default::default()
        };
        assert!(check_write(Policy::Act, Write::Click, &link).is_ok());
    }

    #[test]
    fn read_policy_rules() {
        assert!(check_write(Policy::Read, Write::Type, &input("text")).is_err());
        assert!(check_write(Policy::Read, Write::FillForm, &input("text")).is_err());
        assert!(check_write(Policy::Read, Write::Select, &input("text")).is_err());
        assert!(check_write(Policy::Read, Write::Click, &input("submit")).is_err());
        assert!(check_write(Policy::Read, Write::Click, &input("image")).is_err());
        assert!(check_write(Policy::Read, Write::Click, &input("text")).is_ok());
        let a = Node {
            tag: "a".into(),
            ..Default::default()
        };
        assert!(check_write(Policy::Read, Write::Click, &a).is_ok());
    }

    fn labelled(tag: &str, role: &str, name: &str, editable: bool) -> Node {
        Node {
            tag: tag.into(),
            role: role.into(),
            name: name.into(),
            editable,
            reference: Some("e1".into()),
            ..Default::default()
        }
    }

    #[test]
    fn accessible_name_and_nonstandard_fields_refused() {
        for n in [
            labelled("div", "", "Card number", true),
            labelled("input", "textbox", "Security code", false),
            labelled("input", "textbox", "Password", false),
            labelled("div", "textbox", "CVV", false),
            labelled("div", "combobox", "One-time code", false),
        ] {
            assert!(check_write(Policy::Act, Write::Type, &n).is_err(), "{n:?}");
        }
        let mut n = labelled("input", "textbox", "Number", false);
        n.input_mode = Some("numeric".into());
        n.pattern = Some("[0-9]{16}".into());
        assert!(check_write(Policy::Act, Write::Type, &n).is_err());
        n.pattern = Some("[0-9]{5}".into());
        assert!(check_write(Policy::Act, Write::Type, &n).is_ok());
    }

    #[test]
    fn harmless_labelled_fields_allowed() {
        assert!(
            check_write(
                Policy::Act,
                Write::Type,
                &labelled("input", "searchbox", "Search", false)
            )
            .is_ok()
        );
        assert!(
            check_write(
                Policy::Act,
                Write::Type,
                &labelled("div", "", "Message", true)
            )
            .is_ok()
        );
        let link = labelled("a", "link", "Password help", false);
        assert!(check_write(Policy::Act, Write::Click, &link).is_ok());
    }

    #[test]
    fn act_policy_allows_plain_fields() {
        assert!(check_write(Policy::Act, Write::Type, &input("email")).is_ok());
        assert!(check_write(Policy::Act, Write::Click, &input("submit")).is_ok());
    }
}
