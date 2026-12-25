//! Watching a session while it is being recorded: its page is wrapped, so what an agent does and what a person
//! does both pass here on the way to the browser. Nothing else changes: every call goes on to the real page.

use std::sync::Arc;

use async_trait::async_trait;
use futures_util::stream::BoxStream;
use periscope_driver::{ElementBox, Seal, Snapshot, StorageState};
use tokio::sync::Mutex;

use super::By;
use super::record::Recorder;
use crate::driver_seam::{
    ByteStream, Download, DriverResult, InputEvent, PageDriver, RenderedPage,
};
use crate::netpolicy::NetPolicy;
use crate::safety::mask_sensitive;

/// The recording of one session. `None` once it is stopped.
pub type Capture = Arc<Mutex<Option<Recorder>>>;

pub struct Recording {
    pub inner: Arc<dyn PageDriver>,
    pub capture: Capture,
}

impl Recording {
    /// The page as the recorder may see it. A page that cannot be read gives an empty one.
    async fn seen(&self) -> Snapshot {
        match self.inner.snapshot().await {
            Ok(snap) => mask_sensitive(snap),
            Err(_) => Snapshot {
                url: self.inner.url().await.unwrap_or_default(),
                title: String::new(),
                nodes: Vec::new(),
            },
        }
    }

    async fn person(&self, recorder: &mut Recorder, event: &InputEvent) {
        if matches!(event.kind.as_str(), "move" | "scroll" | "up") {
            return;
        }
        if recorder.by() == By::Agent {
            // What a person does is not for an agent's recording: the page is not even read.
            recorder.person_elsewhere();
            return;
        }
        let before = self.seen().await;
        match event.kind.as_str() {
            "click" => {
                let (x, y) = (event.x.unwrap_or(0.0), event.y.unwrap_or(0.0));
                let at = self.inner.ref_at(x, y).await.ok().flatten();
                recorder.person_click(&before, at.as_deref());
            }
            "text" => {
                let at = self.inner.active_ref().await.ok().flatten();
                let text = event.text.as_deref().unwrap_or("");
                recorder.person_text(&before, at.as_deref(), text);
            }
            "key" => {
                let at = self.inner.active_ref().await.ok().flatten();
                recorder.person_key(&before, at.as_deref(), event.key.as_deref().unwrap_or(""));
            }
            _ => recorder.person_drag(&before),
        }
    }
}

#[async_trait]
impl PageDriver for Recording {
    async fn goto(&self, url: &str) -> DriverResult<()> {
        let mut capture = self.capture.lock().await;
        let before = self.seen().await;
        self.inner.goto(url).await?;
        if let Some(r) = capture.as_mut() {
            r.went(&before, url);
        }
        Ok(())
    }

    async fn back(&self) -> DriverResult<()> {
        let mut capture = self.capture.lock().await;
        let before = self.seen().await;
        self.inner.back().await?;
        if let Some(r) = capture.as_mut() {
            r.back(&before);
        }
        Ok(())
    }

    async fn element_box(&self, reference: &str, seal: &Seal) -> DriverResult<Option<ElementBox>> {
        self.inner.element_box(reference, seal).await
    }

    async fn click(&self, reference: &str, seal: &Seal) -> DriverResult<()> {
        let mut capture = self.capture.lock().await;
        let before = self.seen().await;
        self.inner.click(reference, seal).await?;
        if let Some(r) = capture.as_mut() {
            r.click(&before, reference);
        }
        Ok(())
    }

    async fn type_text(&self, reference: &str, seal: &Seal, text: &str) -> DriverResult<()> {
        let mut capture = self.capture.lock().await;
        let before = self.seen().await;
        self.inner.type_text(reference, seal, text).await?;
        if let Some(r) = capture.as_mut() {
            r.filled(&before, reference, text);
        }
        Ok(())
    }

    async fn select(&self, reference: &str, seal: &Seal, value: &str) -> DriverResult<()> {
        let mut capture = self.capture.lock().await;
        let before = self.seen().await;
        self.inner.select(reference, seal, value).await?;
        if let Some(r) = capture.as_mut() {
            // The option may have been named by its label; the flow keeps the value the box then holds.
            let held = self
                .seen()
                .await
                .find(reference)
                .and_then(|n| n.value.clone());
            r.selected(&before, reference, held.as_deref().unwrap_or(value));
        }
        Ok(())
    }

    async fn input(&self, event: &InputEvent) -> DriverResult<()> {
        let mut capture = self.capture.lock().await;
        if let Some(r) = capture.as_mut() {
            self.person(r, event).await;
        }
        self.inner.input(event).await
    }

    // Everything below only passes through. A method added to `PageDriver` belongs here too.
    async fn url(&self) -> DriverResult<String> {
        self.inner.url().await
    }
    async fn snapshot(&self) -> DriverResult<Snapshot> {
        self.inner.snapshot().await
    }
    async fn snapshot_text(&self) -> DriverResult<String> {
        self.inner.snapshot_text().await
    }
    async fn submit(&self, reference: &str) -> DriverResult<()> {
        self.inner.submit(reference).await
    }
    async fn ref_at(&self, x: f64, y: f64) -> DriverResult<Option<String>> {
        self.inner.ref_at(x, y).await
    }
    async fn active_ref(&self) -> DriverResult<Option<String>> {
        self.inner.active_ref().await
    }
    async fn screenshot_png(&self) -> DriverResult<Vec<u8>> {
        self.inner.screenshot_png().await
    }
    async fn js_exception_count(&self) -> DriverResult<u32> {
        self.inner.js_exception_count().await
    }
    async fn close(&self) -> DriverResult<()> {
        self.inner.close().await
    }
    async fn render_page(&self, url: &str) -> DriverResult<RenderedPage> {
        self.inner.render_page(url).await
    }
    async fn export_state(&self) -> DriverResult<StorageState> {
        self.inner.export_state().await
    }
    async fn set_net_policy(&self, policy: Arc<NetPolicy>) -> DriverResult<()> {
        self.inner.set_net_policy(policy).await
    }
    fn take_blocked(&self) -> Vec<String> {
        self.inner.take_blocked()
    }
    async fn downloads(&self) -> DriverResult<Vec<Download>> {
        self.inner.downloads().await
    }
    async fn download_content(&self, id: &str) -> DriverResult<ByteStream> {
        self.inner.download_content(id).await
    }
    fn frames(&self) -> DriverResult<BoxStream<'static, Vec<u8>>> {
        self.inner.frames()
    }
}
