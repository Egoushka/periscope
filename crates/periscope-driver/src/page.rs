use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;

use crate::error::Result;
use crate::snapshot::Snapshot;
use crate::types::{Frame, JsError, MouseButton};

#[derive(Clone)]
pub struct Page {
    #[allow(dead_code)]
    inner: Arc<()>,
}

/// Stream of JPEG frames. Dropping it, or `stop()`, ends the screencast.
pub struct Screencast {
    #[allow(dead_code)]
    inner: (),
}

impl Screencast {
    /// `None` when the page or connection closed.
    pub async fn next(&mut self) -> Option<Frame> {
        todo!()
    }
    pub async fn stop(self) {
        todo!()
    }
}

impl Page {
    pub fn id(&self) -> String {
        todo!()
    }
    /// Navigates and waits for the load event (or `document.readyState == complete`).
    pub async fn goto(&self, url: &str) -> Result<()> {
        todo!()
    }
    pub async fn url(&self) -> Result<String> {
        todo!()
    }
    pub async fn title(&self) -> Result<String> {
        todo!()
    }
    /// Evaluates a JS expression (promises are awaited) and returns its JSON value.
    pub async fn evaluate(&self, expression: &str) -> Result<Value> {
        todo!()
    }
    pub async fn snapshot(&self) -> Result<Snapshot> {
        todo!()
    }
    pub async fn click(&self, reference: &str) -> Result<()> {
        todo!()
    }
    /// Replaces the field's content with `text`.
    pub async fn type_text(&self, reference: &str, text: &str) -> Result<()> {
        todo!()
    }
    /// Selects the option whose value or visible label equals `value`.
    pub async fn select(&self, reference: &str, value: &str) -> Result<()> {
        todo!()
    }
    /// `form.requestSubmit()` on the form of (or the element itself, if it is) a form.
    pub async fn submit(&self, reference: &str) -> Result<()> {
        todo!()
    }
    /// A key name (`Enter`, `Tab`, `Escape`, `ArrowDown`, `a`) with optional modifiers: `Control+a`.
    pub async fn key(&self, key: &str) -> Result<()> {
        todo!()
    }
    /// Real mouse click at viewport coordinates. `Unsupported` without layout.
    pub async fn mouse_click(&self, x: f64, y: f64) -> Result<()> {
        todo!()
    }
    pub async fn mouse_move(&self, x: f64, y: f64) -> Result<()> {
        todo!()
    }
    pub async fn mouse_down(&self, x: f64, y: f64, button: MouseButton) -> Result<()> {
        todo!()
    }
    pub async fn mouse_up(&self, x: f64, y: f64, button: MouseButton) -> Result<()> {
        todo!()
    }
    /// Wheel scroll at viewport point (x, y) by (dx, dy) pixels. Falls back to `window.scrollBy` without layout.
    pub async fn scroll(&self, x: f64, y: f64, dx: f64, dy: f64) -> Result<()> {
        todo!()
    }
    /// Types text into whatever has focus (no ref needed), as real input where possible.
    pub async fn insert_text(&self, text: &str) -> Result<()> {
        todo!()
    }
    pub async fn key_down(&self, key: &str) -> Result<()> {
        todo!()
    }
    pub async fn key_up(&self, key: &str) -> Result<()> {
        todo!()
    }
    pub async fn screenshot_png(&self) -> Result<Vec<u8>> {
        todo!()
    }
    /// CDP: `Page.startScreencast` with ack. BiDi (Firefox): polls `browsingContext.captureScreenshot` (JPEG).
    /// `Unsupported` on Lightpanda and on moli without `--layout`.
    pub async fn screencast(&self) -> Result<Screencast> {
        todo!()
    }
    /// Waits until no request is in flight and none started for a quiet period.
    pub async fn wait_network_idle(&self, timeout: Duration) -> Result<()> {
        todo!()
    }
    pub async fn wait_for_text(&self, text: &str, timeout: Duration) -> Result<()> {
        todo!()
    }
    pub async fn wait_for_ref(&self, reference: &str, timeout: Duration) -> Result<()> {
        todo!()
    }
    pub async fn back(&self) -> Result<()> {
        todo!()
    }
    /// Uncaught exceptions and console/log errors since the page opened (or since the last `clear`).
    pub async fn js_errors(&self) -> Vec<JsError> {
        todo!()
    }
    /// True when the page has real geometry (coordinate input works).
    pub async fn has_layout(&self) -> Result<bool> {
        todo!()
    }
    pub async fn close(&self) -> Result<()> {
        todo!()
    }
}
