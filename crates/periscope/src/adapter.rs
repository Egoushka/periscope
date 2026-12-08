//! The seam over `periscope-driver` (real engines) and the fetch tier.
use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use periscope_driver::{Browser, Context, Error, MouseButton, Page, Screencast, Snapshot, StorageState};
use tokio::sync::Mutex;

use crate::driver_seam::{ContextHost, DriverResult, InputEvent, PageDriver};
use crate::fetch::FetchPage;
use crate::netpolicy::NetPolicy;
use crate::registry::{Engine, Registry};

/// Hands out one connection per engine.
#[async_trait]
pub trait Connector: Send + Sync {
    async fn host(&self, engine: Engine) -> DriverResult<Arc<dyn ContextHost>>;
    /// Disconnects every engine connection handed out; the next `host` call connects again.
    async fn shutdown(&self) {}
}

pub struct DriverConnector {
    registry: Arc<Registry>,
    hosts: Mutex<HashMap<Engine, Arc<dyn ContextHost>>>,
}

impl DriverConnector {
    pub fn new(registry: Arc<Registry>) -> Self {
        Self { registry, hosts: Mutex::new(HashMap::new()) }
    }
}

#[async_trait]
impl Connector for DriverConnector {
    async fn shutdown(&self) {
        let hosts: Vec<_> = self.hosts.lock().await.drain().map(|(_, h)| h).collect();
        for h in hosts {
            h.disconnect().await;
        }
    }

    async fn host(&self, engine: Engine) -> DriverResult<Arc<dyn ContextHost>> {
        if engine == Engine::Fetch {
            return Ok(Arc::new(FetchHost));
        }
        let mut hosts = self.hosts.lock().await;
        if let Some(h) = hosts.get(&engine) {
            return Ok(h.clone());
        }
        let cfg = self.registry.config(engine).ok_or_else(|| Error::Connect(format!("{} is not configured", engine.name())))?;
        let base = cfg.base_url.clone().ok_or_else(|| Error::Connect(format!("{} is not configured", engine.name())))?;
        let de: periscope_driver::Engine = engine.name().parse().map_err(|_| Error::Connect(format!("no driver for {}", engine.name())))?;
        let token = cfg.token.as_ref().map(|t| t.expose().to_string());
        let browser = periscope_driver::connect_with(&base, de, periscope_driver::ConnectOptions { token: token.clone(), ..Default::default() }).await?;
        let host: Arc<dyn ContextHost> = Arc::new(DriverHost { browser, stats_url: cfg.stats_url.clone(), token, http: reqwest::Client::new() });
        hosts.insert(engine, host.clone());
        Ok(host)
    }
}

struct DriverHost {
    browser: Browser,
    stats_url: Option<String>,
    token: Option<String>,
    http: reqwest::Client,
}

/// Runs `cleanup` whether or not `first` failed, so a context is never left open. The first error wins.
async fn finally<T>(first: DriverResult<T>, cleanup: impl std::future::Future<Output = DriverResult<()>>) -> DriverResult<T> {
    let second = cleanup.await;
    match first {
        Err(e) => Err(e),
        Ok(v) => second.map(|()| v),
    }
}

#[async_trait]
impl ContextHost for DriverHost {
    async fn new_page(&self, state: Option<&StorageState>) -> DriverResult<Box<dyn PageDriver>> {
        let ctx = self.browser.new_context().await?;
        // Defence in depth: a context shared with other sessions would leak one person's state to another.
        if !ctx.isolated() {
            return Err(Error::Unsupported(periscope_driver::ONE_SESSION.into()));
        }
        let made = async {
            if let Some(s) = state {
                ctx.storage_import(s).await?;
            }
            ctx.new_page().await
        }
        .await;
        let page = match made {
            Ok(p) => p,
            Err(e) => return finally(Err(e), ctx.close()).await,
        };
        Ok(Box::new(DriverPage { ctx, page, cast: Mutex::new(None) }))
    }

    async fn stats(&self) -> DriverResult<(Option<u64>, Option<u64>)> {
        let Some(base) = &self.stats_url else { return Ok((None, None)) };
        let mut req = self.http.get(format!("{}/stats", base.trim_end_matches('/')));
        if let Some(t) = &self.token {
            req = req.bearer_auth(t);
        }
        let v: serde_json::Value = req
            .send()
            .await
            .map_err(|e| Error::Connect(e.to_string()))?
            .json()
            .await
            .map_err(|e| Error::Connect(e.to_string()))?;
        Ok((v["rssBytes"].as_u64(), v["limitBytes"].as_u64()))
    }

    async fn disconnect(&self) {
        self.browser.disconnect().await;
    }
}

struct DriverPage {
    ctx: Context,
    page: Page,
    cast: Mutex<Option<Screencast>>,
}

#[async_trait]
impl PageDriver for DriverPage {
    async fn goto(&self, url: &str) -> DriverResult<()> {
        self.page.goto(url).await
    }
    async fn back(&self) -> DriverResult<()> {
        self.page.back().await
    }
    async fn url(&self) -> DriverResult<String> {
        self.page.url().await
    }
    async fn snapshot(&self) -> DriverResult<Snapshot> {
        Ok(crate::safety::mask_sensitive(self.page.snapshot().await?))
    }
    async fn click(&self, r: &str) -> DriverResult<()> {
        self.page.click(r).await
    }
    async fn type_text(&self, r: &str, t: &str) -> DriverResult<()> {
        self.page.type_text(r, t).await
    }
    async fn select(&self, r: &str, v: &str) -> DriverResult<()> {
        self.page.select(r, v).await
    }
    async fn screenshot_png(&self) -> DriverResult<Vec<u8>> {
        self.page.screenshot_png().await
    }
    async fn js_exception_count(&self) -> DriverResult<u32> {
        Ok(self.page.js_errors().await.iter().filter(|e| e.kind == "exception").count() as u32)
    }
    async fn set_net_policy(&self, policy: Arc<NetPolicy>) -> DriverResult<()> {
        self.page.set_request_filter(Arc::new(move |u: &str| policy.check(u).is_ok())).await
    }
    fn take_blocked(&self) -> Vec<String> {
        self.page.take_blocked()
    }
    async fn close(&self) -> DriverResult<()> {
        if let Some(c) = self.cast.lock().await.take() {
            c.stop().await;
        }
        let closed = self.page.close().await;
        if self.ctx.isolated() {
            finally(closed, self.ctx.close()).await
        } else {
            closed
        }
    }
    async fn export_state(&self) -> DriverResult<StorageState> {
        self.ctx.storage_export().await
    }
    async fn input(&self, e: &InputEvent) -> DriverResult<()> {
        let (x, y) = (e.x.unwrap_or(0.0), e.y.unwrap_or(0.0));
        match e.kind.as_str() {
            "click" => self.page.mouse_click(x, y).await,
            "move" => self.page.mouse_move(x, y).await,
            "down" => self.page.mouse_down(x, y, MouseButton::Left).await,
            "up" => self.page.mouse_up(x, y, MouseButton::Left).await,
            "key" => self.page.key(e.key.as_deref().unwrap_or("")).await,
            "text" => self.page.insert_text(e.text.as_deref().unwrap_or("")).await,
            "scroll" => self.page.scroll(x, y, e.dx.unwrap_or(0.0), e.dy.unwrap_or(0.0)).await,
            other => Err(Error::Unsupported(format!("unknown input type {other}"))),
        }
    }
    async fn next_frame(&self) -> DriverResult<Option<Vec<u8>>> {
        let mut cast = self.cast.lock().await;
        if cast.is_none() {
            *cast = Some(self.page.screencast().await?);
        }
        Ok(cast.as_mut().unwrap().next().await.map(|f| f.jpeg))
    }
}

/// The no-JS fetch tier as a host: no browser, no screencast, no stats.
pub struct FetchHost;

#[async_trait]
impl ContextHost for FetchHost {
    async fn new_page(&self, _state: Option<&StorageState>) -> DriverResult<Box<dyn PageDriver>> {
        Ok(Box::new(FetchDriver(Mutex::new(FetchPage::new()))))
    }
    async fn stats(&self) -> DriverResult<(Option<u64>, Option<u64>)> {
        Ok((None, None))
    }
}

struct FetchDriver(Mutex<FetchPage>);

fn fe(e: crate::fetch::FetchError) -> Error {
    Error::Unsupported(e.to_string())
}

#[async_trait]
impl PageDriver for FetchDriver {
    async fn goto(&self, url: &str) -> DriverResult<()> {
        self.0.lock().await.goto(url).await.map_err(fe)
    }
    async fn back(&self) -> DriverResult<()> {
        self.0.lock().await.back().await.map_err(fe)
    }
    async fn url(&self) -> DriverResult<String> {
        Ok(self.0.lock().await.url().unwrap_or("").to_string())
    }
    /// No node tree: callers use `snapshot_text`.
    async fn snapshot(&self) -> DriverResult<Snapshot> {
        let url = self.0.lock().await.url().unwrap_or("").to_string();
        Ok(Snapshot { url, ..Default::default() })
    }
    async fn snapshot_text(&self) -> DriverResult<String> {
        self.0.lock().await.snapshot_text().map_err(fe)
    }
    async fn click(&self, r: &str) -> DriverResult<()> {
        self.0.lock().await.click(r).await.map_err(fe)
    }
    async fn type_text(&self, _r: &str, _t: &str) -> DriverResult<()> {
        Err(Error::Unsupported("the fetch tier reads only".into()))
    }
    async fn select(&self, _r: &str, _v: &str) -> DriverResult<()> {
        Err(Error::Unsupported("the fetch tier reads only".into()))
    }
    async fn screenshot_png(&self) -> DriverResult<Vec<u8>> {
        Err(Error::Unsupported("the fetch tier has no screenshot".into()))
    }
    async fn js_exception_count(&self) -> DriverResult<u32> {
        Ok(0)
    }
    async fn close(&self) -> DriverResult<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::*;

    #[tokio::test]
    async fn cleanup_runs_after_a_failure_and_the_first_error_is_returned() {
        let ran = AtomicBool::new(false);
        let r: DriverResult<u8> = finally(Err(Error::Connect("first".into())), async {
            ran.store(true, Ordering::SeqCst);
            Err(Error::Connect("second".into()))
        })
        .await;
        assert!(ran.load(Ordering::SeqCst));
        assert!(r.unwrap_err().to_string().contains("first"));
    }

    #[tokio::test]
    async fn cleanup_failure_is_returned_when_the_work_succeeded() {
        let r: DriverResult<u8> = finally(Ok(7), async { Err(Error::Connect("second".into())) }).await;
        assert!(r.unwrap_err().to_string().contains("second"));
        assert_eq!(finally(Ok(7), async { Ok(()) }).await.unwrap(), 7);
    }
}
