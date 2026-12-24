//! What one action costs in protocol calls. Counted rather than timed, so a busy machine cannot fail it, and an action
//! that starts asking the browser twice does.

mod common;

use common::Fixture;
use periscope_test::{expect, Page};

const PAGE: &str = r#"<button id="go" onclick="this.dataset.n = 1">Go</button><input id="name"><p id="text">Text</p>"#;

async fn cost<F: std::future::Future>(page: &Page, action: impl Fn() -> F) -> u64 {
    // The first use of a page can install the page script.
    action().await;
    let before = page.calls_sent();
    action().await;
    page.calls_sent() - before
}

#[tokio::test]
async fn an_action_makes_no_more_protocol_calls_than_it_needs() {
    let f = Fixture::open(PAGE).await;
    let (go, name, text) = (f.page.locator("#go"), f.page.locator("#name"), f.page.locator("#text"));
    let costs = [
        ("evaluate", cost(&f.page, || async { f.page.evaluate("() => 1", None).await.unwrap(); }).await, 1),
        ("expect visible", cost(&f.page, || async { expect(&text).to_be_visible().await.unwrap(); }).await, 1),
        ("click", cost(&f.page, || async { go.click().await.unwrap(); }).await, 6),
        ("fill", cost(&f.page, || async { name.fill("x").await.unwrap(); }).await, 2),
        ("press", cost(&f.page, || async { name.press("a").await.unwrap(); }).await, 3),
        ("hover", cost(&f.page, || async { go.hover().await.unwrap(); }).await, 3),
    ];
    let over: Vec<_> = costs.iter().filter(|(_, now, most)| now > most).collect();
    assert!(over.is_empty(), "(action, calls, limit): {over:?}");
}
