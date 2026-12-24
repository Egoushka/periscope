//! Files a page downloads: kept for a test context, quarantined for a session. The browser names each file by the download's id inside a directory the
//! caller owns.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde_json::json;
use tokio::sync::{broadcast, watch, OnceCell};

use crate::browser::{BrowserInner, Context};
use crate::conn::{CLOSED_EVENT, Event};
use crate::error::{Error, Result};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DownloadEnd {
    Completed(Option<PathBuf>),
    Canceled,
}

pub(crate) struct Downloads {
    quarantined: OnceCell<()>,
    ledger: Arc<Mutex<Ledger>>,
    started: OnceCell<()>,
    ended: watch::Sender<HashMap<String, DownloadEnd>>,
}

impl Default for Downloads {
    fn default() -> Self {
        Downloads { quarantined: OnceCell::new(), ledger: Arc::default(), started: OnceCell::new(), ended: watch::channel(HashMap::new()).0 }
    }
}

/// Limits on what one session's pages may leave on the engine's disk.
pub const MAX_FILE_BYTES: u64 = 100 * 1024 * 1024;
pub const MAX_FILES: usize = 20;
pub const MAX_ALL_BYTES: u64 = 200 * 1024 * 1024;
/// Downloads running at once over all sessions of the browser.
pub const MAX_RUNNING: usize = 5;
const MAX_NAME_CHARS: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuarantinedFile {
    pub guid: String,
    /// The name the page suggested: page text, never a path.
    pub name: String,
}

/// What the downloads of all sessions of one browser take together. The browser announces a download to every client
/// and does not say whose it is, so one task counts them all here; the sessions only read their own files.
#[derive(Default)]
struct Ledger {
    running: HashMap<String, Running>,
    owners: HashMap<PathBuf, Owner>,
    /// Bytes for all sessions together.
    limit: u64,
}

struct Running {
    name: String,
    bytes: u64,
    /// Being cancelled: it takes no slot from the others.
    refused: bool,
}

struct Owner {
    ctx: String,
    files: Vec<QuarantinedFile>,
    kept: u64,
}

impl Ledger {
    fn counted(&self) -> impl Iterator<Item = &Running> {
        self.running.values().filter(|r| !r.refused)
    }

    fn bytes(&self) -> u64 {
        self.owners.values().map(|o| o.kept).sum::<u64>() + self.counted().map(|r| r.bytes).sum::<u64>()
    }

    /// True when the download must be cancelled.
    fn began(&mut self, guid: &str, name: String) -> bool {
        let refused = self.counted().count() >= MAX_RUNNING || self.bytes() >= self.limit;
        self.running.insert(guid.into(), Running { name, bytes: 0, refused });
        refused
    }

    /// `bytes` is what has arrived or what the server announced, whichever is more. True when it must be cancelled.
    fn grew(&mut self, guid: &str, bytes: u64) -> bool {
        if !self.running.contains_key(guid) {
            self.began(guid, String::new());
        }
        if let Some(r) = self.running.get_mut(guid) {
            r.bytes = r.bytes.max(bytes);
        }
        let over = bytes > MAX_FILE_BYTES || self.bytes() > self.limit;
        let Some(r) = self.running.get_mut(guid) else { return true };
        r.refused |= over;
        r.refused
    }

    /// Hands a finished file to the session whose folder it is in. Returns the context that has had enough.
    fn completed(&mut self, guid: &str, path: Option<&str>, bytes: u64) -> Option<String> {
        let name = self.running.remove(guid).map(|r| r.name).unwrap_or_default();
        let path = Path::new(path?);
        let (_, o) = self.owners.iter_mut().find(|(dir, _)| path == dir.join(guid))?;
        o.kept += bytes;
        o.files.push(QuarantinedFile { guid: guid.into(), name });
        (o.files.len() >= MAX_FILES || o.kept >= MAX_ALL_BYTES).then(|| o.ctx.clone())
    }

    /// Takes one event of the browser. Returns the download to cancel and the contexts that may download no more, or
    /// None when the browser is gone.
    fn heard(&mut self, ev: std::result::Result<Event, broadcast::error::RecvError>) -> Option<(Option<String>, Vec<String>)> {
        let ev = match ev {
            Ok(ev) if ev.method == CLOSED_EVENT => return None,
            Ok(ev) => ev,
            Err(broadcast::error::RecvError::Lagged(_)) => return Some((None, self.lost())),
            Err(_) => return None,
        };
        let Some(guid) = ev.params["guid"].as_str() else { return Some((None, Vec::new())) };
        let bytes = |k: &str| ev.params[k].as_f64().unwrap_or(0.0) as u64;
        let mut full = Vec::new();
        let refused = match (ev.method.as_str(), ev.params["state"].as_str()) {
            ("Browser.downloadWillBegin", _) => {
                self.began(guid, ev.params["suggestedFilename"].as_str().unwrap_or("").chars().take(MAX_NAME_CHARS).collect())
            }
            ("Browser.downloadProgress", Some("completed")) => {
                full.extend(self.completed(guid, ev.params["filePath"].as_str(), bytes("receivedBytes")));
                false
            }
            ("Browser.downloadProgress", Some("canceled")) => {
                self.running.remove(guid);
                false
            }
            ("Browser.downloadProgress", _) => self.grew(guid, bytes("receivedBytes").max(bytes("totalBytes"))),
            _ => false,
        };
        Some((refused.then(|| guid.to_string()), full))
    }

    /// Events were lost, so files may exist that nobody counted: no open session downloads any more. A download
    /// still running is counted again at its next progress event.
    fn lost(&mut self) -> Vec<String> {
        self.running.clear();
        self.contexts()
    }

    fn contexts(&self) -> Vec<String> {
        let mut all: Vec<String> = self.owners.values().map(|o| o.ctx.clone()).collect();
        all.sort();
        all.dedup();
        all
    }
}

/// The finished downloads of one context.
pub struct Quarantine {
    ledger: Arc<Mutex<Ledger>>,
    dir: PathBuf,
}

impl Quarantine {
    pub fn files(&self) -> Vec<QuarantinedFile> {
        self.ledger.lock().unwrap().owners.get(&self.dir).map(|o| o.files.clone()).unwrap_or_default()
    }
}

impl Drop for Quarantine {
    fn drop(&mut self) {
        self.ledger.lock().unwrap().owners.remove(&self.dir);
    }
}

impl Context {
    /// Writes this context's downloads to `dir` (a path on the engine's side) under the browser's own ids, and stops
    /// a download that passes the limits. `limit` bounds the bytes of all sessions of this browser together. When
    /// this fails the context is left refusing downloads.
    pub async fn quarantine_downloads(&self, dir: &Path, limit: u64) -> Result<Quarantine> {
        let Some(ctx) = self.ctx.clone() else {
            return Err(Error::Unsupported("downloads need an isolated context".into()));
        };
        let shared = &self.browser.downloads;
        shared.quarantined.get_or_init(|| async { keep_ledger(&self.browser) }).await;
        {
            let mut l = shared.ledger.lock().unwrap();
            l.limit = limit;
            l.owners.insert(dir.into(), Owner { ctx: ctx.clone(), files: Vec::new(), kept: 0 });
        }
        let made = Quarantine { ledger: shared.ledger.clone(), dir: dir.into() };
        let p = json!({"behavior": "allowAndName", "browserContextId": ctx, "downloadPath": dir, "eventsEnabled": true});
        if let Err(e) = self.browser.conn.call("Browser.setDownloadBehavior", p, None).await {
            let _ = deny(&self.browser, &ctx).await;
            return Err(e);
        }
        Ok(made)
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

/// Ends the downloads of a context that is about to go. The browser reports nothing for them afterwards, so they would
/// hold their slots for good.
pub(crate) async fn release(browser: &BrowserInner, ctx: &str) {
    let running: Vec<String> = {
        let l = browser.downloads.ledger.lock().unwrap();
        if !l.owners.values().any(|o| o.ctx == ctx) {
            return;
        }
        l.running.keys().cloned().collect()
    };
    let _ = deny(browser, ctx).await;
    for guid in running {
        if stop(browser, ctx, &guid).await {
            if let Some(r) = browser.downloads.ledger.lock().unwrap().running.get_mut(&guid) {
                r.refused = true;
            }
        }
    }
}

/// The browser cancels a download only for the context that owns it, and nobody knows which that is.
async fn cancel(browser: &BrowserInner, guid: &str) {
    let all = browser.downloads.ledger.lock().unwrap().contexts();
    for ctx in all {
        if stop(browser, &ctx, guid).await {
            return;
        }
    }
}

/// True when the download is this context's.
async fn stop(browser: &BrowserInner, ctx: &str, guid: &str) -> bool {
    browser.conn.call("Browser.cancelDownload", json!({"guid": guid, "browserContextId": ctx}), None).await.is_ok()
}

/// Counts every download of the browser. It never waits for an answer, so that it falls behind on no event.
fn keep_ledger(browser: &Arc<BrowserInner>) {
    let mut rx = browser.conn.subscribe();
    let weak = Arc::downgrade(browser);
    tokio::spawn(async move {
        loop {
            let ev = rx.recv().await;
            let Some(browser) = weak.upgrade() else { break };
            let Some((over, full)) = browser.downloads.ledger.lock().unwrap().heard(ev) else { break };
            if over.is_none() && full.is_empty() {
                continue;
            }
            tokio::spawn(async move {
                if let Some(guid) = over {
                    cancel(&browser, &guid).await;
                }
                for ctx in full {
                    let _ = deny(&browser, &ctx).await;
                }
            });
        }
    });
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

#[cfg(test)]
mod tests {
    use super::*;

    fn ledger(limit: u64) -> Ledger {
        let owner = |ctx: &str| Owner { ctx: ctx.into(), files: Vec::new(), kept: 0 };
        let owners = HashMap::from([("/q/a".into(), owner("A")), ("/q/b".into(), owner("B"))]);
        Ledger { limit, owners, ..Default::default() }
    }

    #[test]
    fn bytes_are_counted_over_all_sessions() {
        let mut l = ledger(100);
        assert!(!l.began("1", "one".into()) && !l.grew("1", 60));
        assert_eq!(l.completed("1", Some("/q/a/1"), 60), None);
        // Another session's download gets what is left, and one that is refused holds nothing back from the next.
        assert!(!l.began("2", "two".into()) && l.grew("2", 41));
        assert!(!l.began("3", "three".into()) && !l.grew("3", 40));
        assert_eq!(l.completed("3", Some("/q/b/3"), 40), None);
        assert!(l.began("4", "four".into()), "the disk share is used up");
        l.owners.remove(Path::new("/q/a"));
        assert!(!l.began("5", "five".into()), "an ended session gives its bytes back");
    }

    #[test]
    fn an_unannounced_download_is_counted_and_lost_events_stop_every_session() {
        let mut l = ledger(u64::MAX);
        (0..MAX_RUNNING).for_each(|i| assert!(!l.grew(&i.to_string(), 1)));
        assert!(l.grew("more", 1));
        let told = l.heard(Err(broadcast::error::RecvError::Lagged(1)));
        assert_eq!(told, Some((None, vec!["A".to_string(), "B".to_string()])));
        assert!(!l.began("next", String::new()));
    }
}
