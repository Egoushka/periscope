//! One WebSocket, many in-flight calls. Speaks the shared envelope of CDP and BiDi:
//! `{id, method, params}` out; `{id, result|error}` and `{method, params}` events in.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::sync::{broadcast, mpsc, oneshot};
use tokio_tungstenite::tungstenite::Message;

use crate::error::{Error, Result};

#[derive(Debug, Clone)]
pub(crate) struct Event {
    pub method: String,
    pub params: Value,
    /// CDP flat-session id the event belongs to.
    pub session_id: Option<String>,
}

pub(crate) const CLOSED_EVENT: &str = "periscope.closed";

type Pending = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value>>>>>;

pub(crate) struct Conn {
    tx: mpsc::UnboundedSender<Message>,
    pending: Pending,
    events: broadcast::Sender<Event>,
    next_id: AtomicU64,
    closed: Arc<AtomicBool>,
    pub timeout: Duration,
    /// Set for WebDriver BiDi: CDP-shaped calls are translated and BiDi events mapped (see `bidi.rs`).
    pub(crate) bidi: Option<crate::bidi::State>,
    me: std::sync::Weak<Conn>,
}

impl Conn {
    pub async fn connect(url: &str, timeout: Duration, token: Option<&str>) -> Result<Arc<Conn>> {
        Self::connect_with(url, timeout, false, token).await
    }

    pub async fn connect_with(url: &str, timeout: Duration, bidi: bool, token: Option<&str>) -> Result<Arc<Conn>> {
        use tokio_tungstenite::tungstenite::client::IntoClientRequest;
        let mut req = url.into_client_request().map_err(|e| Error::Connect(format!("websocket {url}: {e}")))?;
        if let Some(t) = token {
            let mut v = tokio_tungstenite::tungstenite::http::HeaderValue::from_str(&format!("Bearer {t}"))
                .map_err(|_| Error::Connect("engine token is not a valid header value".into()))?;
            v.set_sensitive(true);
            req.headers_mut().insert(tokio_tungstenite::tungstenite::http::header::AUTHORIZATION, v);
        }
        let fut = tokio_tungstenite::connect_async(req);
        let (ws, _) = tokio::time::timeout(timeout, fut)
            .await
            .map_err(|_| Error::Connect(format!("websocket handshake with {url} timed out")))?
            .map_err(|e| Error::Connect(format!("websocket {url}: {e}")))?;
        let (mut sink, mut stream) = ws.split();
        let (tx, mut rx) = mpsc::unbounded_channel::<Message>();
        let pending: Pending = Arc::default();
        let (events, _) = broadcast::channel(4096);
        let closed = Arc::new(AtomicBool::new(false));

        tokio::spawn(async move {
            while let Some(m) = rx.recv().await {
                if sink.send(m).await.is_err() {
                    break;
                }
            }
            let _ = sink.close().await;
        });

        let conn = Arc::new_cyclic(|me| Conn {
            tx: tx.clone(),
            pending: pending.clone(),
            events: events.clone(),
            next_id: AtomicU64::new(1),
            closed: closed.clone(),
            timeout,
            bidi: bidi.then(crate::bidi::State::default),
            me: me.clone(),
        });

        tokio::spawn(async move {
            while let Some(msg) = stream.next().await {
                match msg {
                    Ok(Message::Text(t)) => dispatch(t.as_str(), &pending, &events, bidi),
                    Ok(Message::Ping(p)) => {
                        let _ = tx.send(Message::Pong(p));
                    }
                    Ok(Message::Close(_)) | Err(_) => break,
                    Ok(_) => {}
                }
            }
            closed.store(true, Ordering::SeqCst);
            let drained: Vec<_> = pending.lock().unwrap().drain().collect();
            for (_, s) in drained {
                let _ = s.send(Err(Error::Closed));
            }
            let _ = events.send(Event { method: CLOSED_EVENT.into(), params: Value::Null, session_id: None });
        });
        Ok(conn)
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    /// How many calls were sent on this connection so far.
    pub(crate) fn calls_sent(&self) -> u64 {
        self.next_id.load(Ordering::SeqCst) - 1
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.events.subscribe()
    }

    pub async fn call(&self, method: &str, params: Value, session: Option<&str>) -> Result<Value> {
        self.call_timeout(method, params, session, self.timeout).await
    }

    pub async fn call_timeout(&self, method: &str, params: Value, session: Option<&str>, timeout: Duration) -> Result<Value> {
        if self.bidi.is_some() {
            let me = self.me.upgrade().ok_or(Error::Closed)?;
            return crate::bidi::translate(&me, method, params, session, timeout).await;
        }
        self.raw_call(method, params, session, timeout).await
    }

    /// Sends one CDP call and drops its answer. Calls posted one after another arrive in that order.
    pub(crate) fn post(&self, method: &str, params: Value, session: Option<&str>) {
        let mut msg = json!({"id": self.next_id.fetch_add(1, Ordering::SeqCst), "method": method, "params": params});
        if let Some(s) = session {
            msg["sessionId"] = json!(s);
        }
        let _ = self.tx.send(Message::text(msg.to_string()));
    }

    pub(crate) fn emit(&self, ev: Event) {
        let _ = self.events.send(ev);
    }

    /// One call on the wire, no translation.
    pub async fn raw_call(&self, method: &str, params: Value, session: Option<&str>, timeout: Duration) -> Result<Value> {
        if self.is_closed() {
            return Err(Error::Closed);
        }
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let (otx, orx) = oneshot::channel();
        self.pending.lock().unwrap().insert(id, otx);
        let mut msg = json!({"id": id, "method": method, "params": params});
        if let Some(s) = session {
            msg["sessionId"] = json!(s);
        }
        if self.tx.send(Message::text(msg.to_string())).is_err() {
            self.pending.lock().unwrap().remove(&id);
            return Err(Error::Closed);
        }
        match tokio::time::timeout(timeout, orx).await {
            Ok(Ok(r)) => r,
            Ok(Err(_)) => Err(Error::Closed),
            Err(_) => {
                self.pending.lock().unwrap().remove(&id);
                Err(Error::Timeout(format!("{method} got no answer in {timeout:?}")))
            }
        }
    }

    pub fn shutdown(&self) {
        let _ = self.tx.send(Message::Close(None));
    }
}

fn dispatch(text: &str, pending: &Pending, events: &broadcast::Sender<Event>, bidi: bool) {
    let Ok(v) = serde_json::from_str::<Value>(text) else { return };
    let kind = v.get("type").and_then(Value::as_str);
    if let Some(id) = v.get("id").and_then(Value::as_u64) {
        let is_resp = v.get("result").is_some() || v.get("error").is_some() || matches!(kind, Some("success" | "error"));
        if is_resp {
            let res = match v.get("error") {
                Some(Value::Object(e)) => Err(Error::Protocol {
                    code: e.get("code").and_then(Value::as_i64),
                    message: e.get("message").and_then(Value::as_str).unwrap_or("").to_string(),
                }),
                Some(Value::String(code)) => {
                    let msg = v.get("message").and_then(Value::as_str).unwrap_or("");
                    Err(Error::Protocol { code: None, message: format!("{code}: {msg}") })
                }
                _ => Ok(v.get("result").cloned().unwrap_or(Value::Null)),
            };
            if let Some(s) = pending.lock().unwrap().remove(&id) {
                let _ = s.send(res);
            }
            return;
        }
    }
    if let Some(method) = v.get("method").and_then(Value::as_str) {
        if bidi {
            for e in crate::bidi::map_event(method, v.get("params").unwrap_or(&Value::Null)) {
                let _ = events.send(e);
            }
            return;
        }
        let _ = events.send(Event {
            method: method.to_string(),
            params: v.get("params").cloned().unwrap_or(Value::Null),
            session_id: v.get("sessionId").and_then(Value::as_str).map(str::to_string),
        });
    }
}
