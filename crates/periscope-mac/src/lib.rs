//! What the Mac app does in Rust: it runs the control plane inside the app on a socket only this user can open
//! (`local`) and talks to a hub (`hub`, `live`). Swift calls it through the generated binding.
//! The window, the keychain and the page views are Swift's (docs/specs/2026-12-13-two-products.md, 4.2).

uniffi::setup_scaffolding!();

pub mod device;
pub mod hub;
pub mod live;
pub mod local;
pub mod route;
pub mod tabs;
pub mod webkit;

use std::future::Future;
use std::sync::OnceLock;

use tokio::runtime::Runtime;

fn runtime() -> &'static Runtime {
    static RT: OnceLock<Runtime> = OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("periscope")
            .enable_all()
            .build()
            .expect("tokio runtime")
    })
}

/// Runs `f` on the app's own runtime, so Swift can await it from any thread.
async fn on_runtime<T: Send + 'static>(f: impl Future<Output = T> + Send + 'static) -> T {
    runtime().spawn(f).await.expect("task panicked")
}
