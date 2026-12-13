use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::header::{HeaderValue, AUTHORIZATION, CONTENT_LENGTH, HOST, UPGRADE};
use hyper::{HeaderMap, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, watch};

type Body = Full<Bytes>;

/// Chromium rejects non-IP, non-localhost Host headers on /json, and puts the Host it
/// saw into the URLs it returns; point those URLs back at the Host the client used.
pub fn rewrite_urls(body: &str, upstream: &str, client_host: &str) -> String {
    let ip = upstream.replace("localhost", "127.0.0.1");
    body.replace(upstream, client_host).replace(&ip, client_host)
}

fn is_discovery(path: &str) -> bool {
    path == "/json" || path.starts_with("/json/")
}

fn is_upgrade(h: &hyper::HeaderMap) -> bool {
    h.get(UPGRADE).is_some()
}

fn status(code: StatusCode, msg: &str) -> Response<Body> {
    let mut r = Response::new(Full::new(Bytes::from(msg.to_string())));
    *r.status_mut() = code;
    r
}

/// Host names this proxy answers to: the engine's service name, loopback, the container's own name, plus `ENGINE_ALLOWED_HOSTS`.
pub fn allowed_hosts() -> Vec<String> {
    let mut v = vec!["localhost".to_string(), "127.0.0.1".to_string(), "[::1]".to_string()];
    for k in ["ENGINE", "HOSTNAME"] {
        if let Ok(x) = std::env::var(k) {
            v.push(x.to_ascii_lowercase());
        }
    }
    if let Ok(x) = std::env::var("ENGINE_ALLOWED_HOSTS") {
        v.extend(x.split(',').map(|h| h.trim().to_ascii_lowercase()).filter(|h| !h.is_empty()));
    }
    v
}

/// Why a request must not reach the debugging port, if it must not.
/// A page inside the engine is the attacker here: a browser always sends `Origin` on a WebSocket, and a
/// DNS-rebinding page arrives with its own host name in `Host`. The control plane sends neither: it pins the
/// engine's name to an address and sends that address as `Host` (Chromium's own port takes nothing else), so an
/// IP literal is answered when it is the very address this connection was accepted on (`local`). A rebinding
/// page cannot produce that: its `Host` is a name. Any other IP literal is as unknown as any other name.
pub fn refusal(headers: &HeaderMap, allowed: &[String], local: Option<std::net::IpAddr>) -> Option<&'static str> {
    if headers.contains_key(hyper::header::ORIGIN) {
        return Some("requests from a web page are refused");
    }
    let host = headers.get(HOST).and_then(|h| h.to_str().ok()).unwrap_or("").to_ascii_lowercase();
    let name = match host.rfind(':') {
        Some(i) if !host.ends_with(']') => &host[..i],
        _ => host.as_str(),
    };
    if allowed.iter().any(|a| a == name) {
        return None;
    }
    let literal = name.trim_start_matches('[').trim_end_matches(']').parse::<std::net::IpAddr>().ok().map(|ip| ip.to_canonical());
    match (literal, local) {
        (Some(ip), Some(l)) if ip == l.to_canonical() => None,
        (Some(_), _) => Some("host address is not this engine's"),
        _ => Some("unknown host name"),
    }
}

/// Constant-time equality: the comparison time does not depend on where the inputs first differ.
pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    let mut d = (a.len() ^ b.len()) as u64;
    for i in 0..a.len().max(b.len()) {
        d |= (a.get(i).copied().unwrap_or(0) ^ b.get(i).copied().unwrap_or(0)) as u64;
    }
    d == 0
}

/// True when no token is required or the request carries `Authorization: Bearer <token>`.
pub fn authorized(headers: &HeaderMap, token: Option<&str>) -> bool {
    let Some(t) = token else { return true };
    let got = headers.get(AUTHORIZATION).map(|v| v.as_bytes()).unwrap_or(b"");
    match got.strip_prefix(b"Bearer ") {
        Some(g) => ct_eq(g, t.as_bytes()),
        None => false,
    }
}

/// Startup decision: the token to enforce, or why the proxy must not start. Fails closed.
pub fn token_config(token: Option<&str>, insecure: Option<&str>) -> Result<Option<String>, &'static str> {
    match token.filter(|t| !t.is_empty()) {
        Some(t) => Ok(Some(t.to_string())),
        None if insecure == Some("1") => Ok(None),
        None => Err("PERISCOPE_ENGINE_TOKEN is not set: refusing to expose the debugging port without authentication (set it, or PERISCOPE_ENGINE_INSECURE=1 for local use)"),
    }
}

/// Notices when the last proxied client connection ends and asks the supervisor to restart the engine
/// run that served it. Only built for engines that stay locked after a client vanishes (see
/// `engine::restart_after_client_loss`).
pub struct ClientWatch {
    pid: watch::Receiver<Option<u32>>,
    restart: mpsc::UnboundedSender<u32>,
    open: AtomicUsize,
}

impl ClientWatch {
    pub fn new(pid: watch::Receiver<Option<u32>>, restart: mpsc::UnboundedSender<u32>) -> Self {
        Self { pid, restart, open: AtomicUsize::new(0) }
    }

    pub fn current_pid(&self) -> Option<u32> {
        *self.pid.borrow()
    }

    /// Counts one live client connection that was served by engine run `pid`.
    pub fn open(self: &std::sync::Arc<Self>, pid: Option<u32>) -> OpenClient {
        self.open.fetch_add(1, Ordering::SeqCst);
        OpenClient { watch: self.clone(), pid }
    }
}

/// Dropped when the client connection ends, however it ends.
pub struct OpenClient {
    watch: std::sync::Arc<ClientWatch>,
    pid: Option<u32>,
}

impl Drop for OpenClient {
    fn drop(&mut self) {
        // Only the last connection triggers it: a second client that is refused while another holds the
        // session must not take the engine away from the one that is working.
        let last = self.watch.open.fetch_sub(1, Ordering::SeqCst) == 1;
        if let (true, Some(pid)) = (last, self.pid) {
            let _ = self.watch.restart.send(pid);
        }
    }
}

pub async fn handle(
    mut req: Request<Incoming>,
    local: Option<std::net::IpAddr>,
    upstream_port: u16,
    allowed: std::sync::Arc<Vec<String>>,
    token: std::sync::Arc<Option<String>>,
    clients: Option<std::sync::Arc<ClientWatch>>,
) -> Result<Response<Body>, hyper::Error> {
    if let Some(why) = refusal(req.headers(), &allowed, local) {
        return Ok(status(StatusCode::FORBIDDEN, why));
    }
    if !authorized(req.headers(), token.as_deref()) {
        return Ok(status(StatusCode::UNAUTHORIZED, "missing or wrong token"));
    }
    let client_host = req
        .headers()
        .get(HOST)
        .and_then(|h| h.to_str().ok())
        .unwrap_or("localhost")
        .to_string();
    let upstream_host = format!("localhost:{upstream_port}");
    let stream = match TcpStream::connect(("127.0.0.1", upstream_port)).await {
        Ok(s) => s,
        Err(e) => return Ok(status(StatusCode::BAD_GATEWAY, &format!("engine not reachable: {e}"))),
    };
    let (mut sender, conn) = match hyper::client::conn::http1::handshake(TokioIo::new(stream)).await {
        Ok(x) => x,
        Err(e) => return Ok(status(StatusCode::BAD_GATEWAY, &e.to_string())),
    };
    tokio::spawn(async move {
        let _ = conn.with_upgrades().await;
    });

    let served_by = clients.as_ref().and_then(|c| c.current_pid());
    let upgrade = is_upgrade(req.headers());
    let discovery = is_discovery(req.uri().path());
    let client_upgrade = upgrade.then(|| hyper::upgrade::on(&mut req));

    let (mut parts, body) = req.into_parts();
    parts.headers.insert(HOST, HeaderValue::from_str(&upstream_host).unwrap());
    parts.headers.remove(AUTHORIZATION);
    if discovery {
        parts.headers.remove(hyper::header::ACCEPT_ENCODING);
    }
    let mut out = match sender.send_request(Request::from_parts(parts, body)).await {
        Ok(r) => r,
        Err(e) => return Ok(status(StatusCode::BAD_GATEWAY, &e.to_string())),
    };

    if upgrade && out.status() == StatusCode::SWITCHING_PROTOCOLS {
        let engine_upgrade = hyper::upgrade::on(&mut out);
        let (parts, _) = out.into_parts();
        tokio::spawn(async move {
            if let (Ok(c), Ok(e)) = (client_upgrade.unwrap().await, engine_upgrade.await) {
                let _open = clients.as_ref().map(|w| w.open(served_by));
                let (mut c, mut e) = (TokioIo::new(c), TokioIo::new(e));
                let _ = tokio::io::copy_bidirectional(&mut c, &mut e).await;
            }
        });
        let mut resp = Response::from_parts(parts, Full::new(Bytes::new()));
        resp.headers_mut().remove(CONTENT_LENGTH);
        return Ok(resp);
    }

    let (mut parts, body) = out.into_parts();
    let bytes = body.collect().await?.to_bytes();
    let bytes = match (discovery, std::str::from_utf8(&bytes)) {
        (true, Ok(text)) => Bytes::from(rewrite_urls(text, &upstream_host, &client_host)),
        _ => bytes,
    };
    parts.headers.remove(CONTENT_LENGTH);
    Ok(Response::from_parts(parts, Full::new(bytes)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut m = HeaderMap::new();
        for (k, v) in pairs {
            m.insert(hyper::header::HeaderName::from_bytes(k.as_bytes()).unwrap(), HeaderValue::from_str(v).unwrap());
        }
        m
    }

    #[test]
    fn pages_and_rebound_names_are_refused() {
        let allowed = vec!["chromium".to_string(), "127.0.0.1".to_string(), "[::1]".to_string()];
        assert!(refusal(&h(&[("host", "chromium:9222")]), &allowed, None).is_none());
        assert!(refusal(&h(&[("host", "127.0.0.1:9222")]), &allowed, None).is_none());
        assert!(refusal(&h(&[("host", "[::1]:9222")]), &allowed, None).is_none());
        assert!(refusal(&h(&[("host", "chromium:9222"), ("origin", "https://evil.test")]), &allowed, None).is_some());
        assert!(refusal(&h(&[("host", "evil.test:9222")]), &allowed, None).is_some());
        assert!(refusal(&h(&[]), &allowed, None).is_some());
    }

    /// The control plane dials the engine by address and sends that address as Host (issue 24): it must pass, and
    /// only for the address the connection came in on.
    #[test]
    fn answers_to_its_own_address_and_to_no_other() {
        let allowed = vec!["chromium".to_string(), "127.0.0.1".to_string(), "[::1]".to_string()];
        let me: std::net::IpAddr = "10.220.89.2".parse().unwrap();
        assert!(refusal(&h(&[("host", "10.220.89.2:9222")]), &allowed, Some(me)).is_none());
        assert!(refusal(&h(&[("host", "10.220.89.2")]), &allowed, Some(me)).is_none());
        assert_eq!(refusal(&h(&[("host", "10.220.89.3:9222")]), &allowed, Some(me)), Some("host address is not this engine's"));
        assert_eq!(refusal(&h(&[("host", "10.220.89.2:9222")]), &allowed, None), Some("host address is not this engine's"));
        assert!(refusal(&h(&[("host", "10.220.89.2:9222"), ("origin", "http://10.220.89.2:9222")]), &allowed, Some(me)).is_some());
        assert_eq!(refusal(&h(&[("host", "evil.test:9222")]), &allowed, Some(me)), Some("unknown host name"));
        let v6: std::net::IpAddr = "fd00::2".parse().unwrap();
        assert!(refusal(&h(&[("host", "[fd00::2]:9222")]), &allowed, Some(v6)).is_none());
        assert!(refusal(&h(&[("host", "[fd00::3]:9222")]), &allowed, Some(v6)).is_some());
        let mapped: std::net::IpAddr = "::ffff:10.220.89.2".parse().unwrap();
        assert!(refusal(&h(&[("host", "10.220.89.2:9222")]), &allowed, Some(mapped)).is_none());
    }

    #[test]
    fn token_checks() {
        assert!(authorized(&h(&[]), None));
        assert!(!authorized(&h(&[]), Some("s3")));
        assert!(!authorized(&h(&[("authorization", "Bearer wrong")]), Some("s3")));
        assert!(!authorized(&h(&[("authorization", "s3")]), Some("s3")));
        assert!(!authorized(&h(&[("authorization", "Bearer s3x")]), Some("s3")));
        assert!(authorized(&h(&[("authorization", "Bearer s3")]), Some("s3")));
        assert!(ct_eq(b"", b"") && !ct_eq(b"a", b"") && !ct_eq(b"ab", b"ac"));
    }

    #[test]
    fn unset_token_fails_closed() {
        assert!(token_config(None, None).is_err());
        assert!(token_config(Some(""), Some("0")).is_err());
        assert_eq!(token_config(None, Some("1")), Ok(None));
        assert_eq!(token_config(Some("t"), None), Ok(Some("t".into())));
    }

    #[test]
    fn rewrites_both_spellings() {
        let body = r#"{"webSocketDebuggerUrl":"ws://localhost:9224/devtools/browser/x","u":"ws://127.0.0.1:9224/y","f":"/devtools/inspector.html?ws=localhost:9224/devtools/page/1"}"#;
        let out = rewrite_urls(body, "localhost:9224", "chromium:9222");
        assert!(out.contains("ws://chromium:9222/devtools/browser/x"));
        assert!(out.contains("ws://chromium:9222/y"));
        assert!(out.contains("ws=chromium:9222/devtools/page/1"));
        assert!(!out.contains("9224"));
    }

    #[tokio::test]
    async fn last_client_leaving_asks_for_a_restart_of_the_run_that_served_it() {
        let (_pid_tx, pid_rx) = watch::channel(Some(7));
        let (tx, mut rx) = mpsc::unbounded_channel();
        let w = std::sync::Arc::new(ClientWatch::new(pid_rx, tx));
        let a = w.open(w.current_pid());
        let b = w.open(w.current_pid());
        drop(b);
        assert!(rx.try_recv().is_err(), "another client is still connected");
        drop(a);
        assert_eq!(rx.try_recv(), Ok(7));
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn a_connection_that_never_saw_a_running_engine_asks_for_nothing() {
        let (_pid_tx, pid_rx) = watch::channel(None);
        let (tx, mut rx) = mpsc::unbounded_channel();
        let w = std::sync::Arc::new(ClientWatch::new(pid_rx, tx));
        drop(w.open(w.current_pid()));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn discovery_paths() {
        assert!(is_discovery("/json"));
        assert!(is_discovery("/json/version"));
        assert!(!is_discovery("/jsonp"));
        assert!(!is_discovery("/devtools/browser/x"));
    }
}
