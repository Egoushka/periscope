//! Locators that look inside iframes. The steps before a `Step::Frame` name the iframe element; what follows it is
//! read from that frame's document. This side enters the frames one by one, runs the page script in the last one, and
//! enters again when the frame navigates or is replaced.

use std::time::Duration;

use periscope_driver::{FrameLookup, FrameRef};
use serde_json::{json, Value};
use tokio::time::{sleep, Instant};

use crate::error::{Error, ErrorKind, Result};
use crate::locator::Locator;
use crate::page::{locator_builders, Page};
use crate::script::{context_lost, settle, Settled};
use crate::steps::{chain_describe, RoleOptions, Step, TextMatch};

/// How long one wait stays in a child frame before the frame is looked up again. A frame's first document can be
/// replaced without its context being destroyed, and then a wait in it would never wake.
const FIRST_SLICE: Duration = Duration::from_millis(500);
/// Between two looks at an iframe element whose document is not there yet.
pub(crate) const FRAME_PAUSE: Duration = Duration::from_millis(20);

/// Where a call runs: the main frame, or a child frame and the iframe elements that lead to it, outermost first.
#[derive(Clone, Default)]
pub(crate) struct Scope {
    pub(crate) frame: Option<FrameRef>,
    owners: Vec<(Option<FrameRef>, Vec<Step>)>,
}

impl Scope {
    pub(crate) fn in_frame(&self) -> bool {
        self.frame.is_some()
    }
}

enum Entry {
    In(Scope),
    /// A frame on the way is not there; why.
    /// Why, unless the time ran out before a first look.
    Absent(Option<String>),
}

/// A point of a child frame in the top page's viewport.
pub(crate) struct Outward {
    pub(crate) x: f64,
    pub(crate) y: f64,
    /// How much the frames on the way are scaled.
    pub(crate) scale: (f64, f64),
    /// What covers the point outside the frame, when that was asked.
    pub(crate) blocked: Option<String>,
}

fn other_frame(what: &str) -> Error {
    Error::invalid(format!("{what}: both locators must belong to the same frame"))
}

/// Splits a chain into the iframe elements to go through and the steps read in the last frame. A locator given to
/// `and`, `or` or `filter` loses the frames it shares with the chain, because it is read in the same frame.
pub(crate) fn split_frames(steps: &[Step]) -> Result<(Vec<Vec<Step>>, Vec<Step>)> {
    let mut frames: Vec<Vec<Step>> = Vec::new();
    let mut cur: Vec<Step> = Vec::new();
    for step in steps {
        match step {
            Step::Frame if cur.is_empty() => return Err(Error::invalid("a frame step needs a locator of the iframe element before it")),
            Step::Frame => frames.push(std::mem::take(&mut cur)),
            Step::Or { left, right } => {
                let (lf, left) = split_frames(left)?;
                let (rf, right) = split_frames(right)?;
                if lf != rf || (!lf.is_empty() && !(cur.is_empty() && frames.is_empty())) {
                    return Err(other_frame("locator.or"));
                }
                frames.extend(lf);
                cur.push(Step::Or { left, right });
            }
            Step::And { right } => {
                let (rf, right) = split_frames(right)?;
                if rf != frames {
                    return Err(other_frame("locator.and"));
                }
                cur.push(Step::And { right });
            }
            Step::Has { steps, negate } => {
                let (hf, steps) = split_frames(steps)?;
                if !hf.is_empty() && hf != frames {
                    return Err(other_frame("locator.filter"));
                }
                cur.push(Step::Has { steps, negate: *negate });
            }
            other => cur.push(other.clone()),
        }
    }
    if cur.is_empty() && !frames.is_empty() {
        return Err(Error::invalid("a frame is not an element: name something inside it"));
    }
    Ok((frames, cur))
}

impl Page {
    /// Goes through the iframe elements of `path`. With `wait` it waits for each until `deadline`; without, it answers
    /// at once. `reveal` scrolls an iframe that is off screen into view: Chromium stops the animation frames of a
    /// cross-origin frame nobody can see, and the stability check needs them.
    async fn enter(&self, path: &[Vec<Step>], deadline: Instant, wait: bool, reveal: bool) -> Result<Entry> {
        let mut why;
        'again: loop {
            let mut scope = Scope::default();
            for (i, steps) in path.iter().enumerate() {
                let name = path[..=i].iter().map(|s| chain_describe(s)).collect::<Vec<_>>().join(".contentFrame().");
                let op = json!({"name": "frame", "reveal": reveal});
                let js = json!(steps);
                let settled = if wait {
                    let req = json!({"op": op});
                    let slice = scope.in_frame().then_some(FIRST_SLICE);
                    self.call_in(&scope, deadline, true, slice, &|t| format!("__periscopeTest.waitAct({}, {js}, {req})", json!(t))).await?
                } else {
                    self.call_in(&scope, deadline, false, None, &|_| format!("__periscopeTest.peek({js}, {op})")).await?
                };
                let found = match settled {
                    Settled::Done(v) => settle(v, &name)?["status"] != "gone",
                    Settled::TimedOut(last) => return Ok(Entry::Absent(last.as_str().map(|l| format!("waiting for the frame {name}: {l}")))),
                    Settled::Lost(_) => false,
                };
                why = format!("waiting for the frame {name}: element not found");
                if found {
                    let budget = deadline.saturating_duration_since(Instant::now()) + self.inner.cfg.timeouts.longest();
                    match self.inner.page.enter_frame(scope.frame.as_ref(), &held_expression(steps, "hold"), budget).await {
                        Ok(FrameLookup::Entered(frame)) => {
                            let parent = scope.frame.replace(frame);
                            scope.owners.push((parent, steps.clone()));
                            continue;
                        }
                        Ok(FrameLookup::NotAFrame(tag)) => return Err(Error::invalid(format!("{name} resolved to <{tag}>, <iframe> was expected"))),
                        Ok(FrameLookup::NotReady) => why = format!("waiting for the frame {name}: it has no document yet"),
                        Err(e) if context_lost(&e) => {}
                        Err(e) => return Err(e.into()),
                    }
                }
                if !wait || Instant::now() >= deadline {
                    return Ok(Entry::Absent(Some(why)));
                }
                sleep(FRAME_PAUSE).await;
                continue 'again;
            }
            return Ok(Entry::In(scope));
        }
    }

    /// Runs one waiting engine call where `steps` lead. `build` gets a token and the steps left to read there.
    pub(crate) async fn call_steps(&self, steps: &[Step], deadline: Instant, reveal: bool, build: &(dyn Fn(&str, &str) -> String + Sync)) -> Result<(Settled, Scope)> {
        let (path, last) = split_frames(steps)?;
        let last = json!(last).to_string();
        let build = |t: &str| build(t, &last);
        if path.is_empty() {
            let scope = Scope::default();
            return Ok((self.call_in(&scope, deadline, true, None, &build).await?, scope));
        }
        let mut slice = FIRST_SLICE;
        let mut seen = Value::Null;
        loop {
            let scope = match self.enter(&path, deadline, true, reveal).await? {
                Entry::In(scope) => scope,
                Entry::Absent(why) => return Ok((Settled::TimedOut(why.map_or(seen, Value::String)), Scope::default())),
            };
            match self.call_in(&scope, deadline, true, Some(slice), &build).await? {
                Settled::Lost(last) => {
                    if !last.is_null() {
                        seen = last;
                    }
                    slice *= 2;
                }
                Settled::TimedOut(Value::Null) => return Ok((Settled::TimedOut(seen), scope)),
                done => return Ok((done, scope)),
            }
        }
    }

    /// An engine call that answers at once. An absent frame answers `gone`.
    pub(crate) async fn peek(&self, steps: &[Step], what: Value, describe: &str) -> Result<(Value, Scope)> {
        let (path, last) = split_frames(steps)?;
        let deadline = Instant::now() + self.inner.cfg.timeouts.action;
        let gone = || Ok((json!({"status": "gone"}), Scope::default()));
        let scope = match path.is_empty() {
            true => Scope::default(),
            false => match self.enter(&path, deadline, false, false).await? {
                Entry::In(scope) => scope,
                Entry::Absent(_) => return gone(),
            },
        };
        match self.peek_at(&scope, &last, what, describe).await? {
            Some(v) => Ok((v, scope)),
            None => gone(),
        }
    }

    /// `peek` in a frame already entered; `None` when that frame is gone.
    async fn peek_at(&self, scope: &Scope, steps: &[Step], what: Value, describe: &str) -> Result<Option<Value>> {
        let deadline = Instant::now() + self.inner.cfg.timeouts.action;
        let js = json!(steps);
        match self.call_in(scope, deadline, false, None, &|_| format!("__periscopeTest.peek({js}, {what})")).await? {
            Settled::Done(v) => settle(v, describe).map(Some),
            Settled::Lost(_) => Ok(None),
            Settled::TimedOut(_) => Err(Error::new(ErrorKind::Timeout, "the page did not answer in time")),
        }
    }

    /// Carries a point of the scope's frame through every iframe around it to the top page.
    pub(crate) async fn outward(&self, scope: &Scope, x: f64, y: f64, hit: bool) -> Result<Outward> {
        let mut out = Outward { x, y, scale: (1.0, 1.0), blocked: None };
        for (frame, steps) in scope.owners.iter().rev() {
            let at = Scope { frame: frame.clone(), owners: Vec::new() };
            let what = json!({"name": "project", "x": out.x, "y": out.y, "hit": hit});
            let v = match self.peek_at(&at, steps, what, &chain_describe(steps)).await? {
                Some(v) if v["status"] == "ok" => v["value"].clone(),
                _ => {
                    out.blocked = Some("the frame is gone".to_string());
                    return Ok(out);
                }
            };
            let n = |k: &str| v[k].as_f64().unwrap_or(0.0);
            (out.x, out.y) = (n("x"), n("y"));
            out.scale = (out.scale.0 * n("sx"), out.scale.1 * n("sy"));
            if let Some(why) = v["blocked"].as_str() {
                out.blocked = Some(why.to_string());
                return Ok(out);
            }
        }
        Ok(out)
    }

    /// `wait_assertion` for steps that lead into a frame. While the frame is absent the locator matches nothing, so
    /// `to_be_hidden` holds and a count is zero.
    pub(crate) async fn assert_in_frame(&self, path: &[Vec<Step>], spec: &Value, deadline: Instant, describe: &str) -> Result<Option<Value>> {
        let mut slice = FIRST_SLICE;
        let mut seen = Value::Null;
        loop {
            let scope = match self.enter(path, deadline, false, false).await? {
                Entry::In(scope) => scope,
                Entry::Absent(_) => {
                    match self.call_in(&Scope::default(), deadline, false, None, &|_| format!("__periscopeTest.judgeNone({spec})")).await? {
                        Settled::Done(v) => {
                            let v = settle(v, describe)?;
                            if v["status"] == "ok" {
                                return Ok(None);
                            }
                            seen = v["last"].clone();
                        }
                        _ => return Ok(Some(seen)),
                    }
                    match self.enter(path, deadline, true, false).await? {
                        Entry::In(scope) => scope,
                        Entry::Absent(_) => return Ok(Some(seen)),
                    }
                }
            };
            match self.call_in(&scope, deadline, true, Some(slice), &|t| format!("__periscopeTest.waitAssert({}, {spec})", json!(t))).await? {
                Settled::Done(v) => return settle(v, describe).map(|_| None),
                Settled::TimedOut(last) => return Ok(Some(if last.is_null() { seen } else { last })),
                Settled::Lost(last) => {
                    if !last.is_null() {
                        seen = last;
                    }
                    slice *= 2;
                    if Instant::now() >= deadline {
                        return Ok(Some(seen));
                    }
                }
            }
        }
    }
}

/// An expression for the one element `steps` name right now, or null. One synchronous look, so two calls running
/// side by side cannot take each other's element. `op` is the engine operation that holds it.
pub(crate) fn held_expression(steps: &[Step], op: &str) -> String {
    format!("(globalThis.__periscopeTest && __periscopeTest.peek({}, {{name: '{op}'}}).status === 'ok' ? __periscopeTest.held : null)", json!(steps))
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

#[cfg(test)]
mod tests {
    use super::*;

    fn css(s: &str) -> Step {
        Step::Css { selector: s.into() }
    }

    #[test]
    fn a_chain_splits_at_each_frame() {
        let (frames, last) = split_frames(&[css("a"), css("b"), Step::Frame, css("c"), Step::Frame, css("d")]).unwrap();
        assert_eq!(frames, vec![vec![css("a"), css("b")], vec![css("c")]]);
        assert_eq!(last, vec![css("d")]);
    }

    #[test]
    fn a_combined_locator_loses_the_frame_it_shares_and_another_frame_is_refused() {
        let inside = |f: &str, s: &str| vec![css(f), Step::Frame, css(s)];
        let (frames, last) = split_frames(&[Step::Or { left: inside("f", "a"), right: inside("f", "b") }]).unwrap();
        assert_eq!(frames, vec![vec![css("f")]]);
        assert_eq!(last, vec![Step::Or { left: vec![css("a")], right: vec![css("b")] }]);
        for bad in [
            vec![Step::Or { left: inside("f", "a"), right: inside("g", "b") }],
            vec![css("f"), Step::Frame, css("a"), Step::And { right: vec![css("b")] }],
            vec![css("a"), Step::Has { steps: inside("f", "b"), negate: false }],
        ] {
            assert!(split_frames(&bad).unwrap_err().message.contains("same frame"));
        }
    }

    #[test]
    fn a_frame_without_an_owner_or_an_element_is_refused() {
        assert!(split_frames(&[Step::Frame, css("a")]).is_err());
        assert!(split_frames(&[css("a"), Step::Frame]).is_err());
    }
}
