//! The Rust half of the waiting rules. Page script waits (see `js/engine.js`); this side owns the deadline, ends
//! the wait with a cancel when it passes, and carries a call across a navigation that destroys the page's context.

use std::time::Duration;

use periscope_driver::{Error as DriverError, WALKER_JS};
use serde_json::{json, Value};
use tokio::time::{timeout_at, Instant};

use crate::error::{Error, ErrorKind, Result};
use crate::page::Page;
use crate::steps::Step;

const ENGINE_JS: &str = include_str!("../js/engine.js");

/// The script every document gets: the locator engine, built over the driver's page script.
pub(crate) fn install_source(test_id_attribute: &str) -> String {
    format!("({ENGINE_JS})({WALKER_JS}, {})", json!({"testId": test_id_attribute}))
}

pub(crate) enum Settled {
    /// The script's own answer.
    Done(Value),
    /// The deadline passed first; what the last attempt saw, if the page could still say.
    TimedOut(Value),
}

/// Errors that mean "the document this call ran in is gone", which a navigation causes on purpose.
fn context_lost(e: &DriverError) -> bool {
    const PHRASES: [&str; 5] = [
        "context was destroyed",
        "Cannot find context",
        "Cannot find default execution context",
        "navigated or closed",
        "Promise was collected",
    ];
    matches!(e, DriverError::Protocol { message, .. } if PHRASES.iter().any(|p| message.contains(p)))
}

impl Page {
    fn token(&self) -> String {
        format!("w{}", self.inner.tokens.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
    }

    /// Runs one engine call until it settles or `deadline` passes. `build` makes the expression for a fresh token.
    /// A call that waits is cancelled by token when the deadline wins, so the page stops watching.
    pub(crate) async fn call_script(&self, deadline: Instant, waits: bool, build: &(dyn Fn(&str) -> String + Sync)) -> Result<Settled> {
        let slack = self.inner.cfg.timeouts.longest();
        loop {
            let now = Instant::now();
            if now >= deadline {
                return Ok(Settled::TimedOut(Value::Null));
            }
            let token = self.token();
            let guarded = format!("(globalThis.{NS} ? {} : null)", build(&token), NS = "__periscopeTest");
            let budget = deadline - now + slack;
            match timeout_at(deadline, self.inner.page.evaluate_trusted(&guarded, budget)).await {
                Ok(Ok(Value::Null)) => self.install(budget).await?,
                Ok(Ok(v)) => return Ok(Settled::Done(v)),
                Ok(Err(e)) if context_lost(&e) => tokio::task::yield_now().await,
                Ok(Err(e)) => return Err(e.into()),
                Err(_) => {
                    let last = if waits { self.cancel(&token, slack).await } else { Value::Null };
                    return Ok(Settled::TimedOut(last));
                }
            }
        }
    }

    async fn install(&self, budget: Duration) -> Result<()> {
        match self.inner.page.evaluate_trusted(&self.inner.install, budget).await {
            Ok(_) => Ok(()),
            Err(e) if context_lost(&e) => Ok(()),
            Err(e) => Err(e.into()),
        }
    }

    async fn cancel(&self, token: &str, budget: Duration) -> Value {
        let expr = format!("(globalThis.__periscopeTest ? __periscopeTest.cancel({}) : null)", json!(token));
        match self.inner.page.evaluate_trusted(&expr, budget).await {
            Ok(v) => v["last"].clone(),
            Err(_) => Value::Null,
        }
    }

    /// An engine call that answers at once.
    pub(crate) async fn peek(&self, steps: &[Step], what: Value, describe: &str) -> Result<Value> {
        let deadline = Instant::now() + self.inner.cfg.timeouts.action;
        let build = |_: &str| format!("__periscopeTest.peek({}, {})", json!(steps), what);
        match self.call_script(deadline, false, &build).await? {
            Settled::Done(v) => settle(v, describe),
            Settled::TimedOut(_) => Err(Error::new(ErrorKind::Timeout, "the page did not answer in time")),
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
