//! Which agent steps the person is asked about first: acting on a bank, payment, password-manager or
//! account-security page (its frames too), and sending a file. It goes by the address, the frame addresses and the
//! fields of the page, so it is a list and can miss a site; a false hit only asks. It never allows anything that was
//! refused before: password, card and one-time-code fields stay refused in `safety`.

use periscope_driver::Node;
use periscope_http::address::percent_decode;
use url::Url;

use crate::approvals::Class;

const PAYMENT_SITES: &[&str] = &[
    "paypal.com", "stripe.com", "stripe.network", "wise.com", "revolut.com", "adyen.com", "braintreegateway.com",
    "braintree-api.com", "klarna.com", "squareup.com", "liqpay.ua", "portmone.com", "fondy.eu", "pay.google.com",
    "pay.amazon.com", "coinbase.com", "binance.com",
];
const PASSWORD_SITES: &[&str] = &[
    "1password.com", "1password.eu", "lastpass.com", "bitwarden.com", "bitwarden.eu", "dashlane.com",
    "keepersecurity.com", "nordpass.com", "passwords.google.com", "pass.proton.me",
];
const ACCOUNT_HOSTS: &[&str] = &[
    "accounts.google.com", "myaccount.google.com", "appleid.apple.com", "account.apple.com", "account.microsoft.com",
    "account.live.com", "login.microsoftonline.com",
];
const PAYMENT_WORDS: &[&str] = &["pay", "payment", "payments", "checkout", "billing", "wallet"];
const ACCOUNT_PATHS: &[&str] = &[
    "security", "security_log", "password", "passwords", "change-password", "change_password", "2fa", "mfa",
    "two-factor", "two_factor", "two_factor_authentication", "two_step_verification", "api-keys", "api_keys", "tokens",
    "keys",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Risk {
    pub class: Class,
    pub why: String,
}

fn risk(class: Class, why: impl Into<String>) -> Risk {
    Risk {
        class,
        why: why.into(),
    }
}

fn within(host: &str, sites: &[&str]) -> bool {
    sites.iter().any(|s| {
        host.strip_suffix(s)
            .is_some_and(|rest| rest.is_empty() || rest.ends_with('.'))
    })
}

/// What kind of sensitive place an address is, if any.
pub fn sensitive_address(url: &str) -> Option<&'static str> {
    let url = Url::parse(url).ok()?;
    let host = url.host_str()?.trim_end_matches('.').to_ascii_lowercase();
    let words: Vec<&str> = host.split(['.', '-']).collect();
    // The path as a server that decodes it would read it, or an encoded letter would pass the lists. The fragment counts:
    // single-page apps route through it.
    let routes = [percent_decode(url.path()), percent_decode(url.fragment().unwrap_or(""))];
    let segments: Vec<String> = routes
        .iter()
        // `\` and `;` end a segment on some servers: `checkout;jsessionid=1` is the checkout. `:` sets off a custom
        // method, `checkout:confirm`; a wiki's `Special:Search` falls into two words that neither list holds.
        .flat_map(|r| r.split(['/', '\\', ';', ':', '?', '&', '#']))
        .map(|s| s.trim_matches(|c: char| c.is_whitespace() || c.is_control() || c == '.').to_ascii_lowercase())
        .collect();
    // With and without an extension: `checkout.php`.
    let segment = |list: &[&str]| {
        segments.iter().any(|s| list.contains(&s.as_str()) || s.split_once('.').is_some_and(|(stem, _)| list.contains(&stem)))
    };

    if words.iter().any(|w| w.contains("bank") || *w == "privat24") {
        Some("bank")
    } else if within(&host, PASSWORD_SITES)
        || words
            .iter()
            .any(|w| ["bitwarden", "vaultwarden", "passbolt"].contains(w))
    {
        Some("password manager")
    } else if within(&host, ACCOUNT_HOSTS) || segment(ACCOUNT_PATHS) {
        Some("account security")
    } else if within(&host, PAYMENT_SITES)
        || words.iter().any(|w| PAYMENT_WORDS.contains(w))
        || segment(PAYMENT_WORDS)
    {
        Some("payment")
    } else {
        None
    }
}

fn sensitive_field(node: &Node) -> Option<&'static str> {
    let hint = node.autocomplete.as_deref()?.to_ascii_lowercase();
    hint.split_whitespace().find_map(|token| match token {
        t if t.starts_with("cc-") => Some("payment"),
        "new-password" => Some("account security"),
        _ => None,
    })
}

fn holds_a_file(node: &Node) -> bool {
    node.input_type.as_deref() == Some("file")
        && node.value.as_deref().is_some_and(|v| !v.is_empty())
}

/// The risk of acting on `targets` of a page at `url` with these frames and elements.
pub fn of_write(url: &str, frames: &[String], nodes: &[Node], targets: &[&Node]) -> Option<Risk> {
    if let Some(kind) = sensitive_address(url) {
        return Some(risk(Class::SensitivePage, format!("{kind} page")));
    }
    if let Some(kind) = nodes.iter().find_map(sensitive_field) {
        return Some(risk(Class::SensitivePage, format!("{kind} page")));
    }
    if let Some(kind) = frames.iter().find_map(|f| sensitive_address(f)) {
        return Some(risk(Class::SensitivePage, format!("{kind} frame")));
    }
    // A chosen file leaves with whatever submits its form, and a click or a key can do that.
    let file_field = |n: &&Node| n.input_type.as_deref() == Some("file");
    if targets.iter().any(file_field) || nodes.iter().any(holds_a_file) {
        return Some(risk(Class::Upload, "file upload"));
    }
    None
}

/// The risk of a `request` call. Safe methods only read.
pub fn of_request<'a>(
    method: &str,
    url: &str,
    headers: impl IntoIterator<Item = (&'a str, &'a str)>,
) -> Option<Risk> {
    if ["GET", "HEAD", "OPTIONS"]
        .iter()
        .any(|m| method.eq_ignore_ascii_case(m))
    {
        return None;
    }
    if let Some(kind) = sensitive_address(url) {
        return Some(risk(Class::SensitivePage, format!("{kind} address")));
    }
    let multipart = headers.into_iter().any(|(name, value)| {
        name.eq_ignore_ascii_case("content-type")
            && value.trim_start().to_ascii_lowercase().starts_with("multipart/")
    });
    multipart.then(|| risk(Class::Upload, "file upload"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(ty: &str, autocomplete: &str, value: &str) -> Node {
        Node {
            tag: "input".into(),
            input_type: Some(ty.into()),
            autocomplete: (!autocomplete.is_empty()).then(|| autocomplete.into()),
            value: (!value.is_empty()).then(|| value.into()),
            ..Node::default()
        }
    }

    #[test]
    fn sensitive_addresses_are_told_by_host_and_path() {
        for (url, kind) in [
            ("https://online.monobank.ua/", "bank"),
            ("https://www.bankofamerica.com/accounts", "bank"),
            ("https://my.privat24.ua/", "bank"),
            ("https://www.paypal.com/myaccount", "payment"),
            ("https://checkout.stripe.com/c/pay/x", "payment"),
            ("https://shop.example/checkout/step-2", "payment"),
            ("https://pay.example.com/", "payment"),
            ("https://my.1password.com/vaults", "password manager"),
            ("https://vault.bitwarden.com/#/vault", "password manager"),
            ("https://myaccount.google.com/", "account security"),
            ("https://github.com/settings/security", "account security"),
            ("https://app.example/#/settings/password", "account security"),
        ] {
            assert_eq!(sensitive_address(url), Some(kind), "{url}");
        }
        for url in [
            "https://example.com/",
            "https://notstripe.com.example.org/",
            "https://news.example/articles/payday",
            "https://docs.example/passwordless-guide",
            "about:blank",
        ] {
            assert_eq!(sensitive_address(url), None, "{url}");
        }
    }

    #[test]
    fn a_page_asks_for_its_fields_and_frames_and_a_chosen_file() {
        let plain = node("text", "", "");
        let shop = "https://shop.example/cart";
        assert_eq!(of_write(shop, &[], &[plain.clone()], &[&plain]), None);

        let card = node("text", "section-a cc-number", "");
        assert_eq!(
            of_write(shop, &[], &[card], &[&plain]).unwrap().why,
            "payment page"
        );
        let new_password = node("password", "new-password", "");
        assert_eq!(
            of_write(shop, &[], &[new_password], &[&plain]).unwrap().why,
            "account security page"
        );
        let frames = ["https://js.stripe.com/v3/frame".to_string()];
        assert_eq!(
            of_write(shop, &frames, &[], &[&plain]).unwrap().why,
            "payment frame"
        );

        let empty = node("file", "", "");
        assert_eq!(of_write(shop, &[], &[empty.clone()], &[&plain]), None);
        assert_eq!(
            of_write(shop, &[], &[empty.clone()], &[&empty]).unwrap().class,
            Class::Upload
        );
        let chosen = node("file", "", "C:\\fakepath\\cv.pdf");
        assert_eq!(
            of_write(shop, &[], &[chosen], &[&plain]).unwrap().class,
            Class::Upload
        );
    }

    #[test]
    fn a_request_asks_only_when_it_changes_something_sensitive_or_sends_a_file() {
        let none = std::iter::empty::<(&str, &str)>;
        assert_eq!(of_request("get", "https://bank.example/", none()), None);
        assert_eq!(of_request("POST", "https://api.example/x", none()), None);
        assert_eq!(
            of_request("post", "https://bank.example/transfer", none())
                .unwrap()
                .class,
            Class::SensitivePage
        );
        assert_eq!(
            of_request(
                "PUT",
                "https://api.example/x",
                [("Content-Type", "multipart/form-data; boundary=b")]
            )
            .unwrap()
            .class,
            Class::Upload
        );
    }

    #[test]
    fn an_encoded_or_dressed_up_path_is_still_the_listed_one() {
        for url in [
            "https://a.test/settings/%70assword",
            "https://a.test/check%6Fut/confirm",
            "https://a.test/settings/%2570assword",
            "https://a.test/settings%2Fpassword",
            "https://a.test/settings%5Cpassword",
            "https://a.test/checkout;jsessionid=1",
            "https://a.test/x;v=1/checkout.php",
            "https://a.test/password.aspx",
            "https://a.test/checkout%20/",
            "https://a.test/app#/%70ayment",
            "https://a.test/checkout:confirm",
            "https://a.test/checkout%3Aconfirm",
            "https://a.test/checkout%253aconfirm",
            "https://a.test/v1/orders:pay",
            "https://a.test/app#/billing:update",
        ] {
            assert!(sensitive_address(url).is_some(), "{url}");
        }
        for url in [
            "https://a.test/cart",
            "https://a.test/payload.json",
            "https://a.test/a%2Fb/notes",
            "https://wiki.test/wiki/Special:Search",
            "https://wiki.test/index.php?title=Special:Search&search=pay",
            "https://a.test/events/12:30",
            "https://a.test/log/2026-12-25T10%3A30%3A00",
            "https://a.test/urn:isbn:9780000000000",
        ] {
            assert_eq!(sensitive_address(url), None, "{url}");
        }
    }
}
