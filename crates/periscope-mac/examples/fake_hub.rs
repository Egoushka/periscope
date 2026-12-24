//! A hub for the Mac app's UI test: `cargo run -p periscope-mac --example fake_hub -- HUB_PORT CONTROL_PORT`.
//! The control port answers `GET /seen` (what reached the first page) and `POST /up`, `/down`.
#[path = "../tests/support/mod.rs"]
mod support;

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::routing::{get, post};
use periscope::manager::Who;

/// The hub orders tabs by the second they were opened in.
async fn second() {
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
}

#[tokio::main]
async fn main() {
    let port = |i: usize| -> u16 {
        std::env::args()
            .nth(i)
            .and_then(|p| p.parse().ok())
            .expect("usage: fake_hub HUB_PORT CONTROL_PORT")
    };
    let hub = Arc::new(support::FakeHub::start(port(1)));
    hub.open("Order coffee beans", "https://kavarnia.example/checkout?cart=s3cret-cart")
        .await;
    second().await;
    let ask = hub.open("Renew the library card", "https://library.example/renew").await;
    hub.state
        .manager
        .request_handoff(
            &Who::owner(),
            &ask,
            "Type the code from the text message",
            None,
            "agent",
        )
        .await
        .expect("hand-off");
    second().await;
    hub.open("Compare tram timetables", "https://tram.example/18").await;
    let app = axum::Router::new()
        .route("/seen", get(|State(h): State<Arc<support::FakeHub>>| async move { Json(h.seen(0)) }))
        .route("/up", post(|State(h): State<Arc<support::FakeHub>>| async move { h.up() }))
        .route("/down", post(|State(h): State<Arc<support::FakeHub>>| async move { h.down() }))
        .with_state(hub.clone());
    let control = tokio::net::TcpListener::bind(("127.0.0.1", port(2))).await.expect("control port");
    println!("fake hub {} token {}", hub.address(), support::OWNER);
    axum::serve(control, app).await.expect("control");
}
