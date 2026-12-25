//! Doing a flow's steps again, with no model: each step finds its element, acts through the caller's own
//! `Surface` (so the session's rules apply as if done by hand) and waits for its result. A miss stops.

use std::collections::BTreeMap;
use std::time::Duration;

use async_trait::async_trait;
use periscope_driver::{Node, Snapshot};
use serde::Serialize;
use tokio::time::Instant;

use super::target::{self, Miss, Target};
use super::{Flow, Method, Step, host_of, matches_pattern};

/// The page could not be looked at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unseen {
    /// Kept from this caller after a hand-off.
    Withheld(String),
    Failed(String),
}

impl Unseen {
    fn text(&self) -> &str {
        match self {
            Unseen::Withheld(s) | Unseen::Failed(s) => s,
        }
    }
}

/// A session as one caller may use it. Every write goes through the same checks as the caller's own.
#[async_trait]
pub trait Surface: Send + Sync {
    /// A fresh snapshot, masked and tidied.
    async fn look(&self) -> Result<Snapshot, Unseen>;
    async fn goto(&self, url: &str) -> Result<(), String>;
    async fn back(&self) -> Result<(), String>;
    async fn click(&self, reference: &str) -> Result<(), String>;
    async fn fill(&self, reference: &str, text: &str) -> Result<(), String>;
    async fn select(&self, reference: &str, value: &str) -> Result<(), String>;
    async fn press_enter(&self, reference: &str) -> Result<(), String>;
    /// Hands the session to the person and returns when they hand it back.
    async fn person(&self, reason: &str, done_url: Option<&str>) -> Result<(), String>;
    /// For the audit trail; `outcome` holds no page text.
    async fn note(&self, _step: usize, _of: usize, _method: Method, _outcome: &str) {}
}

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// How long a step waits for its element and for its result.
    pub wait: Duration,
    pub poll: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            // derive: a slow page on the hub loads in a few seconds; a step may set its own `timeoutMs`.
            wait: Duration::from_secs(10),
            // derive: one snapshot walk costs tens of milliseconds, so this leaves the engine mostly idle.
            poll: Duration::from_millis(200),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    pub steps: usize,
    /// Steps the person did.
    pub handed_over: usize,
}

/// Where and why a replay stopped. `reason` can hold page text: it is untrusted to an agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Stopped {
    /// From 1; 0 when the run did not start.
    pub step: usize,
    pub of: usize,
    pub method: &'static str,
    pub reason: String,
}

/// A button, link or form that pays, sends or deletes is for the person, whatever the file says.
pub fn consequential(name: &str) -> bool {
    const WORDS: [&str; 20] = [
        "pay",
        "buy",
        "purchase",
        "order",
        "checkout",
        "send",
        "delete",
        "remove",
        "transfer",
        "subscribe",
        "donate",
        "withdraw",
        "оплатити",
        "сплатити",
        "купити",
        "замовити",
        "надіслати",
        "відправити",
        "видалити",
        "переказати",
    ];
    name.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .any(|w| WORDS.contains(&w))
}

/// The consequential button of the form around this field, which Enter would submit.
fn form_button<'a>(snap: &'a Snapshot, reference: &str) -> Option<&'a Node> {
    let at = snap
        .nodes
        .iter()
        .position(|n| n.reference.as_deref() == Some(reference))?;
    let form = (0..at)
        .rev()
        .find(|&i| snap.nodes[i].tag == "form" && snap.nodes[i].depth < snap.nodes[at].depth)?;
    snap.nodes[form + 1..]
        .iter()
        .take_while(|n| n.depth > snap.nodes[form].depth)
        .find(|n| n.role == "button" && consequential(&n.name))
}

fn said(t: &Target) -> String {
    format!("{} \"{}\"", t.role, t.name)
}

/// Letters and digits only: a field may group or space what was typed into it.
fn bare(s: &str) -> String {
    let kept: String = s.chars().filter(|c| c.is_alphanumeric()).collect();
    if kept.is_empty() {
        s.trim().to_string()
    } else {
        kept
    }
}

struct Run<'a> {
    surface: &'a dyn Surface,
    hosts: &'a [String],
    limits: Limits,
}

impl Run<'_> {
    async fn wait<T>(
        &self,
        limit: Duration,
        mut done: impl FnMut(&Snapshot) -> Result<T, String>,
    ) -> Result<T, Unseen> {
        let end = Instant::now() + limit;
        loop {
            let not_yet = match self.surface.look().await {
                Ok(snap) => match done(&snap) {
                    Ok(v) => return Ok(v),
                    Err(e) => Unseen::Failed(e),
                },
                Err(Unseen::Withheld(e)) => return Err(Unseen::Withheld(e)),
                // A page that is loading cannot be read for a moment.
                Err(e) => e,
            };
            if Instant::now() >= end {
                return Err(not_yet);
            }
            tokio::time::sleep(self.limits.poll).await;
        }
    }

    /// The step's element, once it is there and enabled, on a site the flow is for.
    async fn target(&self, t: &Target, limit: Duration) -> Result<(String, Snapshot), String> {
        self.wait(limit, |snap| {
            let host = host_of(&snap.url).unwrap_or_default();
            if !self.hosts.contains(&host) {
                return Err(format!("the page is on another site ({host})"));
            }
            match target::find(snap, t) {
                Ok(n) if n.disabled => Err(format!("{} is disabled", said(t))),
                Ok(n) => Ok((n.reference.clone().unwrap_or_default(), snap.clone())),
                Err(Miss::Missing) => Err(format!("no {} on the page", said(t))),
                Err(Miss::Ambiguous(n)) => Err(format!(
                    "{n} elements answer to {}, recorded {}",
                    said(t),
                    t.of
                )),
            }
        })
        .await
        .map_err(|e| e.text().to_string())
    }

    /// Waits for what the step is expected to leave behind.
    async fn result(&self, step: &Step, limit: Duration) -> Result<(), Unseen> {
        let Some(expect) = &step.expect else {
            return Ok(());
        };
        self.wait(limit, |snap| {
            if let Some(url) = &expect.url {
                if !matches_pattern(url, &snap.url) {
                    return Err(format!("expected {url}, the page is {}", snap.url));
                }
            }
            if let Some(text) = &expect.text {
                if !snap.nodes.iter().any(|n| n.name.contains(text.as_str())) {
                    return Err(format!("expected \"{text}\" on the page"));
                }
            }
            Ok(())
        })
        .await
    }

    async fn hand_over(&self, reason: &str, step: &Step) -> Result<(), String> {
        let url = step.expect.as_ref().and_then(|e| e.url.as_deref());
        // A condition that holds already would give control straight back.
        let done = match (url, self.surface.look().await) {
            (Some(url), Ok(now)) if !matches_pattern(url, &now.url) => Some(url),
            _ => None,
        };
        self.surface.person(reason, done).await
    }

    /// Returns whether the person did it.
    async fn step(&self, step: &Step, n: usize) -> Result<bool, String> {
        let limit = step
            .timeout_ms
            .map(Duration::from_millis)
            .unwrap_or(self.limits.wait);
        let params = &step.params;
        let text = |v: &Option<String>| v.clone().unwrap_or_default();
        let target = step.target.clone().unwrap_or_default();
        let mut by_person = false;
        match step.method {
            Method::Goto => self.surface.goto(&text(&params.url)).await?,
            Method::GoBack => self.surface.back().await?,
            Method::Person => {
                let mut reason = format!("flow step {n}: {}", text(&params.reason));
                // "secret" makes the hand-off a sensitive one: what was typed is not read back to an agent.
                if let Some(name) = &params.secret {
                    reason = format!("{reason} (secret: {name})");
                }
                by_person = true;
                self.hand_over(&reason, step).await?;
            }
            Method::Click | Method::Press => {
                let (r, snap) = self.target(&target, limit).await?;
                let risky = if consequential(&target.name) {
                    Some(said(&target))
                } else if step.method == Method::Press {
                    form_button(&snap, &r).map(|b| format!("button \"{}\"", b.name))
                } else {
                    None
                };
                match risky {
                    Some(what) => {
                        by_person = true;
                        let reason = format!(
                            "flow step {n}: it pays, sends or deletes, so use {what} yourself"
                        );
                        self.hand_over(&reason, step).await?;
                    }
                    None if step.method == Method::Press => self.surface.press_enter(&r).await?,
                    None => self.surface.click(&r).await?,
                }
            }
            Method::Check | Method::Uncheck => {
                let wanted = step.method == Method::Check;
                let (r, snap) = self.target(&target, limit).await?;
                if snap.find(&r).and_then(|n| n.checked) != Some(wanted) {
                    self.surface.click(&r).await?;
                }
                self.wait(limit, |s| match target::find(s, &target) {
                    Ok(n) if n.checked == Some(wanted) => Ok(()),
                    _ => Err(format!("{} did not change", said(&target))),
                })
                .await
                .map_err(|e| e.text().to_string())?;
            }
            Method::Fill | Method::SelectOption => {
                let fill = step.method == Method::Fill;
                let value = text(if fill { &params.text } else { &params.value });
                let (r, before) = self.target(&target, limit).await?;
                if fill {
                    self.surface.fill(&r, &value).await?;
                } else {
                    self.surface.select(&r, &value).await?;
                }
                self.wait(limit, |s| {
                    match s.find(&r).and_then(|n| n.value.as_deref()) {
                        Some(v) if (fill && bare(v) == bare(&value)) || v == value => Ok(()),
                        // The page moved on, as a form that sends itself does.
                        None if s.url != before.url => Ok(()),
                        _ => Err(format!("{} does not hold the value", said(&target))),
                    }
                })
                .await
                .map_err(|e| e.text().to_string())?;
            }
        }
        match self.result(step, limit).await {
            Ok(()) => Ok(by_person),
            // After a sensitive hand-off an agent may not look; the next step that needs the page says so.
            Err(Unseen::Withheld(_)) if by_person => Ok(by_person),
            Err(e) => Err(e.text().to_string()),
        }
    }
}

/// Runs the flow in order. Variables are filled before the first step, so a missing one does nothing at all.
pub async fn replay(
    flow: &Flow,
    values: &BTreeMap<String, String>,
    surface: &dyn Surface,
    limits: Limits,
) -> Result<Report, Stopped> {
    let of = flow.steps.len();
    let steps = flow.bind(values).map_err(|reason| Stopped {
        step: 0,
        of,
        method: "",
        reason,
    })?;
    let run = Run {
        surface,
        hosts: &flow.head.hosts,
        limits,
    };
    let mut report = Report::default();
    for (i, step) in steps.iter().enumerate() {
        let n = i + 1;
        match run.step(step, n).await {
            Ok(by_person) => {
                surface.note(n, of, step.method, "ok").await;
                report.steps = n;
                report.handed_over += usize::from(by_person);
            }
            Err(reason) => {
                surface.note(n, of, step.method, "stopped").await;
                return Err(Stopped {
                    step: n,
                    of,
                    method: step.method.name(),
                    reason,
                });
            }
        }
    }
    Ok(report)
}
