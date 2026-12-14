use std::time::Duration;

use periscope_driver::MouseButton;
use serde_json::{json, Value};
use tokio::time::Instant;

use crate::error::{Error, ErrorKind, Result};
use crate::expect::wait_assertion;
use crate::page::{locator_builders, Page};
use crate::script::{settle, Settled};
use crate::steps::{RoleOptions, Step, TextMatch, WaitState};

/// What an action needs from its element before it acts. Everything starts with the element being attached and
/// the locator naming exactly one.
#[derive(Clone, Copy, Default)]
struct Need {
    visible: bool,
    stable: bool,
    enabled: bool,
    editable: bool,
    /// The point where a click lands is not covered by another element.
    hit: bool,
    scroll: bool,
}

const READ: Need = Need { visible: false, stable: false, enabled: false, editable: false, hit: false, scroll: false };
const POINTER: Need = Need { visible: true, stable: true, enabled: true, editable: false, hit: true, scroll: true };

struct Acted {
    point: Option<(f64, f64)>,
    value: Value,
}

/// Names elements on a page and acts on them. It holds the way to find them, not the elements, and looks again on
/// every attempt, so it never goes stale. Cheap to clone.
#[derive(Clone)]
pub struct Locator {
    pub(crate) page: Page,
    pub(crate) steps: Vec<Step>,
    limit: Option<Duration>,
}

impl Locator {
    pub(crate) fn new(page: Page, steps: Vec<Step>) -> Locator {
        Locator { page, steps, limit: None }
    }

    pub(crate) fn chain(&self, step: Step) -> Locator {
        let mut steps = self.steps.clone();
        steps.push(step);
        Locator { page: self.page.clone(), steps, limit: self.limit }
    }

    pub fn page(&self) -> &Page {
        &self.page
    }

    /// The same locator with its own action timeout instead of the configured one.
    pub fn with_timeout(&self, limit: Duration) -> Locator {
        Locator { limit: Some(limit), ..self.clone() }
    }

    /// The spelling failures use, such as `locator("ul").getByRole("listitem").first()`.
    pub fn describe(&self) -> String {
        self.steps.iter().map(Step::describe).collect::<Vec<_>>().join(".")
    }

    locator_builders!();

    /// Keeps the elements whose text contains `text`, ignoring case.
    pub fn filter_has_text(&self, text: &str) -> Locator {
        self.filter_has_text_matching(TextMatch::contains(text).ignoring_case())
    }

    pub fn filter_has_text_matching(&self, text: TextMatch) -> Locator {
        self.chain(Step::HasText { text, negate: false })
    }

    /// Drops the elements whose text contains `text`, ignoring case.
    pub fn filter_has_not_text(&self, text: &str) -> Locator {
        self.chain(Step::HasText { text: TextMatch::contains(text).ignoring_case(), negate: true })
    }

    pub fn first(&self) -> Locator {
        self.nth(0)
    }

    pub fn last(&self) -> Locator {
        self.nth(-1)
    }

    /// The element at `index`; a negative index counts from the end.
    pub fn nth(&self, index: i64) -> Locator {
        self.chain(Step::Nth { index })
    }

    fn limit(&self) -> Duration {
        self.limit.unwrap_or(self.page.inner.cfg.timeouts.action)
    }

    fn timed_out(&self, what: &str, limit: Duration, last: &Value) -> Error {
        let seen = match last {
            Value::String(s) => s.clone(),
            _ => "nothing was checked before the time ran out".to_string(),
        };
        Error::new(
            ErrorKind::Timeout,
            format!("locator.{what}: Timeout {}ms exceeded.\nLocator: {}\nLast check: {seen}", limit.as_millis(), self.describe()),
        )
    }

    fn prefixed(&self, what: &str, e: Error) -> Error {
        Error::new(e.kind, format!("locator.{what}: {}\nLocator: {}", e.message, self.describe()))
    }

    /// Waits until the locator names one element that meets `need`, then runs `op` on it in the same instant.
    async fn act_until(&self, what: &str, deadline: Instant, limit: Duration, need: Need, op: Value) -> Result<Acted> {
        let req = json!({
            "visible": need.visible, "stable": need.stable, "enabled": need.enabled,
            "editable": need.editable, "hit": need.hit, "scroll": need.scroll, "op": op,
        });
        let build = |t: &str| format!("__periscopeTest.waitAct({}, {}, {})", json!(t), json!(self.steps), req);
        match self.page.call_script(deadline, true, &build).await? {
            Settled::TimedOut(last) => Err(self.timed_out(what, limit, &last)),
            Settled::Done(v) => {
                let v = settle(v, &self.describe()).map_err(|e| self.prefixed(what, e))?;
                let point = v["point"].as_object().and_then(|p| Some((p.get("x")?.as_f64()?, p.get("y")?.as_f64()?)));
                Ok(Acted { point, value: v["value"].clone() })
            }
        }
    }

    async fn act(&self, what: &str, need: Need, op: Value) -> Result<Acted> {
        let limit = self.limit();
        self.act_until(what, Instant::now() + limit, limit, need, op).await
    }

    /// Moves the pointer onto the element and checks again that nothing covers the spot, because moving can itself
    /// uncover or cover things. Returns the point once it holds; `press` then clicks there.
    async fn aim(&self, what: &str, need: Need, press: bool) -> Result<()> {
        let limit = self.limit();
        let deadline = Instant::now() + limit;
        loop {
            let a = self.act_until(what, deadline, limit, need, Value::Null).await?;
            let Some((x, y)) = a.point else { return Err(Error::invalid(format!("locator.{what}: the element has no clickable point"))) };
            let page = &self.page.inner.page;
            page.mouse_move(x, y).await?;
            let seen = self.page.peek(&self.steps, json!({"name": "hit", "x": x, "y": y}), &self.describe()).await?;
            let reason = match (seen["status"].as_str(), &seen["value"]) {
                (Some("ok"), v) if v["ok"] == true => None,
                (Some("ok"), v) => Some(v["reason"].as_str().unwrap_or("the click point is covered").to_string()),
                _ => Some("element is gone".to_string()),
            };
            match reason {
                None if press => {
                    page.mouse_down(x, y, MouseButton::Left).await?;
                    page.mouse_up(x, y, MouseButton::Left).await?;
                    return Ok(());
                }
                None => return Ok(()),
                Some(r) if Instant::now() >= deadline => return Err(self.timed_out(what, limit, &Value::String(r))),
                Some(_) => {}
            }
        }
    }

    /// Waits until the element is attached, visible, stable, enabled and not covered, then clicks its centre.
    pub async fn click(&self) -> Result<()> {
        self.aim("click", POINTER, true).await
    }

    /// Like `click` without the press, and without needing the element to be enabled.
    pub async fn hover(&self) -> Result<()> {
        self.aim("hover", Need { enabled: false, ..POINTER }, false).await
    }

    /// Waits until the element is visible, enabled and editable, then replaces its content with `text`.
    pub async fn fill(&self, text: &str) -> Result<()> {
        let need = Need { visible: true, enabled: true, editable: true, ..READ };
        let a = self.act("fill", need, json!({"name": "fill", "text": text})).await?;
        if a.value["direct"] != true {
            self.page.inner.page.insert_text(text).await?;
        }
        Ok(())
    }

    /// Focuses the element and types `text` one character at a time.
    pub async fn type_text(&self, text: &str) -> Result<()> {
        let need = Need { visible: true, enabled: true, ..READ };
        self.act("type", need, json!({"name": "focus"})).await?;
        let page = &self.page.inner.page;
        for c in text.chars() {
            if c.is_ascii_alphanumeric() || c == ' ' {
                page.key(&c.to_string()).await?;
            } else {
                page.insert_text(&c.to_string()).await?;
            }
        }
        Ok(())
    }

    /// Focuses the element and presses a key or chord such as `Enter` or `Control+a`.
    pub async fn press(&self, key: &str) -> Result<()> {
        let need = Need { visible: true, enabled: true, ..READ };
        self.act("press", need, json!({"name": "focus"})).await?;
        Ok(self.page.inner.page.key(key).await?)
    }

    pub async fn check(&self) -> Result<()> {
        self.set_checked(true).await
    }

    pub async fn uncheck(&self) -> Result<()> {
        self.set_checked(false).await
    }

    /// Clicks only when the box is not already in the wanted state, then checks that the click took.
    pub async fn set_checked(&self, want: bool) -> Result<()> {
        let what = if want { "check" } else { "uncheck" };
        let need = Need { visible: true, enabled: true, ..READ };
        let now = self.act(what, need, json!({"name": "checked"})).await?.value.as_bool();
        if now == Some(want) {
            return Ok(());
        }
        self.click().await?;
        let after = self.act(what, READ, json!({"name": "checked"})).await?.value.as_bool();
        if after != Some(want) {
            return Err(Error::invalid(format!("locator.{what}: clicking the element did not change its checked state\nLocator: {}", self.describe())));
        }
        Ok(())
    }

    /// Picks the options whose value or label equals each of `values` (one, unless the list allows several) and
    /// returns the values now selected. Waits for the options to exist.
    pub async fn select_option(&self, values: &[&str]) -> Result<Vec<String>> {
        let need = Need { visible: true, enabled: true, ..READ };
        let a = self.act("select_option", need, json!({"name": "select", "values": values})).await?;
        Ok(a.value.as_array().map(|v| v.iter().filter_map(|s| s.as_str().map(str::to_string)).collect()).unwrap_or_default())
    }

    /// Waits for the element to be attached, then returns its `textContent`.
    pub async fn text_content(&self) -> Result<Option<String>> {
        let a = self.act("text_content", READ, json!({"name": "textContent"})).await?;
        Ok(a.value.as_str().map(str::to_string))
    }

    /// Waits for the element to be attached, then returns its rendered text.
    pub async fn inner_text(&self) -> Result<String> {
        let a = self.act("inner_text", READ, json!({"name": "innerText"})).await?;
        Ok(a.value.as_str().unwrap_or_default().to_string())
    }

    pub async fn get_attribute(&self, name: &str) -> Result<Option<String>> {
        let a = self.act("get_attribute", READ, json!({"name": "attr", "arg": name})).await?;
        Ok(a.value.as_str().map(str::to_string))
    }

    /// The value of an input, textarea or select.
    pub async fn input_value(&self) -> Result<String> {
        let a = self.act("input_value", READ, json!({"name": "inputValue"})).await?;
        Ok(a.value.as_str().unwrap_or_default().to_string())
    }

    pub async fn is_checked(&self) -> Result<bool> {
        let a = self.act("is_checked", READ, json!({"name": "checked"})).await?;
        Ok(a.value.as_bool().unwrap_or(false))
    }

    /// Answers now, without waiting: whether the one matching element is visible. No match is not visible.
    pub async fn is_visible(&self) -> Result<bool> {
        let v = self.page.peek(&self.steps, json!({"name": "visible"}), &self.describe()).await.map_err(|e| self.prefixed("is_visible", e))?;
        Ok(v["value"].as_bool().unwrap_or(false))
    }

    /// Answers now, without waiting: how many elements match.
    pub async fn count(&self) -> Result<usize> {
        let v = self.page.peek(&self.steps, json!({"name": "count"}), &self.describe()).await.map_err(|e| self.prefixed("count", e))?;
        Ok(v["value"].as_u64().unwrap_or(0) as usize)
    }

    /// Runs a function in the page with the element and `arg` as its arguments, such as `(el, n) => el.id + n`,
    /// after waiting for the element to be attached.
    pub async fn evaluate(&self, function: &str, arg: Option<Value>) -> Result<Value> {
        self.act("evaluate", READ, json!({"name": "hold"})).await?;
        let expr = format!("({function})(globalThis.__periscopeTest.held, {})", arg.map(|a| a.to_string()).unwrap_or_default());
        Ok(self.page.inner.page.evaluate_trusted(&expr, self.limit()).await?)
    }

    /// The element's box in viewport coordinates, or `None` when it is not shown. Waits for it to be attached.
    pub async fn bounding_box(&self) -> Result<Option<Value>> {
        let a = self.act("bounding_box", READ, json!({"name": "box"})).await?;
        Ok(if a.value.is_null() { None } else { Some(a.value) })
    }

    pub async fn scroll_into_view_if_needed(&self) -> Result<()> {
        self.act("scroll_into_view_if_needed", READ, json!({"name": "scrollIntoView"})).await.map(|_| ())
    }

    /// Gives the element keyboard focus.
    pub async fn focus(&self) -> Result<()> {
        self.act("focus", READ, json!({"name": "focus"})).await.map(|_| ())
    }

    /// Runs a function in the page with the array of every matching element (no strictness, no waiting), such as
    /// `(els, n) => els.length + n`.
    pub async fn evaluate_all(&self, function: &str, arg: Option<Value>) -> Result<Value> {
        self.page.peek(&self.steps, json!({"name": "holdAll"}), &self.describe()).await.map_err(|e| self.prefixed("evaluate_all", e))?;
        let expr = format!("({function})(globalThis.__periscopeTest.heldAll, {})", arg.map(|a| a.to_string()).unwrap_or_default());
        Ok(self.page.inner.page.evaluate_trusted(&expr, self.limit()).await?)
    }

    /// Either this locator's matches or `other`'s, both read from the document.
    pub fn or(&self, other: &Locator) -> Locator {
        Locator::new(self.page.clone(), vec![Step::Or { left: self.steps.clone(), right: other.steps.clone() }])
    }

    /// Keeps the elements that contain a match of `inner`.
    pub fn filter_has(&self, inner: &Locator) -> Locator {
        self.chain(Step::Has { steps: inner.steps.clone(), negate: false })
    }

    pub fn filter_has_not(&self, inner: &Locator) -> Locator {
        self.chain(Step::Has { steps: inner.steps.clone(), negate: true })
    }

    /// A PNG of the element, once it is visible and stable.
    pub async fn screenshot(&self) -> Result<Vec<u8>> {
        let need = Need { visible: true, stable: true, ..READ };
        let r = self.act("screenshot", need, json!({"name": "rect"})).await?.value;
        let n = |k: &str| r[k].as_f64().unwrap_or(0.0);
        Ok(self.page.inner.page.screenshot_clip(n("x"), n("y"), n("width"), n("height")).await?)
    }

    /// Waits until the element reaches `state`.
    pub async fn wait_for(&self, state: WaitState) -> Result<()> {
        let kind = match state {
            WaitState::Attached => "attached",
            WaitState::Detached => "detached",
            WaitState::Visible => "visible",
            WaitState::Hidden => "hidden",
        };
        let limit = self.limit();
        match wait_assertion(&self.page, &self.steps, json!({"kind": kind}), false, limit, &self.describe()).await.map_err(|e| self.prefixed("wait_for", e))? {
            None => Ok(()),
            Some(last) => Err(self.timed_out("wait_for", limit, &Value::String(format!("waiting for the element to be {kind}, it is {}", last["received"].as_str().unwrap_or("unknown"))))),
        }
    }
}
