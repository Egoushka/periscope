//! Files a page downloads. They land in a directory of the context's own, which goes with the context.

use std::path::{Path, PathBuf};
use std::time::Duration;

use periscope_driver::{DownloadEnd, PageEvents};
use tokio::time::{timeout_at, Instant};

use crate::browser::Context;
use crate::error::{Error, ErrorKind, Result};
use crate::page::Page;

pub(crate) struct DownloadDir(PathBuf);

impl Drop for DownloadDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn io(what: &str, path: &Path, e: std::io::Error) -> Error {
    Error::new(ErrorKind::Invalid, format!("{what} {}: {e}", path.display()))
}

impl Context {
    /// Lets this context's pages download files.
    pub(crate) async fn accept_downloads(&self) -> Result<()> {
        let mut dir = self.downloads.lock().await;
        if dir.is_none() {
            let path = std::env::temp_dir().join(format!("periscope-downloads-{}-{}", std::process::id(), self.id()));
            std::fs::create_dir_all(&path).map_err(|e| io("could not create", &path, e))?;
            let made = DownloadDir(path);
            self.ctx.accept_downloads(&made.0).await?;
            *dir = Some(made);
        }
        Ok(())
    }

    /// Waits for a download to end: its file, or `None` when it was cancelled or failed.
    pub(crate) async fn downloaded(&self, guid: &str) -> Result<Option<PathBuf>> {
        match self.ctx.download_end(guid).await? {
            DownloadEnd::Canceled => Ok(None),
            DownloadEnd::Completed(Some(path)) => Ok(Some(path)),
            DownloadEnd::Completed(None) => match &*self.downloads.lock().await {
                Some(dir) => Ok(Some(dir.0.join(guid))),
                None => Err(Error::new(ErrorKind::Closed, "the context is closed, and its downloads are gone with it")),
            },
        }
    }
}

/// One file a page started to download.
#[derive(Clone)]
pub struct Download {
    context: Context,
    pub(crate) guid: String,
    url: String,
    suggested_filename: String,
}

impl Download {
    pub fn url(&self) -> &str {
        &self.url
    }

    pub fn suggested_filename(&self) -> &str {
        &self.suggested_filename
    }

    /// Waits for the download to end. The file is removed when the context closes.
    pub async fn path(&self) -> Result<PathBuf> {
        self.context.downloaded(&self.guid).await?.ok_or_else(|| Error::new(ErrorKind::Browser, "download.path: canceled"))
    }

    /// Waits for the download to end and copies it to `to`, making the directories on the way.
    pub async fn save_as(&self, to: &Path) -> Result<()> {
        let from = self.path().await?;
        if let Some(parent) = to.parent() {
            tokio::fs::create_dir_all(parent).await.map_err(|e| io("could not create", parent, e))?;
        }
        tokio::fs::copy(&from, to).await.map_err(|e| io("could not write", to, e))?;
        Ok(())
    }

    /// Waits for the download to end; the reason when there is no file.
    pub async fn failure(&self) -> Result<Option<String>> {
        Ok(self.context.downloaded(&self.guid).await?.is_none().then(|| "canceled".to_string()))
    }

    pub async fn cancel(&self) -> Result<()> {
        Ok(self.context.ctx.cancel_download(&self.guid).await?)
    }
}

/// Downloads as they start. Made before the action that starts one.
pub struct Downloads {
    events: PageEvents,
    context: Context,
}

impl Downloads {
    pub async fn next(&mut self, limit: Duration) -> Result<Download> {
        let deadline = Instant::now() + limit;
        loop {
            match timeout_at(deadline, self.events.next()).await {
                Ok(Some(e)) if e.method == "Page.downloadWillBegin" => {
                    let of = |k: &str| e.params[k].as_str().unwrap_or("").to_string();
                    return Ok(Download { context: self.context.clone(), guid: of("guid"), url: of("url"), suggested_filename: of("suggestedFilename") });
                }
                Ok(Some(_)) => {}
                Ok(None) => return Err(Error::new(ErrorKind::Closed, "the page closed while waiting for a download")),
                Err(_) => return Err(Error::new(ErrorKind::Timeout, format!("Timeout {}ms exceeded while waiting for a download", limit.as_millis()))),
            }
        }
    }
}

impl Page {
    /// The downloads this page starts from now on.
    pub async fn downloads(&self) -> Result<Downloads> {
        self.inner.context.accept_downloads().await?;
        Ok(Downloads { events: self.events(), context: self.inner.context.clone() })
    }
}
