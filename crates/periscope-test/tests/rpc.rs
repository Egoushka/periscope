mod common;

use base64::Engine as _;
use common::{Reply, Site};
use periscope_test::rpc::Server;
use serde_json::{json, Value};

async fn call(server: &Server, id: u64, method: &str, params: Value) -> Value {
    let reply = server.handle(json!({"id": id, "method": method, "params": params})).await;
    assert_eq!(reply["id"], json!(id), "{reply}");
    reply
}

fn result(reply: &Value) -> &Value {
    assert!(reply.get("error").is_none(), "unexpected error: {reply}");
    &reply["result"]
}

#[tokio::test]
async fn a_whole_session_runs_over_plain_messages_and_ids() {
    let site = Site::page(r#"<title>Wire</title><button onclick="document.getElementById('o').textContent = 'clicked'">Go</button><p id="o">idle</p>"#).await;
    let t = common::timeouts();
    let server = Server::new();

    let launched = call(&server, 1, "browser.launch", json!({"timeouts": t})).await;
    assert!(result(&launched)["version"].is_string(), "{launched}");
    let context = result(&call(&server, 2, "context.new", json!({})).await)["context"].as_str().unwrap().to_string();
    let page = result(&call(&server, 3, "page.new", json!({"context": context})).await)["page"].as_str().unwrap().to_string();
    result(&call(&server, 4, "page.goto", json!({"page": page, "url": site.url("/")})).await);

    let button = call(&server, 5, "locator.create", json!({"parent": page, "step": {"kind": "role", "role": "button", "name": {"kind": "exact", "value": "Go"}}})).await;
    let button = result(&button)["locator"].as_str().unwrap().to_string();
    let out = call(&server, 6, "locator.create", json!({"parent": page, "step": {"kind": "css", "selector": "#o"}})).await;
    let out = result(&out)["locator"].as_str().unwrap().to_string();

    result(&call(&server, 7, "locator.click", json!({"locator": button})).await);
    result(&call(&server, 8, "expect.toHaveText", json!({"locator": out, "expected": "clicked"})).await);
    assert_eq!(result(&call(&server, 9, "locator.textContent", json!({"locator": out})).await)["value"], json!("clicked"));
    assert_eq!(result(&call(&server, 10, "page.title", json!({"page": page})).await)["title"], json!("Wire"));
    assert_eq!(result(&call(&server, 11, "locator.count", json!({"locator": button})).await)["value"], json!(1));
    let shot = call(&server, 12, "page.screenshot", json!({"page": page})).await;
    assert!(result(&shot)["base64"].as_str().unwrap().starts_with("iVBOR"), "PNG in base64");
    result(&call(&server, 13, "handle.release", json!({"id": button})).await);
    result(&call(&server, 14, "browser.close", json!({})).await);
}

#[tokio::test]
async fn failures_come_back_as_data_with_a_kind_and_a_message() {
    let site = Site::page("<p id=a>one</p><p id=a>two</p>").await;
    let server = Server::new();
    result(&call(&server, 1, "browser.launch", json!({"timeouts": common::timeouts()})).await);
    let context = result(&call(&server, 2, "context.new", json!({})).await)["context"].as_str().unwrap().to_string();
    let page = result(&call(&server, 3, "page.new", json!({"context": context})).await)["page"].as_str().unwrap().to_string();
    call(&server, 4, "page.goto", json!({"page": page, "url": site.url("/")})).await;
    let both = result(&call(&server, 5, "locator.create", json!({"parent": page, "step": {"kind": "css", "selector": "#a"}})).await)["locator"].as_str().unwrap().to_string();

    let strict = call(&server, 6, "locator.click", json!({"locator": both, "timeoutMs": 500})).await;
    assert_eq!(strict["error"]["kind"], json!("strictness"), "{strict}");
    assert!(strict["error"]["message"].as_str().unwrap().contains("resolved to 2 elements"), "{strict}");

    let missed = call(&server, 7, "expect.toHaveText", json!({"locator": both, "expected": "zzz", "timeoutMs": 200, "not": true})).await;
    assert_eq!(missed["error"]["kind"], json!("strictness"), "{missed}");

    let unknown = call(&server, 8, "locator.click", json!({"locator": "l999"})).await;
    assert_eq!(unknown["error"]["kind"], json!("invalid"), "{unknown}");
    let nomethod = call(&server, 9, "locator.dance", json!({"locator": both})).await;
    assert_eq!(nomethod["error"]["kind"], json!("invalid"), "{nomethod}");
    let garbage = server.handle(json!("not an object")).await;
    assert_eq!(garbage["error"]["kind"], json!("invalid"), "{garbage}");
    server.handle(json!({"id": 10, "method": "browser.close"})).await;
}

#[tokio::test]
async fn a_call_before_any_launch_says_to_launch_first() {
    let server = Server::new();
    let r = call(&server, 1, "context.new", json!({})).await;
    assert_eq!(r["error"]["kind"], json!("invalid"));
    assert!(r["error"]["message"].as_str().unwrap().contains("browser.launch"), "{r}");
}

#[tokio::test]
async fn k6_request_rpc_api_only_keeps_cookie_and_scrubs_trace() {
    use std::sync::{Arc, Mutex};
    let seen = Arc::new(Mutex::new(Vec::<(String, Option<String>)>::new()));
    let capture = seen.clone();
    let site = Site::serve(move |r| {
        capture.lock().unwrap().push((r.path.clone(), r.cookie.clone()));
        if r.path.starts_with("/login") {
            Reply::json(r#"{"ok":true}"#).header("Set-Cookie", "sid=abc; Path=/")
        } else if r.path.starts_with("/api/me") {
            if r.cookie.as_deref().is_some_and(|c| c.contains("sid=abc")) {
                Reply::json(r#"{"name":"owner"}"#)
            } else {
                Reply::json(r#"{"error":"no"}"#).status(401)
            }
        } else {
            Reply::not_found()
        }
    })
    .await;
    let server = Server::new();
    let req = result(&call(&server, 1, "request.new", json!({})).await)["request"]
        .as_str()
        .unwrap()
        .to_string();

    // No browser.launch: the request fixture must work without an engine.
    let login = call(
        &server,
        2,
        "request.fetch",
        json!({"request": req, "method": "GET", "url": site.url("/login")}),
    )
    .await;
    assert_eq!(result(&login)["status"], json!(200), "{login}");
    let raw = base64::engine::general_purpose::STANDARD
        .decode(result(&login)["bodyBase64"].as_str().unwrap())
        .unwrap();
    assert_eq!(raw, br#"{"ok":true}"#);

    let me = call(
        &server,
        3,
        "request.fetch",
        json!({"request": req, "method": "GET", "url": site.url("/api/me?token=supersecret")}),
    )
    .await;
    let me = result(&me);
    assert_eq!(me["status"], json!(200), "{me}");
    let trace = &me["trace"];
    assert_eq!(trace["url"], json!(site.url("/api/me")));
    assert_eq!(
        trace["tokens"],
        json!(me["bytes"].as_u64().unwrap().div_ceil(4))
    );
    assert!(!trace.to_string().contains("supersecret"), "{trace}");
    assert!(
        seen.lock().unwrap().iter().any(|(path, cookie)| {
            path.starts_with("/api/me")
                && cookie.as_deref().is_some_and(|c| c.contains("sid=abc"))
        }),
        "{:?}",
        seen.lock().unwrap()
    );

    result(&call(&server, 4, "request.dispose", json!({"request": req})).await);
    let unknown = call(&server, 5, "request.dispose", json!({"request": req})).await;
    assert_eq!(unknown["error"]["kind"], json!("invalid"), "{unknown}");
}

#[tokio::test]
async fn k6_request_rpc_shares_cookies_with_browser_context() {
    let site = Site::serve(move |r| match r.path.as_str() {
        "/login" => Reply::html("<p>signed in</p>").header("Set-Cookie", "sid=browser; Path=/"),
        "/api/me" => {
            if r.cookie.as_deref().is_some_and(|c| c.contains("sid=browser")) {
                Reply::json(r#"{"name":"owner"}"#)
            } else {
                Reply::json(r#"{"error":"no"}"#).status(401)
            }
        }
        "/api/set" => Reply::json(r#"{"ok":true}"#).header("Set-Cookie", "api=yes; Path=/"),
        "/show" => Reply::html(&format!("<p>{}</p>", r.cookie.as_deref().unwrap_or(""))),
        _ => Reply::not_found(),
    })
    .await;
    let server = Server::new();
    result(&call(&server, 1, "browser.launch", json!({"timeouts": common::timeouts()})).await);
    let context = result(&call(&server, 2, "context.new", json!({})).await)["context"]
        .as_str()
        .unwrap()
        .to_string();
    let page = result(&call(&server, 3, "page.new", json!({"context": context})).await)["page"]
        .as_str()
        .unwrap()
        .to_string();
    result(&call(&server, 4, "page.goto", json!({"page": page, "url": site.url("/login")})).await);

    let req = result(&call(&server, 5, "request.new", json!({"context": context})).await)
        ["request"]
        .as_str()
        .unwrap()
        .to_string();
    let me = call(
        &server,
        6,
        "request.fetch",
        json!({"request": req, "method": "GET", "url": site.url("/api/me")}),
    )
    .await;
    assert_eq!(result(&me)["status"], json!(200), "{me}");

    result(&call(
        &server,
        7,
        "request.fetch",
        json!({"request": req, "method": "POST", "url": site.url("/api/set"), "body": "{}"}),
    )
    .await);
    let cookies = call(&server, 8, "context.cookies", json!({"context": context})).await;
    assert!(
        result(&cookies)["cookies"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["name"] == "api" && c["value"] == "yes"),
        "{cookies}"
    );
    result(&call(&server, 9, "page.goto", json!({"page": page, "url": site.url("/show")})).await);
    let text = call(
        &server,
        10,
        "page.evaluate",
        json!({"page": page, "function": "document.body.innerText", "expression": true}),
    )
    .await;
    let shown = result(&text)["value"].as_str().unwrap_or("");
    assert!(shown.contains("api=yes"), "{text}");
    result(&call(&server, 11, "browser.close", json!({})).await);
}

#[tokio::test]
async fn library_rpc_emulates_media_disables_scripts_scrolls_and_reads_response_bodies() {
    let site = Site::serve(|r| match r.path.as_str() {
        "/data" => Reply::json(r#"{"ok":true}"#),
        "/" => Reply::html(
            r#"<!doctype html><body style="height:3000px"><p id="o">idle</p>
               <script>fetch('/data').then(r => r.text()).then(t => document.getElementById('o').textContent = t)</script></body>"#,
        ),
        _ => Reply::not_found(),
    })
    .await;
    let server = Server::new();
    result(&call(&server, 1, "browser.launch", json!({"timeouts": common::timeouts()})).await);
    let context = result(&call(&server, 2, "context.new", json!({})).await)["context"].as_str().unwrap().to_string();
    let page = result(&call(&server, 3, "page.new", json!({"context": context})).await)["page"].as_str().unwrap().to_string();
    result(&call(&server, 4, "page.listen", json!({"page": page, "kind": "response"})).await);
    result(&call(&server, 5, "page.setReducedMotion", json!({"page": page, "value": "reduce"})).await);
    result(&call(&server, 6, "page.setJavaScriptEnabled", json!({"page": page, "enabled": true})).await);
    let media = call(
        &server,
        7,
        "page.evaluate",
        json!({"page": page, "expression": true, "function": "matchMedia('(prefers-reduced-motion: reduce)').matches"}),
    )
    .await;
    assert_eq!(result(&media)["value"], json!(true), "{media}");

    let mut events = server.take_events().expect("events");
    result(&call(&server, 8, "page.goto", json!({"page": page, "url": site.url("/")})).await);
    result(&call(&server, 9, "page.waitForLoadState", json!({"page": page, "state": "networkidle", "timeoutMs": 5000})).await);
    let fetched = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let ev = events.recv().await.expect("event");
            if ev["event"] == json!("page.response") && ev["url"].as_str().is_some_and(|u| u.ends_with("/data")) {
                break ev;
            }
        }
    })
    .await
    .expect("the /data response event");
    let request_id = fetched["requestId"].as_str().expect("request id");
    let body = call(&server, 10, "page.responseBody", json!({"page": page, "requestId": request_id})).await;
    assert_eq!(result(&body)["body"], json!(r#"{"ok":true}"#), "{body}");

    result(&call(&server, 11, "page.mouseWheel", json!({"page": page, "deltaX": 0, "deltaY": 600})).await);
    let mut scroll = call(&server, 12, "page.evaluate", json!({"page": page, "expression": true, "function": "scrollY"})).await;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while result(&scroll)["value"].as_f64().unwrap_or(0.0) <= 0.0 && std::time::Instant::now() < deadline {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        scroll = call(&server, 12, "page.evaluate", json!({"page": page, "expression": true, "function": "scrollY"})).await;
    }
    assert!(result(&scroll)["value"].as_f64().unwrap_or(0.0) > 0.0, "{scroll}");

    let nojs = result(&call(&server, 13, "context.new", json!({})).await)["context"].as_str().unwrap().to_string();
    let plain = result(&call(&server, 14, "page.new", json!({"context": nojs})).await)["page"].as_str().unwrap().to_string();
    result(&call(&server, 15, "page.setJavaScriptEnabled", json!({"page": plain, "enabled": false})).await);
    result(&call(&server, 16, "page.goto", json!({"page": plain, "url": site.url("/")})).await);
    let text = call(
        &server,
        17,
        "page.evaluate",
        json!({"page": plain, "expression": true, "function": "document.getElementById('o').textContent"}),
    )
    .await;
    assert_eq!(result(&text)["value"], json!("idle"), "{text}");

    result(&call(&server, 18, "page.setExtraHeaders", json!({"page": plain, "headers": {"x-test": "yes"}})).await);
    result(&call(&server, 19, "page.setOffline", json!({"page": plain, "offline": true})).await);
    let failed = call(&server, 20, "page.goto", json!({"page": plain, "url": site.url("/")})).await;
    assert!(failed.get("error").is_some(), "{failed}");
    result(&call(&server, 21, "browser.close", json!({})).await);
}
