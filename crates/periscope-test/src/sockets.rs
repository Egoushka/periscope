//! Routing a page's WebSockets. The page gets a stand-in for `WebSocket` (`js/sockets.js`) that reports each socket and
//! obeys the messages it is sent; whoever routes decides what a socket does.

use std::time::Duration;

use periscope_driver::{PageEvent, PageEvents};
use serde_json::{json, Value};
use tokio::time::{timeout_at, Instant};

use crate::error::{Error, ErrorKind, Result};
use crate::page::Page;

const SHIM: &str = include_str!("../js/sockets.js");
const BINDING: &str = "__periscopeWsSend";

/// What a routed socket reports. `document` names the document it lives in; a socket's id is only its own in there.
#[derive(Debug, Clone)]
pub struct SocketReport {
    /// `None` when every document of the page is gone.
    pub document: Option<i64>,
    /// `{socket, type, ...}`, with `type` one of `created` (`url`, `protocols`), `pageMessage` and `serverMessage`
    /// (`text` or `base64`), `pageClose` and `serverClose` (`code`, `reason`). `{type: "gone"}` when the document ended.
    pub message: Value,
}

impl SocketReport {
    pub(crate) fn of(e: &PageEvent) -> Option<SocketReport> {
        let gone = || json!({"type": "gone"});
        match e.method.as_str() {
            "Runtime.bindingCalled" if e.params["name"] == BINDING => Some(SocketReport {
                document: e.params["executionContextId"].as_i64(),
                message: serde_json::from_str(e.params["payload"].as_str()?).ok()?,
            }),
            "Runtime.executionContextDestroyed" => Some(SocketReport { document: e.params["executionContextId"].as_i64(), message: gone() }),
            "Runtime.executionContextsCleared" => Some(SocketReport { document: None, message: gone() }),
            _ => None,
        }
    }
}

/// The sockets of one page, as they report.
pub struct Sockets {
    events: PageEvents,
}

impl Sockets {
    pub async fn next(&mut self, limit: Duration) -> Result<SocketReport> {
        let deadline = Instant::now() + limit;
        loop {
            match timeout_at(deadline, self.events.next()).await {
                Ok(Some(e)) => {
                    if let Some(report) = SocketReport::of(&e) {
                        return Ok(report);
                    }
                }
                Ok(None) => return Err(Error::new(ErrorKind::Closed, "the page closed while waiting for a WebSocket")),
                Err(_) => return Err(Error::new(ErrorKind::Timeout, format!("no WebSocket reported anything in {} ms", limit.as_millis()))),
            }
        }
    }
}

impl Page {
    /// Every WebSocket the page opens from now on waits for `answer_sockets` before it does anything.
    pub async fn route_web_sockets(&self) -> Result<Sockets> {
        let events = self.events();
        self.stand_in_for_sockets().await?;
        Ok(Sockets { events })
    }

    pub(crate) async fn stand_in_for_sockets(&self) -> Result<()> {
        let page = &self.inner.page;
        // Together, because a page that is held answers none of them before it goes on.
        let (runtime, bound, later, now) = tokio::join!(
            biased;
            self.enable_runtime_events(),
            page.protocol_call("Runtime.addBinding", json!({"name": BINDING})),
            page.add_init_script_for_new_documents(SHIM),
            page.protocol_call("Runtime.evaluate", json!({"expression": SHIM})),
        );
        runtime?;
        bound?;
        later?;
        now?;
        Ok(())
    }

    /// Tells sockets of one document what to do, in order. Each message is `{socket, type, ...}`, with `type` one of
    /// `passthrough`, `connect`, `open`, `toPage` and `toServer` (`text` or `base64`), `closePage` and `closeServer`
    /// (`code?`, `reason?`).
    pub async fn answer_sockets(&self, document: i64, messages: &[Value]) -> Result<()> {
        let call = format!("__periscopeSockets({})", Value::from(messages));
        self.inner.page.protocol_call("Runtime.evaluate", json!({"expression": call, "contextId": document})).await?;
        Ok(())
    }
}
