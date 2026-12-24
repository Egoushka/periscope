//! Exit proxy: the only route out of a browser engine. It sees every TCP connection the engine
//! opens (HTTP, CONNECT tunnels, WebSocket upgrades), which the control plane's CDP `Fetch` filter
//! and Firefox's lack of one cannot.

use bytes::Bytes;
use crate::lease::SessionRules;
use http_body_util::combinators::BoxBody;
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::header::{HeaderName, HeaderValue, CONTENT_LENGTH, HOST, UPGRADE};
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode, Uri};
use hyper_util::rt::{TokioIo, TokioTimer};
use std::future::Future;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, OwnedSemaphorePermit, Semaphore};

pub const DEFAULT_PORT: u16 = 9225;

type Body = BoxBody<Bytes, hyper::Error>;
type ResolveFn =
    Box<dyn Fn(String, u16) -> Pin<Box<dyn Future<Output = io::Result<Vec<IpAddr>>> + Send>> + Send + Sync>;

/// Where an engine's traffic must go, or `None` when the owner switched the proxy off. Off reopens the
/// engine's debugging port to every page, so it is refused unless the engine is explicitly insecure.
pub fn port_from_env(egress: Option<&str>, port: Option<&str>, insecure: Option<&str>) -> Result<Option<u16>, String> {
    if egress.is_some_and(|v| v.eq_ignore_ascii_case("off")) {
        if insecure != Some("1") {
            return Err("PERISCOPE_EGRESS=off is refused unless PERISCOPE_ENGINE_INSECURE=1 is also set".to_string());
        }
        eprintln!("warning: PERISCOPE_EGRESS=off, engines can reach loopback, private and metadata addresses");
        return Ok(None);
    }
    match port {
        None | Some("") => Ok(Some(DEFAULT_PORT)),
        Some(p) => p.parse().map(Some).map_err(|_| "PERISCOPE_EGRESS_PORT is not a port number".to_string()),
    }
}

fn v4_forbidden(a: Ipv4Addr) -> bool {
    let [o0, o1, o2, _] = a.octets();
    a.is_unspecified()
        || a.is_loopback()
        || a.is_private()
        || a.is_link_local()
        || a.is_multicast()
        || a.is_broadcast()
        || a.is_documentation()
        || o0 == 0
        || o0 >= 240
        || (o0 == 100 && (o1 & 0xc0) == 64)
        || (o0 == 192 && o1 == 0 && o2 == 0)
        || (o0 == 198 && (o1 & 0xfe) == 18)
}

/// True when connecting to this address is refused. IPv6 forms that embed an IPv4 address are
/// judged by the address inside.
pub fn ip_forbidden(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(a) => v4_forbidden(a),
        IpAddr::V6(a) => v6_forbidden(a),
    }
}

fn v6_forbidden(a: Ipv6Addr) -> bool {
    let s = a.segments();
    let embedded = |hi: u16, lo: u16| Ipv4Addr::new((hi >> 8) as u8, hi as u8, (lo >> 8) as u8, lo as u8);
    if let Some(v4) = a.to_ipv4_mapped() {
        return v4_forbidden(v4);
    }
    if s[..6] == [0; 6] {
        return v4_forbidden(embedded(s[6], s[7]));
    }
    if s[0] == 0x64 && s[1] == 0xff9b && s[2..6] == [0; 4] {
        return v4_forbidden(embedded(s[6], s[7]));
    }
    if s[0] == 0x2002 {
        return v4_forbidden(embedded(s[1], s[2]));
    }
    a.is_unspecified()
        || a.is_loopback()
        || a.is_multicast()
        || (s[0] & 0xfe00) == 0xfc00
        || (s[0] & 0xffc0) == 0xfe80
        || (s[0] & 0xffc0) == 0xfec0
        || (s[0] == 0x2001 && s[1] == 0x0db8)
}

/// Names that never leave this host's trust zone: single labels (sibling service names) and
/// the reserved local suffixes.
pub fn name_forbidden(host: &str) -> bool {
    let h = host.trim_end_matches('.').to_ascii_lowercase();
    h.is_empty()
        || !h.contains('.')
        || h == "localhost"
        || [".localhost", ".internal", ".local"].iter().any(|s| h.ends_with(s))
}

/// An IP literal in any notation a resolver accepts: dotted, IPv6, or the inet_aton forms
/// (decimal, hex, octal, fewer than four parts).
pub fn parse_ip_literal(host: &str) -> Option<IpAddr> {
    let bare = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')).unwrap_or(host);
    if let Ok(ip) = bare.parse::<IpAddr>() {
        return Some(ip);
    }
    let parts: Vec<&str> = bare.split('.').collect();
    if parts.is_empty() || parts.len() > 4 {
        return None;
    }
    let mut nums = Vec::new();
    for p in &parts {
        let n = if let Some(h) = p.strip_prefix("0x").or_else(|| p.strip_prefix("0X")) {
            u64::from_str_radix(h, 16).ok()?
        } else if p.len() > 1 && p.starts_with('0') {
            u64::from_str_radix(&p[1..], 8).ok()?
        } else if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) {
            p.parse().ok()?
        } else {
            return None;
        };
        nums.push(n);
    }
    let (last, head) = nums.split_last()?;
    if head.iter().any(|&n| n > 255) || *last >= 1u64 << (8 * (4 - head.len())) {
        return None;
    }
    let mut v = *last;
    for (i, n) in head.iter().enumerate() {
        v |= n << (8 * (3 - i));
    }
    Some(IpAddr::V4(Ipv4Addr::from(v as u32)))
}

#[derive(Debug, PartialEq, Eq)]
pub enum Refusal {
    Forbidden,
    Unresolvable,
    Unreachable,
}

struct AllowEntry {
    host: String,
    port: Option<u16>,
}

/// `host`, `host:port`, `[v6]`, `[v6]:port` or a bare IPv6 address (which has no port: its colons are
/// part of the address).
fn parse_allow_entry(e: &str) -> AllowEntry {
    let e = e.to_ascii_lowercase();
    if let Some(rest) = e.strip_prefix('[') {
        if let Some((h, tail)) = rest.split_once(']') {
            let port = tail.strip_prefix(':').and_then(|p| p.parse().ok());
            return AllowEntry { host: h.to_string(), port };
        }
    }
    if e.parse::<Ipv6Addr>().is_ok() {
        return AllowEntry { host: e, port: None };
    }
    match e.rsplit_once(':').and_then(|(h, p)| Some((h, p.parse::<u16>().ok()?))) {
        Some((h, p)) => AllowEntry { host: h.to_string(), port: Some(p) },
        None => AllowEntry { host: e, port: None },
    }
}

/// Open connections the exit proxy accepts at once. Each tunnel holds two descriptors (the engine's side
/// and the upstream side); the rest of the limit is left to the control proxy, `/stats` and the engine's pipes.
pub fn max_connections(nofile: Option<u64>) -> usize {
    const LINUX_DEFAULT_SOFT_LIMIT: u64 = 1024;
    (nofile.unwrap_or(LINUX_DEFAULT_SOFT_LIMIT) / 4).clamp(1, Semaphore::MAX_PERMITS as u64) as usize
}

pub fn fd_limit() -> Option<u64> {
    let mut l = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    // SAFETY: `l` is a valid, writable rlimit for the duration of the call.
    (unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut l) } == 0).then_some(l.rlim_cur as u64)
}

pub type FrameRx = mpsc::Receiver<Bytes>;

/// Why a session got no exit proxy of its own.
#[derive(Debug)]
pub enum Refused {
    Request(&'static str),
    Failed,
}

type AcceptFut = Pin<Box<dyn Future<Output = io::Result<TcpStream>> + Send>>;

pub struct Egress {
    allow: Arc<Vec<AllowEntry>>,
    resolve: Arc<ResolveFn>,
    refused: Arc<AtomicU64>,
    /// Set on the proxy of one session; `None` on the shared one.
    session: Option<SessionRules>,
    /// Plain `http://` through the proxy is refused for hosts not on the allow list (HTTPS-only, shield A4).
    allow_http: bool,
    dial_timeout: Duration,
    header_timeout: Duration,
}

impl Egress {
    pub fn new(allow: &str, resolve: ResolveFn) -> Self {
        let allow = allow
            .split(',')
            .map(str::trim)
            .filter(|e| !e.is_empty())
            .map(parse_allow_entry)
            .collect();
        Egress {
            allow: Arc::new(allow),
            resolve: Arc::new(resolve),
            refused: Arc::default(),
            session: None,
            allow_http: false,
            dial_timeout: Duration::from_secs(10),
            header_timeout: Duration::from_secs(15),
        }
    }

    /// The same proxy with one session's site rules on top: they can only refuse more.
    pub fn for_session(&self, rules: SessionRules) -> Egress {
        Egress {
            allow: self.allow.clone(),
            resolve: self.resolve.clone(),
            refused: self.refused.clone(),
            session: Some(rules),
            allow_http: self.allow_http,
            dial_timeout: self.dial_timeout,
            header_timeout: self.header_timeout,
        }
    }

    /// How long a dial (lookup and connect together) and a request head may take before the connection is dropped.
    #[cfg(test)]
    pub fn with_timeouts(mut self, dial: Duration, header: Duration) -> Self {
        self.dial_timeout = dial;
        self.header_timeout = header;
        self
    }

    /// Lifts HTTPS-only (`PERISCOPE_ALLOW_HTTP=1`).
    pub fn with_allow_http(mut self, on: bool) -> Self {
        self.allow_http = on;
        self
    }

    pub fn from_env(allow: Option<&str>) -> Self {
        Self::new(
            allow.unwrap_or(""),
            Box::new(|host, port| {
                Box::pin(async move {
                    Ok(tokio::net::lookup_host((host.as_str(), port)).await?.map(|a| a.ip()).collect())
                })
            }),
        )
        .with_allow_http(std::env::var("PERISCOPE_ALLOW_HTTP").is_ok_and(|v| v == "1"))
    }

    pub fn refused(&self) -> u64 {
        self.refused.load(Ordering::Relaxed)
    }

    fn allowed(&self, host: &str, port: u16) -> bool {
        let v6 = host.parse::<Ipv6Addr>().ok();
        self.allow.iter().any(|e| {
            let same = e.host == host || v6.is_some_and(|a| e.host.parse::<Ipv6Addr>().is_ok_and(|b| a == b));
            same && e.port.is_none_or(|p| p == port)
        })
    }

    /// Resolve once, judge every address, and connect to one of the addresses judged.
    pub async fn dial(&self, host: &str, port: u16) -> Result<TcpStream, Refusal> {
        // A page that makes the upstream hang would otherwise hold a connection slot for good.
        tokio::time::timeout(self.dial_timeout, self.dial_untimed(host, port))
            .await
            .unwrap_or(Err(Refusal::Unreachable))
    }

    async fn dial_untimed(&self, host: &str, port: u16) -> Result<TcpStream, Refusal> {
        let host = host.trim_end_matches('.').trim_matches(['[', ']']).to_ascii_lowercase();
        if self.session.as_ref().is_some_and(|s| !s.permits(&host)) {
            return Err(self.refuse(&host, port));
        }
        let exempt = self.allowed(&host, port);
        let ips = match parse_ip_literal(&host) {
            Some(ip) => vec![ip],
            None if !exempt && name_forbidden(&host) => return Err(self.refuse(&host, port)),
            None => (self.resolve)(host.clone(), port).await.map_err(|_| Refusal::Unresolvable)?,
        };
        if ips.is_empty() {
            return Err(Refusal::Unresolvable);
        }
        if !exempt && ips.iter().any(|&ip| ip_forbidden(ip)) {
            return Err(self.refuse(&host, port));
        }
        for ip in ips {
            if let Ok(s) = TcpStream::connect(SocketAddr::new(ip, port)).await {
                return Ok(s);
            }
        }
        Err(Refusal::Unreachable)
    }

    /// The end of the session this proxy serves; the shared proxy never ends.
    fn ended(&self) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        match &self.session {
            Some(s) => Box::pin(s.ended()),
            None => Box::pin(std::future::pending()),
        }
    }

    fn refuse(&self, host: &str, port: u16) -> Refusal {
        self.refused.fetch_add(1, Ordering::Relaxed);
        // Host and port only: the path and query of a URL can carry secrets.
        eprintln!("egress refused host={host:?} port={port}");
        Refusal::Forbidden
    }

    pub async fn serve(self: Arc<Self>, listener: TcpListener) -> io::Result<()> {
        let listener = Arc::new(listener);
        let accept = move || -> AcceptFut {
            let l = listener.clone();
            Box::pin(async move { l.accept().await.map(|(s, _)| s) })
        };
        self.serve_with(accept, max_connections(fd_limit())).await
    }

    /// An accept error (descriptor exhaustion, a connection reset before accept) must not end the proxy
    /// every page shares: wait, then accept again. Past `max` open connections new ones are closed at once.
    pub async fn serve_with(
        self: Arc<Self>,
        mut accept: impl FnMut() -> AcceptFut,
        max: usize,
    ) -> io::Result<()> {
        const FIRST_BACKOFF: Duration = Duration::from_millis(10);
        let slots = Arc::new(Semaphore::new(max));
        let mut backoff = FIRST_BACKOFF;
        loop {
            let sock = match accept().await {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("exit proxy accept failed, retrying: {e}");
                    tokio::time::sleep(backoff).await;
                    backoff = (backoff * 2).min(self.dial_timeout.max(FIRST_BACKOFF));
                    continue;
                }
            };
            backoff = FIRST_BACKOFF;
            let Ok(slot) = slots.clone().try_acquire_owned() else {
                drop(sock);
                continue;
            };
            let slot = Arc::new(slot);
            let me = self.clone();
            tokio::spawn(async move {
                let header_timeout = me.header_timeout;
                let _ = hyper::server::conn::http1::Builder::new()
                    .timer(TokioTimer::new())
                    .header_read_timeout(header_timeout)
                    .serve_connection(TokioIo::new(sock), service_fn(move |r| me.clone().handle(r, slot.clone())))
                    .with_upgrades()
                    .await;
            });
        }
    }

    async fn handle(self: Arc<Self>, mut req: Request<Incoming>, slot: Arc<OwnedSemaphorePermit>) -> Result<Response<Body>, hyper::Error> {
        if req.method() == Method::CONNECT {
            let Some((host, port)) = authority(req.uri(), 443) else { return Ok(reply(StatusCode::BAD_REQUEST, "bad target")) };
            let upstream = match self.dial(&host, port).await {
                Ok(s) => s,
                Err(r) => return Ok(refusal(r)),
            };
            let ended = self.ended();
            tokio::spawn(async move {
                let _slot = slot;
                if let Ok(client) = hyper::upgrade::on(&mut req).await {
                    let (mut c, mut u) = (TokioIo::new(client), upstream);
                    tokio::select! { _ = tokio::io::copy_bidirectional(&mut c, &mut u) => {}, _ = ended => {} }
                }
            });
            return Ok(reply(StatusCode::OK, ""));
        }

        if req.uri().scheme_str() != Some("http") {
            return Ok(reply(StatusCode::BAD_REQUEST, "this is a proxy: send absolute http:// URIs or CONNECT"));
        }
        let Some((host, port)) = authority(req.uri(), 80) else { return Ok(reply(StatusCode::BAD_REQUEST, "bad target")) };
        if self.session.as_ref().is_some_and(|s| s.is_probe(&host)) {
            return Ok(reply(StatusCode::OK, ""));
        }
        if !self.allow_http && !self.allowed(&host, port) {
            return Ok(refusal(self.refuse(&host, port)));
        }
        let upstream = match self.dial(&host, port).await {
            Ok(s) => s,
            Err(r) => return Ok(refusal(r)),
        };
        let (mut sender, conn) = match hyper::client::conn::http1::handshake(TokioIo::new(upstream)).await {
            Ok(x) => x,
            Err(_) => return Ok(refusal(Refusal::Unreachable)),
        };
        tokio::spawn(async move {
            let _ = conn.with_upgrades().await;
        });

        let upgrade = req.headers().contains_key(UPGRADE);
        let client_upgrade = upgrade.then(|| hyper::upgrade::on(&mut req));
        let (mut parts, body) = req.into_parts();
        let host_header = parts.uri.authority().map(|a| a.as_str().to_string()).unwrap_or_default();
        parts.uri = parts.uri.path_and_query().map(|p| p.as_str()).unwrap_or("/").parse::<Uri>().unwrap_or_default();
        for h in ["proxy-connection", "proxy-authorization", "proxy-authenticate"] {
            parts.headers.remove(HeaderName::from_static(h));
        }
        if let Ok(v) = HeaderValue::from_str(&host_header) {
            parts.headers.insert(HOST, v);
        }
        let mut out = match sender.send_request(Request::from_parts(parts, body)).await {
            Ok(r) => r,
            Err(_) => return Ok(refusal(Refusal::Unreachable)),
        };
        if upgrade && out.status() == StatusCode::SWITCHING_PROTOCOLS {
            let server_upgrade = hyper::upgrade::on(&mut out);
            let (mut parts, _) = out.into_parts();
            parts.headers.remove(CONTENT_LENGTH);
            let ended = self.ended();
            tokio::spawn(async move {
                let _slot = slot;
                if let (Ok(c), Ok(s)) = (client_upgrade.unwrap().await, server_upgrade.await) {
                    let (mut c, mut s) = (TokioIo::new(c), TokioIo::new(s));
                    tokio::select! { _ = tokio::io::copy_bidirectional(&mut c, &mut s) => {}, _ = ended => {} }
                }
            });
            return Ok(Response::from_parts(parts, empty()));
        }
        Ok(out.map(|b| b.boxed()))
    }
}

fn authority(uri: &Uri, default_port: u16) -> Option<(String, u16)> {
    let a = uri.authority()?;
    Some((a.host().to_string(), a.port_u16().unwrap_or(default_port)))
}

fn empty() -> Body {
    Full::new(Bytes::new()).map_err(|n| match n {}).boxed()
}

fn reply(code: StatusCode, msg: &'static str) -> Response<Body> {
    let mut r = Response::new(Full::new(Bytes::from(msg)).map_err(|n| match n {}).boxed());
    *r.status_mut() = code;
    r
}

fn refusal(r: Refusal) -> Response<Body> {
    match r {
        Refusal::Forbidden => reply(StatusCode::FORBIDDEN, "egress refused"),
        Refusal::Unresolvable | Refusal::Unreachable => reply(StatusCode::BAD_GATEWAY, "egress could not connect"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Mutex;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn forbids_every_non_public_class() {
        for a in [
            "127.0.0.1", "127.9.9.9", "0.0.0.0", "10.1.2.3", "172.16.0.1", "172.31.255.255", "192.168.1.1",
            "169.254.169.254", "169.254.0.1", "100.64.0.1", "100.127.255.255", "224.0.0.1", "255.255.255.255",
            "192.0.2.1", "198.18.0.1", "240.0.0.1", "0.1.2.3", "::1", "::", "fc00::1", "fd12::1", "fe80::1",
            "ff02::1", "2001:db8::1", "::ffff:127.0.0.1", "::ffff:10.0.0.1", "::ffff:169.254.169.254",
            "::ffff:7f00:1", "::127.0.0.1", "64:ff9b::a00:1", "2002:7f00:1::",
        ] {
            assert!(ip_forbidden(ip(a)), "{a} must be refused");
        }
    }

    #[test]
    fn allows_public_addresses() {
        for a in [
            "8.8.8.8", "1.1.1.1", "93.184.216.34", "172.32.0.1", "100.128.0.1", "100.63.255.255",
            "2606:4700:4700::1111", "::ffff:8.8.8.8", "64:ff9b::808:808",
        ] {
            assert!(!ip_forbidden(ip(a)), "{a} must pass");
        }
    }

    #[test]
    fn legacy_notations_resolve_to_the_address_they_mean() {
        for (h, want) in [
            ("2130706433", "127.0.0.1"),
            ("0x7f000001", "127.0.0.1"),
            ("0x7f.1", "127.0.0.1"),
            ("0177.0.0.1", "127.0.0.1"),
            ("127.1", "127.0.0.1"),
            ("[::1]", "::1"),
            ("0xa9fea9fe", "169.254.169.254"),
            ("3232235777", "192.168.1.1"),
        ] {
            let got = parse_ip_literal(h).unwrap_or_else(|| panic!("{h}"));
            assert_eq!(got, ip(want), "{h}");
            assert!(ip_forbidden(got), "{h}");
        }
        assert_eq!(parse_ip_literal("example.com"), None);
        assert_eq!(parse_ip_literal("1.2.3.4.5"), None);
        assert_eq!(parse_ip_literal("256.1.1.1"), None);
        assert_eq!(parse_ip_literal("0x1ffffffff"), None);
    }

    #[test]
    fn names_that_stay_inside_are_refused() {
        for n in ["chromium", "lightpanda", "localhost", "a.localhost", "db.internal", "printer.local", "x.", "", "LOCALHOST."] {
            assert!(name_forbidden(n), "{n:?}");
        }
        for n in ["example.com", "a.b.example.org", "localhost.example.com"] {
            assert!(!name_forbidden(n), "{n}");
        }
    }

    #[test]
    fn port_and_switch() {
        assert_eq!(port_from_env(None, None, None), Ok(Some(DEFAULT_PORT)));
        assert_eq!(port_from_env(None, Some("9300"), None), Ok(Some(9300)));
        assert!(port_from_env(None, Some("x"), None).is_err());
        assert_eq!(port_from_env(Some("off"), Some("x"), Some("1")), Ok(None));
        assert!(![9222, 9223, 9224].contains(&DEFAULT_PORT));
    }

    #[test]
    fn proxy_off_is_refused_without_the_insecure_flag() {
        for insecure in [None, Some(""), Some("0"), Some("true")] {
            assert!(port_from_env(Some("off"), None, insecure).is_err(), "{insecure:?}");
            assert!(port_from_env(Some("OFF"), None, insecure).is_err(), "{insecure:?}");
        }
        assert_eq!(port_from_env(Some("off"), None, Some("1")), Ok(None));
        assert_eq!(port_from_env(None, None, Some("1")), Ok(Some(DEFAULT_PORT)));
    }

    #[test]
    fn allow_entries_parse_bracketed_and_bare_ipv6() {
        let cases = [
            ("example.test", "example.test", None),
            ("Example.test:8080", "example.test", Some(8080)),
            ("::1", "::1", None),
            ("[::1]", "::1", None),
            ("[::1]:8080", "::1", Some(8080)),
            ("fd00::5", "fd00::5", None),
            ("2001:db8::1", "2001:db8::1", None),
        ];
        for (input, host, port) in cases {
            let e = parse_allow_entry(input);
            assert_eq!((e.host.as_str(), e.port), (host, port), "{input}");
        }
    }

    #[tokio::test]
    async fn an_ipv6_allow_entry_exempts_exactly_that_address() {
        let l = TcpListener::bind("[::1]:0").await;
        let Ok(l) = l else { return }; // a box without IPv6 loopback cannot dial it at all
        let port = l.local_addr().unwrap().port();
        let (e, addr) = proxy("::1", table(&[]).0).await;
        let mut c = TcpStream::connect(addr).await.unwrap();
        c.write_all(format!("CONNECT [::1]:{port} HTTP/1.1\r\nHost: [::1]:{port}\r\n\r\n").as_bytes()).await.unwrap();
        assert!(head(&mut c).await.starts_with("HTTP/1.1 200"));
        assert_eq!(e.refused(), 0);
        assert!(l.accept().await.is_ok());
        let (e2, addr2) = proxy("::2", table(&[]).0).await;
        let mut c = TcpStream::connect(addr2).await.unwrap();
        c.write_all(format!("CONNECT [::1]:{port} HTTP/1.1\r\nHost: [::1]:{port}\r\n\r\n").as_bytes()).await.unwrap();
        assert!(head(&mut c).await.starts_with("HTTP/1.1 403"));
        assert_eq!(e2.refused(), 1);
    }

    #[test]
    fn the_connection_cap_comes_from_the_descriptor_limit() {
        assert_eq!(max_connections(Some(1024)), 256);
        assert_eq!(max_connections(Some(65536)), 16384);
        assert_eq!(max_connections(Some(0)), 1);
        assert_eq!(max_connections(Some(u64::MAX)), Semaphore::MAX_PERMITS);
        assert_eq!(max_connections(None), 256);
        assert!(fd_limit().is_some_and(|n| n > 0));
    }

    #[tokio::test]
    async fn a_hanging_lookup_times_out_instead_of_holding_the_slot() {
        let hang: ResolveFn = Box::new(|_, _| Box::pin(std::future::pending()));
        let e = Egress::new("", hang).with_timeouts(Duration::from_millis(50), Duration::from_secs(5));
        let t = std::time::Instant::now();
        assert_eq!(e.dial("slow.example.test", 443).await.err(), Some(Refusal::Unreachable));
        assert!(t.elapsed() < Duration::from_secs(2));
    }

    #[tokio::test]
    async fn a_client_that_never_finishes_its_request_head_is_dropped() {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        let e = Arc::new(Egress::new("", table(&[]).0).with_timeouts(Duration::from_secs(5), Duration::from_millis(100)));
        tokio::spawn(e.serve(l));
        let mut c = TcpStream::connect(addr).await.unwrap();
        c.write_all(b"CONNECT example.test:443 HTTP/1.1\r\n").await.unwrap();
        let mut sink = Vec::new();
        let closed = tokio::time::timeout(Duration::from_secs(3), c.read_to_end(&mut sink)).await;
        assert!(closed.is_ok(), "the half-sent request head held the connection open");
    }

    /// Accepts from a real listener but fails the first `fail` calls, counting every call.
    fn flaky_accept(l: TcpListener, fail: usize) -> (impl FnMut() -> AcceptFut, Arc<std::sync::atomic::AtomicUsize>) {
        let l = Arc::new(l);
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let c = calls.clone();
        let f = move || -> AcceptFut {
            let n = c.fetch_add(1, Ordering::SeqCst);
            let l = l.clone();
            Box::pin(async move {
                if n < fail {
                    return Err(io::Error::from_raw_os_error(24)); // EMFILE
                }
                l.accept().await.map(|(s, _)| s)
            })
        };
        (f, calls)
    }

    #[tokio::test]
    async fn the_accept_loop_survives_accept_errors() {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        let (accept, calls) = flaky_accept(l, 3);
        let e = Arc::new(Egress::new("", table(&[]).0).with_timeouts(Duration::from_millis(40), Duration::from_secs(5)));
        let task = tokio::spawn(e.serve_with(accept, 8));
        let mut c = TcpStream::connect(addr).await.unwrap();
        c.write_all(b"CONNECT 127.0.0.1:1 HTTP/1.1\r\nHost: x\r\n\r\n").await.unwrap();
        assert!(head(&mut c).await.starts_with("HTTP/1.1 403"));
        assert!(calls.load(Ordering::SeqCst) >= 4);
        assert!(!task.is_finished(), "an accept error ended the serve loop");
    }

    #[tokio::test]
    async fn connections_past_the_cap_are_closed_and_slots_come_back() {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        let (accept, _) = flaky_accept(l, 0);
        let e = Arc::new(Egress::new("", table(&[]).0).with_timeouts(Duration::from_secs(5), Duration::from_secs(30)));
        tokio::spawn(e.serve_with(accept, 2));
        let held = [TcpStream::connect(addr).await.unwrap(), TcpStream::connect(addr).await.unwrap()];
        tokio::time::sleep(Duration::from_millis(100)).await;

        let mut over = TcpStream::connect(addr).await.unwrap();
        let _ = over.write_all(b"CONNECT 127.0.0.1:1 HTTP/1.1\r\nHost: x\r\n\r\n").await;
        let mut sink = Vec::new();
        let r = tokio::time::timeout(Duration::from_secs(2), over.read_to_end(&mut sink)).await;
        assert!(r.is_ok(), "a connection past the cap was kept open");
        assert!(!String::from_utf8_lossy(&sink).starts_with("HTTP/1.1 403"), "a connection past the cap was served");

        drop(held);
        let mut served = false;
        for _ in 0..40 {
            let mut c = TcpStream::connect(addr).await.unwrap();
            let _ = c.write_all(b"CONNECT 127.0.0.1:1 HTTP/1.1\r\nHost: x\r\n\r\n").await;
            let mut sink = Vec::new();
            let _ = tokio::time::timeout(Duration::from_secs(2), c.read_to_end(&mut sink)).await;
            if String::from_utf8_lossy(&sink).starts_with("HTTP/1.1 403") {
                served = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(served, "slots were not released after the held connections closed");
    }

    /// Resolver that answers from a table and counts lookups.
    fn table(entries: &[(&str, &str)]) -> (ResolveFn, Arc<Mutex<u32>>) {
        let map: HashMap<String, Vec<IpAddr>> = entries
            .iter()
            .fold(HashMap::new(), |mut m, (h, a)| {
                m.entry(h.to_string()).or_default().push(ip(a));
                m
            });
        let calls = Arc::new(Mutex::new(0));
        let c = calls.clone();
        let f: ResolveFn = Box::new(move |h, _| {
            *c.lock().unwrap() += 1;
            let r = map.get(&h).cloned().ok_or_else(|| io::Error::other("nx"));
            Box::pin(async move { r })
        });
        (f, calls)
    }

    async fn proxy(allow: &str, resolve: ResolveFn) -> (Arc<Egress>, SocketAddr) {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        let e = Arc::new(Egress::new(allow, resolve));
        tokio::spawn(e.clone().serve(l));
        (e, addr)
    }

    async fn head(s: &mut TcpStream) -> String {
        let mut buf = Vec::new();
        while !buf.ends_with(b"\r\n\r\n") {
            let mut b = [0u8; 1];
            if s.read(&mut b).await.unwrap() == 0 {
                break;
            }
            buf.push(b[0]);
        }
        String::from_utf8_lossy(&buf).into_owned()
    }

    async fn echo_listener() -> (TcpListener, u16) {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let p = l.local_addr().unwrap().port();
        (l, p)
    }

    #[tokio::test]
    async fn connect_to_loopback_is_refused_and_never_dialled() {
        let (target, port) = echo_listener().await;
        let (e, addr) = proxy("", table(&[]).0).await;
        for host in ["127.0.0.1", "localhost", "2130706433", "[::1]"] {
            let mut c = TcpStream::connect(addr).await.unwrap();
            c.write_all(format!("CONNECT {host}:{port} HTTP/1.1\r\nHost: {host}:{port}\r\n\r\n").as_bytes()).await.unwrap();
            let h = head(&mut c).await;
            assert!(h.starts_with("HTTP/1.1 403"), "{host}: {h}");
        }
        assert_eq!(e.refused(), 4);
        let dialled = tokio::time::timeout(std::time::Duration::from_millis(200), target.accept()).await;
        assert!(dialled.is_err(), "the proxy opened a connection to a refused target");
    }

    #[tokio::test]
    async fn plain_http_is_refused_before_any_lookup_unless_allowed() {
        let (resolve, calls) = table(&[("site.test", "93.184.216.34")]);
        let (e, addr) = proxy("", resolve).await;
        let mut c = TcpStream::connect(addr).await.unwrap();
        c.write_all(b"GET http://site.test/x?token=s3cret HTTP/1.1\r\nHost: site.test\r\nConnection: close\r\n\r\n").await.unwrap();
        let h = head(&mut c).await;
        assert!(h.starts_with("HTTP/1.1 403"), "{h}");
        assert_eq!(e.refused(), 1);
        assert_eq!(*calls.lock().unwrap(), 0, "a refused plain-http request must not be resolved");
    }

    #[tokio::test]
    async fn refusal_body_names_no_address() {
        let (_e, addr) = proxy("", table(&[]).0).await;
        let mut c = TcpStream::connect(addr).await.unwrap();
        c.write_all(b"CONNECT 169.254.169.254:80 HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").await.unwrap();
        let mut all = String::new();
        c.read_to_string(&mut all).await.ok();
        assert!(all.starts_with("HTTP/1.1 403") && !all.contains("169.254"), "{all}");
    }

    #[tokio::test]
    async fn names_resolving_to_private_addresses_are_refused() {
        let (resolve, calls) = table(&[
            ("rebind.test", "10.0.0.5"),
            ("meta.test", "169.254.169.254"),
            ("mixed.test", "93.184.216.34"),
            ("mixed.test", "192.168.1.9"),
            ("mapped.test", "::ffff:127.0.0.1"),
        ]);
        let (e, addr) = proxy("", resolve).await;
        for host in ["rebind.test", "meta.test", "mixed.test", "mapped.test"] {
            let mut c = TcpStream::connect(addr).await.unwrap();
            c.write_all(format!("CONNECT {host}:443 HTTP/1.1\r\nHost: {host}:443\r\n\r\n").as_bytes()).await.unwrap();
            assert!(head(&mut c).await.starts_with("HTTP/1.1 403"), "{host}");
        }
        assert_eq!(e.refused(), 4);
        assert_eq!(*calls.lock().unwrap(), 4, "one lookup per request");
    }

    #[tokio::test]
    async fn allow_listed_name_is_tunnelled_end_to_end_with_one_lookup() {
        let (target, port) = echo_listener().await;
        tokio::spawn(async move {
            let (mut s, _) = target.accept().await.unwrap();
            let mut b = [0u8; 5];
            s.read_exact(&mut b).await.unwrap();
            s.write_all(&b).await.unwrap();
        });
        let (resolve, calls) = table(&[("fixture.test", "127.0.0.1")]);
        let (e, addr) = proxy(&format!("fixture.test:{port}"), resolve).await;
        let mut c = TcpStream::connect(addr).await.unwrap();
        c.write_all(format!("CONNECT fixture.test:{port} HTTP/1.1\r\nHost: fixture.test:{port}\r\n\r\n").as_bytes()).await.unwrap();
        assert!(head(&mut c).await.starts_with("HTTP/1.1 200"));
        c.write_all(b"hello").await.unwrap();
        let mut b = [0u8; 5];
        c.read_exact(&mut b).await.unwrap();
        assert_eq!(&b, b"hello");
        assert_eq!(e.refused(), 0);
        assert_eq!(*calls.lock().unwrap(), 1);
    }

    #[tokio::test]
    async fn allow_list_is_exact_on_name_and_port() {
        let (resolve, _) = table(&[("fixture.test", "127.0.0.1"), ("other.test", "127.0.0.1"), ("sub.fixture.test", "127.0.0.1")]);
        let (e, addr) = proxy("fixture.test:8080", resolve).await;
        for target in ["fixture.test:9999", "other.test:8080", "sub.fixture.test:8080"] {
            let mut c = TcpStream::connect(addr).await.unwrap();
            c.write_all(format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n\r\n").as_bytes()).await.unwrap();
            assert!(head(&mut c).await.starts_with("HTTP/1.1 403"), "{target}");
        }
        assert_eq!(e.refused(), 3);
    }

    #[tokio::test]
    async fn plain_http_is_rewritten_and_websocket_upgrade_is_spliced() {
        let (target, port) = echo_listener().await;
        tokio::spawn(async move {
            loop {
                let (mut s, _) = target.accept().await.unwrap();
                tokio::spawn(async move {
                    let h = head(&mut s).await;
                    if h.starts_with("GET /ws ") {
                        assert!(h.contains(&format!("host: fixture.test:{}", s.local_addr().unwrap().port())) || h.to_lowercase().contains("host: fixture.test"), "{h}");
                        s.write_all(b"HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\n").await.unwrap();
                        let mut b = [0u8; 4];
                        s.read_exact(&mut b).await.unwrap();
                        s.write_all(&b).await.unwrap();
                    } else {
                        assert!(h.starts_with("GET /x?y=1 HTTP/1.1"), "{h}");
                        assert!(!h.to_lowercase().contains("proxy-connection"), "{h}");
                        s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok").await.unwrap();
                    }
                });
            }
        });
        let (resolve, _) = table(&[("fixture.test", "127.0.0.1")]);
        let (_e, addr) = proxy("fixture.test", resolve).await;

        let mut c = TcpStream::connect(addr).await.unwrap();
        c.write_all(format!("GET http://fixture.test:{port}/x?y=1 HTTP/1.1\r\nHost: fixture.test:{port}\r\nProxy-Connection: keep-alive\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
        let mut all = String::new();
        c.read_to_string(&mut all).await.unwrap();
        assert!(all.starts_with("HTTP/1.1 200") && all.ends_with("ok"), "{all}");

        let mut c = TcpStream::connect(addr).await.unwrap();
        c.write_all(format!("GET http://fixture.test:{port}/ws HTTP/1.1\r\nHost: fixture.test:{port}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\n").as_bytes()).await.unwrap();
        assert!(head(&mut c).await.starts_with("HTTP/1.1 101"));
        c.write_all(b"ping").await.unwrap();
        let mut b = [0u8; 4];
        c.read_exact(&mut b).await.unwrap();
        assert_eq!(&b, b"ping");
    }

    #[tokio::test]
    async fn plain_http_to_a_private_name_is_refused() {
        let (resolve, _) = table(&[("intranet.test", "10.0.0.1")]);
        let (e, addr) = proxy("", resolve).await;
        let mut c = TcpStream::connect(addr).await.unwrap();
        c.write_all(b"GET http://intranet.test/ HTTP/1.1\r\nHost: intranet.test\r\n\r\n").await.unwrap();
        assert!(head(&mut c).await.starts_with("HTTP/1.1 403"));
        assert_eq!(e.refused(), 1);
    }
}
