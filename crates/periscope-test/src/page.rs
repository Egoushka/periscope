use std::sync::atomic::AtomicU64;
use std::sync::Arc;

use serde_json::Value;
use tokio::time::timeout;

use crate::error::{Error, ErrorKind, Result};
use crate::locator::Locator;
use crate::options::Config;
use crate::script::install_source;
use crate::steps::{RoleOptions, Step, TextMatch};

pub(crate) struct PageInner {
    pub(crate) page: periscope_driver::Page,
    pub(crate) cfg: Arc<Config>,
    pub(crate) install: String,
    pub(crate) tokens: AtomicU64,
}

/// One tab. Cheap to clone; every clone drives the same tab.
#[derive(Clone)]
pub struct Page {
    pub(crate) inner: Arc<PageInner>,
}

impl Page {
    pub(crate) async fn create(page: periscope_driver::Page, cfg: Arc<Config>) -> Result<Page> {
        let install = install_source(&cfg.test_id_attribute);
        page.add_init_script(&install).await?;
        Ok(Page { inner: Arc::new(PageInner { page, cfg, install, tokens: AtomicU64::new(0) }) })
    }

    pub fn id(&self) -> String {
        self.inner.page.id()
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
