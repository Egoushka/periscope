use std::collections::HashSet;
use std::path::Path;
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

use crate::conn::{Conn, CLOSED_EVENT};
use crate::downloads::{DownloadEnd, Downloads, Quarantine};
use crate::engine::{Engine, Protocol};
use crate::error::{Error, Result};
use crate::page::{BrowserInner, Page, Popups};
use crate::types::{ConnectOptions, Cookie, OriginStorage, StorageImportResult, StorageState};

const STORAGE_JS: &str = include_str!("../js/storage.js");

/// Connect to a running browser. `endpoint` is `http://host:port` (discovery) or a `ws://` URL.
/// The engine selects the protocol and the quirk set.
pub async fn connect(endpoint: &str, engine: Engine) -> Result<Browser> {
    connect_with(endpoint, engine, ConnectOptions::default()).await
}

pub async fn connect_with(endpoint: &str, engine: Engine, opts: ConnectOptions) -> Result<Browser> {
    if engine.protocol() == Protocol::Bidi {
        return crate::bidi::connect(endpoint, engine, opts).await;
    }
    let (ws, product) = crate::http::discover(endpoint, Protocol::Cdp, opts.timeout, opts.token.as_deref()).await?;
    let conn = Conn::connect(&ws, opts.timeout, opts.token.as_deref()).await?;
    let mut version = product;
    if version.is_empty() {
        if let Ok(v) = conn.call("Browser.getVersion", json!({}), None).await {
            version = v.get("product").and_then(Value::as_str).unwrap_or("").to_string();
        }
    }
    Ok(Browser::build(conn, engine, opts, version))
}

/// What the agent sees when the engine will not open another isolated context.
pub const ONE_SESSION: &str = "this engine holds one session at a time; use another engine or close the other session";

impl Browser {
    pub(crate) fn build(conn: Arc<Conn>, engine: Engine, opts: ConnectOptions, version: String) -> Browser {
        let downloads = Arc::new(Downloads::new(conn.clone()));
        Browser { inner: Arc::new(BrowserInner { conn, engine, opts, version, pages: Mutex::default(), ctxs: Mutex::default(), popups: Popups::default(), downloads }) }
    }
}

#[derive(Clone)]
pub struct Browser {
    inner: Arc<BrowserInner>,
}

#[derive(Clone)]
pub struct Context {
    pub(crate) browser: Arc<BrowserInner>,
    /// `None` = the browser's default context.
    pub(crate) ctx: Option<String>,
}

/// Maps the permission names suites use to the Chromium protocol names.
fn cdp_permission(name: &str) -> &str {
    match name {
        "clipboard-read" => "clipboardReadWrite",
        "clipboard-write" => "clipboardSanitizedWrite",
        "camera" => "videoCapture",
        "microphone" => "audioCapture",
        other => other,
    }
}

impl Browser {
    /// True once the connection to the engine is gone (the engine restarted or closed it); such a handle never works again.
    pub fn is_closed(&self) -> bool {
        self.inner.conn.is_closed()
    }

    pub fn engine(&self) -> Engine {
        self.inner.engine
    }
    pub fn protocol(&self) -> Protocol {
        self.inner.engine.protocol()
    }
    /// Product string reported by the browser (e.g. `HeadlessChrome/131.0`), empty if unknown.
    pub fn version(&self) -> String {
        self.inner.version.clone()
    }
    /// The browser's own default context (existing tabs live here). Never isolated.
    pub fn default_context(&self) -> Context {
        Context { browser: self.inner.clone(), ctx: None }
    }
    /// An isolated context. An engine that refuses one (Lightpanda allows a single context per connection) is an
    /// error: a session never runs in the shared default context, where it would see another person's state.
    pub async fn new_context(&self) -> Result<Context> {
        self.guarded_context(json!({"disposeOnDetach": true})).await
    }
    /// An isolated context whose every connection is asked to go through `proxy`. An engine may ignore the request
    /// without an error, so the caller must see traffic arrive at the proxy before it relies on it.
    pub async fn new_context_through(&self, proxy: &str) -> Result<Context> {
        if self.protocol() == Protocol::Bidi {
            return Err(Error::Unsupported("this engine takes no proxy per session".into()));
        }
        // `<-loopback>` takes away Chromium's built-in exception for this machine's own addresses.
        self.guarded_context(json!({"disposeOnDetach": true, "proxyServer": proxy, "proxyBypassList": "<-loopback>"})).await
    }
    async fn guarded_context(&self, params: Value) -> Result<Context> {
        match self.inner.conn.call("Target.createBrowserContext", params, None).await {
            Ok(v) => {
                let id = v.get("browserContextId").and_then(Value::as_str).ok_or_else(|| Error::protocol("createBrowserContext returned no id"))?.to_string();
                self.inner.ctxs.lock().unwrap().insert(id.clone());
                self.deny_powerful_features(&id).await;
                self.close_popups(&id).await;
                Ok(Context { browser: self.inner.clone(), ctx: Some(id) })
            }
            Err(Error::Protocol { .. }) | Err(Error::Unsupported(_)) => Err(Error::Unsupported(ONE_SESSION.into())),
            Err(e) => Err(e),
        }
    }
    /// An isolated context for tests: popups and downloads are allowed and permissions are not pre-denied
    /// (a test grants what it needs). Never used for a session browsing for a person.
    pub async fn new_context_for_tests(&self) -> Result<Context> {
        match self.inner.conn.call("Target.createBrowserContext", json!({"disposeOnDetach": true}), None).await {
            Ok(v) => {
                let id = v.get("browserContextId").and_then(Value::as_str).ok_or_else(|| Error::protocol("createBrowserContext returned no id"))?.to_string();
                self.inner.ctxs.lock().unwrap().insert(id.clone());
                Ok(Context { browser: self.inner.clone(), ctx: Some(id) })
            }
            Err(Error::Protocol { .. }) | Err(Error::Unsupported(_)) => Err(Error::Unsupported(ONE_SESSION.into())),
            Err(e) => Err(e),
        }
    }

    /// Pages in a session cannot ask the owner for location, camera, microphone, notifications or the
    /// clipboard, and cannot write downloads to disk. Best effort: engines without these CDP calls ignore it.
    async fn deny_powerful_features(&self, ctx: &str) {
        for name in ["geolocation", "camera", "microphone", "notifications", "clipboard-read", "clipboard-write", "midi"] {
            let p = json!({"permission": {"name": cdp_permission(name)}, "setting": "denied", "browserContextId": ctx});
            let _ = self.inner.conn.call("Browser.setPermission", p, None).await;
        }
        let _ = self.inner.conn.call("Browser.setDownloadBehavior", json!({"behavior": "deny", "browserContextId": ctx}), None).await;
    }
    /// A page cannot open another window: any target the context's pages open (`window.open`, `target=_blank`) is
    /// closed as soon as the engine reports it. Pages the driver creates itself have no opener and are untouched.
    async fn close_popups(&self, ctx: &str) {
        let mut rx = self.inner.conn.subscribe();
        if self.inner.conn.call("Target.setDiscoverTargets", json!({"discover": true}), None).await.is_err() {
            return;
        }
        let (conn, ctx, browser) = (self.inner.conn.clone(), ctx.to_string(), Arc::downgrade(&self.inner));
        tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(ev) if ev.method == "Target.targetCreated" => {
                        let t = &ev.params["targetInfo"];
                        let popup = t["openerId"].as_str().is_some_and(|o| !o.is_empty())
                            && t["type"] == "page"
                            && t["browserContextId"].as_str() == Some(ctx.as_str());
                        if let (true, Some(id)) = (popup, t["targetId"].as_str()) {
                            let _ = conn.call("Target.closeTarget", json!({"targetId": id}), None).await;
                        }
                    }
                    Ok(ev) if ev.method == CLOSED_EVENT => break,
                    // The context is gone: screenshot_devices makes and drops several in one session.
                    Ok(_) if browser.upgrade().is_none_or(|b| !b.ctxs.lock().unwrap().contains(&ctx)) => break,
                    Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(_) => break,
                }
            }
        });
    }
    /// Drops the connection; the browser process keeps running. BiDi allows few concurrent sessions
    /// (Firefox: one), so the session is ended first or the next client is locked out.
    pub async fn disconnect(&self) {
        if self.inner.engine.protocol() == crate::engine::Protocol::Bidi {
            // The engine may close the socket right after answering; a failure here changes nothing.
            let _ = self.inner.conn.raw_call("session.end", serde_json::json!({}), None, self.inner.opts.timeout).await;
        }
        self.inner.conn.shutdown();
    }
}

impl Context {
    pub fn id(&self) -> String {
        self.ctx.clone().unwrap_or_else(|| "default".into())
    }
    /// False when the engine has no isolated contexts and this is the shared default context.
    pub fn isolated(&self) -> bool {
        self.ctx.is_some()
    }
    pub(crate) fn engine(&self) -> Engine {
        self.browser.engine
    }
    pub(crate) fn version(&self) -> String {
        Browser { inner: self.browser.clone() }.version()
    }
    /// Another isolated context of the same browser, set up like a session's.
    pub(crate) async fn sibling(&self, proxy: Option<&str>) -> Result<Context> {
        let browser = Browser { inner: self.browser.clone() };
        match proxy {
            Some(p) => browser.new_context_through(p).await,
            None => browser.new_context().await,
        }
    }
    pub async fn new_page(&self) -> Result<Page> {
        let mut p = json!({"url": "about:blank"});
        if let Some(c) = &self.ctx {
            p["browserContextId"] = json!(c);
        }
        let r = self.browser.conn.call("Target.createTarget", p, None).await?;
        let target = r.get("targetId").and_then(Value::as_str).ok_or_else(|| Error::protocol("createTarget returned no targetId"))?.to_string();
        Page::attach(&self.browser, self.ctx.clone(), target).await
    }
    /// Pages of this context. For the default context this includes tabs that were already open.
    pub async fn pages(&self) -> Result<Vec<Page>> {
        if self.ctx.is_none() {
            let r = self.browser.conn.call("Target.getTargets", json!({}), None).await?;
            let created = self.browser.ctxs.lock().unwrap().clone();
            let mut adopt = Vec::new();
            for t in r.get("targetInfos").and_then(Value::as_array).into_iter().flatten() {
                if t.get("type").and_then(Value::as_str) != Some("page") {
                    continue;
                }
                let Some(id) = t.get("targetId").and_then(Value::as_str) else { continue };
                let bc = t.get("browserContextId").and_then(Value::as_str).unwrap_or("");
                if created.contains(bc) || self.browser.pages.lock().unwrap().contains_key(id) {
                    continue;
                }
                adopt.push(id.to_string());
            }
            for id in adopt {
                Page::attach(&self.browser, None, id).await?;
            }
        }
        let mut out: Vec<Page> = self.browser.pages.lock().unwrap().values().filter(|p| p.ctx() == self.ctx.as_ref() && !p.is_closed()).cloned().collect();
        out.sort_by_key(|p| p.id());
        Ok(out)
    }
    /// Grants the listed permissions (`clipboard-read`, `clipboard-write`, `geolocation`, ...) to every page of
    /// this context. Permissions not listed stay as the context was made: denied.
    pub async fn grant_permissions(&self, permissions: &[String]) -> Result<()> {
        let Some(c) = &self.ctx else {
            return Err(Error::Unsupported("permissions need an isolated context".into()));
        };
        if permissions.is_empty() {
            return Ok(());
        }
        let names: Vec<&str> = permissions.iter().map(|p| cdp_permission(p)).collect();
        let p = json!({"permissions": names, "browserContextId": c});
        self.browser.conn.call("Browser.grantPermissions", p, None).await?;
        Ok(())
    }
    pub async fn cookies(&self) -> Result<Vec<Cookie>> {
        let mut p = json!({});
        if let Some(c) = &self.ctx {
            p["browserContextId"] = json!(c);
        }
        match self.browser.conn.call("Storage.getCookies", p, None).await {
            Ok(v) => Ok(cookies_from_cdp(&v)),
            // The Network.* fallbacks carry no context id (on BiDi they hit the default context), so an isolated context errors instead.
            Err(Error::Protocol { .. }) if self.ctx.is_none() => {
                let page = self.any_page().await?;
                let v = page.cdp("Network.getAllCookies", json!({})).await?;
                Ok(cookies_from_cdp(&v))
            }
            Err(e) => Err(e),
        }
    }
    pub async fn set_cookies(&self, cookies: &[Cookie]) -> Result<()> {
        if cookies.is_empty() {
            return Ok(());
        }
        let list: Vec<Value> = cookies.iter().map(cookie_to_cdp).collect();
        let mut p = json!({"cookies": list});
        if let Some(c) = &self.ctx {
            p["browserContextId"] = json!(c);
        }
        match self.browser.conn.call("Storage.setCookies", p, None).await {
            Ok(_) => Ok(()),
            Err(Error::Protocol { .. }) if self.ctx.is_none() => {
                let page = self.any_page().await?;
                page.cdp("Network.setCookies", json!({"cookies": list})).await.map(|_| ())
            }
            Err(e) => Err(e),
        }
    }
    /// Cookies plus localStorage and IndexedDB of every http(s) origin open in a page of this context.
    pub async fn storage_export(&self) -> Result<StorageState> {
        let cookies = self.cookies().await?;
        let mut seen = HashSet::new();
        let mut origins = Vec::new();
        for page in self.pages().await? {
            let Some(origin) = origin_of(&page.url().await.unwrap_or_default()) else { continue };
            if !seen.insert(origin.clone()) {
                continue;
            }
            let expr = format!("(async()=>{{const s={STORAGE_JS};const d=await s.dump();d.origin=s.origin();return d}})()");
            let v = page.evaluate(&expr).await?;
            let mut o: OriginStorage = serde_json::from_value(v).map_err(|e| Error::protocol(format!("bad storage dump: {e}")))?;
            if o.origin.is_empty() || o.origin == "null" {
                o.origin = origin;
            }
            origins.push(o);
        }
        Ok(StorageState { cookies, origins })
    }
    /// Sets cookies, then for each origin opens a temporary page on `<origin>/robots.txt` and restores its storage.
    /// An origin whose page redirected elsewhere is skipped and named in the result.
    pub async fn storage_import(&self, state: &StorageState) -> Result<StorageImportResult> {
        self.set_cookies(&state.cookies).await?;
        let mut skipped = Vec::new();
        for o in &state.origins {
            let saved = origin_of(&o.origin);
            if saved.is_none() {
                continue;
            }
            let page = self.new_page().await?;
            let res = async {
                page.goto(&format!("{}/robots.txt", o.origin.trim_end_matches('/'))).await?;
                if origin_of(&page.url().await.unwrap_or_default()) != saved {
                    skipped.push(o.origin.clone());
                    return Ok(Value::Null);
                }
                let data = serde_json::to_string(o).map_err(|e| Error::protocol(e.to_string()))?;
                page.evaluate(&format!("{STORAGE_JS}.restore({data})")).await
            }
            .await;
            let _ = page.close().await;
            res?;
        }
        Ok(StorageImportResult { skipped })
    }
    /// Closes the context and its pages (a no-op for the default context).
    pub async fn close(&self) -> Result<()> {
        let Some(c) = &self.ctx else { return Ok(()) };
        for p in self.pages().await.unwrap_or_default() {
            let _ = p.close().await;
        }
        self.browser.downloads.release(c).await;
        self.browser.ctxs.lock().unwrap().remove(c);
        self.browser.popups.forget(c);
        self.browser.conn.call("Target.disposeBrowserContext", json!({"browserContextId": c}), None).await.map(|_| ())
    }

    async fn any_page(&self) -> Result<Page> {
        match self.pages().await?.into_iter().next() {
            Some(p) => Ok(p),
            None => self.new_page().await,
        }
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
        self.browser.downloads.quarantine(ctx, dir, limit).await
    }

    /// Writes this context's downloads to `dir`. A page then reports `Page.downloadWillBegin` for each.
    pub async fn accept_downloads(&self, dir: &Path) -> Result<()> {
        let Some(ctx) = &self.ctx else {
            return Err(Error::Unsupported("downloads need an isolated context".into()));
        };
        self.browser.downloads.accept(ctx, dir).await
    }

    /// Waits until a download ends. The caller bounds the wait.
    pub async fn download_end(&self, guid: &str) -> Result<DownloadEnd> {
        self.browser.downloads.end(guid).await
    }

    pub async fn cancel_download(&self, guid: &str) -> Result<()> {
        let p = json!({"guid": guid, "browserContextId": self.ctx});
        self.browser.conn.call("Browser.cancelDownload", p, None).await.map(|_| ())
    }
}

/// `scheme://host[:port]` of an http(s) URL; `None` for anything else.
pub(crate) fn origin_of(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    if scheme != "http" && scheme != "https" {
        return None;
    }
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let auth = rest[..end].rsplit('@').next().unwrap_or("");
    if auth.is_empty() {
        return None;
    }
    Some(format!("{scheme}://{auth}"))
}

pub(crate) fn cookies_from_cdp(v: &Value) -> Vec<Cookie> {
    v.get("cookies")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|c| Cookie {
            name: c["name"].as_str().unwrap_or("").into(),
            value: c["value"].as_str().unwrap_or("").into(),
            domain: c["domain"].as_str().unwrap_or("").into(),
            path: c["path"].as_str().unwrap_or("/").into(),
            expires: c.get("expires").and_then(Value::as_f64).filter(|e| *e > 0.0),
            http_only: c["httpOnly"].as_bool().unwrap_or(false),
            secure: c["secure"].as_bool().unwrap_or(false),
            same_site: c.get("sameSite").and_then(Value::as_str).map(str::to_string),
        })
        .collect()
}

pub(crate) fn cookie_to_cdp(c: &Cookie) -> Value {
    let mut v = json!({
        "name": c.name, "value": c.value, "domain": c.domain,
        "path": if c.path.is_empty() { "/" } else { c.path.as_str() },
        "httpOnly": c.http_only, "secure": c.secure,
    });
    if let Some(e) = c.expires {
        v["expires"] = json!(e);
    }
    if let Some(s) = &c.same_site {
        v["sameSite"] = json!(s);
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origins() {
        assert_eq!(origin_of("https://a.example:8443/x?y#z").as_deref(), Some("https://a.example:8443"));
        assert_eq!(origin_of("http://u:p@h.test/").as_deref(), Some("http://h.test"));
        assert_eq!(origin_of("http://h.test").as_deref(), Some("http://h.test"));
        assert_eq!(origin_of("about:blank"), None);
        assert_eq!(origin_of("file:///x"), None);
    }

    #[test]
    fn cookie_round_trip() {
        let v = json!({"cookies": [
            {"name":"s","value":"1","domain":".a.test","path":"/","expires":-1,"httpOnly":true,"secure":true,"sameSite":"Lax"},
            {"name":"p","value":"2","domain":"a.test","path":"/x","expires":1900000000.5}
        ]});
        let cs = cookies_from_cdp(&v);
        assert_eq!(cs.len(), 2);
        assert_eq!(cs[0].expires, None);
        assert!(cs[0].http_only && cs[0].secure);
        assert_eq!(cs[1].expires, Some(1900000000.5));
        let back = cookie_to_cdp(&cs[0]);
        assert_eq!(back["sameSite"], "Lax");
        assert!(back.get("expires").is_none());
        assert_eq!(cookie_to_cdp(&cs[1])["expires"], 1900000000.5);
    }
}
