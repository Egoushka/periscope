//! Assertions that retry. Each one waits in the page until it holds or its time runs out, then fails with what it
//! expected and what it last received.

use std::time::Duration;

use serde_json::{json, Value};
use tokio::time::Instant;

use crate::error::{Error, ErrorKind, Result};
use crate::frames::{split_frames, Scope};
use crate::locator::Locator;
use crate::page::Page;
use crate::script::{settle, Settled};
use crate::steps::{Step, TextMatch};

/// Waits for the assertion described by `spec` (`kind` and what it compares to). `None` means it held; `Some` is
/// what the last attempt saw when the time ran out.
pub(crate) async fn wait_assertion(page: &Page, steps: &[Step], mut spec: Value, not: bool, limit: Duration, describe: &str) -> Result<Option<Value>> {
    let (path, last) = split_frames(steps)?;
    spec["steps"] = json!(last);
    spec["not"] = json!(not);
    let deadline = Instant::now() + limit;
    if !path.is_empty() {
        return page.assert_in_frame(&path, &spec, deadline, describe).await;
    }
    let build = |t: &str| format!("__periscopeTest.waitAssert({}, {})", json!(t), spec);
    match page.call_in(&Scope::default(), deadline, true, None, &build).await? {
        Settled::Done(v) => settle(v, describe).map(|_| None),
        Settled::TimedOut(last) | Settled::Lost(last) => Ok(Some(last)),
    }
}

/// How the last attempt's received value reads in a message. Words that name a state are bare, texts are quoted.
fn received(kind: &str, last: &Value) -> String {
    if last.is_null() {
        return "<nothing was checked before the time ran out>".to_string();
    }
    if last["missing"] == true {
        return "<element not found>".to_string();
    }
    let got = &last["received"];
    match (kind, got) {
        (_, Value::Null) => "<not set>".to_string(),
        ("text" | "value" | "attribute" | "class" | "url" | "title" | "css" | "accessibleName", Value::String(s)) => format!("{s:?}"),
        (_, Value::String(s)) => s.clone(),
        (_, other) => other.to_string(),
    }
}

struct Check {
    /// `to_have_text`, as it reads in the message.
    method: String,
    kind: &'static str,
    /// What the page script compares with.
    spec: Value,
    expected: String,
}

async fn run(page: &Page, steps: &[Step], head: &str, locator_line: Option<String>, not: bool, limit: Duration, c: Check) -> Result<()> {
    let describe = locator_line.clone().unwrap_or_else(|| head.to_string());
    let mut spec = c.spec;
    spec["kind"] = json!(c.kind);
    let Some(last) = wait_assertion(page, steps, spec, not, limit, &describe).await.map_err(|e| Error::new(e.kind, format!("{head}{}: {}", dot_not(not, &c.method), e.message)))? else {
        return Ok(());
    };
    let mut m = format!("{head}{}: Timeout {}ms exceeded.", dot_not(not, &c.method), limit.as_millis());
    if let Some(l) = locator_line {
        m.push_str(&format!("\nLocator: {l}"));
    }
    m.push_str(&format!("\nExpected: {}{}\nReceived: {}", if not { "not " } else { "" }, c.expected, received(c.kind, &last)));
    Err(Error::new(ErrorKind::Assertion, m))
}

fn dot_not(not: bool, method: &str) -> String {
    format!(".{}{method}", if not { "not." } else { "" })
}

/// `expect(&locator)`: assertions about the elements a locator names.
pub fn expect(locator: &Locator) -> Expect {
    Expect { locator: locator.clone(), not: false, limit: None }
}

/// `expect_page(&page)`: assertions about the page itself.
pub fn expect_page(page: &Page) -> PageExpect {
    PageExpect { page: page.clone(), not: false, limit: None }
}

pub struct Expect {
    locator: Locator,
    not: bool,
    limit: Option<Duration>,
}

impl Expect {
    /// Turns the assertion round: it passes once the thing it names is not so.
    #[allow(clippy::should_implement_trait)]
    pub fn not(mut self) -> Expect {
        self.not = !self.not;
        self
    }

    /// Waits this long instead of the configured assertion timeout.
    pub fn timeout(mut self, limit: Duration) -> Expect {
        self.limit = Some(limit);
        self
    }

    async fn check(&self, method: &str, kind: &'static str, spec: Value, expected: String) -> Result<()> {
        let limit = self.limit.unwrap_or(self.locator.page.inner.cfg.timeouts.expect);
        let head = format!("expect({})", self.locator.describe());
        let line = self.locator.describe();
        let c = Check { method: method.to_string(), kind, spec, expected };
        run(&self.locator.page, &self.locator.steps, &head, Some(line), self.not, limit, c).await
    }

    pub async fn to_be_visible(&self) -> Result<()> {
        self.check("to_be_visible", "visible", json!({}), "visible".into()).await
    }

    /// Holds also when no element matches.
    pub async fn to_be_hidden(&self) -> Result<()> {
        self.check("to_be_hidden", "hidden", json!({}), "hidden".into()).await
    }

    /// The element is in the document, whether or not it is visible.
    pub async fn to_be_attached(&self) -> Result<()> {
        self.check("to_be_attached", "attached", json!({}), "attached".into()).await
    }

    /// The element intersects the viewport, by at least `ratio` of its box when given.
    pub async fn to_be_in_viewport(&self, ratio: Option<f64>) -> Result<()> {
        let ratio = ratio.unwrap_or(0.0);
        self.check("to_be_in_viewport", "inViewport", json!({"ratio": ratio}), "in viewport".into()).await
    }

    pub async fn to_be_enabled(&self) -> Result<()> {
        self.check("to_be_enabled", "enabled", json!({}), "enabled".into()).await
    }

    pub async fn to_be_disabled(&self) -> Result<()> {
        self.check("to_be_disabled", "disabled", json!({}), "disabled".into()).await
    }

    pub async fn to_be_editable(&self) -> Result<()> {
        self.check("to_be_editable", "editable", json!({}), "editable".into()).await
    }

    pub async fn to_be_checked(&self) -> Result<()> {
        self.check("to_be_checked", "checked", json!({"expected": true}), "checked".into()).await
    }

    /// The element's text with whitespace collapsed, compared whole when given a `&str`.
    pub async fn to_have_text(&self, expected: impl Into<TextMatch>) -> Result<()> {
        let m: TextMatch = expected.into();
        self.check("to_have_text", "text", json!({"expected": m}), m.expected()).await
    }

    /// A part of the element's text, case-sensitive.
    pub async fn to_contain_text(&self, expected: &str) -> Result<()> {
        let m = TextMatch::contains(expected);
        self.check("to_contain_text", "text", json!({"expected": m}), m.expected()).await
    }

    pub async fn to_have_value(&self, expected: impl Into<TextMatch>) -> Result<()> {
        let m: TextMatch = expected.into();
        self.check("to_have_value", "value", json!({"expected": m}), m.expected()).await
    }

    pub async fn to_have_class(&self, expected: impl Into<TextMatch>) -> Result<()> {
        let m: TextMatch = expected.into();
        self.check("to_have_class", "class", json!({"expected": m}), m.expected()).await
    }

    /// The element holds keyboard focus (also through open shadow roots).
    pub async fn to_be_focused(&self) -> Result<()> {
        self.check("to_be_focused", "focused", json!({}), "focused".into()).await
    }

    /// One text per matching element, in order; with `contain`, the texts need only appear in that order.
    pub async fn to_have_texts(&self, expected: Vec<TextMatch>, contain: bool) -> Result<()> {
        let shown = format!("[{}]", expected.iter().map(TextMatch::expected).collect::<Vec<_>>().join(", "));
        let method = if contain { "to_contain_text" } else { "to_have_text" };
        self.check(method, "texts", json!({"expected": expected, "contain": contain}), shown).await
    }

    pub async fn to_have_count(&self, expected: usize) -> Result<()> {
        self.check("to_have_count", "count", json!({"expected": expected}), expected.to_string()).await
    }

    pub async fn to_have_attribute(&self, name: &str, expected: impl Into<TextMatch>) -> Result<()> {
        let m: TextMatch = expected.into();
        self.check(&format!("to_have_attribute({name:?})"), "attribute", json!({"expected": m, "name": name}), m.expected()).await
    }

    /// Computed style of the element, e.g. `to_have_css("opacity", "0")`.
    pub async fn to_have_css(&self, name: &str, expected: impl Into<TextMatch>) -> Result<()> {
        let m: TextMatch = expected.into();
        self.check(&format!("to_have_css({name:?})"), "css", json!({"expected": m, "name": name}), format!("{name}: {}", m.expected())).await
    }

    /// The accessible name the page exposes for the element.
    pub async fn to_have_accessible_name(&self, expected: impl Into<TextMatch>) -> Result<()> {
        let m: TextMatch = expected.into();
        self.check("to_have_accessible_name", "accessibleName", json!({"expected": m}), m.expected()).await
    }

    /// No text content (or no value for an input/textarea).
    pub async fn to_be_empty(&self) -> Result<()> {
        self.check("to_be_empty", "empty", json!({}), "empty".into()).await
    }
}

pub struct PageExpect {
    page: Page,
    not: bool,
    limit: Option<Duration>,
}

impl PageExpect {
    #[allow(clippy::should_implement_trait)]
    pub fn not(mut self) -> PageExpect {
        self.not = !self.not;
        self
    }

    pub fn timeout(mut self, limit: Duration) -> PageExpect {
        self.limit = Some(limit);
        self
    }

    async fn check(&self, method: &str, kind: &'static str, expected: TextMatch) -> Result<()> {
        let limit = self.limit.unwrap_or(self.page.inner.cfg.timeouts.expect);
        let c = Check { method: method.to_string(), kind, expected: expected.expected(), spec: json!({"expected": expected}) };
        run(&self.page, &[], "expect(page)", None, self.not, limit, c).await
    }

    /// The page's address, compared whole when given a `&str`.
    pub async fn to_have_url(&self, expected: impl Into<TextMatch>) -> Result<()> {
        self.check("to_have_url", "url", expected.into()).await
    }

    pub async fn to_have_title(&self, expected: impl Into<TextMatch>) -> Result<()> {
        self.check("to_have_title", "title", expected.into()).await
    }
}
