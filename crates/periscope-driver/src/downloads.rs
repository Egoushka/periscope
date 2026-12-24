//! Files a page downloads, for a test context. The browser names each file by the download's id inside a directory the
//! caller owns.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::json;
use tokio::sync::{broadcast, watch, OnceCell};

use crate::browser::{BrowserInner, Context};
use crate::conn::CLOSED_EVENT;
use crate::error::{Error, Result};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DownloadEnd {
    Completed(Option<PathBuf>),
    Canceled,
}

pub(crate) struct Downloads {
    started: OnceCell<()>,
    ended: watch::Sender<HashMap<String, DownloadEnd>>,
}

impl Default for Downloads {
    fn default() -> Self {
        Downloads { started: OnceCell::new(), ended: watch::channel(HashMap::new()).0 }
    }
}

impl Context {
    /// Writes this context's downloads to `dir`. A page then reports `Page.downloadWillBegin` for each.
    pub async fn accept_downloads(&self, dir: &Path) -> Result<()> {
        let Some(ctx) = &self.ctx else {
            return Err(Error::Unsupported("downloads need an isolated context".into()));
        };
        self.browser.downloads.started.get_or_init(|| async { follow(&self.browser) }).await;
        let p = json!({"behavior": "allowAndName", "browserContextId": ctx, "downloadPath": dir, "eventsEnabled": true});
        self.browser.conn.call("Browser.setDownloadBehavior", p, None).await.map(|_| ())
    }

    /// Waits until a download ends. The caller bounds the wait.
    pub async fn download_end(&self, guid: &str) -> Result<DownloadEnd> {
        let mut rx = self.browser.downloads.ended.subscribe();
        loop {
            if let Some(end) = rx.borrow_and_update().get(guid) {
                return Ok(end.clone());
            }
            if self.browser.conn.is_closed() || rx.changed().await.is_err() {
                return Err(Error::Closed);
            }
        }
    }

    pub async fn cancel_download(&self, guid: &str) -> Result<()> {
        let p = json!({"guid": guid, "browserContextId": self.ctx});
        self.browser.conn.call("Browser.cancelDownload", p, None).await.map(|_| ())
    }
}

fn follow(browser: &Arc<BrowserInner>) {
    let mut rx = browser.conn.subscribe();
    let weak = Arc::downgrade(browser);
    tokio::spawn(async move {
        loop {
            match rx.recv().await {
                Ok(ev) if ev.method == CLOSED_EVENT => break,
                Ok(ev) if ev.method == "Browser.downloadProgress" => {
                    let end = match ev.params["state"].as_str() {
                        Some("completed") => DownloadEnd::Completed(ev.params["filePath"].as_str().map(PathBuf::from)),
                        Some("canceled") => DownloadEnd::Canceled,
                        _ => continue,
                    };
                    let (Some(browser), Some(guid)) = (weak.upgrade(), ev.params["guid"].as_str()) else { continue };
                    browser.downloads.ended.send_modify(|m| {
                        m.insert(guid.to_string(), end);
                    });
                }
                Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(_) => break,
            }
        }
        // Wakes the waiters, which then see the closed connection.
        if let Some(browser) = weak.upgrade() {
            browser.downloads.ended.send_modify(|_| {});
        }
    });
}
