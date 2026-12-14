mod common;

use common::Site;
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
