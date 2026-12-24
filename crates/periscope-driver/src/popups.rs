//! Windows opened by a page, for a test context. The browser holds every new window before its first request, so the
//! caller can set it up (init scripts, viewport) and then let it go on.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};
use tokio::sync::{broadcast, mpsc, OnceCell};

use crate::browser::{BrowserInner, Context};
use crate::conn::CLOSED_EVENT;
use crate::error::{Error, Result};
use crate::page::Page;

/// A window that has not made a request yet. It answers few calls before `resume`: one opened with `noopener` answers
/// none, so anything it needs beforehand is sent with `Page::post`.
#[derive(Clone)]
pub struct Popup {
    pub page: Page,
    /// Target id of the page that opened it.
    pub opener: String,
    resumed: Arc<AtomicBool>,
}

impl Popup {
    pub fn resume(&self) {
        if !self.resumed.swap(true, Ordering::SeqCst) {
            self.page.post("Runtime.runIfWaitingForDebugger", json!({}));
        }
    }
}

#[derive(Default)]
pub(crate) struct Popups {
    started: OnceCell<()>,
    listeners: Mutex<HashMap<String, Vec<mpsc::UnboundedSender<Popup>>>>,
}

impl Popups {
    /// Ends the streams of a context that closes.
    pub(crate) fn forget(&self, ctx: &str) {
        self.listeners.lock().unwrap().remove(ctx);
    }
}

impl Context {
    /// Every window this context's pages open from now on, held until `Popup::resume`.
    pub async fn popups(&self) -> Result<mpsc::UnboundedReceiver<Popup>> {
        let Some(ctx) = &self.ctx else {
            return Err(Error::Unsupported("popups need an isolated context".into()));
        };
        let (tx, rx) = mpsc::unbounded_channel();
        self.browser.popups.listeners.lock().unwrap().entry(ctx.clone()).or_default().push(tx);
        self.browser.popups.started.get_or_try_init(|| start(&self.browser)).await?;
        Ok(rx)
    }
}

async fn start(browser: &Arc<BrowserInner>) -> Result<()> {
    let mut rx = browser.conn.subscribe();
    let weak = Arc::downgrade(browser);
    tokio::spawn(async move {
        loop {
            match rx.recv().await {
                Ok(ev) if ev.method == CLOSED_EVENT => break,
                Ok(ev) if ev.method == "Target.attachedToTarget" && ev.session_id.is_none() && ev.params["waitingForDebugger"] == true => {
                    let Some(browser) = weak.upgrade() else { break };
                    opened(&browser, &ev.params);
                }
                Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(_) => break,
            }
        }
    });
    let p = json!({"autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true, "filter": [{"type": "page"}]});
    browser.conn.call("Target.setAutoAttach", p, None).await.map(|_| ())
}

fn opened(browser: &Arc<BrowserInner>, params: &Value) {
    let Some(session) = params["sessionId"].as_str() else { return };
    let info = &params["targetInfo"];
    let of = |k: &str| info[k].as_str().unwrap_or("").to_string();
    let (target, opener, ctx) = (of("targetId"), of("openerId"), of("browserContextId"));
    let mut listeners = browser.popups.listeners.lock().unwrap();
    let Some(list) = listeners.get_mut(&ctx).filter(|_| !opener.is_empty()) else {
        // A page the driver made itself, or one nobody asked about.
        browser.conn.post("Runtime.runIfWaitingForDebugger", json!({}), Some(session));
        browser.conn.post("Target.detachFromTarget", json!({"sessionId": session}), None);
        return;
    };
    let popup = Popup { page: Page::adopt(browser, Some(ctx.clone()), target, session.to_string()), opener, resumed: Arc::default() };
    list.retain(|tx| tx.send(popup.clone()).is_ok());
    if list.is_empty() {
        listeners.remove(&ctx);
        popup.resume();
    }
}
