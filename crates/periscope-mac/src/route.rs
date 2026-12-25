//! How this Mac reaches its hub: the routes its own proxy settings give, tried in their order (mac/README.md,
//! "Reaching the hub"). One connector for everything the app sends.
//!
//! Another route is tried only while no byte of a request has gone out: `dial` ends with the TLS handshake, and what
//! sends a request has one connection and no second try.
use std::fmt;
use std::io;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::client::conn::http1::{self, SendRequest};
use hyper::header::{self, HeaderValue};
use hyper::{Method, Request, StatusCode};
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::rt::TokioIo;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::time::{Instant, timeout};
use tokio_rustls::TlsConnector;
use tokio_socks::tcp::Socks5Stream;
use tower_service::Service;
use url::Url;

use crate::hub::HubError;

/// One way to a hub, as this Mac's own settings name it.
#[derive(Clone, PartialEq, Eq, uniffi::Enum)]
pub enum Route {
    Direct,
    /// SOCKS5. The proxy resolves the hub's name.
    Socks {
        host: String,
        port: u16,
    },
    /// An HTTP proxy, asked with CONNECT only.
    Http {
        host: String,
        port: u16,
    },
    /// The settings or their script could not be read; the hub is tried directly.
    Unread,
}

/// A proxy's name stays out of logs.
impl fmt::Debug for Route {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Route::Direct => "Direct",
            Route::Socks { .. } => "Socks",
            Route::Http { .. } => "Http",
            Route::Unread => "Unread",
        })
    }
}

/// This Mac's proxy settings. Asked for every new connection, on a thread that may block.
#[uniffi::export(with_foreign)]
pub trait SystemRoutes: Send + Sync {
    /// The routes to `url`, the one to try first in front.
    fn routes(&self, url: String) -> Vec<Route>;
}

/// derive: the Mac gives a person's proxy script three seconds; without an answer by now the hub is tried directly
pub(crate) const LOOKUP: Duration = Duration::from_secs(4);
/// derive: a working route connects and shakes hands well inside this, also through a relay
const ROUTE: Duration = Duration::from_secs(5);
/// derive: two silent routes still leave a third some time
pub(crate) const DIAL: Duration = Duration::from_secs(12);
/// derive: a sent request is answered well inside this on a link that works
pub(crate) const ANSWER: Duration = Duration::from_secs(10);
/// derive: shorter than a server keeps an unused connection, longer than the window's two seconds between lists
const IDLE: Duration = Duration::from_secs(30);
/// Far above any tab list. More than this is not a hub's answer.
const ANSWER_MAX: usize = 4 << 20;
const CHECK_LINK: &str = " Check that your VPN or Tailscale is connected.";

/// A connection that leads to the hub, secure unless the hub is on this Mac.
pub(crate) trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}
pub(crate) type Conn = Box<dyn Io>;

/// Why one route did not lead to the hub.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Why {
    NoName,
    Silent,
    Closed,
    NoProxy,
    Password,
    ProxyCannot,
    Certificate,
    NotSecure,
}

impl Why {
    fn words(self) -> &'static str {
        match self {
            Why::NoName => "its name was not found",
            Why::Silent => "the connection timed out",
            Why::Closed => "it did not take the connection",
            Why::NoProxy => "the proxy did not answer",
            Why::Password => "the proxy asks for a password, which Periscope cannot give",
            Why::ProxyCannot => "the proxy could not connect to it",
            Why::Certificate => "it showed a certificate that is not the hub's, so nothing was sent",
            Why::NotSecure => "no secure connection could be made",
        }
    }
}

/// What was tried, in the person's words. No proxy is named and no error from below is repeated.
fn said(failed: &[(bool, Why)], unread: bool) -> String {
    let mut text = String::new();
    if unread {
        text.push_str(" This Mac's proxy settings could not be read.");
    }
    let mut before = Vec::new();
    for &(proxied, why) in failed {
        if !before.contains(&(proxied, why)) {
            before.push((proxied, why));
            let way = if proxied {
                "Through this Mac's proxy"
            } else {
                "Directly"
            };
            text.push_str(&format!(" {way}: {}.", why.words()));
        }
    }
    text.push_str(match failed.last() {
        Some((_, Why::Certificate)) => " Check the address, and whether something on the way opens secure connections.",
        Some((_, Why::Password)) => " Check the proxy in this Mac's network settings.",
        _ => CHECK_LINK,
    });
    text
}

fn unreachable(what: &str) -> HubError {
    HubError::Unreachable(format!("{what}{CHECK_LINK}"))
}

/// A host without the brackets an address puts around an IPv6 literal.
fn bare(host: &str) -> &str {
    host.trim_start_matches('[').trim_end_matches(']')
}

fn authority(host: &str, port: u16) -> String {
    match bare(host) {
        h if h.contains(':') => format!("[{h}]:{port}"),
        h => format!("{h}:{port}"),
    }
}

/// A TCP connection, with the name's addresses raced as browsers race them.
async fn tcp(host: &str, port: u16) -> Result<TcpStream, Why> {
    // Asked on its own first, so a name that is not there is told apart from one that does not answer.
    let found = tokio::net::lookup_host((bare(host), port)).await;
    if found.map_or(true, |mut a| a.next().is_none()) {
        return Err(Why::NoName);
    }
    let mut dial = HttpConnector::new();
    dial.enforce_http(false);
    dial.set_nodelay(true);
    let to = format!("http://{}", authority(host, port))
        .parse()
        .map_err(|_| Why::NoName)?;
    std::future::poll_fn(|cx| dial.poll_ready(cx))
        .await
        .map_err(|_| Why::Closed)?;
    dial.call(to).await.map(TokioIo::into_inner).map_err(|_| Why::Closed)
}

async fn socks(proxy: (&str, u16), hub: (&str, u16)) -> Result<Conn, Why> {
    use tokio_socks::Error as E;
    let stream = tcp(proxy.0, proxy.1).await.map_err(|_| Why::NoProxy)?;
    // A name stays a name: the proxy resolves it.
    let through = Socks5Stream::connect_with_socket(stream, (bare(hub.0), hub.1))
        .await
        .map_err(|e| match e {
            E::NoAcceptableAuthMethods | E::AuthorizationRequired => Why::Password,
            E::GeneralSocksServerFailure
            | E::ConnectionNotAllowedByRuleset
            | E::NetworkUnreachable
            | E::HostUnreachable
            | E::ConnectionRefused
            | E::TtlExpired => Why::ProxyCannot,
            _ => Why::NoProxy,
        })?;
    Ok(Box::new(through.into_inner()))
}

async fn connect(proxy: (&str, u16), hub: (&str, u16)) -> Result<Conn, Why> {
    let stream = tcp(proxy.0, proxy.1).await.map_err(|_| Why::NoProxy)?;
    let (mut ask, tunnel) = http1::handshake::<_, Full<Bytes>>(TokioIo::new(stream))
        .await
        .map_err(|_| Why::NoProxy)?;
    tokio::spawn(tunnel.with_upgrades());
    let to = authority(hub.0, hub.1);
    let request = Request::builder()
        .method(Method::CONNECT)
        .uri(&to)
        .header(header::HOST, &to)
        .body(Full::default())
        .map_err(|_| Why::ProxyCannot)?;
    let answer = ask.send_request(request).await.map_err(|_| Why::NoProxy)?;
    match answer.status() {
        s if s.is_success() => {}
        StatusCode::PROXY_AUTHENTICATION_REQUIRED => return Err(Why::Password),
        _ => return Err(Why::ProxyCannot),
    }
    let through = hyper::upgrade::on(answer).await.map_err(|_| Why::NoProxy)?;
    Ok(Box::new(TokioIo::new(through)))
}

/// Everything the app sends to one hub.
pub(crate) struct Net {
    base: Url,
    tls: Arc<rustls::ClientConfig>,
    system: Arc<dyn SystemRoutes>,
    /// Connections whose last answer was read to its end.
    idle: Mutex<Vec<(SendRequest<Full<Bytes>>, Instant)>>,
}

impl Net {
    pub(crate) fn new(base: Url, tls: Arc<rustls::ClientConfig>, system: Arc<dyn SystemRoutes>) -> Self {
        Net {
            base,
            tls,
            system,
            idle: Mutex::default(),
        }
    }

    pub(crate) fn base(&self) -> &Url {
        &self.base
    }

    async fn routes(&self) -> Vec<Route> {
        // A plain address is this Mac itself (`parse_address`): no proxy gets what is sent there.
        if self.base.scheme() == "http" {
            return vec![Route::Direct];
        }
        let system = self.system.clone();
        // The origin and nothing else: a person's script has no business with what is asked of the hub.
        let url = format!("{}/", self.base.origin().ascii_serialization());
        let asked = tokio::task::spawn_blocking(move || system.routes(url));
        match timeout(LOOKUP, asked).await {
            Ok(Ok(routes)) if !routes.is_empty() => routes,
            _ => vec![Route::Unread],
        }
    }

    async fn open(&self, route: &Route) -> Result<Conn, Why> {
        let host = self.base.host_str().ok_or(Why::NoName)?;
        let port = self.base.port_or_known_default().ok_or(Why::NoName)?;
        let way: Conn = match route {
            Route::Direct | Route::Unread => Box::new(tcp(host, port).await?),
            Route::Socks { host: p, port: n } => socks((p, *n), (host, port)).await?,
            Route::Http { host: p, port: n } => connect((p, *n), (host, port)).await?,
        };
        if self.base.scheme() == "http" {
            return Ok(way);
        }
        // Whatever is in between, TLS runs to the hub and its certificate must name it.
        let name = rustls::pki_types::ServerName::try_from(bare(host).to_string()).map_err(|_| Why::NotSecure)?;
        let secure = TlsConnector::from(self.tls.clone())
            .connect(name, way)
            .await
            .map_err(
                |e: io::Error| match e.get_ref().and_then(|e| e.downcast_ref::<rustls::Error>()) {
                    Some(rustls::Error::InvalidCertificate(_)) => Why::Certificate,
                    _ => Why::NotSecure,
                },
            )?;
        Ok(Box::new(secure))
    }

    /// A new connection to the hub, by the first of this Mac's routes that leads there.
    pub(crate) async fn dial(&self) -> Result<Conn, HubError> {
        let routes = self.routes().await;
        let end = Instant::now() + DIAL;
        let mut failed = Vec::new();
        let mut tried = Vec::new();
        let mut unread = false;
        for route in routes {
            let route = match route {
                Route::Unread => {
                    unread = true;
                    Route::Direct
                }
                r => r,
            };
            if tried.contains(&route) {
                continue;
            }
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            let why = match timeout(left.min(ROUTE), self.open(&route)).await {
                Ok(Ok(conn)) => return Ok(conn),
                Ok(Err(why)) => why,
                Err(_) => Why::Silent,
            };
            failed.push((route != Route::Direct, why));
            tried.push(route);
            // Something answers as the hub and is not it: the person is told, not led round it.
            if why == Why::Certificate {
                break;
            }
        }
        Err(HubError::Unreachable(said(&failed, unread)))
    }

    /// An open connection that still takes a request.
    async fn kept(&self) -> Option<SendRequest<Full<Bytes>>> {
        loop {
            let (mut sender, since) = self.idle.lock().unwrap_or_else(|e| e.into_inner()).pop()?;
            if since.elapsed() < IDLE && sender.ready().await.is_ok() {
                return Some(sender);
            }
        }
    }

    async fn fresh(&self) -> Result<SendRequest<Full<Bytes>>, HubError> {
        let conn = self.dial().await?;
        let (sender, connection) = http1::handshake(TokioIo::new(conn))
            .await
            .map_err(|_| unreachable(" The connection to it broke."))?;
        tokio::spawn(connection);
        Ok(sender)
    }

    /// Sends a request to this hub once and reads the answer. The body of an answer that is not a success is not read.
    /// No redirect is followed and nothing is unpacked.
    pub(crate) async fn send(
        &self,
        method: Method,
        url: &Url,
        headers: &[(&str, &str)],
        body: Vec<u8>,
    ) -> Result<(u16, Vec<u8>), HubError> {
        let mut request = Request::builder()
            .method(method)
            .uri(url.path())
            .header(header::HOST, self.base.authority());
        for (name, value) in headers {
            let mut value = HeaderValue::from_str(value).map_err(|_| HubError::NotAHub)?;
            value.set_sensitive(true);
            request = request.header(*name, value);
        }
        let request = request
            .body(Full::new(Bytes::from(body)))
            .map_err(|_| HubError::NotAHub)?;
        let mut sender = match self.kept().await {
            Some(sender) => sender,
            None => self.fresh().await?,
        };
        let answered = timeout(ANSWER, async {
            let broke = |_| unreachable(" The connection to it broke.");
            let mut answer = sender.send_request(request).await.map_err(broke)?;
            let status = answer.status();
            let mut body = Vec::new();
            if status.is_success() {
                while let Some(frame) = answer.frame().await {
                    if let Ok(part) = frame.map_err(broke)?.into_data() {
                        if body.len() + part.len() > ANSWER_MAX {
                            return Err(HubError::NotAHub);
                        }
                        body.extend_from_slice(&part);
                    }
                }
            }
            Ok((status.as_u16(), body))
        })
        .await
        .unwrap_or_else(|_| Err(unreachable(" It did not answer in time.")));
        let mut idle = self.idle.lock().unwrap_or_else(|e| e.into_inner());
        match &answered {
            Ok((status, _)) if (200..300).contains(status) => idle.push((sender, Instant::now())),
            Ok(_) => {}
            // The other connections took the same way.
            Err(_) => idle.clear(),
        }
        answered
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_with_colons_is_bracketed_once() {
        for (host, want) in [
            ("hub.test", "hub.test:443"),
            ("::1", "[::1]:443"),
            ("[::1]", "[::1]:443"),
        ] {
            assert_eq!(authority(host, 443), want);
        }
    }

    #[test]
    fn a_route_is_printed_without_the_proxy() {
        let route = Route::Socks {
            host: "proxy.example".into(),
            port: 1080,
        };
        assert_eq!(format!("{route:?}"), "Socks");
    }

    #[test]
    fn each_way_is_said_once() {
        let text = said(
            &[(true, Why::NoProxy), (true, Why::NoProxy), (false, Why::Silent)],
            false,
        );
        assert_eq!(
            text,
            " Through this Mac's proxy: the proxy did not answer. Directly: the connection timed out. \
             Check that your VPN or Tailscale is connected."
        );
    }
}
