//! Files a page downloads: kept for a test context, quarantined for a session. The browser names each file by the download's id inside a directory the
//! caller owns.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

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

/// Limits on what one session's pages may leave on the engine's disk.
pub const MAX_FILE_BYTES: u64 = 100 * 1024 * 1024;
pub const MAX_FILES: usize = 20;
pub const MAX_ALL_BYTES: u64 = 200 * 1024 * 1024;
/// Downloads running at once over all sessions of the browser: the event of a starting one does not say whose it is.
pub const MAX_RUNNING: usize = 5;
const MAX_NAME_CHARS: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuarantinedFile {
    pub guid: String,
    /// The name the page suggested: page text, never a path.
    pub name: String,
}

/// The finished downloads of one context.
pub struct Quarantine {
    files: Arc<Mutex<Vec<QuarantinedFile>>>,
    task: tokio::task::JoinHandle<()>,
}

impl Quarantine {
    pub fn files(&self) -> Vec<QuarantinedFile> {
        self.files.lock().unwrap().clone()
    }
}

impl Drop for Quarantine {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Context {
    /// Writes this context's downloads to `dir` (a path on the engine's side) under the browser's own ids, and stops
    /// a download that passes the limits. When this fails the context is left refusing downloads.
    pub async fn quarantine_downloads(&self, dir: &Path) -> Result<Quarantine> {
        let Some(ctx) = self.ctx.clone() else {
            return Err(Error::Unsupported("downloads need an isolated context".into()));
        };
        let mut rx = self.browser.conn.subscribe();
        let p = json!({"behavior": "allowAndName", "browserContextId": ctx, "downloadPath": dir, "eventsEnabled": true});
        if let Err(e) = self.browser.conn.call("Browser.setDownloadBehavior", p, None).await {
            let _ = deny(&self.browser, &ctx).await;
            return Err(e);
        }
        let files = Arc::new(Mutex::new(Vec::new()));
        let (found, dir, weak) = (files.clone(), dir.to_path_buf(), Arc::downgrade(&self.browser));
        let task = tokio::spawn(async move {
            let mut names: HashMap<String, String> = HashMap::new();
            let mut kept = 0.0;
            loop {
                let ev = match rx.recv().await {
                    Ok(ev) if ev.method == CLOSED_EVENT => break,
                    Ok(ev) => ev,
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(_) => break,
                };
                let Some(browser) = weak.upgrade() else { break };
                let Some(guid) = ev.params["guid"].as_str().map(String::from) else { continue };
                match ev.method.as_str() {
                    "Browser.downloadWillBegin" => {
                        if names.len() >= MAX_RUNNING {
                            cancel(&browser, &ctx, &guid).await;
                        } else {
                            names.insert(guid, ev.params["suggestedFilename"].as_str().unwrap_or("").chars().take(MAX_NAME_CHARS).collect());
                        }
                    }
                    "Browser.downloadProgress" => match ev.params["state"].as_str() {
                        Some("completed") => {
                            let name = names.remove(&guid).unwrap_or_default();
                            // The event names no context, but the file lies in the folder only this context writes to.
                            let ours = ev.params["filePath"].as_str().is_some_and(|f| Path::new(f) == dir.join(&guid));
                            if ours {
                                kept += ev.params["receivedBytes"].as_f64().unwrap_or(0.0);
                                let full = {
                                    let mut f = found.lock().unwrap();
                                    f.push(QuarantinedFile { guid, name });
                                    f.len() >= MAX_FILES || kept >= MAX_ALL_BYTES as f64
                                };
                                if full {
                                    let _ = deny(&browser, &ctx).await;
                                }
                            }
                        }
                        Some("canceled") => {
                            names.remove(&guid);
                        }
                        _ => {
                            let over = ["receivedBytes", "totalBytes"].iter().any(|k| ev.params[*k].as_f64().unwrap_or(0.0) > MAX_FILE_BYTES as f64);
                            // Whose download it is cannot be told yet, and no session may pass the limit.
                            if over {
                                cancel(&browser, &ctx, &guid).await;
                            }
                        }
                    },
                    _ => {}
                }
            }
        });
        Ok(Quarantine { files, task })
    }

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

/// Works only for a download of `ctx`; the browser refuses it for any other, whose own quarantine then does it.
async fn cancel(browser: &BrowserInner, ctx: &str, guid: &str) {
    let _ = browser.conn.call("Browser.cancelDownload", json!({"guid": guid, "browserContextId": ctx}), None).await;
}

async fn deny(browser: &BrowserInner, ctx: &str) -> Result<()> {
    browser.conn.call("Browser.setDownloadBehavior", json!({"behavior": "deny", "browserContextId": ctx}), None).await.map(|_| ())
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
