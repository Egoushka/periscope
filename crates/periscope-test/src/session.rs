//! What a test of an app needs from a page beyond locators: reloads and load states, viewport and colour scheme,
//! keyboard and mouse, init scripts, and answering the requests a route has paused.

use base64::Engine as _;
use periscope_driver::PageEvents;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::time::{timeout_at, Duration, Instant};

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

    pub(crate) async fn until_event(&self, mut events: PageEvents, method: &str, what: &str, limit: Duration) -> Result<()> {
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
        self.until_event(events, "Page.loadEventFired", "page.reload", self.inner.cfg.timeouts.navigation).await
    }

    pub async fn wait_for_load_state(&self, state: LoadState, timeout: Option<Duration>) -> Result<()> {
        let limit = timeout.unwrap_or(self.inner.cfg.timeouts.navigation);
        let wanted: &[&str] = if state == LoadState::DomContentLoaded { &["interactive", "complete"] } else { &["complete"] };
        let event = if state == LoadState::DomContentLoaded { "Page.domContentEventFired" } else { "Page.loadEventFired" };
        let events = self.events();
        let ready = self.inner.page.evaluate_trusted("document.readyState", limit).await?;
        if !wanted.iter().any(|w| ready == *w) {
            self.until_event(events, event, "page.wait_for_load_state", limit).await?;
        }
        if state == LoadState::NetworkIdle {
            self.inner.page.wait_network_idle(limit).await.map_err(|e| Error::new(ErrorKind::Timeout, format!("page.wait_for_load_state: {e}")))?;
        }
        Ok(())
    }

    pub async fn set_viewport(
        &self,
        width: u32,
        height: u32,
        device_scale_factor: f64,
        mobile: bool,
        screen_width: Option<u32>,
        screen_height: Option<u32>,
    ) -> Result<()> {
        let mut p = json!({"width": width, "height": height, "deviceScaleFactor": device_scale_factor, "mobile": mobile});
        if let (Some(sw), Some(sh)) = (screen_width, screen_height) {
            p["screenWidth"] = json!(sw);
            p["screenHeight"] = json!(sh);
        }
        self.inner.page.protocol_call("Emulation.setDeviceMetricsOverride", p).await?;
        self.inner.scale.store(device_scale_factor.to_bits(), std::sync::atomic::Ordering::Relaxed);
        Ok(())
    }

    pub async fn set_user_agent(&self, user_agent: &str) -> Result<()> {
        self.inner.page.protocol_call("Network.setUserAgentOverride", json!({"userAgent": user_agent})).await?;
        Ok(())
    }

    pub async fn set_touch(&self, enabled: bool) -> Result<()> {
        let p = if enabled {
            json!({"enabled": true, "maxTouchPoints": 5})
        } else {
            json!({"enabled": false})
        };
        self.inner.page.protocol_call("Emulation.setTouchEmulationEnabled", p).await?;
        self.inner.touch.store(enabled, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }

    async fn apply_media(&self) -> Result<()> {
        let features: Vec<Value> = {
            let media = self.inner.media.lock().unwrap();
            media.iter().map(|(name, value)| json!({"name": name, "value": value})).collect()
        };
        self.inner.page.protocol_call("Emulation.setEmulatedMedia", json!({"features": features})).await?;
        Ok(())
    }

    /// `light`, `dark` or `no-preference`.
    pub async fn set_color_scheme(&self, scheme: &str) -> Result<()> {
        self.inner.media.lock().unwrap().insert("prefers-color-scheme".into(), scheme.to_string());
        self.apply_media().await
    }

    /// `reduce` or `no-preference`.
    pub async fn set_reduced_motion(&self, value: &str) -> Result<()> {
        self.inner.media.lock().unwrap().insert("prefers-reduced-motion".into(), value.to_string());
        self.apply_media().await
    }

    /// With scripts disabled, the document is parsed and styled but none of its scripts run.
    pub async fn set_java_script_enabled(&self, enabled: bool) -> Result<()> {
        self.inner.page.protocol_call("Emulation.setScriptExecutionDisabled", json!({"value": !enabled})).await?;
        Ok(())
    }

    pub async fn mouse_wheel(&self, delta_x: f64, delta_y: f64) -> Result<()> {
        Ok(self.inner.page.wheel(delta_x, delta_y).await?)
    }

    /// Runs `source` in every document this page loads from now on, before the page's own scripts.
    pub async fn add_init_script(&self, source: &str) -> Result<()> {
        Ok(self.inner.page.add_init_script_for_new_documents(source).await?)
    }

    /// Evaluates `expression` as it stands (promises are awaited), unlike `evaluate`, which takes a function.
    pub async fn evaluate_expression(&self, expression: &str) -> Result<Value> {
        Ok(self.inner.page.evaluate_trusted(expression, self.inner.cfg.timeouts.action).await?)
    }

    /// The body of a response, waiting briefly for the resource to finish loading so the protocol has it.
    pub async fn response_body(&self, request_id: &str) -> Result<Value> {
        let deadline = Instant::now() + self.inner.cfg.timeouts.action;
        loop {
            match self.inner.page.protocol_call("Network.getResponseBody", json!({"requestId": request_id})).await {
                Ok(r) => return Ok(json!({"body": r["body"], "base64Encoded": r["base64Encoded"].as_bool().unwrap_or(false)})),
                Err(e) if Instant::now() < deadline => {
                    let _ = e;
                    tokio::time::sleep(std::time::Duration::from_millis(25)).await;
                }
                Err(e) => return Err(e.into()),
            }
        }
    }

    pub async fn set_extra_headers(&self, headers: &Value) -> Result<()> {
        self.inner.page.protocol_call("Network.setExtraHTTPHeaders", json!({"headers": headers})).await?;
        Ok(())
    }

    pub async fn set_offline(&self, offline: bool) -> Result<()> {
        let p = json!({"offline": offline, "latency": 0, "downloadThroughput": -1, "uploadThroughput": -1});
        self.inner.page.protocol_call("Network.emulateNetworkConditions", p).await?;
        Ok(())
    }

    pub async fn press_key(&self, key: &str) -> Result<()> {
        Ok(self.inner.page.key(key).await?)
    }

    pub async fn key_down(&self, key: &str) -> Result<()> {
        Ok(self.inner.page.key_down(key).await?)
    }

    pub async fn key_up(&self, key: &str) -> Result<()> {
        Ok(self.inner.page.key_up(key).await?)
    }

    pub async fn keyboard_type(&self, text: &str) -> Result<()> {
        Ok(self.inner.page.keyboard_type(text).await?)
    }

    pub async fn insert_text(&self, text: &str) -> Result<()> {
        Ok(self.inner.page.insert_text(text).await?)
    }

    pub async fn mouse_click_with(&self, x: f64, y: f64, modifiers: &[String]) -> Result<()> {
        Ok(self.inner.page.mouse_click_with(x, y, modifiers).await?)
    }

    pub async fn protocol_call(&self, method: &str, params: Value) -> Result<Value> {
        Ok(self.inner.page.protocol_call(method, params).await?)
    }

    pub async fn mouse_move(&self, x: f64, y: f64) -> Result<()> {
        self.pointer_move(x, y, &[]).await
    }

    pub(crate) fn mouse_button(name: &str) -> Result<periscope_driver::MouseButton> {
        match name.to_ascii_lowercase().as_str() {
            "left" => Ok(periscope_driver::MouseButton::Left),
            "middle" => Ok(periscope_driver::MouseButton::Middle),
            "right" => Ok(periscope_driver::MouseButton::Right),
            other => Err(Error::invalid(format!("unknown mouse button \"{other}\""))),
        }
    }

    /// A press and a release at one point, `clicks` times, as Playwright's `mouse.click` makes them.
    pub async fn mouse_click(&self, x: f64, y: f64, button: &str, clicks: u32, delay_ms: u64) -> Result<()> {
        self.press_is_in(None);
        Ok(self.inner.page.mouse_click_with_options(x, y, Self::mouse_button(button)?, clicks, delay_ms, &[]).await?)
    }

    pub async fn mouse_down(&self, x: f64, y: f64, button: &str) -> Result<()> {
        self.press_is_in(None);
        Ok(self.inner.page.mouse_down(x, y, Self::mouse_button(button)?).await?)
    }

    pub async fn mouse_up(&self, x: f64, y: f64, button: &str) -> Result<()> {
        match Self::mouse_button(button)? {
            periscope_driver::MouseButton::Left => self.release(x, y).await,
            other => Ok(self.inner.page.mouse_up(x, y, other).await?),
        }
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
