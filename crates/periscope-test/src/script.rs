//! The Rust half of the waiting rules. Page script waits (see `js/engine.js`); this side owns the deadline, ends
//! the wait with a cancel when it passes, and carries a call across a navigation that destroys the page's context.

use std::time::Duration;

use periscope_driver::{Error as DriverError, FrameRef};
use serde_json::{json, Value};
use tokio::time::{timeout, timeout_at, Instant};

use crate::error::{Error, ErrorKind, Result};
use crate::page::Page;
use crate::steps::Step;

/// Where a call runs: the main frame, or a child frame and the iframe elements that lead to it, outermost first.
#[derive(Clone, Default)]
pub(crate) struct Scope {
    pub(crate) frame: Option<FrameRef>,
    pub(crate) owners: Vec<(Option<FrameRef>, Vec<Step>)>,
}

impl Scope {
    pub(crate) fn in_frame(&self) -> bool {
        self.frame.is_some()
    }
}

pub(crate) enum Settled {
    /// The script's own answer.
    Done(Value),
    /// The deadline passed first; what the last attempt saw, if the page could still say.
    TimedOut(Value),
    /// The child frame the call ran in went away or has to be looked up again.
    Lost(Value),
}

/// A cancelled wait answers at once; a document that was replaced never does.
const ANSWER_AFTER_CANCEL: Duration = Duration::from_secs(1);

/// Errors that mean "the document this call ran in is gone", which a navigation causes on purpose.
pub(crate) fn context_lost(e: &DriverError) -> bool {
    const PHRASES: [&str; 9] = [
        "context was destroyed",
        "Cannot find context",
        "Cannot find default execution context",
        "navigated or closed",
        "Promise was collected",
        "Could not find object with given id",
        "Could not find node with given id",
        "No node with given id",
        "Session with given id not found",
    ];
    matches!(e, DriverError::Protocol { message, .. } if PHRASES.iter().any(|p| message.contains(p)))
}

impl Page {
    fn token(&self) -> String {
        format!("w{}", self.inner.tokens.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
    }

    /// Runs one engine call in `scope` until it settles or `deadline` passes. `build` makes the expression for a
    /// fresh token. A call that waits is cancelled by token when the deadline wins, so the page stops watching.
    /// `slice` bounds one wait in a child frame: past it, and when the frame's document goes, the answer is `Lost`
    /// and the caller finds the frame again.
    pub(crate) async fn call_in(&self, scope: &Scope, deadline: Instant, waits: bool, slice: Option<Duration>, build: &(dyn Fn(&str) -> String + Sync)) -> Result<Settled> {
        let slack = self.inner.cfg.timeouts.longest();
        let frame = scope.frame.as_ref();
        loop {
            let now = Instant::now();
            if now >= deadline {
                return Ok(Settled::TimedOut(Value::Null));
            }
            let token = self.token();
            let guarded = format!("(globalThis.{NS} ? {} : null)", build(&token), NS = "__periscopeTest");
            let budget = deadline - now + slack;
            let until = slice.map_or(deadline, |s| deadline.min(now + s));
            let call = self.inner.page.evaluate_trusted_in(frame, &guarded, budget);
            tokio::pin!(call);
            match timeout_at(until, &mut call).await {
                Ok(Ok(Value::Null)) => {
                    if !self.install(scope, budget).await? && scope.in_frame() {
                        return Ok(Settled::Lost(Value::Null));
                    }
                }
                Ok(Ok(v)) => return Ok(Settled::Done(v)),
                Ok(Err(e)) if context_lost(&e) && scope.in_frame() => return Ok(Settled::Lost(Value::Null)),
                Ok(Err(e)) if context_lost(&e) => tokio::task::yield_now().await,
                Ok(Err(e)) => return Err(e.into()),
                Err(_) => {
                    let last = if waits { self.cancel(scope, &token, slack).await } else { Value::Null };
                    if until == deadline {
                        return Ok(Settled::TimedOut(last));
                    }
                    // The operation may have run just before the cancel: its answer counts, or it would run twice.
                    return Ok(match timeout(ANSWER_AFTER_CANCEL, call).await {
                        Ok(Ok(v)) if !v.is_null() && v["status"] != "cancelled" => Settled::Done(v),
                        _ => Settled::Lost(last),
                    });
                }
            }
        }
    }

    /// Why the press just made missed its element, or `None`. Asked once: a document the press navigated away from
    /// may never answer, and that press landed.
    pub(crate) async fn missed(&self, scope: &Scope) -> Option<String> {
        let ask = "(globalThis.__periscopeTest ? __periscopeTest.landed() : null)";
        let answer = self.inner.page.evaluate_trusted_in(scope.frame.as_ref(), ask, ANSWER_AFTER_CANCEL);
        match timeout(ANSWER_AFTER_CANCEL, answer).await {
            Ok(Ok(why)) => why.as_str().map(str::to_string),
            _ => None,
        }
    }

    /// Whether the engine is in place; false when the document went away meanwhile.
    async fn install(&self, scope: &Scope, budget: Duration) -> Result<bool> {
        match self.inner.page.evaluate_trusted_in(scope.frame.as_ref(), &self.inner.install, budget).await {
            Ok(_) => Ok(true),
            Err(e) if context_lost(&e) => Ok(false),
            Err(e) => Err(e.into()),
        }
    }

    async fn cancel(&self, scope: &Scope, token: &str, budget: Duration) -> Value {
        let expr = format!("(globalThis.__periscopeTest ? __periscopeTest.cancel({}) : null)", json!(token));
        match self.inner.page.evaluate_trusted_in(scope.frame.as_ref(), &expr, budget).await {
            Ok(v) => v["last"].clone(),
            Err(_) => Value::Null,
        }
    }
}

/// Turns the engine's status object into a value or an error.
pub(crate) fn settle(v: Value, describe: &str) -> Result<Value> {
    match v["status"].as_str() {
        Some("strict") => Err(strict_error(&v, describe)),
        Some("error") => {
            let kind = if v["kind"] == "invalid" { ErrorKind::Invalid } else { ErrorKind::Script };
            Err(Error::new(kind, v["message"].as_str().unwrap_or("page script failed").to_string()))
        }
        _ => Ok(v),
    }
}

pub(crate) fn strict_error(v: &Value, describe: &str) -> Error {
    let count = v["count"].as_u64().unwrap_or(0);
    let tags = v["tags"]
        .as_object()
        .map(|m| m.iter().map(|(t, n)| format!("{n} <{t}>")).collect::<Vec<_>>().join(", "))
        .unwrap_or_default();
    Error::new(ErrorKind::Strictness, format!("strict mode violation: {describe} resolved to {count} elements ({tags})"))
}
