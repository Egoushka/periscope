mod egress;
mod engine;
mod lease;
mod proxy;
mod stats;

use bytes::Bytes;
use http_body_util::combinators::BoxBody;
use http_body_util::{BodyExt, Full, Limited};
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use std::path::Path;
use std::process::Command;
use std::time::Duration;
use tokio::net::{TcpListener, TcpStream};
use tokio::signal::unix::{signal, SignalKind};
use tokio::sync::watch;

type Answer = BoxBody<Bytes, hyper::Error>;

/// Far above any real set of rules; a body past it is refused.
const MAX_RULES_BYTES: usize = 256 * 1024;

fn json(code: StatusCode, body: String) -> Response<Answer> {
    let mut r = Response::new(Full::new(Bytes::from(body)).map_err(|n| match n {}).boxed());
    *r.status_mut() = code;
    r.headers_mut().insert("content-type", "application/json".parse().unwrap());
    r
}

async fn control(
    req: Request<hyper::body::Incoming>,
    pid: watch::Receiver<Option<u32>>,
    token: std::sync::Arc<Option<String>>,
    egress: Option<std::sync::Arc<egress::Egress>>,
    leases: std::sync::Arc<lease::Leases>,
) -> Result<Response<Answer>, hyper::Error> {
    let path = req.uri().path().to_string();
    Ok(match (req.method(), path.as_str()) {
        (_, p) if p != "/healthz" && !proxy::authorized(req.headers(), token.as_deref()) => {
            json(StatusCode::UNAUTHORIZED, r#"{"error":"missing or wrong token"}"#.into())
        }
        // A page never gets here: the exit proxy refuses this machine's addresses. The Origin rule covers a
        // browser elsewhere on the network when no token is set.
        (_, "/session") if req.headers().contains_key(hyper::header::ORIGIN) => json(StatusCode::FORBIDDEN, r#"{"error":"not for pages"}"#.into()),
        (&Method::POST, "/session") => {
            let rules = match Limited::new(req.into_body(), MAX_RULES_BYTES).collect().await {
                Ok(b) => String::from_utf8(b.to_bytes().to_vec()).ok(),
                Err(_) => None,
            };
            let Some(rules) = rules else { return Ok(json(StatusCode::BAD_REQUEST, r#"{"error":"the rules cannot be read"}"#.into())) };
            match leases.open(&rules).await {
                Ok(b) => Response::new(b.boxed()),
                Err(egress::Refused::Request(why)) => json(StatusCode::BAD_REQUEST, format!(r#"{{"error":"{why}"}}"#)),
                Err(egress::Refused::Failed) => json(StatusCode::SERVICE_UNAVAILABLE, r#"{"error":"no exit proxy could be started"}"#.into()),
            }
        }
        (&Method::GET, p) if p.starts_with("/quarantine/") => {
            let mut parts = p["/quarantine/".len()..].splitn(2, '/');
            match leases.file(parts.next().unwrap_or(""), parts.next().unwrap_or("")) {
                Some((len, body)) => {
                    let mut r = Response::new(body.boxed());
                    r.headers_mut().insert("content-length", len.into());
                    r.headers_mut().insert("content-type", "application/octet-stream".parse().unwrap());
                    r
                }
                None => json(StatusCode::NOT_FOUND, r#"{"error":"not found"}"#.into()),
            }
        }
        (&Method::GET, "/stats") => {
            let rss = pid.borrow().map(|p| stats::tree_rss(Path::new("/proc"), p)).unwrap_or(0);
            let used = stats::cgroup_used(Path::new("/sys/fs/cgroup")).map(|u| u.to_string()).unwrap_or("null".into());
            let limit = stats::cgroup_limit().map(|l| l.to_string()).unwrap_or("null".into());
            let refused = egress.as_ref().map(|e| e.refused()).unwrap_or(0);
            let on = egress.is_some();
            json(StatusCode::OK, format!(r#"{{"rssBytes":{rss},"usedBytes":{used},"limitBytes":{limit},"egress":{on},"egressRefused":{refused}}}"#))
        }
        (&Method::GET, "/healthz") => {
            let up = pid.borrow().is_some() && TcpStream::connect(("127.0.0.1", engine::ENGINE_PORT)).await.is_ok();
            if up {
                json(StatusCode::OK, r#"{"ok":true}"#.into())
            } else {
                json(StatusCode::SERVICE_UNAVAILABLE, r#"{"ok":false}"#.into())
            }
        }
        _ => json(StatusCode::NOT_FOUND, r#"{"error":"not found"}"#.into()),
    })
}

async fn serve<F, Fut, B>(addr: &str, handler: F) -> std::io::Result<()>
where
    F: Fn(Request<hyper::body::Incoming>, Option<std::net::IpAddr>) -> Fut + Clone + Send + 'static,
    Fut: std::future::Future<Output = Result<Response<B>, hyper::Error>> + Send + 'static,
    B: hyper::body::Body<Data = Bytes, Error: Into<Box<dyn std::error::Error + Send + Sync>>> + Send + 'static,
{
    serve_on(TcpListener::bind(addr).await?, handler).await
}

async fn serve_on<F, Fut, B>(listener: TcpListener, handler: F) -> std::io::Result<()>
where
    F: Fn(Request<hyper::body::Incoming>, Option<std::net::IpAddr>) -> Fut + Clone + Send + 'static,
    Fut: std::future::Future<Output = Result<Response<B>, hyper::Error>> + Send + 'static,
    B: hyper::body::Body<Data = Bytes, Error: Into<Box<dyn std::error::Error + Send + Sync>>> + Send + 'static,
{
    loop {
        let (sock, _) = listener.accept().await?;
        let h = handler.clone();
        // The address the client dialled: the one IP-literal `Host` the proxy may answer to on this connection.
        let local = sock.local_addr().ok().map(|a| a.ip().to_canonical());
        tokio::spawn(async move {
            let _ = hyper::server::conn::http1::Builder::new()
                .serve_connection(TokioIo::new(sock), service_fn(move |req| h(req, local)))
                .with_upgrades()
                .await;
        });
    }
}

#[tokio::main]
async fn main() {
    let token = match proxy::token_config(
        std::env::var("PERISCOPE_ENGINE_TOKEN").ok().as_deref(),
        std::env::var("PERISCOPE_ENGINE_INSECURE").ok().as_deref(),
    ) {
        Ok(t) => std::sync::Arc::new(t),
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    };
    let engine_name = std::env::var("ENGINE").unwrap_or_default();
    // The image sets one <ENGINE>_BIN per engine; ENGINE_BIN overrides for ad-hoc runs.
    let bin = std::env::var("ENGINE_BIN")
        .ok()
        .or_else(|| std::env::var(format!("{}_BIN", engine_name.to_uppercase())).ok());
    let scratch = std::env::temp_dir().join("periscope-engined");
    let egress_port = match egress::port_from_env(
        std::env::var("PERISCOPE_EGRESS").ok().as_deref(),
        std::env::var("PERISCOPE_EGRESS_PORT").ok().as_deref(),
        std::env::var("PERISCOPE_ENGINE_INSECURE").ok().as_deref(),
    ) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    };
    let egress_allow = std::env::var("PERISCOPE_EGRESS_ALLOW").unwrap_or_default();
    if egress_port.is_some() {
        if let Some(w) = periscope_net::rules::Exemptions::unread_warning("PERISCOPE_EGRESS_ALLOW", &egress_allow) {
            eprintln!("warning: {w}");
        }
    }
    let launch = match engine::launch(&engine_name, bin.as_deref(), &scratch, egress_port) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    };

    // Bound before the engine starts, so a browser never runs with its proxy missing.
    let egress = match egress_port {
        Some(port) => {
            let listener = match TcpListener::bind(("127.0.0.1", port)).await {
                Ok(l) => l,
                Err(e) => {
                    eprintln!("exit proxy cannot listen on 127.0.0.1:{port}: {e}");
                    std::process::exit(1);
                }
            };
            let e = std::sync::Arc::new(egress::Egress::from_env(Some(&egress_allow)));
            let serving = e.clone();
            tokio::spawn(async move {
                let r = serving.serve(listener).await;
                eprintln!("exit proxy stopped: {r:?}");
                std::process::exit(1);
            });
            Some(e)
        }
        None => None,
    };

    let (pid_tx, pid_rx) = watch::channel(None);
    let (sd_tx, sd_rx) = watch::channel(false);
    let (restart_tx, restart_rx) = tokio::sync::mpsc::unbounded_channel();
    let clients = engine::restart_after_client_loss(&engine_name)
        .then(|| std::sync::Arc::new(proxy::ClientWatch::new(pid_rx.clone(), restart_tx)));

    let p = pid_rx;
    let ctl_token = token.clone();
    let leases = std::sync::Arc::new(lease::Leases::new(egress.clone(), scratch.join("quarantine")));
    tokio::spawn(async move {
        let r = serve("0.0.0.0:9223", move |req, _| control(req, p.clone(), ctl_token.clone(), egress.clone(), leases.clone())).await;
        eprintln!("control server stopped: {r:?}");
        std::process::exit(1);
    });
    tokio::spawn(async move {
        let allowed = std::sync::Arc::new(proxy::allowed_hosts());
        let r = serve("0.0.0.0:9222", move |req, local| {
            // With no token the Host rule is the only gate, so it stays names-only: a page in another browser on
            // the network can send a blind GET to this address, and its Host would be the address it dialled.
            let local = local.filter(|_| token.is_some());
            proxy::handle(req, local, engine::ENGINE_PORT, allowed.clone(), token.clone(), clients.clone())
        }).await;
        eprintln!("proxy stopped: {r:?}");
        std::process::exit(1);
    });

    tokio::spawn(async move {
        let mut term = signal(SignalKind::terminate()).unwrap();
        let mut int = signal(SignalKind::interrupt()).unwrap();
        tokio::select! { _ = term.recv() => {}, _ = int.recv() => {} }
        let _ = sd_tx.send(true);
    });

    let make = move || {
        // Fresh profile per start so a crash loop cannot inherit a corrupt one.
        if let Some(dir) = &launch.profile_dir {
            let _ = std::fs::remove_dir_all(dir);
            std::fs::create_dir_all(dir)?;
            if let Some(js) = &launch.user_js {
                std::fs::write(Path::new(dir).join("user.js"), js)?;
            }
        }
        let mut c = Command::new(&launch.program);
        c.args(&launch.args).envs(launch.env.iter().map(|(k, v)| (k, v)));
        Ok(c)
    };
    if let Err(e) = periscope_engines::supervisor::run(make, pid_tx, sd_rx, restart_rx, Duration::from_millis(500), periscope_engines::supervisor::Reap::Any).await {
        eprintln!("supervisor: {e}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    async fn get(addr: &str, host: &str) -> String {
        let mut s = TcpStream::connect(addr).await.unwrap();
        s.write_all(format!("GET /json/version HTTP/1.1\r\nHost: {host}\r\nAuthorization: Bearer t\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).await.unwrap();
        out
    }

    /// A browser elsewhere on the network can send this request when no token is set, and it names its page.
    #[tokio::test]
    async fn a_page_opens_no_session() {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let e = std::sync::Arc::new(egress::Egress::new("", Box::new(|_, _| Box::pin(async { Ok(vec![]) }))));
        let leases = std::sync::Arc::new(lease::Leases::new(Some(e), dir.path().join("q")));
        let pid = watch::channel(None).1;
        tokio::spawn(serve_on(l, move |req, _| control(req, pid.clone(), Default::default(), None, leases.clone())));
        for (origin, want) in [("Origin: https://evil.test\r\n", "403"), ("Origin: null\r\n", "403"), ("", "200")] {
            let mut s = TcpStream::connect(addr).await.unwrap();
            s.write_all(format!("POST /session HTTP/1.1\r\nHost: x\r\n{origin}Content-Length: 0\r\n\r\n").as_bytes()).await.unwrap();
            let mut b = [0u8; 256];
            let n = s.read(&mut b).await.unwrap();
            let got = String::from_utf8_lossy(&b[..n]);
            assert!(got.starts_with(&format!("HTTP/1.1 {want}")), "{origin:?}: {got}");
        }
    }

    /// Issue 24, through real sockets: the control plane dials the engine container by address and sends that
    /// address as Host. Every 127.x address is this machine, so 127.0.0.2 stands in for the container address
    /// (it is not in the allowed names).
    #[tokio::test]
    async fn a_client_that_dials_the_address_is_served_and_a_foreign_address_is_not() {
        let engine = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let engine_port = engine.local_addr().unwrap().port();
        tokio::spawn(serve_on(engine, |_req, _| async { Ok(Response::new(Full::new(Bytes::from_static(b"{\"Browser\":\"fake\"}")))) }));
        let front = TcpListener::bind("0.0.0.0:0").await.unwrap();
        let port = front.local_addr().unwrap().port();
        let allowed = std::sync::Arc::new(vec!["localhost".to_string(), "127.0.0.1".to_string()]);
        let token = std::sync::Arc::new(Some("t".to_string()));
        tokio::spawn(serve_on(front, move |req, local| proxy::handle(req, local, engine_port, allowed.clone(), token.clone(), None)));

        let dialled = format!("127.0.0.2:{port}");
        let ok = get(&dialled, &dialled).await;
        assert!(ok.starts_with("HTTP/1.1 200"), "{ok}");
        assert!(ok.contains("fake"), "{ok}");
        let foreign = get(&dialled, &format!("127.0.0.3:{port}")).await;
        assert!(foreign.starts_with("HTTP/1.1 403"), "{foreign}");
        let rebound = get(&dialled, &format!("evil.test:{port}")).await;
        assert!(rebound.starts_with("HTTP/1.1 403"), "{rebound}");
    }
}
