//! `alert`, `confirm`, `prompt` and `beforeunload` dialogs. The page stands still while one is open, so a dialog nobody
//! takes is closed at once.

use std::time::Duration;

use serde_json::json;
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver};
use tokio::time::timeout;

use crate::error::{Error, ErrorKind, Result};
use crate::page::Page;

#[derive(Debug, Clone)]
pub struct Dialog {
    /// `alert`, `confirm`, `prompt` or `beforeunload`.
    pub kind: String,
    pub message: String,
    /// What a prompt's field holds when it opens.
    pub default_value: String,
}

/// The dialogs of a page from the moment this was made. Each one waits for `accept_dialog` or `dismiss_dialog`; once
/// this is dropped, they close by themselves again.
pub struct Dialogs {
    queue: UnboundedReceiver<Dialog>,
}

impl Dialogs {
    /// Waits for the next dialog.
    pub async fn next(&mut self, limit: Duration) -> Result<Dialog> {
        match timeout(limit, self.queue.recv()).await {
            Ok(Some(d)) => Ok(d),
            Ok(None) => Err(Error::new(ErrorKind::Closed, "page.dialogs: the page closed")),
            Err(_) => Err(Error::new(ErrorKind::Timeout, format!("page.dialogs: Timeout {}ms exceeded.", limit.as_millis()))),
        }
    }

    pub(crate) async fn recv(&mut self) -> Option<Dialog> {
        self.queue.recv().await
    }
}

impl Page {
    /// Takes the dialogs of this page from now on, in place of whoever took them before.
    pub fn dialogs(&self) -> Dialogs {
        let (tx, queue) = unbounded_channel();
        *self.inner.dialogs.lock().unwrap() = Some(tx);
        Dialogs { queue }
    }

    /// Accepts the open dialog; `text` is the answer to a prompt.
    pub async fn accept_dialog(&self, text: Option<&str>) -> Result<()> {
        let mut params = json!({"accept": true});
        if let Some(t) = text {
            params["promptText"] = json!(t);
        }
        self.inner.page.protocol_call("Page.handleJavaScriptDialog", params).await?;
        Ok(())
    }

    pub async fn dismiss_dialog(&self) -> Result<()> {
        self.inner.page.protocol_call("Page.handleJavaScriptDialog", json!({"accept": false})).await?;
        Ok(())
    }

    pub(crate) fn watch_dialogs(&self) {
        let mut events = self.events();
        let page = std::sync::Arc::downgrade(&self.inner);
        tokio::spawn(async move {
            while let Some(e) = events.next().await {
                if e.method != "Page.javascriptDialogOpening" {
                    continue;
                }
                let Some(inner) = page.upgrade() else { return };
                let text = |k: &str| e.params[k].as_str().unwrap_or("").to_string();
                let dialog = Dialog { kind: text("type"), message: text("message"), default_value: text("defaultPrompt") };
                // Leaving goes on, as in Playwright; everything else is answered with no.
                let accept = dialog.kind == "beforeunload";
                let taken = inner.dialogs.lock().unwrap().as_ref().is_some_and(|tx| tx.send(dialog).is_ok());
                if !taken {
                    inner.page.post("Page.handleJavaScriptDialog", json!({"accept": accept}));
                }
            }
        });
    }
}
