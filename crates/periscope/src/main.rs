use std::path::PathBuf;
use std::sync::Arc;

use periscope::adapter::DriverConnector;
use periscope::auth::Auth;
use periscope::manager::Manager;
use periscope::profiles::ProfileStore;
use periscope::registry::{CostBook, Registry};
use periscope::routes::{router, AppState};

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty())
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt().with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into())).init();
    let data_dir = PathBuf::from(env("PERISCOPE_DATA_DIR").unwrap_or_else(|| "/data".into()));
    let listen = env("PERISCOPE_LISTEN").unwrap_or_else(|| "0.0.0.0:8080".into());
    let wwwroot = PathBuf::from(env("PERISCOPE_WWWROOT").unwrap_or_else(|| "./wwwroot".into()));
    let registry = Arc::new(Registry::from_env());
    let profiles = ProfileStore::new(&data_dir, env("PERISCOPE_PROFILE_KEY").as_deref());
    let manager = Manager::new(registry.clone(), Arc::new(DriverConnector::new(registry)), profiles, CostBook::load(&data_dir), data_dir)
        .with_notify(env("PERISCOPE_NOTIFY_URL"), env("PERISCOPE_PUBLIC_URL"))
        .with_limits(periscope::manager::Limits::from_env());
    let manager = Arc::new(manager);
    manager.spawn_sweeper();
    let state = AppState { manager, auth: Arc::new(Auth::from_env()), wwwroot };
    let listener = tokio::net::TcpListener::bind(&listen).await.unwrap_or_else(|e| panic!("cannot listen on {listen}: {e}"));
    tracing::info!("periscope listening on {listen}");
    axum::serve(listener, router(state))
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await
        .expect("server");
}
