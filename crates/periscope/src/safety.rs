//! Field refusals and read-policy rules, enforced before any write reaches the page.
use periscope_driver::Node;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Policy {
    Read,
    Act,
}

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

// Short tokens would match inside ordinary words, so they must be a whole token.
const EXACT_TOKENS: &[&str] = &["pwd", "cvv", "cvc", "csc", "otp", "totp", "passwd"];
// Long patterns are compared against the name with separators removed.
const CONTAINS: &[&str] = &["password", "passcode", "onetime", "cardnumber", "creditcard", "ccnumber", "cardnum"];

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

fn name_is_sensitive(s: &str) -> bool {
    let toks = tokens(s);
    if toks.iter().any(|t| EXACT_TOKENS.contains(&t.as_str())) {
        return true;
    }
    let joined: String = toks.concat();
    CONTAINS.iter().any(|p| joined.contains(p))
}

fn autocomplete_is_sensitive(ac: &str) -> bool {
    ac.split_whitespace().any(|t| {
        let t = t.to_ascii_lowercase();
        t.starts_with("cc-") || t == "current-password" || t == "new-password" || t == "one-time-code"
    })
}

fn is_field(n: &Node) -> bool {
    matches!(n.tag.to_ascii_lowercase().as_str(), "input" | "textarea" | "select")
}

/// Why this field must not be typed into by an agent, if it must not.
pub fn sensitive_reason(n: &Node) -> Option<&'static str> {
    if !is_field(n) {
        return None;
    }
    if n.redacted {
        return Some("the page marks its value as hidden");
    }
    if n.input_type.as_deref().is_some_and(|t| t.eq_ignore_ascii_case("password")) {
        return Some("it is a password field");
    }
    if n.autocomplete.as_deref().is_some_and(autocomplete_is_sensitive) {
        return Some("its autocomplete hint marks a credential or card field");
    }
    let named = [&n.field_name, &n.id, &n.placeholder].into_iter().flatten().any(|s| name_is_sensitive(s));
    if named {
        return Some("its name looks like a password, card or one-time-code field");
    }
    None
}

/// `node` must come from a snapshot taken right before the write.
pub fn check_write(policy: Policy, kind: Write, node: &Node) -> Result<(), Refusal> {
    if policy == Policy::Read {
        let submits = node.input_type.as_deref().is_some_and(|t| matches!(t.to_ascii_lowercase().as_str(), "submit" | "image"));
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
        Node { tag: "input".into(), input_type: Some(ty.into()), reference: Some("e1".into()), ..Default::default() }
    }

    #[test]
    fn password_type_refused_with_handoff_hint() {
        let e = check_write(Policy::Act, Write::Type, &input("password")).unwrap_err();
        assert!(e.0.contains("handoff"));
    }

    #[test]
    fn autocomplete_tokens() {
        for ac in ["cc-number", "current-password", "new-password", "one-time-code", "section-a cc-csc"] {
            let mut n = input("text");
            n.autocomplete = Some(ac.into());
            assert!(check_write(Policy::Act, Write::FillForm, &n).is_err(), "{ac}");
        }
        let mut n = input("text");
        n.autocomplete = Some("email".into());
        assert!(check_write(Policy::Act, Write::Type, &n).is_ok());
    }

    #[test]
    fn name_patterns_across_attributes() {
        for (field, expect) in [("cardNumber", true), ("card-number", true), ("user_password", true), ("cvv", true), ("otp_code", true), ("passcode", true), ("pwd", true), ("copy", false), ("subscription", false), ("email", false), ("scotp", false)] {
            let mut n = input("text");
            n.field_name = Some(field.into());
            assert_eq!(check_write(Policy::Act, Write::Type, &n).is_err(), expect, "{field}");
        }
        let mut n = input("text");
        n.placeholder = Some("Enter your password".into());
        assert!(check_write(Policy::Act, Write::Type, &n).is_err());
        let mut n = input("text");
        n.id = Some("one-time-code".into());
        assert!(check_write(Policy::Act, Write::Type, &n).is_err());
    }

    #[test]
    fn redacted_refused_and_links_never_match() {
        let mut n = input("text");
        n.redacted = true;
        assert!(check_write(Policy::Act, Write::Type, &n).is_err());
        let link = Node { tag: "a".into(), name: "Reset password".into(), field_name: Some("password".into()), ..Default::default() };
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
        let a = Node { tag: "a".into(), ..Default::default() };
        assert!(check_write(Policy::Read, Write::Click, &a).is_ok());
    }

    #[test]
    fn act_policy_allows_plain_fields() {
        assert!(check_write(Policy::Act, Write::Type, &input("email")).is_ok());
        assert!(check_write(Policy::Act, Write::Click, &input("submit")).is_ok());
    }
}
