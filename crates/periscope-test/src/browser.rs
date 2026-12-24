use std::sync::{Arc, Mutex};

use periscope_driver::{connect_with, ConnectOptions, Cookie, Engine, LayoutMode};
use periscope_engines::{start_chromium, Running, StartError, StartOptions};

use crate::downloads::DownloadDir;
use crate::error::{Error, ErrorKind, Result};
use crate::options::{Config, LaunchOptions, Timeouts};
use crate::page::Page;
use crate::popups::Popups;

struct BrowserInner {
    driver: periscope_driver::Browser,
    cfg: Arc<Config>,
    /// The browser process, when this library started it.
    running: Mutex<Option<Running>>,
}

/// A Chromium reached over CDP: one this library started, or one already running.
#[derive(Clone)]
pub struct Browser {
    inner: Arc<BrowserInner>,
}

fn connect_options(t: &Timeouts) -> ConnectOptions {
    ConnectOptions { timeout: t.navigation, layout: LayoutMode::Real, token: None }
}

impl Browser {
    /// Finds Chromium, starts it with a fresh profile on a free port, and connects. The browser and its profile
    /// are gone after `close`, and also when the last clone is dropped.
    pub async fn launch(options: LaunchOptions) -> Result<Browser> {
        let mut start = StartOptions::new(options.timeouts.launch);
        start.bin = options.bin;
        if let Some(lookup) = options.lookup {
            start.lookup = lookup;
        }
        start.extra_args = options.extra_args;
        start.scratch_root = options.scratch_root;
        let running = start_chromium(&start).await.map_err(|e| match e {
            StartError::Timeout { .. } => Error::new(ErrorKind::Timeout, e.to_string()),
            other => Error::new(ErrorKind::Browser, other.to_string()),
        })?;
        let cfg = Config { timeouts: options.timeouts, test_id_attribute: options.test_id_attribute.unwrap_or_else(|| "data-testid".to_string()) };
        let driver = connect_with(running.ws_url(), Engine::Chromium, connect_options(&options.timeouts)).await?;
        Ok(Browser { inner: Arc::new(BrowserInner { driver, cfg: Arc::new(cfg), running: Mutex::new(Some(running)) }) })
    }

    /// Connects to a Chromium that is already running, given its `http://` or `ws://` DevTools endpoint.
    pub async fn connect(endpoint: &str, timeouts: Timeouts, test_id_attribute: Option<String>) -> Result<Browser> {
        let driver = connect_with(endpoint, Engine::Chromium, connect_options(&timeouts)).await?;
        let cfg = Config { timeouts, test_id_attribute: test_id_attribute.unwrap_or_else(|| "data-testid".to_string()) };
        Ok(Browser { inner: Arc::new(BrowserInner { driver, cfg: Arc::new(cfg), running: Mutex::new(None) }) })
    }

    pub fn version(&self) -> String {
        self.inner.driver.version()
    }

    /// A fresh, isolated context: its own cookies and storage.
    pub async fn new_context(&self) -> Result<Context> {
        let ctx = self.inner.driver.new_context_for_tests().await?;
        Ok(Context { ctx, cfg: self.inner.cfg.clone(), downloads: Arc::default() })
    }

    /// Disconnects, and stops the browser process if this library started it.
    pub async fn close(&self) -> Result<()> {
        self.inner.driver.disconnect().await;
        let running = self.inner.running.lock().unwrap().take();
        if let Some(r) = running {
            r.stop().await.map_err(|e| Error::new(ErrorKind::Browser, format!("could not stop the browser: {e}")))?;
        }
        Ok(())
    }
}

/// An isolated browsing session: pages made in it share cookies and storage with each other and with no other
/// context.
#[derive(Clone)]
pub struct Context {
    pub(crate) ctx: periscope_driver::Context,
    pub(crate) cfg: Arc<Config>,
    /// Made when the first page listens for downloads, removed when the context closes.
    pub(crate) downloads: Arc<tokio::sync::Mutex<Option<DownloadDir>>>,
}

impl Context {
    pub fn id(&self) -> String {
        self.ctx.id()
    }

    pub async fn new_page(&self) -> Result<Page> {
        let page = self.ctx.new_page().await?;
        Page::create(page, self.clone()).await
    }

    pub async fn cookies(&self) -> Result<Vec<Cookie>> {
        Ok(self.ctx.cookies().await?)
    }

    pub async fn set_cookies(&self, cookies: &[Cookie]) -> Result<()> {
        Ok(self.ctx.set_cookies(cookies).await?)
    }

    /// Grants permissions (`clipboard-read`, `clipboard-write`, ...) to every page in this context.
    pub async fn grant_permissions(&self, permissions: &[String]) -> Result<()> {
        Ok(self.ctx.grant_permissions(permissions).await?)
    }

    pub async fn storage_export(&self) -> Result<periscope_driver::StorageState> {
        Ok(self.ctx.storage_export().await?)
    }

    pub async fn storage_import(&self, state: &periscope_driver::StorageState) -> Result<()> {
        Ok(self.ctx.storage_import(state).await?)
    }

    pub async fn close(&self) -> Result<()> {
        let closed = self.ctx.close().await;
        self.downloads.lock().await.take();
        Ok(closed?)
    }

    /// The pages this context's pages open from now on.
    pub async fn popups(&self) -> Result<Popups> {
        Popups::listen(self, None).await
    }
}
