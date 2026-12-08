use std::sync::Arc;

use crate::engine::{Engine, Protocol};
use crate::error::Result;
use crate::page::Page;
use crate::types::{ConnectOptions, Cookie, StorageState};

/// Connect to a running browser. `endpoint` is `http://host:port` (discovery) or a `ws://` URL.
/// The engine selects the protocol and the quirk set.
pub async fn connect(endpoint: &str, engine: Engine) -> Result<Browser> {
    connect_with(endpoint, engine, ConnectOptions::default()).await
}

pub async fn connect_with(endpoint: &str, engine: Engine, opts: ConnectOptions) -> Result<Browser> {
    let _ = (endpoint, engine, opts);
    todo!()
}

#[derive(Clone)]
pub struct Browser {
    #[allow(dead_code)]
    inner: Arc<()>,
}

#[derive(Clone)]
pub struct Context {
    #[allow(dead_code)]
    inner: Arc<()>,
}

impl Browser {
    pub fn engine(&self) -> Engine {
        todo!()
    }
    pub fn protocol(&self) -> Protocol {
        todo!()
    }
    /// Product string reported by the browser (e.g. `HeadlessChrome/131.0`), empty if unknown.
    pub fn version(&self) -> String {
        todo!()
    }
    /// The browser's own default context (existing tabs live here). Never isolated.
    pub fn default_context(&self) -> Context {
        todo!()
    }
    /// An isolated context where the engine supports it, else the default context (see `Context::isolated`).
    pub async fn new_context(&self) -> Result<Context> {
        todo!()
    }
    /// Drops the connection; the browser process keeps running.
    pub async fn disconnect(&self) {
        todo!()
    }
}

impl Context {
    pub fn id(&self) -> String {
        todo!()
    }
    /// False when the engine has no isolated contexts and this is the shared default context.
    pub fn isolated(&self) -> bool {
        todo!()
    }
    pub async fn new_page(&self) -> Result<Page> {
        todo!()
    }
    /// Pages of this context. For the default context this includes tabs that were already open.
    pub async fn pages(&self) -> Result<Vec<Page>> {
        todo!()
    }
    pub async fn cookies(&self) -> Result<Vec<Cookie>> {
        todo!()
    }
    pub async fn set_cookies(&self, cookies: &[Cookie]) -> Result<()> {
        todo!()
    }
    /// Cookies plus localStorage and IndexedDB of every http(s) origin open in a page of this context.
    pub async fn storage_export(&self) -> Result<StorageState> {
        todo!()
    }
    /// Sets cookies, then for each origin opens a temporary page on `<origin>/robots.txt` and restores its storage.
    pub async fn storage_import(&self, state: &StorageState) -> Result<()> {
        todo!()
    }
    /// Closes the context and its pages (a no-op for the default context).
    pub async fn close(&self) -> Result<()> {
        todo!()
    }
}
