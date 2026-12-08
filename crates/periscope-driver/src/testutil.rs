//! In-process fake browser endpoint for tests: a TCP listener that answers `/json/version` over HTTP
//! and speaks the CDP/BiDi envelope over WebSocket. No real browser involved.

#![allow(dead_code)]

use std::sync::{Arc, Mutex};

use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::io::AsyncWriteExt;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

#[derive(Debug, Clone)]
pub struct Call {
    pub method: String,
    pub params: Value,
    pub session: Option<String>,
}

pub enum Reply {
    Ok(Value),
    Err(i64, &'static str),
    /// Never answer (timeout tests).
    Silent,
    /// Close the socket without answering.
    Hangup,
}

impl Reply {
    pub fn ok(v: Value) -> Reply {
        Reply::Ok(v)
    }
}

type Handler = dyn Fn(&Call) -> (Reply, Vec<Value>) + Send + Sync;

pub struct Fake {
    pub http: String,
    pub ws: String,
    pub calls: Arc<Mutex<Vec<Call>>>,
    /// The `Authorization` header of every HTTP and WebSocket request, in arrival order.
    pub auth: Arc<Mutex<Vec<Option<String>>>>,
    push: mpsc::UnboundedSender<String>,
}

impl Fake {
    /// Sends a raw message to the connected client.
    pub fn push(&self, v: Value) {
        let _ = self.push.send(v.to_string());
    }
    /// A CDP event on a flat session.
    pub fn event(&self, session: &str, method: &str, params: Value) {
        self.push(json!({"method": method, "params": params, "sessionId": session}));
    }
    pub fn methods(&self) -> Vec<String> {
        self.calls.lock().unwrap().iter().map(|c| c.method.clone()).collect()
    }
    pub fn calls_of(&self, method: &str) -> Vec<Call> {
        self.calls.lock().unwrap().iter().filter(|c| c.method == method).cloned().collect()
    }
}

pub async fn start(handler: impl Fn(&Call) -> (Reply, Vec<Value>) + Send + Sync + 'static) -> Fake {
    let handler: Arc<Handler> = Arc::new(handler);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let calls = Arc::new(Mutex::new(Vec::new()));
    let (ptx, prx) = mpsc::unbounded_channel::<String>();
    let prx = Arc::new(tokio::sync::Mutex::new(prx));
    let c2 = calls.clone();
    let auth = Arc::new(Mutex::new(Vec::new()));
    let a2 = auth.clone();
    tokio::spawn(async move {
        loop {
            let Ok((sock, _)) = listener.accept().await else { return };
            let (h, c, p, a) = (handler.clone(), c2.clone(), prx.clone(), a2.clone());
            tokio::spawn(serve(sock, port, h, c, p, a));
        }
    });
    Fake { http: format!("http://127.0.0.1:{port}"), ws: format!("ws://127.0.0.1:{port}/devtools/browser/fake"), calls, auth, push: ptx }
}

async fn serve(mut sock: TcpStream, port: u16, handler: Arc<Handler>, calls: Arc<Mutex<Vec<Call>>>, push: Arc<tokio::sync::Mutex<mpsc::UnboundedReceiver<String>>>, auth: Arc<Mutex<Vec<Option<String>>>>) {
    let mut peek = [0u8; 256];
    let n = sock.peek(&mut peek).await.unwrap_or(0);
    if String::from_utf8_lossy(&peek[..n]).starts_with("GET /json/version") {
        let body = json!({"Browser": "HeadlessChrome/131.0.1", "webSocketDebuggerUrl": format!("ws://127.0.0.1:{port}/devtools/browser/fake")}).to_string();
        let resp = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        let mut req = vec![0u8; 4096];
        let n = tokio::io::AsyncReadExt::read(&mut sock, &mut req).await.unwrap_or(0);
        let head = String::from_utf8_lossy(&req[..n]).to_string();
        auth.lock().unwrap().push(head.lines().find_map(|l| l.strip_prefix("Authorization: ")).map(str::to_string));
        let _ = sock.write_all(resp.as_bytes()).await;
        let _ = sock.shutdown().await;
        return;
    }
    let seen = auth.clone();
    let cb = move |r: &tokio_tungstenite::tungstenite::handshake::server::Request, resp| {
        seen.lock().unwrap().push(r.headers().get("authorization").and_then(|v| v.to_str().ok()).map(str::to_string));
        Ok(resp)
    };
    let Ok(ws) = tokio_tungstenite::accept_hdr_async(sock, cb).await else { return };
    let (mut sink, mut stream) = ws.split();
    let mut push = push.lock().await;
    loop {
        tokio::select! {
            m = stream.next() => {
                let Some(Ok(Message::Text(t))) = m else { return };
                let v: Value = serde_json::from_str(t.as_str()).unwrap();
                let call = Call { method: v["method"].as_str().unwrap_or("").into(), params: v["params"].clone(), session: v["sessionId"].as_str().map(str::to_string) };
                calls.lock().unwrap().push(call.clone());
                let (reply, events) = handler(&call);
                let mut out = json!({"id": v["id"]});
                if let Some(s) = &call.session { out["sessionId"] = json!(s); }
                match reply {
                    Reply::Ok(r) => out["result"] = r,
                    Reply::Err(code, msg) => out["error"] = json!({"code": code, "message": msg}),
                    Reply::Silent => continue,
                    Reply::Hangup => return,
                }
                let _ = sink.send(Message::text(out.to_string())).await;
                for e in events { let _ = sink.send(Message::text(e.to_string())).await; }
            }
            Some(p) = push.recv() => { let _ = sink.send(Message::text(p)).await; }
        }
    }
}

/// Handler for the browser-level calls every page test needs; `eval` answers `Runtime.evaluate`.
pub fn cdp_handler(eval: impl Fn(&str) -> Result<Value, String> + Send + Sync + 'static) -> impl Fn(&Call) -> (Reply, Vec<Value>) + Send + Sync + 'static {
    move |c| match c.method.as_str() {
        "Browser.getVersion" => (Reply::ok(json!({"product": "HeadlessChrome/131.0.1"})), vec![]),
        "Target.createBrowserContext" => (Reply::ok(json!({"browserContextId": "CTX1"})), vec![]),
        "Target.createTarget" => (Reply::ok(json!({"targetId": "T1"})), vec![]),
        "Target.attachToTarget" => (Reply::ok(json!({"sessionId": "S1"})), vec![]),
        "Page.navigate" => (
            Reply::ok(json!({"frameId": "F", "loaderId": "L"})),
            vec![json!({"method": "Page.loadEventFired", "params": {"timestamp": 1}, "sessionId": "S1"})],
        ),
        "Runtime.evaluate" => {
            let expr = c.params["expression"].as_str().unwrap_or("");
            match eval(expr) {
                Ok(v) => (Reply::ok(json!({"result": {"type": "object", "value": v}})), vec![]),
                Err(d) => (Reply::ok(json!({"result": {"type": "object"}, "exceptionDetails": {"text": "Uncaught", "exception": {"description": d}}})), vec![]),
            }
        }
        _ => (Reply::ok(json!({})), vec![]),
    }
}

/// JSON -> BiDi RemoteValue, for fake `script.evaluate` answers.
pub fn to_remote(v: &Value) -> Value {
    match v {
        Value::Null => json!({"type": "null"}),
        Value::Bool(b) => json!({"type": "boolean", "value": b}),
        Value::Number(n) => json!({"type": "number", "value": n}),
        Value::String(s) => json!({"type": "string", "value": s}),
        Value::Array(a) => json!({"type": "array", "value": a.iter().map(to_remote).collect::<Vec<_>>()}),
        Value::Object(o) => json!({"type": "object", "value": o.iter().map(|(k, v)| json!([k, to_remote(v)])).collect::<Vec<_>>()}),
    }
}

/// Handler for the BiDi calls every page test needs; `eval` answers `script.evaluate`.
pub fn bidi_handler(eval: impl Fn(&str) -> Result<Value, String> + Send + Sync + 'static) -> impl Fn(&Call) -> (Reply, Vec<Value>) + Send + Sync + 'static {
    move |c| match c.method.as_str() {
        "session.new" => (Reply::ok(json!({"sessionId": "SES", "capabilities": {"browserName": "firefox", "browserVersion": "130.0"}})), vec![]),
        "browser.createUserContext" => (Reply::ok(json!({"userContext": "UC1"})), vec![]),
        "browsingContext.create" => (Reply::ok(json!({"context": "BC1"})), vec![]),
        "browsingContext.navigate" => (Reply::ok(json!({"navigation": "N1", "url": c.params["url"]})), vec![]),
        "browsingContext.getTree" => (Reply::ok(json!({"contexts": [{"context": "BC0", "url": "about:blank", "children": [], "parent": null, "userContext": "default"}]})), vec![]),
        "browsingContext.captureScreenshot" => (Reply::ok(json!({"data": "AAEC"})), vec![]),
        "script.evaluate" => {
            let expr = c.params["expression"].as_str().unwrap_or("");
            match eval(expr) {
                Ok(v) => (Reply::ok(json!({"type": "success", "realm": "R", "result": to_remote(&v)})), vec![]),
                Err(d) => (Reply::ok(json!({"type": "exception", "realm": "R", "exceptionDetails": {"text": d, "lineNumber": 0, "columnNumber": 0}})), vec![]),
            }
        }
        _ => (Reply::ok(json!({})), vec![]),
    }
}
