//! Watching a session while it is being recorded: its page is wrapped, so what an agent does and what a person
//! does both pass here on the way to the browser. Nothing else changes: every call goes on to the real page.

use std::sync::Arc;

use async_trait::async_trait;
use futures_util::stream::BoxStream;
use periscope_driver::{Device, ElementBox, QuarantinedFile, Seal, Snapshot, StorageState};
use tokio::sync::Mutex;

use super::By;
use super::record::Recorder;
use crate::driver_seam::{
    ByteStream, Download, DriverResult, InputEvent, PageDriver, RenderedPage, UrlHeld,
};
use crate::handoff::Blocklist;
use crate::netpolicy::NetPolicy;
use crate::safety::mask_sensitive;

/// The recording of one session. `None` once it is stopped.
pub type Capture = Arc<Mutex<Option<Recorder>>>;

pub struct Recording {
    pub inner: Arc<dyn PageDriver>,
    pub capture: Capture,
    /// For an agent's recording: the pages withheld from it, which are not read on its behalf either.
    pub withheld: Option<Blocklist>,
}

impl Recording {
    /// The page as the recorder may see it. A page that cannot be read, or one withheld from an agent that
    /// records, gives an empty one: not even its address goes into the flow.
    pub async fn seen(&self) -> Snapshot {
        let empty = || Snapshot {
            url: String::new(),
            title: String::new(),
            nodes: Vec::new(),
        };
        let withheld = |url: &str| self.withheld.as_ref().is_some_and(|b| b.is_blocked(url));
        let before = self.inner.url().await.unwrap_or_default();
        if withheld(&before) {
            return empty();
        }
        let snap = match self.inner.snapshot().await {
            Ok(snap) => mask_sensitive(snap),
            Err(_) => {
                return Snapshot {
                    url: before,
                    ..empty()
                };
            }
        };
        let after = self.inner.url().await.unwrap_or_default();
        if withheld(&after) || withheld(&snap.url) {
            return empty();
        }
        snap
    }

    async fn acting(&self) {
        if let Some(r) = self.capture.lock().await.as_mut() {
            r.acting();
        }
    }

    async fn acted(&self, record: impl FnOnce(&mut Recorder) + Send) {
        if let Some(r) = self.capture.lock().await.as_mut() {
            record(r);
            r.acted();
        }
    }

    /// What the box holds after a choice: the option may have been named by its label, the flow keeps the value.
    async fn held(&self, reference: &str, value: &str) -> String {
        let held = self.seen().await;
        let held = held.find(reference).and_then(|n| n.value.clone());
        held.unwrap_or_else(|| value.to_string())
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
    // The recorder is not held while the browser works: a person's input waits for it.

    async fn goto(&self, url: &str) -> DriverResult<()> {
        let before = self.seen().await;
        self.acting().await;
        let done = self.inner.goto(url).await;
        let ok = done.is_ok();
        self.acted(|r| {
            if ok {
                r.went(&before, url);
            }
        })
        .await;
        done
    }

    async fn goto_held(&self, url: &str, held: UrlHeld) -> DriverResult<()> {
        let mut capture = self.capture.lock().await;
        let before = self.seen().await;
        self.inner.goto_held(url, held).await?;
        if let Some(r) = capture.as_mut() {
            r.went(&before, url);
        }
        Ok(())
    }

    async fn back(&self) -> DriverResult<()> {
        let before = self.seen().await;
        self.acting().await;
        let done = self.inner.back().await;
        let ok = done.is_ok();
        self.acted(|r| {
            if ok {
                r.back(&before);
            }
        })
        .await;
        done
    }

    async fn frame_urls(&self) -> DriverResult<Vec<String>> {
        self.inner.frame_urls().await
    }

    async fn chosen_files(&self) -> DriverResult<Vec<String>> {
        self.inner.chosen_files().await
    }

    // A throwaway page of its own: nothing done on it reaches the session, so none of it is recorded.
    async fn device_page(
        &self,
        device: &Device,
        state: &StorageState,
        net: Arc<NetPolicy>,
    ) -> DriverResult<Box<dyn PageDriver>> {
        self.inner.device_page(device, state, net).await
    }

    async fn hold_downloads(&self, on: bool) {
        self.inner.hold_downloads(on).await
    }

    async fn held_downloads(&self) -> Vec<QuarantinedFile> {
        self.inner.held_downloads().await
    }

    async fn settle_download(&self, id: &str, keep: bool) {
        self.inner.settle_download(id, keep).await
    }

    async fn element_box(&self, reference: &str, seal: &Seal) -> DriverResult<Option<ElementBox>> {
        self.inner.element_box(reference, seal).await
    }

    async fn click(&self, reference: &str, seal: &Seal) -> DriverResult<()> {
        let before = self.seen().await;
        self.acting().await;
        let done = self.inner.click(reference, seal).await;
        let ok = done.is_ok();
        self.acted(|r| {
            if ok {
                r.click(&before, reference);
            }
        })
        .await;
        done
    }

    async fn type_text(&self, reference: &str, seal: &Seal, text: &str) -> DriverResult<()> {
        let before = self.seen().await;
        self.acting().await;
        let done = self.inner.type_text(reference, seal, text).await;
        let ok = done.is_ok();
        self.acted(|r| {
            if ok {
                r.filled(&before, reference, text);
            }
        })
        .await;
        done
    }

    async fn select(&self, reference: &str, seal: &Seal, value: &str) -> DriverResult<()> {
        let before = self.seen().await;
        self.acting().await;
        let done = self.inner.select(reference, seal, value).await;
        let held = match done {
            Ok(()) => Some(self.held(reference, value).await),
            Err(_) => None,
        };
        self.acted(|r| {
            if let Some(held) = held {
                r.selected(&before, reference, &held);
            }
        })
        .await;
        done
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
    async fn submit(&self, reference: &str, seal: &Seal) -> DriverResult<()> {
        // What the submit leads to is not a step of its own, but a person's input keeps its place after it.
        self.acting().await;
        let done = self.inner.submit(reference, seal).await;
        self.acted(|_| {}).await;
        done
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
    async fn render_page_held(&self, url: &str, held: UrlHeld) -> DriverResult<RenderedPage> {
        self.inner.render_page_held(url, held).await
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

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use periscope_driver::Node;
    use tokio::sync::Semaphore;

    use super::*;
    use crate::flow::Method;

    const HELD: &str = "https://bank.test/account";

    /// A page that stays on an address withheld from the agent. With a gate, what the agent does there does not
    /// finish until the gate is opened.
    #[derive(Default)]
    struct Held {
        reads: AtomicUsize,
        gate: Option<Semaphore>,
    }

    impl Held {
        async fn pass(&self) -> DriverResult<()> {
            if let Some(gate) = &self.gate {
                drop(gate.acquire().await);
            }
            Ok(())
        }
    }

    #[async_trait]
    impl PageDriver for Held {
        async fn goto(&self, _: &str) -> DriverResult<()> {
            self.pass().await
        }
        async fn back(&self) -> DriverResult<()> {
            self.pass().await
        }
        async fn url(&self) -> DriverResult<String> {
            Ok(HELD.into())
        }
        async fn snapshot(&self) -> DriverResult<Snapshot> {
            self.reads.fetch_add(1, Ordering::SeqCst);
            Ok(Snapshot {
                url: HELD.into(),
                title: String::new(),
                nodes: vec![Node {
                    role: "heading".into(),
                    name: "Balance of Ada".into(),
                    ..Node::default()
                }],
            })
        }
        async fn click(&self, _: &str, _: &Seal) -> DriverResult<()> {
            self.pass().await
        }
        async fn type_text(&self, _: &str, _: &Seal, _: &str) -> DriverResult<()> {
            self.pass().await
        }
        async fn select(&self, _: &str, _: &Seal, _: &str) -> DriverResult<()> {
            self.pass().await
        }
        async fn screenshot_png(&self) -> DriverResult<Vec<u8>> {
            Ok(Vec::new())
        }
        async fn js_exception_count(&self) -> DriverResult<u32> {
            Ok(0)
        }
        async fn close(&self) -> DriverResult<()> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn an_agents_recording_reads_nothing_of_a_page_withheld_from_it() {
        let page = Arc::new(Held::default());
        let mut blocks = Blocklist::default();
        blocks.block(HELD);
        let capture: Capture = Arc::new(Mutex::new(Some(Recorder::new(
            "away",
            By::Agent,
            vec![],
            vec![],
        ))));
        let watched = Recording {
            inner: page.clone(),
            capture: capture.clone(),
            withheld: Some(blocks),
        };
        // Leaving a withheld page is allowed; recording it is not.
        watched.goto("https://ok.test/a").await.unwrap();
        watched.goto("https://ok.test/b").await.unwrap();
        assert_eq!(page.reads.load(Ordering::SeqCst), 0);
        let file = capture.lock().await.take().unwrap().finish(None).to_jsonl();
        assert!(
            !file.contains("Balance") && !file.contains("account"),
            "{file}"
        );
    }

    #[tokio::test]
    async fn a_persons_input_does_not_wait_for_what_the_agent_is_doing() {
        let page = Arc::new(Held {
            gate: Some(Semaphore::new(0)),
            ..Held::default()
        });
        let capture: Capture = Arc::new(Mutex::new(Some(Recorder::new(
            "slow",
            By::Agent,
            vec![],
            vec![],
        ))));
        let watched = Arc::new(Recording {
            inner: page.clone(),
            capture: capture.clone(),
            withheld: None,
        });
        let agent = watched.clone();
        let loading = tokio::spawn(async move { agent.goto("https://ok.test/slow").await });
        tokio::task::yield_now().await;
        let click = InputEvent {
            kind: "click".into(),
            ..InputEvent::default()
        };
        let sent = tokio::time::timeout(std::time::Duration::from_secs(1), watched.input(&click));
        assert!(
            sent.await.is_ok(),
            "the person's click waited for the agent's goto"
        );
        page.gate.as_ref().unwrap().add_permits(1);
        loading.await.unwrap().unwrap();
        // What the person did while the page loaded comes after the step that opened it.
        let flow = capture.lock().await.take().unwrap().finish(None);
        let methods: Vec<Method> = flow.steps.iter().map(|s| s.method).collect();
        assert_eq!(
            methods,
            [Method::Goto, Method::Person],
            "{}",
            flow.to_jsonl()
        );
    }
    /// A method the wrapper leaves to the trait answers with its default, so a recorded session would lose its payment
    /// frames, chosen files or held downloads, and with them the questions they raise.
    #[test]
    fn a_recorded_session_passes_every_call_on() {
        let names = |source: &str, start: &str| -> Vec<String> {
            let block = source.split_once(start).expect(start).1;
            let block = block.split_once("\n}\n").expect("the end of the block").0;
            block
                .lines()
                .filter_map(|l| {
                    let l = l.trim_start();
                    l.strip_prefix("async fn ")
                        .or_else(|| l.strip_prefix("fn "))
                })
                .map(|l| l.split(['(', '<']).next().unwrap().to_string())
                .collect()
        };
        let asked = names(
            include_str!("../driver_seam.rs"),
            "pub trait PageDriver: Send + Sync {",
        );
        let passed = names(
            include_str!("capture.rs"),
            "\nimpl PageDriver for Recording {",
        );
        assert!(asked.len() > 20, "{asked:?}");
        let lost: Vec<&String> = asked.iter().filter(|n| !passed.contains(n)).collect();
        assert!(lost.is_empty(), "not passed on: {lost:?}");
    }
}
