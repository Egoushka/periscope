use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::Value;
use tokio::time::timeout;

use crate::browser::Context;
use crate::error::{Error, ErrorKind, Result};
use crate::session::LoadState;
use crate::locator::Locator;
use crate::options::Config;
use crate::script::install_source;
use crate::steps::{RoleOptions, Step, TextMatch};

pub(crate) struct PageInner {
    pub(crate) page: periscope_driver::Page,
    pub(crate) cfg: Arc<Config>,
    pub(crate) context: Context,
    pub(crate) install: String,
    pub(crate) drag: Mutex<crate::drag::Dragging>,
    pub(crate) tokens: AtomicU64,
    /// Whether the page's context has touch enabled (`hasTouch`), so `locator.tap` can be refused.
    pub(crate) touch: AtomicBool,
    /// How many steps the page's clock has gone through.
    pub(crate) clock_steps: AtomicU64,
    /// The bits of the device scale factor the runner gave the page; 0 while it has the browser's own.
    pub(crate) scale: AtomicU64,
    /// Emulated media features by name (`prefers-color-scheme`, `prefers-reduced-motion`), so setting one keeps the other.
    pub(crate) media: Mutex<BTreeMap<String, String>>,
    /// Who takes the page's dialogs; with nobody there they are closed.
    pub(crate) dialogs: Mutex<Option<tokio::sync::mpsc::UnboundedSender<crate::dialogs::Dialog>>>,
}

/// One tab. Cheap to clone; every clone drives the same tab.
#[derive(Clone)]
pub struct Page {
    pub(crate) inner: Arc<PageInner>,
}

impl Page {
    pub(crate) async fn create(page: periscope_driver::Page, context: Context) -> Result<Page> {
        let page = Page::over(page, context);
        page.inner.page.add_init_script(&page.inner.install).await?;
        Ok(page)
    }

    /// A page that has yet to be let go on: it may answer no call, so the engine is posted.
    pub(crate) fn held(page: periscope_driver::Page, context: Context) -> Page {
        let page = Page::over(page, context);
        page.inner.page.post("Page.addScriptToEvaluateOnNewDocument", serde_json::json!({"source": page.inner.install}));
        page
    }

    fn over(page: periscope_driver::Page, context: Context) -> Page {
        let cfg = context.cfg.clone();
        let install = install_source(&cfg.test_id_attribute);
        let page = Page { inner: Arc::new(PageInner { page, cfg, context, install, drag: Mutex::default(), tokens: AtomicU64::new(0), touch: AtomicBool::new(false), clock_steps: AtomicU64::new(0), scale: AtomicU64::new(0), media: Mutex::new(BTreeMap::new()), dialogs: Mutex::default() }) };
        page.watch_dialogs();
        page
    }

    pub fn id(&self) -> String {
        self.inner.page.id()
    }

    /// How many protocol calls the page's browser was sent so far.
    #[doc(hidden)]
    pub fn calls_sent(&self) -> u64 {
        self.inner.page.calls_sent()
    }

    pub fn has_touch(&self) -> bool {
        self.inner.touch.load(Ordering::SeqCst)
    }

    /// Navigates and waits for the load event, within the navigation timeout.
    pub async fn goto(&self, url: &str) -> Result<()> {
        self.goto_response(url).await.map(|_| ())
    }

    /// Like `goto`, and returns the main document response when the engine reported one.
    pub async fn goto_response(&self, url: &str) -> Result<Option<periscope_driver::NavigationResponse>> {
        let limit = self.inner.cfg.timeouts.navigation;
        match timeout(limit, self.inner.page.goto_with_response(url)).await {
            Ok(Ok(r)) => Ok(r),
            Ok(Err(e)) => Err(Error::new(ErrorKind::Navigation, format!("page.goto: {e}\nURL: {url}"))),
            Err(_) => Err(Error::new(ErrorKind::Timeout, format!("page.goto: Timeout {}ms exceeded.\nURL: {url}", limit.as_millis()))),
        }
    }

    /// Replaces the document with `html`, at the address the page has, and waits for `until`; `None` does not wait.
    pub async fn set_content(&self, html: &str, until: Option<LoadState>, limit: Option<std::time::Duration>) -> Result<()> {
        let limit = limit.unwrap_or(self.inner.cfg.timeouts.navigation);
        let started = std::time::Instant::now();
        let late = || Error::new(ErrorKind::Timeout, format!("page.set_content: Timeout {}ms exceeded.", limit.as_millis()));
        let write = format!("(() => {{ document.open(); document.write({}); document.close(); }})()", Value::from(html));
        // `document.readyState` is no help: a written document whose images are still loading already says `complete`.
        let events = self.events();
        timeout(limit, self.inner.page.evaluate_trusted(&write, limit)).await.map_err(|_| late())??;
        let Some(state) = until else { return Ok(()) };
        let left = || limit.saturating_sub(started.elapsed());
        let named = |e: Error| if e.kind == ErrorKind::Timeout { late() } else { e };
        let event = if state == LoadState::DomContentLoaded { "Page.domContentEventFired" } else { "Page.loadEventFired" };
        self.until_event(events, event, "page.set_content", left()).await.map_err(named)?;
        if state == LoadState::NetworkIdle {
            self.wait_for_load_state(state, Some(left())).await.map_err(named)?;
        }
        Ok(())
    }

    pub async fn url(&self) -> Result<String> {
        Ok(self.inner.page.url().await?)
    }

    pub async fn title(&self) -> Result<String> {
        Ok(self.inner.page.title().await?)
    }

    /// Runs a function in the page. `function` is the source of a function, such as `(n) => n + 1`; `arg` is
    /// passed to it as plain data. The result is plain data. A thrown error keeps the page's own message.
    pub async fn evaluate(&self, function: &str, arg: Option<Value>) -> Result<Value> {
        let expr = format!("({function})({})", arg.map(|a| a.to_string()).unwrap_or_default());
        Ok(self.inner.page.evaluate_trusted(&expr, self.inner.cfg.timeouts.action).await?)
    }

    /// Evaluates in a frame: `function` is a function source, or an expression when `expression` is true.
    pub async fn evaluate_in_frame(&self, frame_id: Option<&str>, function: &str, arg: Option<Value>, expression: bool) -> Result<Value> {
        let expr = if expression { function.to_string() } else { format!("({function})({})", arg.map(|a| a.to_string()).unwrap_or_default()) };
        Ok(self.inner.page.evaluate_in_frame(frame_id, &expr).await?)
    }

    /// The id of the main frame.
    pub async fn main_frame_id(&self) -> Result<String> {
        Ok(self.inner.page.main_frame_id().await?)
    }

    /// Worker targets attached to the page: `(id, url)`.
    pub fn workers(&self) -> Vec<(String, String)> {
        self.inner.page.workers()
    }

    /// Goes back one history entry; `None` when there is no entry (Playwright resolves null).
    pub async fn go_back(&self) -> Result<Option<String>> {
        let limit = self.inner.cfg.timeouts.navigation;
        match timeout(limit, self.inner.page.go_back()).await {
            Ok(Ok(url)) => Ok(url),
            Ok(Err(e)) => Err(Error::new(ErrorKind::Navigation, format!("page.goBack: {e}"))),
            Err(_) => Err(Error::new(ErrorKind::Timeout, format!("page.goBack: Timeout {}ms exceeded.", limit.as_millis()))),
        }
    }

    /// Goes forward one history entry; `None` when there is no entry.
    pub async fn go_forward(&self) -> Result<Option<String>> {
        let limit = self.inner.cfg.timeouts.navigation;
        match timeout(limit, self.inner.page.go_forward()).await {
            Ok(Ok(url)) => Ok(url),
            Ok(Err(e)) => Err(Error::new(ErrorKind::Navigation, format!("page.goForward: {e}"))),
            Err(_) => Err(Error::new(ErrorKind::Timeout, format!("page.goForward: Timeout {}ms exceeded.", limit.as_millis()))),
        }
    }

    /// Reloads and returns the URL of the loaded document.
    pub async fn reload_with_url(&self) -> Result<String> {
        self.reload().await?;
        self.url().await
    }

    /// A PNG of the visible viewport.
    pub async fn screenshot(&self) -> Result<Vec<u8>> {
        Ok(self.inner.page.screenshot_png().await?)
    }

    pub async fn close(&self) -> Result<()> {
        Ok(self.inner.page.close().await?)
    }

    pub(crate) fn chain(&self, step: Step) -> Locator {
        Locator::new(self.clone(), vec![step])
    }
}

/// The locator builders `Page` and `Locator` share. The caller supplies `chain(Step) -> Locator`.
macro_rules! locator_builders {
    () => {
        /// A CSS selector. Open shadow roots are searched too.
        pub fn locator(&self, selector: &str) -> Locator {
            self.chain(Step::Css { selector: selector.to_string() })
        }

        pub fn get_by_role(&self, role: &str, options: RoleOptions) -> Locator {
            self.chain(options.into_step(role))
        }

        /// Elements whose own text contains `text`, ignoring case.
        pub fn get_by_text(&self, text: &str) -> Locator {
            self.get_by_text_matching(TextMatch::contains(text).ignoring_case())
        }

        pub fn get_by_text_matching(&self, text: TextMatch) -> Locator {
            self.chain(Step::Text { text })
        }

        /// Form controls labelled by a `<label>`, `aria-label` or `aria-labelledby` containing `text`, ignoring case.
        pub fn get_by_label(&self, text: &str) -> Locator {
            self.get_by_label_matching(TextMatch::contains(text).ignoring_case())
        }

        pub fn get_by_label_matching(&self, text: TextMatch) -> Locator {
            self.chain(Step::Label { text })
        }

        pub fn get_by_placeholder(&self, text: &str) -> Locator {
            self.get_by_placeholder_matching(TextMatch::contains(text).ignoring_case())
        }

        pub fn get_by_placeholder_matching(&self, text: TextMatch) -> Locator {
            self.chain(Step::Placeholder { text })
        }

        pub fn get_by_title(&self, text: &str) -> Locator {
            self.chain(Step::Title { text: TextMatch::contains(text).ignoring_case() })
        }

        pub fn get_by_title_matching(&self, text: TextMatch) -> Locator {
            self.chain(Step::Title { text })
        }

        pub fn get_by_alt_text(&self, text: &str) -> Locator {
            self.chain(Step::Alt { text: TextMatch::contains(text).ignoring_case() })
        }

        pub fn get_by_alt_text_matching(&self, text: TextMatch) -> Locator {
            self.chain(Step::Alt { text })
        }

        /// The element whose test-id attribute (`data-testid` unless configured) equals `id`.
        pub fn get_by_test_id(&self, id: &str) -> Locator {
            self.chain(Step::TestId { id: id.to_string() })
        }
    };
}
pub(crate) use locator_builders;

impl Page {
    locator_builders!();
}
