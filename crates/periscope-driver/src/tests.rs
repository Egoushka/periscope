use std::time::Duration;

use serde_json::{json, Value};

use crate::testutil::{cdp_handler, start, Reply};
use crate::{connect, Engine, Error};

#[tokio::test]
async fn discovers_endpoint_and_version() {
    let fake = start(cdp_handler(|_| Ok(Value::Null))).await;
    let b = connect(&fake.http, Engine::Chromium).await.unwrap();
    assert!(b.version().contains("Chrome"));
    b.disconnect().await;
}

#[tokio::test]
async fn connects_directly_to_ws_url() {
    let fake = start(cdp_handler(|_| Ok(Value::Null))).await;
    let b = connect(&fake.ws, Engine::Chromium).await.unwrap();
    assert_eq!(b.default_context().id(), "default");
    assert!(!b.default_context().isolated());
}

#[tokio::test]
async fn refused_context_is_an_error_never_the_default_context() {
    let h = cdp_handler(|_| Ok(Value::Null));
    let fake = start(move |c| match c.method.as_str() {
        "Target.createBrowserContext" => (Reply::Err(-32000, "Cannot have more than one browser context at a time"), vec![]),
        _ => h(c),
    })
    .await;
    let b = connect(&fake.http, Engine::Lightpanda).await.unwrap();
    let e = b.new_context().await.err().expect("a refused context must not fall back");
    assert!(matches!(e, Error::Unsupported(_)), "{e}");
    assert!(e.to_string().contains("one session at a time") && e.to_string().contains("another engine"), "{e}");
}

#[tokio::test]
async fn new_context_is_isolated() {
    let fake = start(cdp_handler(|_| Ok(Value::Null))).await;
    let b = connect(&fake.http, Engine::Chromium).await.unwrap();
    let c = b.new_context().await.unwrap();
    assert!(c.isolated());
    assert_eq!(c.id(), "CTX1");
    let p = c.new_page().await.unwrap();
    assert_eq!(c.pages().await.unwrap().len(), 1);
    assert_eq!(fake.calls_of("Target.createTarget")[0].params["browserContextId"], "CTX1");
    p.close().await.unwrap();
}

#[tokio::test]
async fn goto_navigates_and_waits_for_load() {
    let fake = start(cdp_handler(|_| Ok(Value::Null))).await;
    let b = connect(&fake.http, Engine::Chromium).await.unwrap();
    let p = b.default_context().new_page().await.unwrap();
    p.goto("http://example.test/").await.unwrap();
    assert_eq!(fake.calls_of("Page.navigate")[0].params["url"], "http://example.test/");
}

#[tokio::test]
async fn evaluate_returns_value_and_maps_exceptions() {
    let fake = start(cdp_handler(|e| if e.contains("boom") { Err("Error: boom".into()) } else { Ok(json!(42)) })).await;
    let b = connect(&fake.http, Engine::Chromium).await.unwrap();
    let p = b.default_context().new_page().await.unwrap();
    assert_eq!(p.evaluate("6*7").await.unwrap(), json!(42));
    match p.evaluate("boom").await {
        Err(Error::Script(m)) => assert!(m.contains("boom")),
        other => panic!("expected Script error, got {:?}", other.is_ok()),
    }
}

#[tokio::test]
async fn protocol_error_is_surfaced() {
    let fake = start(|c| {
        if c.method == "Browser.getVersion" {
            (Reply::ok(json!({"product": "HeadlessChrome/1"})), vec![])
        } else if c.method == "Target.createTarget" {
            (Reply::Err(-32000, "nope"), vec![])
        } else {
            (Reply::ok(json!({})), vec![])
        }
    })
    .await;
    let b = connect(&fake.http, Engine::Chromium).await.unwrap();
    match b.default_context().new_page().await {
        Err(Error::Protocol { code, message }) => {
            assert_eq!(code, Some(-32000));
            assert!(message.contains("nope"));
        }
        _ => panic!("expected protocol error"),
    }
}

#[tokio::test]
async fn hangup_yields_closed() {
    let fake = start(|c| match c.method.as_str() {
        "Browser.getVersion" => (Reply::ok(json!({"product": "HeadlessChrome/1"})), vec![]),
        _ => (Reply::Hangup, vec![]),
    })
    .await;
    let b = connect(&fake.http, Engine::Chromium).await.unwrap();
    let r = tokio::time::timeout(Duration::from_secs(5), b.default_context().new_page()).await.unwrap();
    assert!(matches!(r, Err(Error::Closed) | Err(Error::Connect(_)) | Err(Error::Protocol { .. })));
}

#[tokio::test]
async fn mouse_without_layout_is_unsupported() {
    let fake = start(cdp_handler(|_| Ok(json!(false)))).await;
    let b = connect(&fake.http, Engine::Chromium).await.unwrap();
    let p = b.default_context().new_page().await.unwrap();
    assert!(matches!(p.mouse_click(1.0, 1.0).await, Err(Error::Unsupported(_))));
}

#[tokio::test]
async fn mouse_click_dispatches_pressed_and_released() {
    let fake = start(cdp_handler(|_| Ok(json!(true)))).await;
    let b = connect(&fake.http, Engine::Chromium).await.unwrap();
    let p = b.default_context().new_page().await.unwrap();
    p.mouse_click(10.0, 20.0).await.unwrap();
    let ev: Vec<String> = fake.calls_of("Input.dispatchMouseEvent").iter().filter_map(|c| c.params["type"].as_str().map(String::from)).collect();
    assert!(ev.contains(&"mousePressed".to_string()) && ev.contains(&"mouseReleased".to_string()), "{ev:?}");
}

#[tokio::test]
async fn cookies_roundtrip_calls() {
    let fake = start(cdp_handler(|_| Ok(Value::Null))).await;
    let b = connect(&fake.http, Engine::Chromium).await.unwrap();
    let c = b.default_context();
    let _ = c.cookies().await;
    assert!(fake.methods().iter().any(|m| m.contains("ookies")));
}

fn with_token(t: Option<&str>) -> crate::ConnectOptions {
    crate::ConnectOptions { token: t.map(str::to_string), ..Default::default() }
}

#[tokio::test]
async fn cdp_sends_bearer_on_discovery_and_handshake() {
    let fake = start(cdp_handler(|_| Ok(Value::Null))).await;
    let b = crate::connect_with(&fake.http, Engine::Chromium, with_token(Some("s3cret"))).await.unwrap();
    b.disconnect().await;
    let seen = fake.auth.lock().unwrap().clone();
    assert_eq!(seen, vec![Some("Bearer s3cret".to_string()); 2]);
}

#[tokio::test]
async fn bidi_sends_bearer_on_handshake() {
    let fake = start(cdp_handler(|_| Ok(Value::Null))).await;
    let _ = crate::connect_with(&fake.http, Engine::Firefox, with_token(Some("s3cret"))).await;
    assert_eq!(fake.auth.lock().unwrap().first().cloned(), Some(Some("Bearer s3cret".to_string())));
}

#[tokio::test]
async fn no_token_sends_no_authorization() {
    let fake = start(cdp_handler(|_| Ok(Value::Null))).await;
    let b = crate::connect_with(&fake.http, Engine::Chromium, with_token(None)).await.unwrap();
    b.disconnect().await;
    let seen = fake.auth.lock().unwrap().clone();
    assert_eq!(seen, vec![None, None]);
}

#[test]
fn token_is_not_in_debug_output() {
    assert!(!format!("{:?}", with_token(Some("s3cret"))).contains("s3cret"));
}

#[test]
fn walker_errors_name_a_ref_never_a_value() {
    for line in include_str!("../js/walker.js").lines().filter(|l| l.contains("throw new Error(")) {
        let tail = line.split("throw new Error(").nth(1).unwrap();
        for tainted in ["value", "text", "key", "label"] {
            assert!(!tail.contains(&format!("+ {tainted}")), "a walker error echoes {tainted}: {line}");
        }
    }
}

#[tokio::test]
async fn driver_errors_do_not_echo_what_the_caller_sent() {
    let fake = start(cdp_handler(|_| Ok(json!(false)))).await;
    let b = connect(&fake.http, Engine::Chromium).await.unwrap();
    let p = b.default_context().new_page().await.unwrap();
    let e = p.wait_for_text("hunter2-secret", Duration::from_millis(50)).await.unwrap_err();
    assert!(!e.to_string().contains("hunter2"), "{e}");
    let e = p.key("Bogus+hunter2").await.unwrap_err();
    assert!(!e.to_string().contains("hunter2"), "{e}");
}

#[tokio::test]
async fn cdp_disconnect_sends_no_session_end() {
    let fake = start(cdp_handler(|_| Ok(Value::Null))).await;
    let b = connect(&fake.http, Engine::Chromium).await.unwrap();
    b.disconnect().await;
    assert!(fake.calls_of("session.end").is_empty());
}
