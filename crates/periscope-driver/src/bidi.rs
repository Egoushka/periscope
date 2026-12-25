//! WebDriver BiDi backend (Firefox headless, `ws://host:9222/session`).
//!
//! The rest of the crate speaks CDP-shaped calls and events. For BiDi, `Conn` routes every call through
//! `translate` (CDP method -> BiDi commands) and every incoming event through `map_event` (BiDi event ->
//! CDP-shaped event whose `session_id` is the browsing context id). A browsing context id doubles as the
//! target id and the session id, a user context id as the browser context id. Browser, Context and Page
//! therefore behave the same on both protocols.

use std::sync::Mutex;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use serde_json::{json, Map, Value};
use tokio::task::JoinHandle;

use crate::browser::Browser;
use crate::conn::{Conn, Event};
use crate::engine::{Engine, Protocol};
use crate::error::{Error, Result};
use crate::input;
use crate::types::ConnectOptions;

/// Per-connection BiDi state: running screencast pollers by context id.
#[derive(Default)]
pub(crate) struct State {
    casts: Mutex<std::collections::HashMap<String, JoinHandle<()>>>,
}

const SUBSCRIBE: &[&str] = &[
    "log.entryAdded",
    "network.beforeRequestSent",
    "network.responseCompleted",
    "network.fetchError",
    "browsingContext.load",
    "browsingContext.contextDestroyed",
];

pub(crate) async fn connect(endpoint: &str, engine: Engine, opts: ConnectOptions) -> Result<Browser> {
    let (ws, _) = crate::http::discover(endpoint, Protocol::Bidi, opts.timeout, opts.token.as_deref()).await?;
    let conn = Conn::connect_with(&ws, opts.timeout, true, opts.token.as_deref()).await?;
    let r = conn.raw_call("session.new", json!({"capabilities": {"alwaysMatch": {}}}), None, opts.timeout).await?;
    let caps = &r["capabilities"];
    let version = format!("{} {}", caps["browserName"].as_str().unwrap_or("firefox"), caps["browserVersion"].as_str().unwrap_or("")).trim().to_string();
    if let Err(e) = conn.raw_call("session.subscribe", json!({"events": SUBSCRIBE}), None, opts.timeout).await {
        // The session exists but nobody will own it: end it so it does not block the next client.
        let _ = conn.raw_call("session.end", json!({}), None, opts.timeout).await;
        conn.shutdown();
        return Err(e);
    }
    Ok(Browser::build(conn, engine, opts, version))
}

fn ctx_of(session: Option<&str>) -> Result<&str> {
    session.ok_or_else(|| Error::protocol("call needs a page session"))
}

/// Translates one CDP-shaped call into BiDi commands.
pub(crate) async fn translate(conn: &Arc<Conn>, method: &str, p: Value, session: Option<&str>, to: Duration) -> Result<Value> {
    let raw = |m: &'static str, params: Value| {
        let conn = conn.clone();
        async move { conn.raw_call(m, params, None, to).await }
    };
    match method {
        "Browser.getVersion" => Ok(json!({"product": "firefox"})),
        "Target.createBrowserContext" => {
            let r = raw("browser.createUserContext", json!({})).await?;
            Ok(json!({"browserContextId": r["userContext"]}))
        }
        "Target.disposeBrowserContext" => raw("browser.removeUserContext", json!({"userContext": p["browserContextId"]})).await.map(|_| json!({})),
        "Target.createTarget" => {
            let mut a = json!({"type": "tab"});
            if let Some(u) = p.get("browserContextId") {
                a["userContext"] = u.clone();
            }
            let r = raw("browsingContext.create", a).await?;
            Ok(json!({"targetId": r["context"]}))
        }
        "Target.attachToTarget" => Ok(json!({"sessionId": p["targetId"]})),
        "Target.getTargets" => {
            let r = raw("browsingContext.getTree", json!({})).await?;
            let infos: Vec<Value> = r["contexts"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|c| json!({"targetId": c["context"], "type": "page", "url": c["url"], "browserContextId": c.get("userContext").cloned().unwrap_or(json!("default"))}))
                .collect();
            Ok(json!({"targetInfos": infos}))
        }
        "Target.closeTarget" => {
            let id = p["targetId"].as_str().unwrap_or("").to_string();
            stop_cast(conn, &id);
            raw("browsingContext.close", json!({"context": id})).await?;
            conn.emit(Event { method: "Target.targetDestroyed".into(), params: json!({"targetId": id}), session_id: None });
            Ok(json!({}))
        }
        "Page.enable" | "Runtime.enable" | "Network.enable" | "Log.enable" | "Page.setLifecycleEventsEnabled" | "Page.screencastFrameAck" => Ok(json!({})),
        "Page.navigate" => {
            let ctx = ctx_of(session)?;
            let r = raw("browsingContext.navigate", json!({"context": ctx, "url": p["url"], "wait": "complete"})).await?;
            conn.emit(Event { method: "Page.loadEventFired".into(), params: json!({}), session_id: Some(ctx.into()) });
            Ok(match r["navigation"].as_str() {
                Some(n) => json!({"frameId": ctx, "loaderId": n}),
                None => json!({"frameId": ctx}),
            })
        }
        "Page.getNavigationHistory" => Ok(json!({"currentIndex": 1, "entries": [{"id": 0}, {"id": 1}]})),
        "Page.navigateToHistoryEntry" => {
            let ctx = ctx_of(session)?;
            raw("browsingContext.traverseHistory", json!({"context": ctx, "delta": -1})).await?;
            conn.emit(Event { method: "Page.loadEventFired".into(), params: json!({}), session_id: Some(ctx.into()) });
            Ok(json!({}))
        }
        "Runtime.evaluate" => {
            let ctx = ctx_of(session)?;
            let r = raw(
                "script.evaluate",
                json!({"expression": p["expression"], "target": {"context": ctx}, "awaitPromise": p.get("awaitPromise").and_then(Value::as_bool).unwrap_or(true), "resultOwnership": "none", "userActivation": p.get("userGesture").and_then(Value::as_bool).unwrap_or(false)}),
            )
            .await?;
            Ok(eval_result(&r))
        }
        "Page.captureScreenshot" => {
            let ctx = ctx_of(session)?;
            let ty = if p["format"] == "jpeg" { "image/jpeg" } else { "image/png" };
            let r = raw("browsingContext.captureScreenshot", json!({"context": ctx, "format": {"type": ty}})).await?;
            Ok(json!({"data": r["data"]}))
        }
        "Page.startScreencast" => {
            let ctx = ctx_of(session)?.to_string();
            start_cast(conn, ctx, to);
            Ok(json!({}))
        }
        "Page.stopScreencast" => {
            stop_cast(conn, ctx_of(session)?);
            Ok(json!({}))
        }
        "Input.dispatchMouseEvent" => {
            let ctx = ctx_of(session)?;
            let (x, y) = (p["x"].as_f64().unwrap_or(0.0).round() as i64, p["y"].as_f64().unwrap_or(0.0).round() as i64);
            let button = match p["button"].as_str() {
                Some("middle") => 1,
                Some("right") => 2,
                _ => 0,
            };
            let actions = match p["type"].as_str().unwrap_or("") {
                "mouseWheel" => json!([{"type": "wheel", "id": "wheel", "actions": [{"type": "scroll", "x": x, "y": y, "deltaX": p["deltaX"].as_f64().unwrap_or(0.0).round() as i64, "deltaY": p["deltaY"].as_f64().unwrap_or(0.0).round() as i64}]}]),
                "mousePressed" => pointer(json!([{"type": "pointerMove", "x": x, "y": y}, {"type": "pointerDown", "button": button}])),
                "mouseReleased" => pointer(json!([{"type": "pointerMove", "x": x, "y": y}, {"type": "pointerUp", "button": button}])),
                _ => pointer(json!([{"type": "pointerMove", "x": x, "y": y}])),
            };
            raw("input.performActions", json!({"context": ctx, "actions": actions})).await.map(|_| json!({}))
        }
        "Input.dispatchKeyEvent" => {
            let ctx = ctx_of(session)?;
            let key = p["key"].as_str().unwrap_or("");
            let value = input::bidi_key(key);
            let kind = if p["type"] == "keyUp" { "keyUp" } else { "keyDown" };
            raw("input.performActions", json!({"context": ctx, "actions": [{"type": "key", "id": "keys", "actions": [{"type": kind, "value": value}]}]})).await.map(|_| json!({}))
        }
        "Input.insertText" => {
            let ctx = ctx_of(session)?;
            let expr = format!("document.execCommand('insertText', false, {})", Value::String(p["text"].as_str().unwrap_or("").into()));
            raw("script.evaluate", json!({"expression": expr, "target": {"context": ctx}, "awaitPromise": false})).await.map(|_| json!({}))
        }
        "Storage.getCookies" | "Network.getAllCookies" => {
            let mut a = json!({});
            if let Some(u) = p.get("browserContextId") {
                a["partition"] = json!({"type": "storageKey", "userContext": u});
            }
            let r = raw("storage.getCookies", a).await?;
            let cookies: Vec<Value> = r["cookies"].as_array().into_iter().flatten().map(cookie_from_bidi).collect();
            Ok(json!({"cookies": cookies}))
        }
        "Storage.setCookies" | "Network.setCookies" => {
            for c in p["cookies"].as_array().into_iter().flatten() {
                let mut a = json!({"cookie": cookie_to_bidi(c)});
                if let Some(u) = p.get("browserContextId") {
                    a["partition"] = json!({"type": "storageKey", "userContext": u});
                }
                raw("storage.setCookie", a).await?;
            }
            Ok(json!({}))
        }
        other => Err(Error::Unsupported(format!("{other} has no WebDriver BiDi equivalent"))),
    }
}

fn pointer(actions: Value) -> Value {
    json!([{"type": "pointer", "id": "mouse", "parameters": {"pointerType": "mouse"}, "actions": actions}])
}

/// BiDi `script.evaluate` result -> CDP `Runtime.evaluate` result shape.
fn eval_result(r: &Value) -> Value {
    if r["type"] == "exception" {
        let d = &r["exceptionDetails"];
        let text = d["text"].as_str().unwrap_or("exception");
        return json!({"result": {"type": "object"}, "exceptionDetails": {"text": text, "exception": {"description": text}, "lineNumber": d["lineNumber"], "url": Value::Null}});
    }
    json!({"result": {"type": "object", "value": remote_to_json(&r["result"])}})
}

/// Converts a BiDi RemoteValue into plain JSON.
pub(crate) fn remote_to_json(v: &Value) -> Value {
    let val = &v["value"];
    match v["type"].as_str().unwrap_or("") {
        "undefined" | "null" => Value::Null,
        "string" | "boolean" => val.clone(),
        "number" => match val.as_str() {
            Some("NaN" | "Infinity" | "-Infinity" | "-0") => Value::Null,
            _ => val.clone(),
        },
        "bigint" => val.clone(),
        "array" | "set" | "nodelist" | "htmlcollection" => Value::Array(val.as_array().into_iter().flatten().map(remote_to_json).collect()),
        "object" | "map" => {
            let mut m = Map::new();
            for pair in val.as_array().into_iter().flatten() {
                let k = match &pair[0] {
                    Value::String(s) => s.clone(),
                    other => remote_to_json(other).to_string(),
                };
                m.insert(k, remote_to_json(&pair[1]));
            }
            Value::Object(m)
        }
        "date" | "regexp" => val.clone(),
        _ => Value::Null,
    }
}

fn cookie_from_bidi(c: &Value) -> Value {
    let same = match c["sameSite"].as_str() {
        Some("lax") => Some("Lax"),
        Some("strict") => Some("Strict"),
        Some("none") => Some("None"),
        _ => None,
    };
    let mut o = json!({
        "name": c["name"], "value": c["value"]["value"], "domain": c["domain"], "path": c["path"],
        "httpOnly": c["httpOnly"], "secure": c["secure"],
        "expires": c.get("expiry").and_then(Value::as_f64).unwrap_or(-1.0),
    });
    if let Some(s) = same {
        o["sameSite"] = json!(s);
    }
    o
}

fn cookie_to_bidi(c: &Value) -> Value {
    let mut o = json!({
        "name": c["name"], "value": {"type": "string", "value": c["value"]}, "domain": c["domain"],
        "path": c["path"], "httpOnly": c["httpOnly"], "secure": c["secure"],
    });
    if let Some(e) = c.get("expires").and_then(Value::as_f64) {
        o["expiry"] = json!(e.round() as i64);
    }
    if let Some(s) = c["sameSite"].as_str() {
        o["sameSite"] = json!(s.to_lowercase());
    }
    o
}

/// BiDi event -> zero or more CDP-shaped events.
pub(crate) fn map_event(method: &str, p: &Value) -> Vec<Event> {
    let ctx = p["context"].as_str().or_else(|| p["source"]["context"].as_str()).map(str::to_string);
    let ev = |m: &str, params: Value| Event { method: m.into(), params, session_id: ctx.clone() };
    match method {
        "network.beforeRequestSent" => vec![ev("Network.requestWillBeSent", json!({"requestId": p["request"]["request"], "type": "Fetch"}))],
        "network.responseCompleted" => vec![ev("Network.loadingFinished", json!({"requestId": p["request"]["request"]}))],
        "network.fetchError" => vec![ev("Network.loadingFailed", json!({"requestId": p["request"]["request"]}))],
        "browsingContext.load" => vec![ev("Page.frameNavigated", json!({"frame": {"id": p["context"], "url": p["url"]}})), ev("Page.loadEventFired", json!({}))],
        "browsingContext.contextDestroyed" if p["parent"].is_null() => {
            vec![Event { method: "Target.targetDestroyed".into(), params: json!({"targetId": p["context"]}), session_id: None }]
        }
        "log.entryAdded" => {
            let frame = &p["stackTrace"]["callFrames"][0];
            vec![ev("Log.entryAdded", json!({"entry": {"level": p["level"], "text": p["text"], "url": frame["url"], "lineNumber": frame["lineNumber"]}}))]
        }
        _ => vec![],
    }
}

fn stop_cast(conn: &Conn, ctx: &str) {
    if let Some(st) = &conn.bidi {
        if let Some(h) = st.casts.lock().unwrap().remove(ctx) {
            h.abort();
        }
    }
}

/// Screencast by polling JPEG screenshots; unchanged frames are skipped and the sleep backs off.
fn start_cast(conn: &Arc<Conn>, ctx: String, to: Duration) {
    stop_cast(conn, &ctx);
    let c = conn.clone();
    let key = ctx.clone();
    let h = tokio::spawn(async move {
        let mut last = String::new();
        let mut seq = 0u64;
        let mut idle = Duration::from_millis(40);
        loop {
            match c.raw_call("browsingContext.captureScreenshot", json!({"context": ctx, "format": {"type": "image/jpeg", "quality": 0.7}}), None, to).await {
                Ok(r) => {
                    let data = r["data"].as_str().unwrap_or("").to_string();
                    if !data.is_empty() && data != last {
                        seq += 1;
                        let dims = jpeg_size(&data);
                        c.emit(Event {
                            method: "Page.screencastFrame".into(),
                            params: json!({"data": data, "sessionId": seq, "metadata": {"deviceWidth": dims.0, "deviceHeight": dims.1}}),
                            session_id: Some(ctx.clone()),
                        });
                        last = data;
                        idle = Duration::from_millis(40);
                    } else {
                        idle = (idle * 2).min(Duration::from_millis(500));
                    }
                }
                Err(Error::Closed) => break,
                Err(_) => idle = (idle * 2).min(Duration::from_millis(500)),
            }
            tokio::time::sleep(idle).await;
        }
    });
    if let Some(st) = &conn.bidi {
        st.casts.lock().unwrap().insert(key, h);
    }
}

/// Width and height from a base64 JPEG's SOF marker (0 when unknown).
fn jpeg_size(b64: &str) -> (u32, u32) {
    let Ok(b) = base64::engine::general_purpose::STANDARD.decode(b64) else { return (0, 0) };
    let mut i = 2;
    while i + 9 < b.len() {
        if b[i] != 0xFF {
            i += 1;
            continue;
        }
        let m = b[i + 1];
        if (0xC0..=0xCF).contains(&m) && !matches!(m, 0xC4 | 0xC8 | 0xCC) {
            return (u16::from_be_bytes([b[i + 7], b[i + 8]]) as u32, u16::from_be_bytes([b[i + 5], b[i + 6]]) as u32);
        }
        i += 2 + u16::from_be_bytes([b[i + 2], b[i + 3]]) as usize;
    }
    (0, 0)
}

#[cfg(test)]
mod unit {
    use super::*;

    #[test]
    fn remote_values_become_json() {
        let v = json!({"type": "object", "value": [["a", {"type": "number", "value": 1}], ["b", {"type": "array", "value": [{"type": "string", "value": "x"}, {"type": "null"}]}]]});
        assert_eq!(remote_to_json(&v), json!({"a": 1, "b": ["x", null]}));
        assert_eq!(remote_to_json(&json!({"type": "number", "value": "NaN"})), Value::Null);
    }

    #[test]
    fn cookies_round_trip() {
        let cdp = json!({"name": "a", "value": "b", "domain": "x.test", "path": "/", "httpOnly": true, "secure": false, "expires": 100.0, "sameSite": "Lax"});
        let b = cookie_to_bidi(&cdp);
        assert_eq!(b["sameSite"], "lax");
        assert_eq!(b["value"], json!({"type": "string", "value": "b"}));
        let mut back = b.clone();
        back["expiry"] = json!(100);
        assert_eq!(cookie_from_bidi(&back)["sameSite"], "Lax");
    }

    #[test]
    fn events_are_mapped_onto_their_context() {
        let e = map_event("network.beforeRequestSent", &json!({"context": "C1", "request": {"request": "r1"}}));
        assert_eq!(e[0].method, "Network.requestWillBeSent");
        assert_eq!(e[0].session_id.as_deref(), Some("C1"));
        assert_eq!(e[0].params["requestId"], "r1");
        assert!(map_event("unknown.event", &json!({})).is_empty());
    }
}
