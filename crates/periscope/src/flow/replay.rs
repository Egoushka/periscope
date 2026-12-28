//! Doing a flow's steps again, with no model: each step finds its element, acts through the caller's own
//! `Surface` (so the session's rules apply as if done by hand) and waits for its result. A miss stops.

use std::collections::BTreeMap;
use std::time::Duration;

use async_trait::async_trait;
use periscope_driver::{Node, Snapshot};
use serde::Serialize;
use tokio::time::Instant;

use super::target::{self, Miss, Target};
use super::{Flow, Method, Step, host_of, matches_pattern, origin_of};
use crate::approvals::Class;
use crate::driver_seam::PageDriver;
use crate::handoff::origin_only;
use crate::risk::{self, consequential, risky};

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

/// What a step is judged on besides the elements: the address as it stands, the frame addresses and the chosen files.
#[derive(Debug, Clone, Default)]
pub struct Facts {
    pub url: String,
    pub frames: Vec<String>,
    pub files: Vec<String>,
}

/// The facts of a page, for both of its users.
pub(crate) async fn facts_of(page: &dyn PageDriver) -> Result<Facts, String> {
    let unreadable = |e: periscope_driver::Error| {
        format!("the page could not be checked, so nothing was done: {e}")
    };
    Ok(Facts {
        url: page.url().await.map_err(unreadable)?,
        frames: page.frame_urls().await.map_err(unreadable)?,
        files: page.chosen_files().await.map_err(unreadable)?,
    })
}

/// A session as one caller may use it. Every write goes through the same checks as the caller's own.
#[async_trait]
pub trait Surface: Send + Sync {
    /// A fresh snapshot, masked and tidied.
    async fn look(&self) -> Result<Snapshot, Unseen>;
    async fn facts(&self) -> Result<Facts, String>;
    async fn goto(&self, url: &str) -> Result<(), String>;
    /// Called before a `goto` to an address whose words say it pays, sends or deletes. Refused unless the caller has
    /// a way to ask the person.
    async fn allow_goto(&self, _url: &str) -> Result<(), String> {
        Err("the address pays, sends or deletes: a replay does not open it".into())
    }
    async fn back(&self) -> Result<(), String>;
    /// The writes take the node the step was judged on. Its seal names the document and what the element is, and the
    /// page checks it as it acts, so nothing lands on a page that moved in between.
    async fn click(&self, on: &Node) -> Result<(), String>;
    async fn fill(&self, on: &Node, text: &str) -> Result<(), String>;
    async fn select(&self, on: &Node, value: &str) -> Result<(), String>;
    async fn press_enter(&self, on: &Node) -> Result<(), String>;
    /// Hands the session to the person and returns when they hand it back.
    async fn person(&self, reason: &str, done_url: Option<&str>) -> Result<(), String>;
    /// Whether the person has taken the session over since the run began, unasked. It stops the run.
    async fn taken_over(&self) -> bool {
        false
    }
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
        .find(|n| {
            n.role == "button"
                && (risky(&n.role, &n.name) || n.says.iter().any(|w| consequential(w)))
        })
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
    async fn ours(&self) -> Result<(), String> {
        match self.surface.taken_over().await {
            true => Err("someone took the session over, so the flow stops".into()),
            false => Ok(()),
        }
    }

    async fn wait<T>(
        &self,
        limit: Duration,
        mut done: impl FnMut(&Snapshot) -> Result<T, String>,
    ) -> Result<T, Unseen> {
        let end = Instant::now() + limit;
        loop {
            self.ours().await.map_err(Unseen::Failed)?;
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

    /// The step's element, once it is there and enabled, on the host the step was recorded on.
    /// A step is taken on the origin it was recorded on and nowhere else: a page that only looks the same on
    /// another host, or on the same one without TLS, gets neither the click nor the person's password. A step the
    /// person did during an agent's recording has no origin; it only ever asks the person, on one of the flow's
    /// hosts.
    fn host_allows(&self, snap: &Snapshot, step: &Step) -> Result<(), String> {
        let here = origin_of(&snap.url).unwrap_or_default();
        let unplaced = step.method == Method::Person && step.params.secret.is_none();
        match &step.origin {
            Some(want) if *want == here => Ok(()),
            Some(want) => Err(format!(
                "the page is on another site ({here}), not the host the step was recorded on ({want})"
            )),
            None if unplaced && host_of(&snap.url).is_some_and(|h| self.hosts.contains(&h)) => {
                Ok(())
            }
            None => Err(format!(
                "the step names no host it was recorded on, the page is on {here}"
            )),
        }
    }

    async fn on_host(&self, step: &Step, limit: Duration) -> Result<(), String> {
        self.wait(limit, |snap| self.host_allows(snap, step))
            .await
            .map_err(|e| e.text().to_string())
    }

    async fn target(&self, step: &Step, limit: Duration) -> Result<(Node, Snapshot), String> {
        let t = &step.target.clone().unwrap_or_default();
        self.wait(limit, |snap| {
            self.host_allows(snap, step)?;
            match target::find(snap, t) {
                Ok(n) if n.disabled => Err(format!("{} is disabled", said(t))),
                Ok(n) => Ok((n.clone(), snap.clone())),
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

    /// Whether the step is one the person is asked about, by the same judgement as an agent's own step. The replay
    /// does not ask and go on: it leaves such a step to the person.
    async fn judge(
        &self,
        snap: &Snapshot,
        targets: &[&Node],
        values: &[&str],
    ) -> Result<Option<String>, String> {
        self.ours().await?;
        let facts = self.surface.facts().await?;
        let found = risk::of_step(
            &facts.url,
            &facts.frames,
            &facts.files,
            &snap.nodes,
            targets,
            values,
        );
        Ok(found.map(|r| match r.class {
            Class::Commit => "it pays, sends or deletes".into(),
            _ => r.why,
        }))
    }

    /// Waits for what the step is expected to leave behind.
    async fn result(&self, step: &Step, limit: Duration) -> Result<(), Unseen> {
        let Some(expect) = &step.expect else {
            return Ok(());
        };
        self.wait(limit, |snap| {
            if let Some(url) = &expect.url {
                if !matches_pattern(url, &snap.url) {
                    // Neither path is quoted: both can be of a page a person drove.
                    return Err(format!(
                        "the address is not the one the step expects; the page is on {}",
                        origin_only(&snap.url)
                    ));
                }
            }
            if let Some(text) = &expect.text {
                if !snap.nodes.iter().any(|n| n.name.contains(text.as_str())) {
                    return Err(format!(
                        "the heading the step expects is not on the page, on {}",
                        origin_only(&snap.url)
                    ));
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
            Method::Goto => {
                let url = text(&params.url);
                if risk::of_goto(&url).is_some() {
                    self.surface.allow_goto(&url).await?;
                }
                self.ours().await?;
                self.surface.goto(&url).await?
            }
            Method::GoBack => {
                self.on_host(step, limit).await?;
                self.surface.back().await?
            }
            Method::Person => {
                self.on_host(step, limit).await?;
                let mut reason = format!("flow step {n}: {}", text(&params.reason));
                // "secret" makes the hand-off a sensitive one: what was typed is not read back to an agent.
                if let Some(name) = &params.secret {
                    reason = format!("{reason} (secret: {name})");
                }
                by_person = true;
                self.hand_over(&reason, step).await?;
            }
            Method::Click | Method::Press => {
                let (mut on, snap) = self.target(step, limit).await?;
                let r = on.reference.clone().unwrap_or_default();
                // Enter submits, so a button of the form is pressed as much as the field: one inside it that
                // commits, and its default button wherever that stands.
                let button = match step.method {
                    Method::Press => {
                        on.within.extend(on.enter.clone());
                        form_button(&snap, &r)
                    }
                    _ => None,
                };
                let default = match step.method {
                    Method::Press => on.enter.as_ref(),
                    _ => None,
                };
                let mut pressed = vec![&on];
                pressed.extend(button);
                match self.judge(&snap, &pressed, &[]).await? {
                    Some(why) => {
                        by_person = true;
                        let what = match button.map(|b| &b.name).or(default.map(|b| &b.name)) {
                            Some(name) if !risky(&on.role, &on.name) => {
                                format!("button \"{name}\"")
                            }
                            _ => said(&target),
                        };
                        let reason = format!("flow step {n}: {why}, so use {what} yourself");
                        self.hand_over(&reason, step).await?;
                    }
                    None if step.method == Method::Press => self.surface.press_enter(&on).await?,
                    None => self.surface.click(&on).await?,
                }
            }
            Method::Check | Method::Uncheck => {
                let wanted = step.method == Method::Check;
                let (on, snap) = self.target(step, limit).await?;
                let r = on.reference.clone().unwrap_or_default();
                let Some(checked) = snap.find(&r).and_then(|n| n.checked) else {
                    return Err(format!("{} is not a tick box", said(&target)));
                };
                if checked != wanted {
                    if let Some(why) = self.judge(&snap, &[&on], &[]).await? {
                        by_person = true;
                        let reason =
                            format!("flow step {n}: {why}, so tick {} yourself", said(&target));
                        self.hand_over(&reason, step).await?;
                    } else {
                        self.surface.click(&on).await?;
                    }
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
                let (on, before) = self.target(step, limit).await?;
                let r = on.reference.clone().unwrap_or_default();
                // A box can send its form when an option is chosen, so a choice is judged as a press is.
                if let Some(why) = self.judge(&before, &[&on], &[&value]).await? {
                    by_person = true;
                    let reason = match fill {
                        true => format!("flow step {n}: {why}, so fill {} yourself", said(&target)),
                        false => format!(
                            "flow step {n}: {why}, so choose \"{value}\" in {} yourself",
                            said(&target)
                        ),
                    };
                    self.hand_over(&reason, step).await?;
                } else {
                    if fill {
                        self.surface.fill(&on, &value).await?;
                    } else {
                        self.surface.select(&on, &value).await?;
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
            Err(mut reason) => {
                surface.note(n, of, step.method, "stopped").await;
                // The driver's `ClickUnconfirmed`: the write was sent and nothing says what became of it.
                if reason.contains("may have happened") {
                    reason.push_str(". Look at the page before you run this flow again or repeat the step: it may already have done it");
                }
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
