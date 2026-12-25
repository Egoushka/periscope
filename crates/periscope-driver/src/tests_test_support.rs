//! Calls the test library relies on: trusted evaluation, init scripts, clipped screenshots, shared role and name code.

use std::time::Duration;

use serde_json::{json, Value};

use crate::testutil::{bidi_handler, cdp_handler, start};
use crate::{connect, Engine, Error, WALKER_JS};

#[tokio::test]
async fn trusted_evaluate_keeps_the_page_message_that_plain_evaluate_hides() {
    let fake = start(cdp_handler(|_| Err("Error: the cart is empty".into()))).await;
    let b = connect(&fake.http, Engine::Chromium).await.unwrap();
    let p = b.default_context().new_page().await.unwrap();
    match p.evaluate("1").await {
        Err(Error::Script(m)) => assert!(!m.contains("cart"), "{m}"),
        other => panic!("{other:?}"),
    }
    match p.evaluate_trusted("1", Duration::from_secs(5)).await {
        Err(Error::Script(m)) => assert!(m.contains("the cart is empty"), "{m}"),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn an_init_script_is_registered_for_new_documents_and_run_in_this_one() {
    let fake = start(cdp_handler(|_| Ok(Value::Null))).await;
    let b = connect(&fake.http, Engine::Chromium).await.unwrap();
    let p = b.default_context().new_page().await.unwrap();
    p.add_init_script("window.__x = 1").await.unwrap();
    // The press guard is registered too, in a world of its own.
    let (guard, reg): (Vec<_>, Vec<_>) = fake.calls_of("Page.addScriptToEvaluateOnNewDocument").into_iter().partition(|c| c.params["worldName"].is_string());
    assert_eq!(guard.len(), 1);
    assert_eq!(reg.len(), 1);
    assert_eq!(reg[0].params["source"], "window.__x = 1");
    let ran = fake.calls_of("Runtime.evaluate").iter().any(|c| c.params["expression"] == "window.__x = 1");
    assert!(ran, "the current document gets the script too");
}

#[tokio::test]
async fn an_init_script_on_a_bidi_engine_is_unsupported() {
    let fake = start(bidi_handler(|_| Ok(Value::Null))).await;
    let b = connect(&fake.http, Engine::Firefox).await.unwrap();
    let p = b.default_context().new_page().await.unwrap();
    assert!(matches!(p.add_init_script("1").await, Err(Error::Unsupported(_))));
}

#[tokio::test]
async fn a_clipped_screenshot_asks_for_that_rectangle_even_below_the_fold() {
    let fake = start(cdp_handler(|_| Ok(Value::Null))).await;
    let b = connect(&fake.http, Engine::Chromium).await.unwrap();
    let p = b.default_context().new_page().await.unwrap();
    // The fake answers every other call with {}, so the missing data is the expected failure; the request is what counts.
    let _ = p.screenshot_clip(10.0, 2000.0, 50.0, 20.0).await;
    let c = &fake.calls_of("Page.captureScreenshot")[0];
    assert_eq!(c.params["clip"], json!({"x": 10.0, "y": 2000.0, "width": 50.0, "height": 20.0, "scale": 1}));
    assert_eq!(c.params["captureBeyondViewport"], true);
}

#[test]
fn the_page_script_hands_out_its_role_and_name_code() {
    assert!(WALKER_JS.contains("S.roleOf = roleOf;") && WALKER_JS.contains("S.nameOf = nameOf;"));
}
