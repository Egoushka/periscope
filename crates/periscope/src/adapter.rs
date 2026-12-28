//! The seam over `periscope-driver` (real engines) and the fetch tier.
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use futures_util::StreamExt;
use futures_util::stream::BoxStream;
use periscope_driver::{
    Device, ElementBox, QuarantinedFile,
    Browser, Context, Error, MouseButton, Page, Quarantine, Seal, Snapshot, StorageState,
};
use tokio::sync::Mutex;

use crate::driver_seam::{ByteStream, ContextHost, Download, DriverResult, InputEvent, PageDriver, RenderedPage, UrlHeld};
use crate::fetch::{FetchLimits, FetchPage};
use crate::lease::Lease;
use crate::netpolicy::{NetGuard, NetPolicy};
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
    /// One slot per engine. Dialling holds only that engine's slot, so an engine that does not answer delays
    /// nobody who wants another one.
    hosts: Mutex<HashMap<Engine, Slot>>,
}

type Slot = Arc<Mutex<Option<Arc<dyn ContextHost>>>>;

impl DriverConnector {
    pub fn new(registry: Arc<Registry>) -> Self {
        Self {
            registry,
            hosts: Mutex::new(HashMap::new()),
        }
    }
}

#[async_trait]
impl Connector for DriverConnector {
    async fn shutdown(&self) {
        let slots: Vec<Slot> = self.hosts.lock().await.drain().map(|(_, s)| s).collect();
        for s in slots {
            if let Some(h) = s.lock().await.take() {
                h.disconnect().await;
            }
        }
    }

    async fn host(&self, engine: Engine) -> DriverResult<Arc<dyn ContextHost>> {
        if engine == Engine::Fetch {
            return Ok(Arc::new(FetchHost(
                NetGuard::from_env().with_services(self.registry.service_hosts()),
            )));
        }
        let slot = self.hosts.lock().await.entry(engine).or_default().clone();
        let mut held = slot.lock().await;
        // An engine that restarted leaves a dead connection behind: drop it and dial again, or the engine stays
        // "unreachable" until the control plane itself restarts.
        if let Some(h) = held.as_ref().filter(|h| !h.closed()) {
            return Ok(h.clone());
        }
        *held = None;
        let cfg = self
            .registry
            .config(engine)
            .ok_or_else(|| Error::Connect(format!("{} is not configured", engine.name())))?;
        let base = cfg
            .base_url
            .clone()
            .ok_or_else(|| Error::Connect(format!("{} is not configured", engine.name())))?;
        let de: periscope_driver::Engine = engine
            .name()
            .parse()
            .map_err(|_| Error::Connect(format!("no driver for {}", engine.name())))?;
        let token = cfg.token.as_ref().map(|t| t.expose().to_string());
        let browser = periscope_driver::connect_with(
            &base,
            de,
            periscope_driver::ConnectOptions {
                token: token.clone(),
                ..Default::default()
            },
        )
        .await?;
        let host: Arc<dyn ContextHost> = Arc::new(DriverHost {
            browser,
            stats_url: cfg.stats_url.clone(),
            token,
            http: engine_http()?,
        });
        *held = Some(host.clone());
        Ok(host)
    }
}

/// The client for an engine's control port. It carries the engine token, so it never follows a proxy from the environment.
fn engine_http() -> DriverResult<reqwest::Client> {
    let made = reqwest::Client::builder().no_proxy().build();
    made.map_err(|e| Error::Connect(e.to_string()))
}

struct DriverHost {
    browser: Browser,
    stats_url: Option<String>,
    token: Option<String>,
    http: reqwest::Client,
}

/// Runs `cleanup` whether or not `first` failed, so a context is never left open. The first error wins.
async fn finally<T>(
    first: DriverResult<T>,
    cleanup: impl std::future::Future<Output = DriverResult<()>>,
) -> DriverResult<T> {
    let second = cleanup.await;
    match first {
        Err(e) => Err(e),
        Ok(v) => second.map(|()| v),
    }
}

#[async_trait]
impl ContextHost for DriverHost {
    fn closed(&self) -> bool {
        self.browser.is_closed()
    }

    async fn new_page(
        &self,
        state: Option<&StorageState>,
        net: &NetPolicy,
    ) -> DriverResult<Box<dyn PageDriver>> {
        let ruled = !net.is_empty();
        let lease = match Lease::open(
            &self.http,
            self.stats_url.as_deref(),
            self.token.as_deref(),
            net,
        )
        .await
        {
            Ok(l) => Some(l),
            Err(e) if ruled => return Err(e),
            // Without host rules the shared exit proxy still refuses internal addresses; what is lost is the
            // quarantine, and downloads stay refused.
            Err(e) => {
                tracing::warn!("no session lease: {e}");
                None
            }
        };
        let ctx = match lease.as_ref().filter(|_| ruled) {
            Some(l) => self.browser.new_context_through(&l.proxy).await?,
            None => self.browser.new_context().await?,
        };
        // Defence in depth: a context shared with other sessions would leak one person's state to another.
        if !ctx.isolated() {
            return Err(Error::Unsupported(periscope_driver::ONE_SESSION.into()));
        }
        let made = async {
            if let Some(l) = lease.as_ref().filter(|_| ruled) {
                l.prove(&ctx).await?;
            }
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
        // Only Chromium reports a download's end and its file; the others keep refusing downloads.
        let quarantine = match &lease {
            Some(l) if self.browser.engine() == periscope_driver::Engine::Chromium && l.quarantine_limit > 0 => {
                match ctx.quarantine_downloads(&l.quarantine, l.quarantine_limit).await {
                    Ok(q) => {
                        // A page is the agent's until a person takes it, and the agent's downloads wait for a yes.
                        q.set_hold(true);
                        Some(q)
                    }
                    Err(e) => {
                        tracing::warn!("downloads stay refused: {e}");
                        None
                    }
                }
            }
            _ => None,
        };
        Ok(Box::new(DriverPage {
            ctx,
            page,
            quarantine,
            hashed: Mutex::new(HashMap::new()),
            lease: std::sync::Mutex::new(lease.map(Arc::new)),
            settle: false,
        }))
    }

    async fn stats(&self) -> DriverResult<(Option<u64>, Option<u64>)> {
        let Some(base) = &self.stats_url else {
            return Ok((None, None));
        };
        let mut req = self
            .http
            .get(format!("{}/stats", base.trim_end_matches('/')));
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
        // usedBytes is null when the engine has no limit of its own.
        let used = v["usedBytes"].as_u64().or_else(|| v["rssBytes"].as_u64());
        Ok((used, v["limitBytes"].as_u64()))
    }

    async fn disconnect(&self) {
        self.browser.disconnect().await;
    }
}

struct DriverPage {
    ctx: Context,
    page: Page,
    quarantine: Option<Quarantine>,
    /// Size and SHA-256 of each quarantined file that was read once.
    hashed: Mutex<HashMap<String, (u64, String)>>,
    /// Held for the life of the context and let go after it.
    lease: std::sync::Mutex<Option<Arc<Lease>>>,
    /// A page that is only loaded to be pictured: a load waits until the network is quiet.
    settle: bool,
}

impl DriverPage {
    fn lease(&self) -> DriverResult<Arc<Lease>> {
        let l = self.lease.lock().unwrap_or_else(|e| e.into_inner());
        l.clone().ok_or(Error::Closed)
    }

    async fn settled(&self) -> DriverResult<()> {
        if !self.settle {
            return Ok(());
        }
        // derive: scripts that lay the page out after load; a page that never goes quiet is pictured as it is.
        match self.page.wait_network_idle(Duration::from_secs(3)).await {
            Err(Error::Timeout(_)) => Ok(()),
            done => done,
        }
    }

    async fn rendered(&self, url: &str, nav: Option<periscope_driver::NavigationResponse>) -> DriverResult<RenderedPage> {
        match self.page.wait_network_idle(Duration::from_secs(10)).await {
            Ok(()) | Err(Error::Timeout(_)) => {}
            Err(e) => return Err(e),
        }
        let html = self
            .page
            .evaluate(
                "document.documentElement ? document.documentElement.outerHTML : (document.body ? document.body.outerHTML : '')",
            )
            .await?
            .as_str()
            .unwrap_or("")
            .to_string();
        let cur = self.page.url().await.unwrap_or_else(|_| url.to_string());
        let (status, content_type, headers) = match nav {
            Some(r) => {
                let ct = r
                    .headers
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case("content-type"))
                    .map(|(_, v)| v.clone());
                (r.status, ct, r.headers)
            }
            None => (200, Some("text/html".to_string()), Vec::new()),
        };
        Ok(RenderedPage {
            url: if cur.is_empty() { url.to_string() } else { cur },
            status,
            content_type,
            html,
            headers,
        })
    }
}

#[async_trait]
impl PageDriver for DriverPage {
    async fn goto(&self, url: &str) -> DriverResult<()> {
        self.page.goto(url).await?;
        self.settled().await
    }
    async fn goto_held(&self, url: &str, held: UrlHeld) -> DriverResult<()> {
        self.page.goto_held(url, held).await?;
        self.settled().await
    }
    async fn device_page(
        &self,
        device: &Device,
        state: &StorageState,
        net: Arc<NetPolicy>,
    ) -> DriverResult<Box<dyn PageDriver>> {
        // The session's own way out: with host rules that is its proxy, which holds them.
        let proxy = (!net.is_empty()).then(|| self.lease().map(|l| l.proxy.clone())).transpose()?;
        let (ctx, page) = self.ctx.device_page(device, proxy.as_deref(), state).await?;
        let made = DriverPage {
            ctx,
            page,
            quarantine: None,
            hashed: Mutex::new(HashMap::new()),
            lease: std::sync::Mutex::new(None),
            settle: true,
        };
        if let Err(e) = made.set_net_policy(net).await {
            return finally(Err(e), made.close()).await;
        }
        Ok(Box::new(made))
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
    async fn frame_urls(&self) -> DriverResult<Vec<String>> {
        self.page.frame_urls().await
    }
    async fn chosen_files(&self) -> DriverResult<Vec<String>> {
        self.page.chosen_files().await
    }
    async fn element_box(&self, r: &str, seal: &Seal) -> DriverResult<Option<ElementBox>> {
        self.page.element_box(r, seal).await
    }
    async fn click(&self, r: &str, seal: &Seal) -> DriverResult<()> {
        self.page.click_sealed(r, seal).await
    }
    async fn type_text(&self, r: &str, seal: &Seal, t: &str) -> DriverResult<()> {
        self.page.type_sealed(r, seal, t).await
    }
    async fn select(&self, r: &str, seal: &Seal, v: &str) -> DriverResult<()> {
        self.page.select_sealed(r, seal, v).await
    }
    async fn submit(&self, r: &str, seal: &Seal) -> DriverResult<()> {
        self.page.submit_sealed(r, seal).await
    }
    async fn ref_at(&self, x: f64, y: f64) -> DriverResult<Option<String>> {
        self.page.ref_at(x, y).await
    }
    async fn active_ref(&self) -> DriverResult<Option<String>> {
        self.page.active_ref().await
    }
    async fn screenshot_png(&self) -> DriverResult<Vec<u8>> {
        self.page.screenshot_png().await
    }
    async fn js_exception_count(&self) -> DriverResult<u32> {
        Ok(self
            .page
            .js_errors()
            .await
            .iter()
            .filter(|e| e.kind == "exception")
            .count() as u32)
    }
    async fn set_net_policy(&self, policy: Arc<NetPolicy>) -> DriverResult<()> {
        self.page
            .set_request_filter(Arc::new(move |u: &str| policy.check(u).is_ok()))
            .await
    }
    fn take_blocked(&self) -> Vec<String> {
        self.page.take_blocked()
    }
    async fn close(&self) -> DriverResult<()> {
        let closed = self.page.close().await;
        let closed = if self.ctx.isolated() {
            finally(closed, self.ctx.close()).await
        } else {
            closed
        };
        self.lease.lock().unwrap_or_else(|e| e.into_inner()).take();
        closed
    }
    async fn hold_downloads(&self, on: bool) {
        if let Some(q) = &self.quarantine {
            q.set_hold(on);
        }
    }
    async fn held_downloads(&self) -> Vec<QuarantinedFile> {
        self.quarantine.as_ref().map(Quarantine::held).unwrap_or_default()
    }
    async fn settle_download(&self, id: &str, keep: bool) {
        if let Some(q) = &self.quarantine {
            q.settle(id, keep);
        }
    }
    async fn downloads(&self) -> DriverResult<Vec<Download>> {
        let Some(q) = &self.quarantine else {
            return Ok(Vec::new());
        };
        let lease = self.lease()?;
        let mut hashed = self.hashed.lock().await;
        let mut out = Vec::new();
        for f in q.files() {
            let (size, sha256) = match hashed.get(&f.guid) {
                Some(h) => h.clone(),
                None => {
                    let h = lease.hash(&f.guid).await?;
                    hashed.insert(f.guid.clone(), h.clone());
                    h
                }
            };
            out.push(Download {
                id: f.guid,
                name: f.name,
                size,
                sha256,
            });
        }
        Ok(out)
    }
    async fn download_content(&self, id: &str) -> DriverResult<ByteStream> {
        let known = self
            .quarantine
            .as_ref()
            .is_some_and(|q| q.files().iter().any(|f| f.guid == id));
        if !known {
            return Err(Error::Unsupported("no such download".into()));
        }
        let res = self.lease()?.fetch(id).await?;
        Ok(Box::pin(futures_util::stream::try_unfold(
            res,
            |mut r| async move {
                let chunk = r.chunk().await.map_err(std::io::Error::other)?;
                Ok(chunk.map(|c| (c, r)))
            },
        )))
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
            "scroll" => {
                self.page
                    .scroll(x, y, e.dx.unwrap_or(0.0), e.dy.unwrap_or(0.0))
                    .await
            }
            other => Err(Error::Unsupported(format!("unknown input type {other}"))),
        }
    }
    fn frames(&self) -> DriverResult<BoxStream<'static, Vec<u8>>> {
        let cast = self.page.screencast()?;
        Ok(futures_util::stream::unfold(cast, |mut c| async move { c.next().await.map(|f| (f.jpeg, c)) }).boxed())
    }
    async fn render_page(&self, url: &str) -> DriverResult<RenderedPage> {
        let nav = self.page.goto_with_response(url).await?;
        self.rendered(url, nav).await
    }
    async fn render_page_held(&self, url: &str, held: UrlHeld) -> DriverResult<RenderedPage> {
        let nav = self.page.goto_held(url, held).await?;
        self.rendered(url, nav).await
    }
}

/// The no-JS fetch tier as a host: no browser, no screencast, no stats.
/// Holds the same address guard `navigate` uses, engine service hosts included: a followed link is a navigation.
pub struct FetchHost(pub NetGuard);

#[async_trait]
impl ContextHost for FetchHost {
    async fn new_page(
        &self,
        _state: Option<&StorageState>,
        net: &NetPolicy,
    ) -> DriverResult<Box<dyn PageDriver>> {
        if !net.is_empty() {
            return Err(Error::Unsupported(
                "the fetch tier cannot enforce a domain policy at the network level".into(),
            ));
        }
        Ok(Box::new(FetchDriver(Mutex::new(FetchPage::with_config(
            self.0.clone(),
            FetchLimits::from_env(),
        )))))
    }
    async fn stats(&self) -> DriverResult<(Option<u64>, Option<u64>)> {
        Ok((None, None))
    }
}

struct FetchDriver(Mutex<FetchPage>);

const FETCH_READS_ONLY: &str = "this session is on the fetch tier (plain HTTP, no JavaScript): it reads pages and follows links but cannot type or select. Open a session on a browser engine (engine chromium) for that";

fn fe(e: crate::fetch::FetchError) -> Error {
    Error::Unsupported(e.to_string())
}

#[async_trait]
impl PageDriver for FetchDriver {
    async fn goto(&self, url: &str) -> DriverResult<()> {
        self.0.lock().await.goto(url).await.map_err(fe)
    }
    async fn goto_held(&self, url: &str, held: UrlHeld) -> DriverResult<()> {
        self.0.lock().await.goto_held(url, Some(held)).await.map_err(fe)
    }
    async fn back(&self) -> DriverResult<()> {
        self.0.lock().await.back().await.map_err(fe)
    }
    async fn url(&self) -> DriverResult<String> {
        Ok(self.0.lock().await.url().unwrap_or("").to_string())
    }
    async fn snapshot(&self) -> DriverResult<Snapshot> {
        Ok(self.0.lock().await.snapshot())
    }
    async fn snapshot_text(&self) -> DriverResult<String> {
        self.0.lock().await.snapshot_text().map_err(fe)
    }
    async fn click(&self, r: &str, seal: &Seal) -> DriverResult<()> {
        // One lock over the check and the click: another call of the session cannot load a page in between.
        let mut page = self.0.lock().await;
        if page.snapshot().find(r).is_none_or(|n| n.seal != *seal) {
            return Err(Error::PageChanged(r.to_string()));
        }
        page.click(r).await.map_err(fe)
    }
    async fn type_text(&self, _r: &str, _: &Seal, _t: &str) -> DriverResult<()> {
        Err(Error::Unsupported(FETCH_READS_ONLY.into()))
    }
    async fn select(&self, _r: &str, _: &Seal, _v: &str) -> DriverResult<()> {
        Err(Error::Unsupported(FETCH_READS_ONLY.into()))
    }
    async fn screenshot_png(&self) -> DriverResult<Vec<u8>> {
        Err(Error::Unsupported(
            "the fetch tier has no screenshot".into(),
        ))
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

    /// Issue 26, at the seam every agent action goes through: a ref the fetch tier listed is found, a link is
    /// followed, and what the tier cannot do is refused in words that say which tier this is and what to open instead.
    #[tokio::test]
    async fn the_fetch_tier_follows_listed_links_and_says_what_it_cannot_do() {
        use crate::driver_seam::{GuardError, guarded_click, guarded_type};
        use crate::safety::Policy;
        let base = crate::fetch::tests::serve(vec![
            (
                "/",
                "<title>One</title><a href=\"/two\">go</a><input name=q>".into(),
            ),
            ("/two", "<title>Two</title><h2>Second</h2>".into()),
        ])
        .await;
        let d = FetchDriver(Mutex::new(FetchPage::with_config(
            NetGuard::default().with_exempt("127.0.0.1"),
            FetchLimits::default(),
        )));
        d.goto(&format!("{base}/")).await.unwrap();
        let first = d.snapshot().await.unwrap();
        assert!(first.text().contains("go"));
        let link = first.find("e1").unwrap();
        let input = first.find("e2").unwrap();

        let typed = guarded_type(&d, Policy::Act, input, "x").await.unwrap_err();
        assert!(
            !matches!(typed, GuardError::Driver(Error::ElementNotFound(_))),
            "a listed ref was not found"
        );
        assert!(
            typed.to_string().contains("fetch tier")
                && typed.to_string().contains("engine chromium"),
            "{typed}"
        );
        let pressed = guarded_click(&d, Policy::Act, input).await.unwrap_err();
        assert!(
            pressed.to_string().contains("fetch tier")
                && pressed.to_string().contains("engine chromium"),
            "{pressed}"
        );
        // A ref the page does not list is not clicked.
        let absent = periscope_driver::Node { reference: Some("e9".into()), ..link.clone() };
        assert!(matches!(
            guarded_click(&d, Policy::Act, &absent).await,
            Err(GuardError::Driver(Error::PageChanged(_)))
        ));
        // Another load of the same address is another document: what was judged on the first is not acted on.
        d.goto(&format!("{base}/")).await.unwrap();
        assert!(matches!(
            guarded_click(&d, Policy::Act, link).await,
            Err(GuardError::Driver(Error::PageChanged(_)))
        ));
        assert_eq!(d.snapshot().await.unwrap().title, "One");

        let again = d.snapshot().await.unwrap();
        guarded_click(&d, Policy::Read, again.find("e1").unwrap()).await.unwrap();
        assert!(d.snapshot().await.unwrap().text().contains("Second"));
        assert_eq!(d.snapshot().await.unwrap().title, "Two");
    }

    #[tokio::test]
    async fn cleanup_failure_is_returned_when_the_work_succeeded() {
        let r: DriverResult<u8> =
            finally(Ok(7), async { Err(Error::Connect("second".into())) }).await;
        assert!(r.unwrap_err().to_string().contains("second"));
        assert_eq!(finally(Ok(7), async { Ok(()) }).await.unwrap(), 7);
    }

    /// One address that is both an engine's CDP endpoint and its `/session` route. `lease` is what the route
    /// streams before it stays open; `None` answers 404, as an engine image without the route does.
    async fn engine(lease: Option<&'static str>) -> (DriverHost, Arc<std::sync::Mutex<Vec<serde_json::Value>>>) {
        use axum::extract::ws::{Message, WebSocketUpgrade};
        use axum::response::IntoResponse;
        use axum::routing::{get, post};
        use futures_util::StreamExt;
        use serde_json::{Value, json};

        let calls: Arc<std::sync::Mutex<Vec<Value>>> = Default::default();
        let seen = calls.clone();
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        let ws = format!("{}/ws", base.replacen("http", "ws", 1));
        let app = axum::Router::new()
            .route(
                "/json/version",
                get(move || async move {
                    axum::Json(json!({"Browser": "HeadlessChrome/1", "webSocketDebuggerUrl": ws}))
                }),
            )
            .route(
                "/session",
                post(move || async move {
                    match lease {
                        None => axum::http::StatusCode::NOT_FOUND.into_response(),
                        Some(text) => {
                            let first = futures_util::stream::iter([Ok::<_, std::io::Error>(text)]);
                            let open = futures_util::stream::pending();
                            axum::body::Body::from_stream(first.chain(open)).into_response()
                        }
                    }
                }),
            )
            .route(
                "/ws",
                get(move |up: WebSocketUpgrade| async move {
                    up.on_upgrade(move |mut ws| async move {
                        while let Some(Ok(Message::Text(t))) = ws.recv().await {
                            let c: Value = serde_json::from_str(&t).unwrap();
                            let result = match c["method"].as_str().unwrap() {
                                "Browser.getVersion" => json!({"product": "HeadlessChrome/1"}),
                                "Target.createBrowserContext" => json!({"browserContextId": "C"}),
                                "Target.createTarget" => json!({"targetId": "T"}),
                                "Target.attachToTarget" => json!({"sessionId": "S"}),
                                "Page.navigate" => json!({"frameId": "F", "errorText": "net::ERR_FAILED"}),
                                "Runtime.evaluate" => json!({"result": {"type": "undefined"}}),
                                _ => json!({}),
                            };
                            let mut reply = json!({"id": c["id"], "result": result});
                            if let Some(s) = c.get("sessionId") {
                                reply["sessionId"] = s.clone();
                            }
                            seen.lock().unwrap().push(c);
                            let _ = ws.send(Message::Text(reply.to_string().into())).await;
                        }
                    })
                }),
            );
        tokio::spawn(async move { axum::serve(l, app).await });
        let browser = periscope_driver::connect(&base, periscope_driver::Engine::Chromium)
            .await
            .unwrap();
        let host = DriverHost {
            browser,
            stats_url: Some(base),
            token: None,
            http: engine_http().unwrap(),
        };
        (host, calls)
    }

    const LEASE: &str = "{\"proxy\":\"http://127.0.0.1:10240\",\"probe\":\"http://x.probe.invalid/\",\"quarantine\":\"/q/one\",\"quarantineLimit\":1000,\"key\":\"k\"}\n";
    const PROVED: &str = "{\"proxy\":\"http://127.0.0.1:10240\",\"probe\":\"http://x.probe.invalid/\",\"quarantine\":\"/q/one\",\"quarantineLimit\":1000,\"key\":\"k\"}\nproved\n";

    fn params_of(calls: &std::sync::Mutex<Vec<serde_json::Value>>, method: &str) -> Vec<serde_json::Value> {
        let calls = calls.lock().unwrap();
        calls.iter().filter(|c| c["method"] == method).map(|c| c["params"].clone()).collect()
    }

    #[tokio::test]
    async fn a_session_with_host_rules_opens_only_behind_its_own_proven_proxy() {
        let rules = NetPolicy::new(&["ok.test".into()], &[]).unwrap();

        let (host, calls) = engine(None).await;
        assert!(host.new_page(None, &rules).await.is_err(), "opened without a lease");
        assert!(params_of(&calls, "Target.createBrowserContext").is_empty());

        // The engine takes the setting and ignores it: the proxy never sees the probe.
        let (host, calls) = engine(Some(LEASE)).await;
        let e = host.new_page(None, &rules).await.err().expect("opened without proof");
        assert!(e.to_string().contains("cannot be enforced"), "{e}");
        assert_eq!(params_of(&calls, "Target.disposeBrowserContext").len(), 1);

        let (host, calls) = engine(Some(PROVED)).await;
        host.new_page(None, &rules).await.expect("a proven proxy opens the session");
        let made = params_of(&calls, "Target.createBrowserContext");
        assert_eq!(made[0]["proxyServer"], "http://127.0.0.1:10240");
        assert_eq!(params_of(&calls, "Page.navigate")[0]["url"], "http://x.probe.invalid/");
    }

    /// The engine token must not go to a proxy named in the environment. The environment belongs to the whole process,
    /// so the check runs in a second copy of this test.
    #[tokio::test]
    async fn the_engine_client_ignores_a_proxy_from_the_environment() {
        const ENGINE: &str = "PERISCOPE_TEST_ENGINE_ADDRESS";
        if let Ok(engine) = std::env::var(ENGINE) {
            engine_http().unwrap().get(engine).bearer_auth("t").send().await.expect("the engine itself answers");
            return;
        }
        let app = axum::Router::new().route("/", axum::routing::get(|| async { "ok" }));
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let engine = format!("http://{}/", l.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(l, app).await });
        let proxy = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut copy = tokio::process::Command::new(std::env::current_exe().unwrap());
        copy.args(["--exact", "adapter::tests::the_engine_client_ignores_a_proxy_from_the_environment"]);
        copy.env(ENGINE, engine).env_remove("NO_PROXY").env_remove("no_proxy").kill_on_drop(true);
        for name in ["HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy"] {
            copy.env(name, format!("http://{}", proxy.local_addr().unwrap()));
        }
        tokio::select! {
            _ = proxy.accept() => panic!("the request went to the proxy"),
            out = copy.output() => {
                let out = out.unwrap();
                let said = String::from_utf8_lossy(&out.stdout);
                assert!(out.status.success() && said.contains("1 passed"), "{said}");
            }
        }
    }

    /// Without rules a missing lease costs the quarantine only, and downloads then stay refused.
    #[tokio::test]
    async fn without_host_rules_a_session_opens_and_downloads_are_quarantined_or_refused() {
        let allowed = |calls: &std::sync::Mutex<Vec<serde_json::Value>>| {
            let set = params_of(calls, "Browser.setDownloadBehavior");
            set.into_iter().filter(|p| p["behavior"] != "deny").collect::<Vec<_>>()
        };
        let (host, calls) = engine(None).await;
        host.new_page(None, &NetPolicy::default()).await.unwrap();
        assert!(!params_of(&calls, "Browser.setDownloadBehavior").is_empty());
        assert!(allowed(&calls).is_empty(), "{:?}", allowed(&calls));

        let unsized_disk = "{\"proxy\":\"http://127.0.0.1:10240\",\"probe\":\"http://x.probe.invalid/\",\"quarantine\":\"/q/one\",\"key\":\"k\"}\n";
        let (host, calls) = engine(Some(unsized_disk)).await;
        host.new_page(None, &NetPolicy::default()).await.unwrap();
        assert!(allowed(&calls).is_empty(), "downloads without a limit: {:?}", allowed(&calls));

        let (host, calls) = engine(Some(LEASE)).await;
        host.new_page(None, &NetPolicy::default()).await.unwrap();
        let set = allowed(&calls);
        assert_eq!(set.len(), 1, "{set:?}");
        assert_eq!(set[0]["downloadPath"], "/q/one");
        assert!(params_of(&calls, "Target.createBrowserContext")[0]["proxyServer"].is_null());
    }

    #[tokio::test]
    async fn the_fetch_tier_opens_no_session_with_host_rules() {
        let rules = NetPolicy::new(&["ok.test".into()], &[]).unwrap();
        let host = FetchHost(NetGuard::default());
        assert!(host.new_page(None, &rules).await.is_err());
        assert!(host.new_page(None, &NetPolicy::default()).await.is_ok());
    }
}
