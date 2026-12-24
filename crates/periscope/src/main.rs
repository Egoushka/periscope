use std::path::PathBuf;
use std::sync::Arc;

use periscope::adapter::DriverConnector;
use periscope::auth::Auth;
use periscope::manager::Manager;
use periscope::profiles::ProfileStore;
use periscope::registry::{CostBook, Registry};
use periscope::routes::{AppState, router};

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty())
}

/// `periscope --healthcheck`: GET our own /healthz over plain TCP and exit 0 or 1 (the image has no curl).
fn healthcheck(listen: &str) -> bool {
    use std::io::{Read, Write};
    let port = listen.rsplit(':').next().unwrap_or("8080");
    let Ok(mut s) = std::net::TcpStream::connect(format!("127.0.0.1:{port}")) else {
        return false;
    };
    let t = Some(std::time::Duration::from_secs(3));
    let _ = (s.set_read_timeout(t), s.set_write_timeout(t));
    if s.write_all(b"GET /healthz HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .is_err()
    {
        return false;
    }
    let mut out = String::new();
    let _ = s.read_to_string(&mut out);
    out.starts_with("HTTP/1.1 200")
}

#[tokio::main]
async fn main() {
    if std::env::args().any(|a| a == "--healthcheck") {
        let listen = env("PERISCOPE_LISTEN").unwrap_or_else(|| "0.0.0.0:8080".into());
        std::process::exit(if healthcheck(&listen) { 0 } else { 1 });
    }
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();
    if let Some(w) = periscope::netpolicy::NetGuard::env_warning() {
        tracing::warn!("{w}");
    }
    let data_dir = PathBuf::from(env("PERISCOPE_DATA_DIR").unwrap_or_else(|| "/data".into()));
    let listen = env("PERISCOPE_LISTEN").unwrap_or_else(|| "0.0.0.0:8080".into());
    let wwwroot = PathBuf::from(env("PERISCOPE_WWWROOT").unwrap_or_else(|| "./wwwroot".into()));
    let registry = Arc::new(Registry::from_env());
    let profiles = ProfileStore::new(&data_dir, env("PERISCOPE_PROFILE_KEY").as_deref());
    let manager = Manager::new(
        registry.clone(),
        Arc::new(DriverConnector::new(registry)),
        profiles,
        CostBook::load(&data_dir),
        data_dir.clone(),
    )
    .with_notify(env("PERISCOPE_NOTIFY_URL"), env("PERISCOPE_PUBLIC_URL"))
    .with_limits(periscope::manager::Limits::from_env());
    let manager = Arc::new(manager);
    manager.spawn_sweeper();
    let state = AppState {
        manager,
        auth: Arc::new(Auth::from_env().with_data_dir(&data_dir)),
        wwwroot,
    };
    let listener = tokio::net::TcpListener::bind(&listen)
        .await
        .unwrap_or_else(|e| panic!("cannot listen on {listen}: {e}"));
    tracing::info!("periscope listening on {listen}");
    let manager = state.manager.clone();
    axum::serve(listener, router(state))
        .with_graceful_shutdown(async {
            // A container stop sends SIGTERM, not ctrl-c.
            let mut term =
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
                    .expect("SIGTERM handler");
            tokio::select! { _ = tokio::signal::ctrl_c() => {}, _ = term.recv() => {} }
        })
        .await
        .expect("server");
    manager.shutdown().await;
}
