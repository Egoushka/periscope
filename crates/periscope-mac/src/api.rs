//! What every call to a hub shares: the one error, what a status and an answer mean, and what an address, an id and
//! the TLS set-up must be. Pairing, the client and the live view all stand on this.

use std::net::IpAddr;
use std::sync::{Arc, Once};

use hyper::StatusCode;
use url::{Host, Url};

/// No variant carries a sign-in or an address with a query.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, uniffi::Error)]
#[uniffi(flat_error)]
pub enum HubError {
    #[error("That is not a hub address. Use a name such as hub.example.net.")]
    BadAddress,
    #[error("A hub address must start with https. Your tabs would be readable on the way.")]
    NotEncrypted,
    #[error("The hub does not accept this Mac's key.")]
    Refused,
    #[error("This Mac was removed on the hub. Pair it again to sign in.")]
    Removed,
    #[error("This address does not pass this Mac's own sign-in to the hub. Check how the hub is published.")]
    NotDevice,
    #[error("This Mac's key could not sign. Pair this Mac again.")]
    KeyUnusable,
    #[error("The hub has too many requests waiting. Try again in a few minutes.")]
    Busy,
    #[error("This hub cannot pair a Mac yet. Update the hub.")]
    NoPairing,
    #[error("The hub calls itself {0}. Enter that address.")]
    OtherAddress(String),
    #[error("This address answers, but not as a hub.")]
    NotAHub,
    /// What was tried follows the first sentence.
    #[error("The hub can't be reached.{0}")]
    Unreachable(String),
    #[error("This tab is gone from the hub.")]
    Gone,
    #[error("The hub answered with error {0}.")]
    Failed(u16),
}

/// The hub's origin. HTTPS, except on this Mac itself.
pub fn parse_address(text: &str) -> Result<Url, HubError> {
    let text = text.trim();
    let full = if text.contains("://") {
        text.to_string()
    } else {
        format!("https://{text}")
    };
    let url = Url::parse(&full).map_err(|_| HubError::BadAddress)?;
    let loopback = match url.host().ok_or(HubError::BadAddress)? {
        Host::Domain(d) => d == "localhost",
        Host::Ipv4(ip) => IpAddr::from(ip).is_loopback(),
        Host::Ipv6(ip) => IpAddr::from(ip).is_loopback(),
    };
    match url.scheme() {
        "https" => {}
        "http" if loopback => {}
        "http" => return Err(HubError::NotEncrypted),
        _ => return Err(HubError::BadAddress),
    }
    let bare = url.username().is_empty()
        && url.password().is_none()
        && url.path() == "/"
        && url.query().is_none()
        && url.fragment().is_none();
    if bare {
        Ok(url)
    } else {
        Err(HubError::BadAddress)
    }
}

/// One TLS configuration for requests and the live socket.
pub(crate) fn tls() -> Arc<rustls::ClientConfig> {
    static PROVIDER: Once = Once::new();
    PROVIDER.call_once(|| {
        // The provider the control plane already links. Its replacement is a second TLS library in C.
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
    let mut roots = rustls::RootCertStore::empty();
    roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
    // Same reason as above: the builder without a named provider takes the one installed here.
    #[allow(deprecated)]
    let config = rustls::ClientConfig::builder()
        .with_root_certificates(roots)
        .with_no_client_auth();
    Arc::new(config)
}

/// `/api/<parts>`; each part is one path segment, so an id from the hub cannot leave the path.
pub(crate) fn url_of(base: &Url, parts: &[&str]) -> Url {
    let mut u = base.clone();
    u.path_segments_mut()
        .expect("an http address has a path")
        .clear()
        .push("api")
        .extend(parts);
    u
}

/// The header that goes with a JSON body.
pub(crate) const JSON: (&str, &str) = ("content-type", "application/json");

/// An id, challenge or token from the hub that is safe inside a signed message, a path or a header.
pub(crate) fn plain(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

pub(crate) fn read<T: serde::de::DeserializeOwned>(answer: &[u8]) -> Result<T, HubError> {
    serde_json::from_slice(answer).map_err(|_| HubError::NotAHub)
}

/// What a status means to the person.
pub(crate) fn check(status: u16) -> Result<(), HubError> {
    match StatusCode::from_u16(status) {
        Ok(s) if s.is_success() => Ok(()),
        // A sign-in page in front of the hub answers with a redirect.
        Ok(s) if s.is_redirection() => Err(HubError::NotAHub),
        Ok(StatusCode::UNAUTHORIZED) => Err(HubError::Refused),
        Ok(StatusCode::FORBIDDEN) => Err(HubError::NotDevice),
        Ok(StatusCode::NOT_FOUND) => Err(HubError::Gone),
        Ok(StatusCode::BAD_GATEWAY | StatusCode::SERVICE_UNAVAILABLE | StatusCode::GATEWAY_TIMEOUT) => {
            Err(HubError::Unreachable(" The server in front of it says it is not running.".into()))
        }
        _ => Err(HubError::Failed(status)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        let ok = |s: &str| parse_address(s).map(|u| u.origin().ascii_serialization());
        assert_eq!(ok("nickel.example.net").unwrap(), "https://nickel.example.net");
        assert_eq!(ok(" https://hub.test:8443/ ").unwrap(), "https://hub.test:8443");
        assert_eq!(ok("http://127.0.0.1:9000").unwrap(), "http://127.0.0.1:9000");
        assert_eq!(ok("http://hub.test"), Err(HubError::NotEncrypted));
        assert_eq!(ok("http://localhost.evil.test"), Err(HubError::NotEncrypted));
        for bad in [
            "",
            "ftp://hub.test",
            "https://me:pw@hub.test",
            "https://hub.test/x",
            "https://hub.test/?token=1",
            "https://hub.test/#t",
        ] {
            assert_eq!(ok(bad), Err(HubError::BadAddress), "{bad}");
        }
    }
}
