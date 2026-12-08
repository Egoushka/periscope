mod egress;
mod engine;
mod proxy;
mod stats;
mod supervisor;

use bytes::Bytes;
use http_body_util::Full;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use std::path::Path;
use std::process::Command;
use std::time::Duration;
use tokio::net::{TcpListener, TcpStream};
use tokio::signal::unix::{signal, SignalKind};
use tokio::sync::watch;

fn json(code: StatusCode, body: String) -> Response<Full<Bytes>> {
    let mut r = Response::new(Full::new(Bytes::from(body)));
    *r.status_mut() = code;
    r.headers_mut().insert("content-type", "application/json".parse().unwrap());
    r
}

async fn control(
    req: Request<hyper::body::Incoming>,
    pid: watch::Receiver<Option<u32>>,
    token: std::sync::Arc<Option<String>>,
    egress: Option<std::sync::Arc<egress::Egress>>,
) -> Result<Response<Full<Bytes>>, hyper::Error> {
    Ok(match (req.method(), req.uri().path()) {
        (&Method::GET, "/stats") if !proxy::authorized(req.headers(), token.as_deref()) => {
            json(StatusCode::UNAUTHORIZED, r#"{"error":"missing or wrong token"}"#.into())
        }
        (&Method::GET, "/stats") => {
            let rss = pid.borrow().map(|p| stats::tree_rss(Path::new("/proc"), p)).unwrap_or(0);
            let limit = stats::cgroup_limit().map(|l| l.to_string()).unwrap_or("null".into());
            let refused = egress.as_ref().map(|e| e.refused()).unwrap_or(0);
            let on = egress.is_some();
            json(StatusCode::OK, format!(r#"{{"rssBytes":{rss},"limitBytes":{limit},"egress":{on},"egressRefused":{refused}}}"#))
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

async fn serve<F, Fut>(addr: &str, handler: F) -> std::io::Result<()>
where
    F: Fn(Request<hyper::body::Incoming>) -> Fut + Clone + Send + 'static,
    Fut: std::future::Future<Output = Result<Response<Full<Bytes>>, hyper::Error>> + Send + 'static,
{
    let listener = TcpListener::bind(addr).await?;
    loop {
        let (sock, _) = listener.accept().await?;
        let h = handler.clone();
        tokio::spawn(async move {
            let _ = hyper::server::conn::http1::Builder::new()
                .serve_connection(TokioIo::new(sock), service_fn(h))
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
            let e = std::sync::Arc::new(egress::Egress::from_env(std::env::var("PERISCOPE_EGRESS_ALLOW").ok().as_deref()));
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
    tokio::spawn(async move {
        let r = serve("0.0.0.0:9223", move |req| control(req, p.clone(), ctl_token.clone(), egress.clone())).await;
        eprintln!("control server stopped: {r:?}");
        std::process::exit(1);
    });
    tokio::spawn(async move {
        let allowed = std::sync::Arc::new(proxy::allowed_hosts());
        let r = serve("0.0.0.0:9222", move |req| proxy::handle(req, engine::ENGINE_PORT, allowed.clone(), token.clone(), clients.clone())).await;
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
    if let Err(e) = supervisor::run(make, pid_tx, sd_rx, restart_rx, Duration::from_millis(500)).await {
        eprintln!("supervisor: {e}");
        std::process::exit(1);
    }
}
