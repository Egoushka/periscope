//! What a test of an app needs from a page beyond locators: reloads and load states, viewport and colour scheme,
//! keyboard and mouse, init scripts, and answering the requests a route has paused.

use base64::Engine as _;
use periscope_driver::PageEvents;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::time::{timeout_at, Instant};

use crate::error::{Error, ErrorKind, Result};
use crate::page::Page;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LoadState {
    Load,
    #[serde(rename = "domcontentloaded")]
    DomContentLoaded,
    #[serde(rename = "networkidle")]
    NetworkIdle,
}

/// What a paused request is told to do.
#[derive(Debug, Clone)]
pub enum RouteAnswer {
    Continue { url: Option<String>, headers: Option<Vec<(String, String)>>, post_data: Option<Vec<u8>> },
    Fulfill { status: u16, headers: Vec<(String, String)>, body: Vec<u8> },
    Fail { reason: String },
}

fn header_list(h: &[(String, String)]) -> Value {
    Value::Array(h.iter().map(|(name, value)| json!({"name": name, "value": value})).collect())
}

impl Page {
    /// The protocol events of this page from now on.
    pub fn events(&self) -> PageEvents {
        self.inner.page.events()
    }

    async fn until_event(&self, mut events: PageEvents, method: &str, what: &str) -> Result<()> {
        let limit = self.inner.cfg.timeouts.navigation;
        let deadline = Instant::now() + limit;
        loop {
            match timeout_at(deadline, events.next()).await {
                Ok(Some(ev)) if ev.method == method => return Ok(()),
                Ok(Some(_)) => {}
                Ok(None) => return Err(Error::new(ErrorKind::Closed, format!("{what}: the page closed"))),
                Err(_) => return Err(Error::new(ErrorKind::Timeout, format!("{what}: Timeout {}ms exceeded.", limit.as_millis()))),
            }
        }
    }

    /// Reloads and waits for the load event.
    pub async fn reload(&self) -> Result<()> {
        let events = self.events();
        self.inner.page.protocol_call("Page.reload", json!({})).await?;
        self.until_event(events, "Page.loadEventFired", "page.reload").await
    }

    pub async fn wait_for_load_state(&self, state: LoadState) -> Result<()> {
        let limit = self.inner.cfg.timeouts.navigation;
        let wanted: &[&str] = if state == LoadState::DomContentLoaded { &["interactive", "complete"] } else { &["complete"] };
        let event = if state == LoadState::DomContentLoaded { "Page.domContentEventFired" } else { "Page.loadEventFired" };
        let events = self.events();
        let ready = self.inner.page.evaluate_trusted("document.readyState", limit).await?;
        if !wanted.iter().any(|w| ready == *w) {
            self.until_event(events, event, "page.wait_for_load_state").await?;
        }
        if state == LoadState::NetworkIdle {
            self.inner.page.wait_network_idle(limit).await.map_err(|e| Error::new(ErrorKind::Timeout, format!("page.wait_for_load_state: {e}")))?;
        }
        Ok(())
    }

    pub async fn set_viewport(&self, width: u32, height: u32) -> Result<()> {
        let p = json!({"width": width, "height": height, "deviceScaleFactor": 1, "mobile": false});
        self.inner.page.protocol_call("Emulation.setDeviceMetricsOverride", p).await?;
        Ok(())
    }

    /// `light`, `dark` or `no-preference`.
    pub async fn set_color_scheme(&self, scheme: &str) -> Result<()> {
        let p = json!({"features": [{"name": "prefers-color-scheme", "value": scheme}]});
        self.inner.page.protocol_call("Emulation.setEmulatedMedia", p).await?;
        Ok(())
    }

    /// Runs `source` in every document this page loads from now on, before the page's own scripts.
    pub async fn add_init_script(&self, source: &str) -> Result<()> {
        Ok(self.inner.page.add_init_script_for_new_documents(source).await?)
    }

    /// Evaluates `expression` as it stands (promises are awaited), unlike `evaluate`, which takes a function.
    pub async fn evaluate_expression(&self, expression: &str) -> Result<Value> {
        Ok(self.inner.page.evaluate_trusted(expression, self.inner.cfg.timeouts.action).await?)
    }

    pub async fn press_key(&self, key: &str) -> Result<()> {
        Ok(self.inner.page.key(key).await?)
    }

    pub async fn mouse_move(&self, x: f64, y: f64) -> Result<()> {
        Ok(self.inner.page.mouse_move(x, y).await?)
    }

    /// A PNG of the whole document, not only the viewport.
    pub async fn screenshot_full(&self) -> Result<Vec<u8>> {
        let r = self.inner.page.protocol_call("Page.captureScreenshot", json!({"format": "png", "captureBeyondViewport": true})).await?;
        base64::engine::general_purpose::STANDARD.decode(r["data"].as_str().unwrap_or("")).map_err(|e| Error::new(ErrorKind::Browser, format!("screenshot: {e}")))
    }

    /// Pauses the requests that match any of `patterns` (`*` and `?` wildcards) and reports each as a
    /// `Fetch.requestPaused` event. An empty list lets every request through again.
    pub async fn route_patterns(&self, patterns: &[String]) -> Result<()> {
        let call = if patterns.is_empty() {
            self.inner.page.protocol_call("Fetch.disable", json!({})).await
        } else {
            let p: Vec<Value> = patterns.iter().map(|u| json!({"urlPattern": u, "requestStage": "Request"})).collect();
            self.inner.page.protocol_call("Fetch.enable", json!({"patterns": p})).await
        };
        call.map(|_| ()).map_err(Into::into)
    }

    pub async fn route_answer(&self, request_id: &str, answer: RouteAnswer) -> Result<()> {
        let b64 = |b: &[u8]| base64::engine::general_purpose::STANDARD.encode(b);
        let (method, params) = match answer {
            RouteAnswer::Continue { url, headers, post_data } => {
                let mut p = json!({"requestId": request_id});
                if let Some(u) = url {
                    p["url"] = json!(u);
                }
                if let Some(h) = headers {
                    p["headers"] = header_list(&h);
                }
                if let Some(d) = post_data {
                    p["postData"] = json!(b64(&d));
                }
                ("Fetch.continueRequest", p)
            }
            RouteAnswer::Fulfill { status, headers, body } => {
                ("Fetch.fulfillRequest", json!({"requestId": request_id, "responseCode": status, "responseHeaders": header_list(&headers), "body": b64(&body)}))
            }
            RouteAnswer::Fail { reason } => ("Fetch.failRequest", json!({"requestId": request_id, "errorReason": reason})),
        };
        self.inner.page.protocol_call(method, params).await?;
        Ok(())
    }

    /// Enables the protocol domains whose events a client may forward (`console`, `pageerror`).
    pub async fn enable_runtime_events(&self) -> Result<()> {
        self.inner.page.protocol_call("Runtime.enable", json!({})).await?;
        Ok(())
    }
}
