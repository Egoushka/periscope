//! BiDi paths against the in-process fake BiDi server.

use std::time::Duration;

use serde_json::{json, Value};

use crate::testutil::{bidi_handler, start, Reply};
use crate::{connect, Cookie, Engine, Error, MouseButton};

#[tokio::test]
async fn session_new_and_subscribe() {
    let fake = start(bidi_handler(|_| Ok(Value::Null))).await;
    let b = connect(&fake.http, Engine::Firefox).await.unwrap();
    assert!(b.version().contains("firefox") && b.version().contains("130"), "{}", b.version());
    let m = fake.methods();
    assert_eq!(&m[..2], ["session.new", "session.subscribe"]);
    let ev = fake.calls_of("session.subscribe")[0].params["events"].clone();
    assert!(ev.as_array().unwrap().iter().any(|e| e == "network.beforeRequestSent"));
}

#[tokio::test]
async fn context_page_navigate_evaluate() {
    let fake = start(bidi_handler(|e| if e == "document.title" { Ok(json!("Hello")) } else { Ok(json!({"a": [1, "x", null]})) })).await;
    let b = connect(&fake.http, Engine::Firefox).await.unwrap();
    let ctx = b.new_context().await.unwrap();
    assert!(ctx.isolated());
    assert_eq!(ctx.id(), "UC1");
    let p = ctx.new_page().await.unwrap();
    assert_eq!(p.id(), "BC1");
    assert_eq!(fake.calls_of("browsingContext.create")[0].params["userContext"], "UC1");
    p.goto("http://x.test/").await.unwrap();
    let nav = &fake.calls_of("browsingContext.navigate")[0].params;
    assert_eq!((nav["context"].clone(), nav["wait"].clone()), (json!("BC1"), json!("complete")));
    assert_eq!(p.title().await.unwrap(), "Hello");
    assert_eq!(p.evaluate("1+1").await.unwrap(), json!({"a": [1, "x", null]}));
}

#[tokio::test]
async fn script_exception_is_script_error_and_missing_ref_maps() {
    let fake = start(bidi_handler(|_| Err("Error: ELEMENT_NOT_FOUND e9".into()))).await;
    let b = connect(&fake.http, Engine::Firefox).await.unwrap();
    let p = b.default_context().new_page().await.unwrap();
    assert!(matches!(p.evaluate("boom").await, Err(Error::Script(_))));
    assert!(matches!(p.select("e9", "v").await, Err(Error::ElementNotFound(r)) if r == "e9"));
}

#[tokio::test]
async fn walker_snapshot_through_bidi() {
    let snap = json!({"url": "http://x.test/", "title": "T", "nodes": [{"ref": "e1", "role": "button", "name": "Go", "tag": "button", "depth": 0}]});
    let fake = start(bidi_handler(move |_| Ok(snap.clone()))).await;
    let b = connect(&fake.http, Engine::Firefox).await.unwrap();
    let p = b.default_context().new_page().await.unwrap();
    let s = p.snapshot().await.unwrap();
    assert_eq!(s.nodes[0].name, "Go");
    assert!(s.text().contains("button \"Go\""));
}

#[tokio::test]
async fn input_maps_to_perform_actions() {
    let fake = start(bidi_handler(|_| Ok(json!(true)))).await;
    let b = connect(&fake.http, Engine::Firefox).await.unwrap();
    let p = b.default_context().new_page().await.unwrap();
    p.mouse_click(10.4, 20.0).await.unwrap();
    p.mouse_down(1.0, 2.0, MouseButton::Right).await.unwrap();
    p.scroll(5.0, 6.0, 0.0, 120.0).await.unwrap();
    p.key("Enter").await.unwrap();
    let acts: Vec<Value> = fake.calls_of("input.performActions").iter().map(|c| c.params["actions"][0].clone()).collect();
    let flat = serde_json::to_string(&acts).unwrap();
    assert!(flat.contains("pointerDown") && flat.contains("pointerUp"), "{flat}");
    assert!(flat.contains("\"button\":2"), "right button is 2: {flat}");
    assert!(flat.contains("\"type\":\"scroll\"") && flat.contains("\"deltaY\":120"), "{flat}");
    assert!(flat.contains("keyDown") && flat.contains("keyUp") && flat.contains("\u{e007}"), "{flat}");
    assert!(acts.iter().all(|a| a["id"].is_string()));
}

#[tokio::test]
async fn cookies_use_user_context_partition() {
    let fake = start(|c| match c.method.as_str() {
        "storage.getCookies" => (Reply::ok(json!({"cookies": [{"name": "s", "value": {"type": "string", "value": "1"}, "domain": "x.test", "path": "/", "httpOnly": true, "secure": true, "sameSite": "lax", "expiry": 99}]})), vec![]),
        _ => bidi_handler(|_| Ok(Value::Null))(c),
    })
    .await;
    let b = connect(&fake.http, Engine::Firefox).await.unwrap();
    let ctx = b.new_context().await.unwrap();
    let got = ctx.cookies().await.unwrap();
    assert_eq!(got.len(), 1);
    assert_eq!((got[0].name.as_str(), got[0].value.as_str(), got[0].same_site.as_deref(), got[0].http_only), ("s", "1", Some("Lax"), true));
    assert_eq!(fake.calls_of("storage.getCookies")[0].params["partition"], json!({"type": "storageKey", "userContext": "UC1"}));
    let c = Cookie { name: "k".into(), value: "v".into(), domain: "x.test".into(), path: "/".into(), expires: None, http_only: false, secure: false, same_site: Some("Strict".into()) };
    ctx.set_cookies(&[c]).await.unwrap();
    let set = &fake.calls_of("storage.setCookie")[0].params;
    assert_eq!(set["cookie"]["value"], json!({"type": "string", "value": "v"}));
    assert_eq!(set["cookie"]["sameSite"], "strict");
    assert_eq!(set["partition"]["userContext"], "UC1");
}

#[tokio::test]
async fn screencast_polls_and_skips_unchanged_frames() {
    let fake = start(bidi_handler(|_| Ok(Value::Null))).await;
    let b = connect(&fake.http, Engine::Firefox).await.unwrap();
    let p = b.default_context().new_page().await.unwrap();
    let mut cast = p.screencast().unwrap();
    let f = tokio::time::timeout(Duration::from_secs(5), cast.next()).await.unwrap().unwrap();
    assert_eq!(f.jpeg, vec![0, 1, 2]);
    // The fake always returns the same image: no second frame arrives.
    assert!(tokio::time::timeout(Duration::from_millis(300), cast.next()).await.is_err());
    assert!(fake.calls_of("browsingContext.captureScreenshot").len() >= 2);
    assert_eq!(fake.calls_of("browsingContext.captureScreenshot")[0].params["format"]["type"], "image/jpeg");
    // Nobody watches any more, so the polling ends.
    drop(cast);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let taken = fake.calls_of("browsingContext.captureScreenshot").len();
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert_eq!(fake.calls_of("browsingContext.captureScreenshot").len(), taken);
}

#[tokio::test]
async fn bidi_events_drive_network_idle_and_errors() {
    let fake = start(bidi_handler(|_| Ok(Value::Null))).await;
    let b = connect(&fake.http, Engine::Firefox).await.unwrap();
    let p = b.default_context().new_page().await.unwrap();
    fake.push(json!({"type": "event", "method": "network.beforeRequestSent", "params": {"context": "BC1", "request": {"request": "r1"}}}));
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(matches!(p.wait_network_idle(Duration::from_millis(150)).await, Err(Error::Timeout(_))));
    fake.push(json!({"type": "event", "method": "network.responseCompleted", "params": {"context": "BC1", "request": {"request": "r1"}}}));
    p.wait_network_idle(Duration::from_secs(3)).await.unwrap();
    fake.push(json!({"type": "event", "method": "log.entryAdded", "params": {"type": "javascript", "level": "error", "text": "ReferenceError: x", "source": {"context": "BC1"}, "stackTrace": {"callFrames": [{"url": "http://x.test/a.js", "lineNumber": 3}]}}}));
    tokio::time::sleep(Duration::from_millis(100)).await;
    let errs = p.js_errors().await;
    assert_eq!(errs.len(), 1);
    assert_eq!(errs[0].text, "ReferenceError: x");
}

#[tokio::test]
async fn close_removes_pages_and_user_context() {
    let fake = start(bidi_handler(|_| Ok(Value::Null))).await;
    let b = connect(&fake.http, Engine::Firefox).await.unwrap();
    let ctx = b.new_context().await.unwrap();
    let p = ctx.new_page().await.unwrap();
    ctx.close().await.unwrap();
    assert_eq!(fake.calls_of("browsingContext.close")[0].params["context"], "BC1");
    assert_eq!(fake.calls_of("browser.removeUserContext")[0].params["userContext"], "UC1");
    assert!(p.is_closed());
}

#[tokio::test]
async fn bidi_protocol_error_surfaces_and_unknown_calls_are_unsupported() {
    let fake = start(|c| match c.method.as_str() {
        "browser.createUserContext" => (Reply::Err(0, "unsupported operation"), vec![]),
        _ => bidi_handler(|_| Ok(Value::Null))(c),
    })
    .await;
    let b = connect(&fake.http, Engine::Firefox).await.unwrap();
    // No isolated contexts on this build: refused, never the shared default context.
    let e = b.new_context().await.err().expect("must refuse");
    assert!(e.to_string().contains("one session at a time"), "{e}");
}

#[tokio::test]
async fn disconnect_ends_the_bidi_session_before_closing() {
    let fake = start(bidi_handler(|_| Ok(Value::Null))).await;
    let b = connect(&fake.http, Engine::Firefox).await.unwrap();
    b.disconnect().await;
    let m = fake.methods();
    assert_eq!(m.last().map(String::as_str), Some("session.end"), "{m:?}");
    assert_eq!(fake.calls_of("session.end")[0].params, json!({}));
}

#[tokio::test]
async fn disconnect_survives_an_engine_that_hangs_up_on_session_end() {
    let fake = start(|c: &crate::testutil::Call| match c.method.as_str() {
        "session.end" => (Reply::Hangup, vec![]),
        "session.new" => (Reply::ok(json!({"capabilities": {"browserName": "firefox", "browserVersion": "130.0"}})), vec![]),
        _ => (Reply::ok(json!({})), vec![]),
    })
    .await;
    let b = connect(&fake.http, Engine::Firefox).await.unwrap();
    b.disconnect().await;
    assert_eq!(fake.calls_of("session.end").len(), 1);
}

#[tokio::test]
async fn failed_subscribe_ends_the_session_it_just_created() {
    let fake = start(|c: &crate::testutil::Call| match c.method.as_str() {
        "session.new" => (Reply::ok(json!({"capabilities": {"browserName": "firefox", "browserVersion": "130.0"}})), vec![]),
        "session.subscribe" => (Reply::Err(-32000, "invalid argument"), vec![]),
        _ => (Reply::ok(json!({})), vec![]),
    })
    .await;
    assert!(connect(&fake.http, Engine::Firefox).await.is_err());
    assert_eq!(fake.calls_of("session.end").len(), 1);
}
