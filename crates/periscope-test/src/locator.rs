use std::time::Duration;

use periscope_driver::MouseButton;
use serde_json::{json, Value};
use tokio::time::Instant;

use crate::drag::DragOptions;
use crate::error::{Error, ErrorKind, Result};
use crate::frames::wait_assertion;
use crate::page::Page;
use crate::script::{settle, Scope, Settled};
use crate::steps::{RoleOptions, Step, TextMatch, WaitState};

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

impl Page {
    pub(crate) fn chain(&self, step: Step) -> Locator {
        Locator::new(self.clone(), vec![step])
    }

    locator_builders!();
}

/// What an action needs from its element before it acts. Everything starts with the element being attached and
/// the locator naming exactly one.
#[derive(Clone, Copy, Default)]
pub(crate) struct Need {
    visible: bool,
    stable: bool,
    enabled: bool,
    editable: bool,
    /// The point where a click lands is not covered by another element.
    hit: bool,
    scroll: bool,
}

pub(crate) const READ: Need = Need { visible: false, stable: false, enabled: false, editable: false, hit: false, scroll: false };
const POINTER: Need = Need { visible: true, stable: true, enabled: true, editable: false, hit: true, scroll: true };

/// The options of `click_with`, `hover_with` and `tap_with`. Any of them can be left at its default.
#[derive(Debug, Clone)]
pub struct ClickOptions {
    pub button: MouseButton,
    /// 2 makes a double click.
    pub click_count: u32,
    /// How long the button is held down.
    pub delay: Duration,
    /// Where to press, from the top-left corner inside the element's border. The centre when not given.
    pub position: Option<(f64, f64)>,
    /// Modifier names held for the events, such as `Shift`.
    pub modifiers: Vec<String>,
    /// Skips the checks for visible, stable, enabled and not covered.
    pub force: bool,
    /// Does every check but does not press.
    pub trial: bool,
}

impl Default for ClickOptions {
    fn default() -> ClickOptions {
        ClickOptions { button: MouseButton::Left, click_count: 1, delay: Duration::ZERO, position: None, modifiers: Vec::new(), force: false, trial: false }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Gesture {
    Hover,
    Press,
    Tap,
    /// Press and keep holding.
    Grab,
    /// Move there in this many steps and let go.
    Drop(u32),
}

pub(crate) struct Acted {
    point: Option<(f64, f64)>,
    value: Value,
    /// The frame the element is in.
    pub(crate) scope: Scope,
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

    pub(crate) fn limit(&self) -> Duration {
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

    pub(crate) fn prefixed(&self, what: &str, e: Error) -> Error {
        Error::new(e.kind, format!("locator.{what}: {}\nLocator: {}", e.message, self.describe()))
    }

    /// Waits until the locator names one element that meets `need`, then runs `op` on it in the same instant.
    async fn act_until(&self, what: &str, deadline: Instant, limit: Duration, need: Need, op: Value) -> Result<Acted> {
        self.act_at(what, deadline, limit, need, op, Value::Null, false, &Value::Null).await
    }

    /// `act_until` that also answers the point to press: `position` inside the element, or its centre. `before` is
    /// what an earlier attempt of the same action saw, for a timeout that comes before this one sees anything.
    #[allow(clippy::too_many_arguments)]
    async fn act_at(&self, what: &str, deadline: Instant, limit: Duration, need: Need, op: Value, position: Value, point: bool, before: &Value) -> Result<Acted> {
        let req = json!({
            "position": position, "point": point,
            "visible": need.visible, "stable": need.stable, "enabled": need.enabled,
            "editable": need.editable, "hit": need.hit, "scroll": need.scroll, "op": op,
        });
        let build = |t: &str, steps: &str| format!("__periscopeTest.waitAct({}, {steps}, {req})", json!(t));
        let (settled, scope) = self.page.call_steps(&self.steps, deadline, need.scroll, &build).await.map_err(|e| self.prefixed(what, e))?;
        match settled {
            Settled::TimedOut(last) | Settled::Lost(last) => Err(self.timed_out(what, limit, if last.is_null() { before } else { &last })),
            Settled::Done(v) => {
                let v = settle(v, &self.describe()).map_err(|e| self.prefixed(what, e))?;
                let point = v["point"].as_object().and_then(|p| Some((p.get("x")?.as_f64()?, p.get("y")?.as_f64()?)));
                Ok(Acted { point, value: v["value"].clone(), scope })
            }
        }
    }

    pub(crate) async fn act(&self, what: &str, need: Need, op: Value) -> Result<Acted> {
        let limit = self.limit();
        self.act_until(what, Instant::now() + limit, limit, need, op).await
    }

    /// Moves the pointer onto the element and checks again that nothing covers the spot, because moving can itself
    /// uncover or cover things. Makes the gesture once the point holds.
    async fn aim(&self, what: &str, need: Need, gesture: Gesture, o: &ClickOptions) -> Result<()> {
        self.aim_by(what, Instant::now() + self.limit(), need, gesture, o).await
    }

    async fn aim_by(&self, what: &str, deadline: Instant, need: Need, gesture: Gesture, o: &ClickOptions) -> Result<()> {
        let need = if o.force { Need { scroll: true, ..READ } } else { need };
        let position = o.position.map_or(Value::Null, |(x, y)| json!({"x": x, "y": y}));
        let limit = self.limit();
        let mut centred = false;
        let mut seen = Value::Null;
        loop {
            let a = self.act_at(what, deadline, limit, need, Value::Null, position.clone(), true, &seen).await?;
            let Some((x, y)) = a.point else { return Err(Error::invalid(format!("locator.{what}: the element has no clickable point"))) };
            let page = &self.page.inner.page;
            let out = self.page.outward(&a.scope, x, y, !o.force).await?;
            if let Some(why) = out.blocked {
                if Instant::now() >= deadline {
                    return Err(self.timed_out(what, limit, &Value::String(why)));
                }
                // A frame taller than the window can hold the element in its own view and still show it off screen.
                if !centred {
                    centred = true;
                    self.page.peek(&self.steps, json!({"name": "centre"}), &self.describe()).await?;
                } else {
                    tokio::time::sleep(crate::frames::FRAME_PAUSE).await;
                }
                seen = Value::String(why);
                continue;
            }
            // Inside the frame, then in the window, where input is sent.
            let (inner, (x, y)) = ((x, y), (out.x, out.y));
            // What is dragged often stays under the pointer and covers the target, so there is no second look.
            if let Gesture::Drop(steps) = gesture {
                if !o.trial {
                    self.page.glide(x, y, steps).await?;
                    self.page.release(x, y).await?;
                }
                return Ok(());
            }
            // A finger has no hover, so a tap must not send mouse events first.
            if gesture != Gesture::Tap {
                self.page.pointer_move(x, y, &o.modifiers).await?;
            }
            // A press that lands elsewhere is swallowed by the page script; `force` presses the point, whatever is there.
            let watched = matches!(gesture, Gesture::Press | Gesture::Tap) && !o.force && !o.trial;
            let (reason, armed) = if o.force {
                (None, a.scope.clone())
            } else {
                let (hit, scope) = self.page.peek(&self.steps, json!({"name": "hit", "x": inner.0, "y": inner.1, "press": watched}), &self.describe()).await?;
                let now = self.page.outward(&scope, inner.0, inner.1, true).await?;
                let moved = (now.x - x).abs() > 1.0 || (now.y - y).abs() > 1.0;
                let reason = match (hit["status"].as_str(), &hit["value"]) {
                    (Some("ok"), v) if v["ok"] == true => now.blocked.or(moved.then(|| "the frame is moving".to_string())),
                    (Some("ok"), v) => Some(v["reason"].as_str().unwrap_or("the click point is covered").to_string()),
                    _ => Some("element is gone".to_string()),
                };
                (reason, scope)
            };
            let reason = match reason {
                None => {
                    let sent = match gesture {
                        _ if o.trial => Ok(()),
                        Gesture::Hover | Gesture::Drop(_) => Ok(()),
                        Gesture::Grab => {
                            self.page.press_is_in(a.scope.frame.clone());
                            page.mouse_down(x, y, o.button).await
                        }
                        Gesture::Tap => page.touch_tap_with(x, y, &o.modifiers).await,
                        // The pointer was moved there above.
                        Gesture::Press => page.mouse_click_in_place(x, y, o.button, o.click_count, o.delay.as_millis() as u64, &o.modifiers).await,
                    };
                    let missed = if watched { self.page.missed(&armed).await } else { None };
                    sent?;
                    let Some(why) = missed else { return Ok(()) };
                    why
                }
                Some(why) => why,
            };
            if Instant::now() >= deadline {
                return Err(self.timed_out(what, limit, &Value::String(reason)));
            }
            seen = Value::String(reason);
        }
    }

    /// Waits until the element is attached, visible, stable, enabled and not covered, then clicks its centre.
    pub async fn click(&self) -> Result<()> {
        self.click_with(&ClickOptions::default()).await
    }

    /// Like `click`, with modifiers held for the mouse events (`Shift` makes a shift-click).
    pub async fn click_with_modifiers(&self, modifiers: &[String]) -> Result<()> {
        self.click_with(&ClickOptions { modifiers: modifiers.to_vec(), ..Default::default() }).await
    }

    pub async fn click_with(&self, options: &ClickOptions) -> Result<()> {
        self.aim("click", POINTER, Gesture::Press, options).await
    }

    pub async fn dblclick(&self) -> Result<()> {
        self.click_with(&ClickOptions { click_count: 2, ..Default::default() }).await
    }

    /// A touch on the element's centre. The context must have touch turned on (`hasTouch`).
    pub async fn tap(&self) -> Result<()> {
        self.tap_with(&ClickOptions::default()).await
    }

    pub async fn tap_with(&self, options: &ClickOptions) -> Result<()> {
        if !self.page.has_touch() {
            return Err(self.prefixed("tap", Error::invalid("The page does not support tap. Use hasTouch context option to enable touch support.")));
        }
        self.aim("tap", POINTER, Gesture::Tap, options).await
    }

    /// Like `click` without the press, and without needing the element to be enabled.
    pub async fn hover(&self) -> Result<()> {
        self.hover_with(&ClickOptions::default()).await
    }

    pub async fn hover_with(&self, options: &ClickOptions) -> Result<()> {
        self.aim("hover", Need { enabled: false, ..POINTER }, Gesture::Hover, options).await
    }

    /// Presses on this element, moves to `target` and lets go there. Works for pages that follow the pointer and for
    /// HTML5 drag and drop.
    pub async fn drag_to(&self, target: &Locator) -> Result<()> {
        self.drag_to_with(target, &DragOptions::default()).await
    }

    pub async fn drag_to_with(&self, target: &Locator, options: &DragOptions) -> Result<()> {
        if !std::sync::Arc::ptr_eq(&self.page.inner, &target.page.inner) {
            return Err(Error::invalid("locator.drag_to: the target is on another page"));
        }
        let deadline = Instant::now() + self.limit();
        let target = target.with_timeout(self.limit());
        let at = |position| ClickOptions { position, force: options.force, trial: options.trial, ..ClickOptions::default() };
        let need = Need { enabled: false, ..POINTER };
        self.aim_by("drag_to", deadline, need, Gesture::Grab, &at(options.source_position)).await?;
        target.aim_by("drag_to", deadline, Need { stable: false, ..need }, Gesture::Drop(options.steps), &at(options.target_position)).await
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
        let list: Vec<Value> = values.iter().map(|v| json!(v)).collect();
        self.select_option_values(&list).await
    }

    /// Picks options by string value/label, or by an object with `value`, `label` or `index`.
    pub async fn select_option_values(&self, values: &[Value]) -> Result<Vec<String>> {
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

    pub async fn inner_html(&self) -> Result<String> {
        let a = self.act("inner_html", READ, json!({"name": "innerHTML"})).await?;
        Ok(a.value.as_str().unwrap_or_default().to_string())
    }

    pub async fn is_enabled(&self) -> Result<bool> {
        Ok(self.act("is_enabled", READ, json!({"name": "isEnabled"})).await?.value == true)
    }

    pub async fn is_disabled(&self) -> Result<bool> {
        Ok(self.act("is_disabled", READ, json!({"name": "isDisabled"})).await?.value == true)
    }

    pub async fn is_editable(&self) -> Result<bool> {
        Ok(self.act("is_editable", READ, json!({"name": "isEditable"})).await?.value == true)
    }

    pub async fn blur(&self) -> Result<()> {
        self.act("blur", READ, json!({"name": "blur"})).await.map(|_| ())
    }

    /// Waits until the element is visible, then selects all its text and focuses it.
    pub async fn select_text(&self) -> Result<()> {
        self.act("select_text", Need { visible: true, ..READ }, json!({"name": "selectText"})).await.map(|_| ())
    }

    /// Fires a synthetic event on the element without any check but that it is attached.
    pub async fn dispatch_event(&self, event: &str, init: Value) -> Result<()> {
        self.act("dispatch_event", READ, json!({"name": "dispatch", "type": event, "init": init})).await.map(|_| ())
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
        let (v, _) = self.page.peek(&self.steps, json!({"name": "visible"}), &self.describe()).await.map_err(|e| self.prefixed("is_visible", e))?;
        Ok(v["value"].as_bool().unwrap_or(false))
    }

    /// Answers now, without waiting: how many elements match.
    pub async fn count(&self) -> Result<usize> {
        let (v, _) = self.page.peek(&self.steps, json!({"name": "count"}), &self.describe()).await.map_err(|e| self.prefixed("count", e))?;
        Ok(v["value"].as_u64().unwrap_or(0) as usize)
    }

    /// Answers now, without waiting: whether a match is a password field. `None` when nothing matches.
    pub(crate) async fn takes_secret(&self) -> Result<Option<bool>> {
        let (v, _) = self.page.peek(&self.steps, json!({"name": "takesSecret"}), &self.describe()).await?;
        Ok(v["value"].as_bool())
    }

    /// Runs a function in the page with the element and `arg` as its arguments, such as `(el, n) => el.id + n`,
    /// after waiting for the element to be attached.
    pub async fn evaluate(&self, function: &str, arg: Option<Value>) -> Result<Value> {
        let a = self.act("evaluate", READ, json!({"name": "hold"})).await?;
        let expr = format!("({function})(globalThis.__periscopeTest.held, {})", arg.map(|a| a.to_string()).unwrap_or_default());
        Ok(self.page.inner.page.evaluate_trusted_in(a.scope.frame.as_ref(), &expr, self.limit()).await?)
    }

    /// The element's box in viewport coordinates, or `None` when it is not shown. Waits for it to be attached.
    pub async fn bounding_box(&self) -> Result<Option<Value>> {
        let a = self.act("bounding_box", READ, json!({"name": "box"})).await?;
        if a.value.is_null() || !a.scope.in_frame() {
            return Ok(if a.value.is_null() { None } else { Some(a.value) });
        }
        self.outward_box(&a.scope, &a.value).await.map(Some)
    }

    /// A box inside a frame as the window shows it.
    async fn outward_box(&self, scope: &Scope, inner: &Value) -> Result<Value> {
        let n = |k: &str| inner[k].as_f64().unwrap_or(0.0);
        let out = self.page.outward(scope, n("x"), n("y"), false).await?;
        Ok(json!({"x": out.x, "y": out.y, "width": n("width") * out.scale.0, "height": n("height") * out.scale.1}))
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
        let (seen, scope) = self.page.peek(&self.steps, json!({"name": "holdAll"}), &self.describe()).await.map_err(|e| self.prefixed("evaluate_all", e))?;
        let all = if seen["status"] == "gone" { "[]" } else { "globalThis.__periscopeTest.heldAll" };
        let expr = format!("({function})({all}, {})", arg.map(|a| a.to_string()).unwrap_or_default());
        Ok(self.page.inner.page.evaluate_trusted_in(scope.frame.as_ref(), &expr, self.limit()).await?)
    }

    /// The frame of the iframe this locator names.
    pub fn content_frame(&self) -> FrameLocator {
        FrameLocator::new(self.clone())
    }

    /// The frame of an iframe inside this element.
    pub fn frame_locator(&self, selector: &str) -> FrameLocator {
        self.locator(selector).content_frame()
    }

    /// Either this locator's matches or `other`'s, both read from the document.
    pub fn or(&self, other: &Locator) -> Locator {
        Locator::new(self.page.clone(), vec![Step::Or { left: self.steps.clone(), right: other.steps.clone() }])
    }

    /// The elements that both this locator and `other` match.
    pub fn and(&self, other: &Locator) -> Locator {
        self.chain(Step::And { right: other.steps.clone() })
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
        // Within a frame only what the frame shows can be captured, so the element is scrolled into its view first.
        let framed = self.steps.iter().any(|s| matches!(s, Step::Frame | Step::Or { .. }));
        let need = Need { scroll: framed, ..need };
        let a = self.act("screenshot", need, json!({"name": "rect"})).await?;
        let mut r = a.value;
        if a.scope.in_frame() {
            let inner = json!({"x": r["viewX"], "y": r["viewY"], "width": r["width"], "height": r["height"]});
            r = self.outward_box(&a.scope, &inner).await?;
            let top = self.page.evaluate("() => [scrollX, scrollY]", None).await?;
            for (k, i) in [("x", 0), ("y", 1)] {
                r[k] = json!(r[k].as_f64().unwrap_or(0.0) + top[i].as_f64().unwrap_or(0.0));
            }
        }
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

/// Names an iframe; everything made from it is looked up inside that frame. Like a `Locator` it holds the way to
/// find the frame, not the frame, so a reload of the frame does not break it.
#[derive(Clone)]
pub struct FrameLocator {
    /// The iframe element.
    owner: Locator,
}

impl FrameLocator {
    pub(crate) fn new(owner: Locator) -> FrameLocator {
        FrameLocator { owner }
    }

    fn chain(&self, step: Step) -> Locator {
        self.owner.chain(Step::Frame).chain(step)
    }

    locator_builders!();

    /// An iframe inside this frame.
    pub fn frame_locator(&self, selector: &str) -> FrameLocator {
        self.locator(selector).content_frame()
    }

    /// The iframe element itself.
    pub fn owner(&self) -> Locator {
        self.owner.clone()
    }

    pub fn first(&self) -> FrameLocator {
        self.nth(0)
    }

    pub fn last(&self) -> FrameLocator {
        self.nth(-1)
    }

    pub fn nth(&self, index: i64) -> FrameLocator {
        FrameLocator { owner: self.owner.nth(index) }
    }
}

impl Page {
    /// The frame of the iframe `selector` names.
    pub fn frame_locator(&self, selector: &str) -> FrameLocator {
        self.locator(selector).content_frame()
    }
}
