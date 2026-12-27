//! Pages opened by a page: `window.open`, `target=_blank`, a form with a target.

use std::time::Duration;

use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver};
use tokio::task::JoinHandle;
use tokio::time::timeout;

use crate::browser::Context;
use crate::error::{Error, ErrorKind, Result};
use crate::page::Page;

/// A new page the browser holds before its first request.
pub(crate) struct Opened {
    pub page: Page,
    popup: periscope_driver::Popup,
}

impl Opened {
    pub fn new(popup: periscope_driver::Popup, context: &Context) -> Opened {
        Opened { page: Page::held(popup.page.clone(), context.clone()), popup }
    }

    /// Lets the page go on, runs `then`, and waits until the page is at its address, so a load state asked for next
    /// is the new document's. A page that turned into a download, or closed, never gets there.
    pub async fn go(&self, limit: Duration, then: impl std::future::Future<Output = ()>) {
        let mut events = self.page.events();
        self.popup.resume();
        then.await;
        let main = self.page.id();
        let _ = timeout(limit, async {
            while let Some(e) = events.next().await {
                let arrived = e.method == "Page.frameNavigated" && e.params["frame"].get("parentId").is_none();
                if arrived || (e.method == "Page.frameStoppedLoading" && e.params["frameId"] == main.as_str()) {
                    break;
                }
            }
        })
        .await;
    }
}

/// Pages as they are opened. Made before the action that opens one.
pub struct Popups {
    rx: UnboundedReceiver<JoinHandle<Page>>,
}

impl Popups {
    /// Popups are let go on as they come, not when they are asked for: a held one can stop the page that opened it,
    /// and with it the click.
    pub(crate) async fn listen(context: &Context, opener: Option<String>) -> Result<Popups> {
        let mut opened = context.ctx.popups().await?;
        let (tx, rx) = unbounded_channel();
        let context = context.clone();
        tokio::spawn(async move {
            while let Some(popup) = opened.recv().await {
                if opener.as_ref().is_some_and(|o| *o != popup.opener) {
                    popup.resume();
                    continue;
                }
                let new = Opened::new(popup, &context);
                let limit = context.cfg.timeouts.navigation;
                let going = tokio::spawn(async move {
                    new.go(limit, async {}).await;
                    new.page
                });
                if tx.send(going).is_err() {
                    break;
                }
            }
        });
        Ok(Popups { rx })
    }

    pub async fn next(&mut self, limit: Duration) -> Result<Page> {
        let closed = || Error::new(ErrorKind::Closed, "the browser closed while waiting for a popup");
        match timeout(limit, self.rx.recv()).await {
            Ok(Some(going)) => going.await.map_err(|_| closed()),
            Ok(None) => Err(closed()),
            Err(_) => Err(Error::new(ErrorKind::Timeout, format!("Timeout {}ms exceeded while waiting for a popup", limit.as_millis()))),
        }
    }
}

impl Page {
    /// The pages this page opens from now on.
    pub async fn popups(&self) -> Result<Popups> {
        Popups::listen(&self.inner.context, Some(self.id())).await
    }
}

impl Context {
    /// The pages this context's pages open from now on.
    pub async fn popups(&self) -> Result<Popups> {
        Popups::listen(self, None).await
    }
}
