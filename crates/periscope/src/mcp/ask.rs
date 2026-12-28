//! Holding an agent's risky step until the person allows it: `risk` says which steps ask, `approvals` holds the
//! question. An answer is for what the person was shown: the same page, address and element, with the agent still
//! driving.

use std::sync::Arc;
use std::time::Duration;

use periscope_driver::{Node, QuarantinedFile, Seal};
use url::Url;

use super::{Caller, Mcp, RequestP, mgr};
use crate::approvals::{Approvals, Ask, Class, Kind, Target, Verdict};
use crate::driver_seam::PageDriver;
use crate::risk::{self, Risk};
use crate::safety::{self, Policy, Write, redact_url};

/// derive: an element's name or a header is a label; 80 characters is a line of the person's card.
const NAME_CHARS: usize = 80;
/// derive: about three lines of the card for one value.
const VALUE_CHARS: usize = 200;
/// derive: a long address still fits the card; a longer one is refused rather than cut.
const URL_CHARS: usize = 2_000;
/// derive: a request body of a few screens; a longer one is refused, as nobody reads it to the end.
const BODY_CHARS: usize = 4_000;
/// derive: two bodies; beyond it the step is refused rather than shown in part.
const ACTION_CHARS: usize = 8_000;

/// Characters that show nothing or turn the text around them, so what is read would not be what is sent.
fn unseen(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}' | '\u{1160}' | '\u{17b4}' | '\u{17b5}'
            | '\u{180b}'..='\u{180f}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}'
            | '\u{3164}' | '\u{fe00}'..='\u{fe0f}' | '\u{feff}' | '\u{ffa0}' | '\u{fff0}'..='\u{fffb}'
            | '\u{e0000}'..='\u{e0fff}')
}

/// Another party's text as one line that hides nothing: white space runs become one space, unseen characters are
/// spelled out, each character of `escaped` gets a backslash and, past `bound`, the card says how much is missing.
fn one_line(text: &str, bound: usize, escaped: &[char]) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out = String::new();
    let mut chars = flat.chars();
    for c in chars.by_ref().take(bound) {
        if unseen(c) {
            out.extend(c.escape_unicode());
            continue;
        }
        if escaped.contains(&c) {
            out.push('\\');
        }
        out.push(c);
    }
    let missing = chars.count();
    if missing > 0 {
        out.push_str(&format!("... [{missing} more characters not shown]"));
    }
    out
}

fn shown(text: &str, bound: usize) -> String {
    one_line(text, bound, &[])
}

/// In quotes the text itself cannot close, so a value cannot pass for another field.
fn quoted(text: &str, bound: usize) -> String {
    format!("\"{}\"", one_line(text, bound, &['"', '\\']))
}

/// A script as the person reads it: its own lines, with nothing in it unseen and no run of blank space to hide behind.
pub(super) fn visible_code(code: &str) -> String {
    /// derive: more empty lines or spaces than code layout uses would push the rest off the card.
    const BLANK_LINES: usize = 2;
    const SPACES: usize = 16;
    let mut out = String::new();
    let (mut lines, mut spaces) = (0usize, 0usize);
    let flush_spaces = |out: &mut String, spaces: &mut usize| {
        if *spaces > SPACES {
            out.push_str(&format!(" [{spaces} spaces] "));
        } else {
            out.extend(std::iter::repeat_n(' ', *spaces));
        }
        *spaces = 0;
    };
    for c in code.replace("\r\n", "\n").chars() {
        match c {
            ' ' | '\t' => spaces += 1,
            '\n' => {
                // Space at the end of a line shows nothing and is dropped.
                spaces = 0;
                lines += 1;
            }
            c => {
                if lines > BLANK_LINES + 1 {
                    out.push_str(&format!("\n[{} empty lines]\n", lines - 1));
                } else {
                    out.extend(std::iter::repeat_n('\n', lines));
                }
                lines = 0;
                flush_spaces(&mut out, &mut spaces);
                if unseen(c) {
                    out.extend(c.escape_unicode());
                } else {
                    out.push(c);
                }
            }
        }
    }
    out
}

/// The site of an address; empty when it has none of its own (`data:`, `about:blank`).
pub(super) fn origin(url: &str) -> String {
    Url::parse(url)
        .ok()
        .map(|u| u.origin())
        .filter(url::Origin::is_tuple)
        .map(|o| o.ascii_serialization())
        .unwrap_or_default()
}

/// Where a download came from: its site, and the address as the person is shown it.
fn source(url: &str) -> (String, String) {
    let Ok(parsed) = Url::parse(url) else {
        return (String::new(), "unknown address".into());
    };
    let site = origin(url);
    match parsed.scheme() {
        "http" | "https" => (site, redact_url(url)),
        "blob" if !site.is_empty() => {
            let page = format!("a file made by a page of {site}");
            (site, page)
        }
        // What such an address holds is the content itself; none of it is shown or remembered.
        scheme => (String::new(), format!("{scheme}: address")),
    }
}

/// What an answer is bound to.
#[derive(PartialEq)]
struct Shown {
    url: String,
    /// Role, name, tag, type, link, value and seal of each element acted on.
    targets: Vec<[String; 7]>,
    /// Names of the files chosen anywhere in the page: a submit sends them.
    files: Vec<String>,
    risk: Option<Risk>,
}

fn identity(n: &Node) -> [String; 7] {
    let text = |v: &Option<String>| v.clone().unwrap_or_default();
    [
        n.role.clone(),
        n.name.clone(),
        n.tag.clone(),
        text(&n.input_type),
        text(&n.href),
        text(&n.value),
        n.seal.0.clone(),
    ]
}

async fn look(page: &dyn PageDriver, refs: &[&str], values: &[&str]) -> Result<(Shown, Vec<Node>), String> {
    let unreadable = |e: periscope_driver::Error| format!("the page could not be checked, so nothing was done: {e}");
    // One walk gives the address, the elements and their seals: what is judged here is what the act is held to.
    let snapshot = page.snapshot().await.map_err(unreadable)?;
    let url = snapshot.url.clone();
    let frames = page.frame_urls().await.map_err(unreadable)?;
    // Asked of the page: the snapshot leaves hidden inputs out, and an upload button usually hides its input.
    let mut files = page.chosen_files().await.map_err(unreadable)?;
    files.sort();
    let mut targets = Vec::new();
    for r in refs {
        let node = snapshot
            .find(r)
            .ok_or_else(|| format!("no element {r} on the page; take a new snapshot"))?;
        targets.push(node);
    }
    let shown = Shown {
        risk: risk::of_step(&url, &frames, &files, &snapshot.nodes, &targets, values),
        targets: targets.iter().map(|n| identity(n)).collect(),
        files,
        url,
    };
    Ok((shown, targets.into_iter().cloned().collect()))
}

const TOO_LONG: &str = "not done: this step is too long to show the person whole. Split it into smaller steps.";

fn whole(action: String) -> Result<String, String> {
    if action.chars().count() > ACTION_CHARS { Err(TOO_LONG.into()) } else { Ok(action) }
}

/// A role is a word; anything else in it is the page writing its own part of the line.
/// What the person is asked before an address is opened; none when nothing in it says to ask.
pub(crate) fn goto_question(url: &str) -> Result<Option<Ask>, String> {
    let Some(risk) = risk::of_goto(url) else {
        return Ok(None);
    };
    let address = redact_url(url);
    if address.chars().count() > URL_CHARS {
        return Err(TOO_LONG.into());
    }
    Ok(Some(Ask {
        class: risk.class,
        site: origin(url),
        why: risk.why,
        action: whole(format!("navigate: {}", shown(&address, URL_CHARS)))?,
        page: address,
        kind: Kind::Navigate,
        targets: Vec::new(),
        files: Vec::new(),
    }))
}

fn role_word(role: &str) -> String {
    role.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').take(NAME_CHARS).collect()
}

/// The elements as fields, under the same bounds and notes as in `describe`, each with the buttons and links a press
/// on it uses as well.
/// A control's name and, when only something inside it says that it commits, those words after it.
fn called(name: &str, says: &[String]) -> String {
    match says.iter().find(|words| risk::consequential(words)) {
        Some(words) if !risk::consequential(name) => format!("{name} ({words})").trim_start().to_string(),
        _ => name.to_string(),
    }
}

fn targets_of(nodes: &[Node]) -> Vec<Target> {
    let target = |role: &str, name: &str| Target { role: role_word(role), name: shown(name, NAME_CHARS) };
    nodes
        .iter()
        .flat_map(|n| {
            std::iter::once(target(&n.role, &called(&n.name, &n.says)))
                .chain(n.within.iter().map(move |c| target(&c.role, &called(&c.name, &c.says))))
        })
        .collect()
}

fn kind_of(tool: &str, class: Class) -> Kind {
    match (class, tool) {
        (Class::Upload, _) => Kind::Upload,
        (_, "click") => Kind::Click,
        (_, "select") => Kind::Select,
        _ => Kind::Type,
    }
}

/// The step in words, for the person: every element it acts on, each name before its value and each cut on its own.
/// Element names are the page's words; values are the agent's.
fn describe(tool: &str, targets: &[Node], values: &[&str], files: &[String]) -> Result<String, String> {
    let mut parts: Vec<String> = targets
        .iter()
        .enumerate()
        .map(|(i, n)| {
            let mut element = format!("{} {}", role_word(&n.role), quoted(&called(&n.name, &n.says), NAME_CHARS));
            for c in &n.within {
                element.push_str(&format!(" in {} {}", role_word(&c.role), quoted(&called(&c.name, &c.says), NAME_CHARS)));
            }
            match values.get(i) {
                Some(v) => format!("{element}: {}", quoted(v, VALUE_CHARS)),
                None => element,
            }
        })
        .collect();
    if !files.is_empty() {
        let names: Vec<String> = files.iter().map(|f| quoted(f, VALUE_CHARS)).collect();
        parts.push(format!("chosen files that would be sent: {}", names.join(", ")));
    }
    whole(format!("{tool}: {}", parts.join("; ")))
}

/// Headers whose value signs someone in. The person is told the value is there, not what it is.
fn secret_header(name: &str) -> bool {
    const WORDS: &[&str] = &["apikey", "auth", "authorization", "cookie", "key", "secret", "session", "signature", "token"];
    let name = name.to_ascii_lowercase();
    periscope_http::address::name_is_sensitive(&name) || name.split(['-', '_']).any(|w| WORDS.contains(&w))
}

/// A `request` in words: the address, each header and the whole body, or a refusal to ask.
fn describe_request(method: &str, p: &RequestP) -> Result<String, String> {
    let url = redact_url(&p.url);
    if url.chars().count() > URL_CHARS {
        return Err(TOO_LONG.into());
    }
    let mut lines = vec![format!("request: {} {}", shown(method, NAME_CHARS), shown(&url, URL_CHARS))];
    if let Some(reference) = &p.auth {
        lines.push(format!("signed in with the saved credential {}", quoted(reference, NAME_CHARS)));
    }
    for (name, value) in p.headers.iter().flatten() {
        let value = if secret_header(name) {
            format!("(value not shown, {} characters)", value.chars().count())
        } else {
            shown(value, VALUE_CHARS)
        };
        lines.push(format!("{}: {value}", shown(name, NAME_CHARS)));
    }
    if let Some(body) = &p.body {
        if body.chars().count() > BODY_CHARS {
            return Err(TOO_LONG.into());
        }
        lines.push(format!("body: {}", shown(body, BODY_CHARS)));
    }
    whole(lines.join("\n"))
}

// derive: the screen reads the questions every 2 s, so a box read each second is at most one reading behind.
const BOX_EVERY: Duration = Duration::from_secs(1);
// derive: a box is one short script; a page that takes a whole interval over it keeps the box it had.
const BOX_READ: Duration = BOX_EVERY;

/// The one element a question is about, whose place in the picture is shown with it.
pub(super) struct Mark<'a> {
    page: &'a dyn PageDriver,
    reference: &'a str,
    seal: &'a Seal,
}

/// Keeps the box of a waiting question where its element is. Runs until the answer drops it.
async fn follow(approvals: &Approvals, id: &str, mark: Option<Mark<'_>>) -> Verdict {
    let Some(mark) = mark else {
        return std::future::pending().await;
    };
    loop {
        // On a busy page that does not answer in time, the box it had stays.
        if let Ok(found) = tokio::time::timeout(BOX_READ, mark.page.element_box(mark.reference, mark.seal)).await {
            approvals.point_at(id, found.unwrap_or_default());
        }
        tokio::time::sleep(BOX_EVERY).await;
    }
}

/// What the agent is told when the answer is not a yes.
pub(super) fn refusal(v: Verdict) -> String {
    match v {
        Verdict::NoAnswer => "not done: nobody answered within a minute, which counts as no. Do not repeat the call; use handoff if the person is needed.",
        Verdict::Busy => "not done: another question is waiting for the person's answer.",
        Verdict::Withdrawn => "not done: the question was withdrawn because a person took over or the agents were stopped.",
        Verdict::Refused => "not done: the person said no to this kind of step, or did not answer, less than a minute ago. Do not repeat the call.",
        _ => "not done: the person did not allow it. Do not repeat the call.",
    }
    .into()
}

impl Mcp {
    /// Lets a write on `page` go ahead: at once when nothing about it asks, else after the person allows it. Gives
    /// back the elements as they were judged; the act is held to exactly these.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn clear_write(
        &self,
        c: &Caller,
        session: &str,
        page: &Arc<dyn PageDriver>,
        policy: Policy,
        kind: Write,
        tool: &str,
        refs: &[&str],
        values: &[&str],
    ) -> Result<Vec<Node>, String> {
        let (seen, targets) = look(&**page, refs, values).await?;
        // The page may have moved since the address was last checked.
        if self.m.is_blocked(&c.who(), session, &seen.url).await.map_err(mgr)? {
            return Err(super::WITHHELD_WRITE.into());
        }
        // What is refused anyway is not asked about.
        for node in &targets {
            safety::check_write(policy, kind, node).map_err(|r| r.0)?;
        }
        let Some(risk) = seen.risk.clone() else {
            return Ok(targets);
        };
        let ask = Ask {
            class: risk.class,
            site: origin(&seen.url),
            why: risk.why,
            page: redact_url(&seen.url),
            action: describe(tool, &targets, values, &seen.files)?,
            kind: kind_of(tool, risk.class),
            targets: targets_of(&targets),
            files: seen.files.iter().map(|f| shown(f, VALUE_CHARS)).collect(),
        };
        let mark = match (refs, targets.as_slice()) {
            ([reference], [node]) => Some(Mark { page: &**page, reference, seal: &node.seal }),
            _ => None,
        };
        if !self.consent(c, session, ask, tool, mark).await.map_err(refusal)? {
            return Ok(targets);
        }
        let (now, _) = self.acting_page(c, session).await.map_err(mgr)?;
        let again = look(&*now, refs, values).await;
        if Arc::ptr_eq(&now, page) && again.is_ok_and(|(a, _)| a == seen) {
            return Ok(targets);
        }
        self.note(session, &c.actor, tool, "not done: the page changed while asking")
            .await;
        Err("not done: the page changed while the person was asked. Take a new snapshot and try again.".into())
    }

    /// The same for `request`: a write to a sensitive address, or one that sends a file.
    /// Opening an address whose words say it commits waits for the person. True when they were asked, so that the
    /// caller takes the session's page again.
    pub(super) async fn clear_goto(&self, c: &Caller, session: &str, url: &str) -> Result<bool, String> {
        let Some(ask) = goto_question(url)? else {
            return Ok(false);
        };
        self.consent(c, session, ask, "navigate", None).await.map_err(refusal)
    }

    pub(super) async fn clear_request(&self, c: &Caller, p: &RequestP) -> Result<(), String> {
        let method = p.method.as_deref().unwrap_or("GET");
        // A write beside a waiting question could change what the person is answering about.
        let reads = ["GET", "HEAD", "OPTIONS"].iter().any(|m| method.eq_ignore_ascii_case(m));
        if !reads {
            self.m.agent_page(&c.who(), &p.session).await.map_err(mgr)?;
            if self.m.approvals().waiting_for(&p.session) {
                return Err(refusal(Verdict::Busy));
            }
        }
        let headers = p
            .headers
            .iter()
            .flatten()
            .map(|(n, v)| (n.as_str(), v.as_str()));
        let Some(risk) = risk::of_request(method, &p.url, headers) else {
            return Ok(());
        };
        let (_, policy) = self.m.agent_page(&c.who(), &p.session).await.map_err(mgr)?;
        // A read session's writes are refused by the request kernel; what it may send is still asked about.
        if policy == Policy::Read && !reads {
            return Ok(());
        }
        let ask = Ask {
            class: risk.class,
            site: origin(&p.url),
            why: risk.why,
            page: redact_url(&p.url),
            action: describe_request(method, p)?,
            kind: Kind::Request,
            targets: Vec::new(),
            files: Vec::new(),
        };
        if self.consent(c, &p.session, ask, "request", None).await.map_err(refusal)? {
            self.m.agent_page(&c.who(), &p.session).await.map_err(mgr)?;
        }
        Ok(())
    }

    async fn note(&self, session: &str, actor: &str, summary: &str, outcome: &str) {
        let _ = self
            .m
            .record(session, actor, "approval", summary, outcome)
            .await;
    }

    /// The person's yes: `Ok(true)` when they were asked just now, `Ok(false)` when an earlier "until stopped" covers
    /// the step. Both the question and its answer go to the audit trail.
    pub(super) async fn consent(
        &self,
        c: &Caller,
        session: &str,
        ask: Ask,
        step: &str,
        mark: Option<Mark<'_>>,
    ) -> Result<bool, Verdict> {
        let approvals = self.m.approvals();
        let summary = format!("{}: {step}", ask.why);
        if approvals.allowed_until_stopped(&c.person, session, &ask) {
            self.note(session, &c.actor, &summary, "allowed until stopped")
                .await;
            return Ok(false);
        }
        let why = ask.why.clone();
        // Nothing is written or sent for a step that raises no question, or an agent could flood both.
        let question = approvals.raise(&c.person, session, ask)?;
        self.note(session, &c.actor, &summary, "asked").await;
        self.m.notify_question(session, &why).await;
        let id = question.id().to_string();
        let verdict = tokio::select! {
            v = question.answer() => v,
            v = follow(approvals, &id, mark) => v,
        };
        let by = match verdict {
            Verdict::Once | Verdict::UntilStopped | Verdict::Denied => "person",
            Verdict::NoAnswer | Verdict::Busy | Verdict::Refused | Verdict::Withdrawn => "periscope",
        };
        self.note(session, by, &summary, verdict.outcome()).await;
        match verdict {
            v if v.allowed() => Ok(true),
            v => Err(v),
        }
    }

    /// A download the agent started is kept only on the person's yes. Says what was not kept, for the call's result.
    pub(super) async fn clear_downloads(&self, c: &Caller, session: &str) -> Option<String> {
        let (page, _) = self.m.agent_page(&c.who(), session).await.ok()?;
        let held = page.held_downloads().await;
        if held.is_empty() {
            return None;
        }
        let mut not_kept = Vec::new();
        for QuarantinedFile { guid: id, name, url } in held {
            // Asked and remembered under where the file came from, not under whatever page is open by now.
            let (site, page_shown) = source(&url);
            let ask = Ask {
                class: Class::Download,
                site,
                why: "download".into(),
                page: page_shown,
                action: format!("download {}", quoted(&name, VALUE_CHARS)),
                kind: Kind::Download,
                targets: vec![Target { role: "file".into(), name: shown(&name, VALUE_CHARS) }],
                files: Vec::new(),
            };
            match self.consent(c, session, ask, "download", None).await {
                Ok(_) => page.settle_download(&id, true).await,
                // Still waiting: the next call asks.
                Err(v @ (Verdict::Busy | Verdict::Withdrawn)) => not_kept.push(refusal(v)),
                Err(v) => {
                    page.settle_download(&id, false).await;
                    not_kept.push(refusal(v));
                }
            }
        }
        not_kept.dedup();
        (!not_kept.is_empty()).then(|| format!("a download was not kept. {}", not_kept.join(" ")))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::path::PathBuf;
    use std::sync::Mutex;

    use async_trait::async_trait;
    use periscope_driver::{Control, Seal, Snapshot, StorageState};

    use super::*;
    use crate::adapter::Connector;
    use crate::approvals::{ANSWER_WITHIN, Answer, Class, Kind, Question, REPEAT_AFTER};
    use crate::auth::{Role, Tier};
    use crate::driver_seam::{ContextHost, DriverResult, UrlHeld};
    use crate::manager::{Manager, Who};
    use crate::mcp::{ClickP, CloseP, Field, FillP, NavigateP, OpenP, Out, SelectP, SessionP, TypeP};
    use crate::profiles::ProfileStore;
    use crate::registry::{CostBook, Engine, Registry};
    use crate::netpolicy::NetPolicy;

    const BANK: &str = "https://bank.test/transfer";

    #[derive(Default)]
    struct State {
        url: String,
        nodes: Vec<Node>,
        frames: Vec<String>,
        writes: Vec<String>,
        held: Vec<QuarantinedFile>,
        files: Vec<String>,
        settled: Vec<(String, bool)>,
        holding: Option<bool>,
        /// The page no longer answers when asked its address.
        stuck: bool,
    }

    type Shared = Arc<Mutex<State>>;
    struct Page(Shared);

    impl Page {
        fn write(&self, what: String) -> DriverResult<()> {
            self.0.lock().unwrap().writes.push(what);
            Ok(())
        }
    }

    #[async_trait]
    impl PageDriver for Page {
        async fn goto(&self, url: &str) -> DriverResult<()> {
            self.0.lock().unwrap().url = url.to_string();
            Ok(())
        }
        // `/go` on this page's server redirects to an address that deletes.
        async fn goto_held(&self, url: &str, held: UrlHeld) -> DriverResult<()> {
            match url.strip_suffix("/go").map(|site| format!("{site}/item/delete?token=s3cret")) {
                Some(to) if held(&to) => Err(periscope_driver::Error::Held(to)),
                _ => self.goto(url).await,
            }
        }
        async fn back(&self) -> DriverResult<()> {
            Ok(())
        }
        async fn url(&self) -> DriverResult<String> {
            let stuck = self.0.lock().unwrap().stuck;
            if stuck {
                std::future::pending::<()>().await;
            }
            Ok(self.0.lock().unwrap().url.clone())
        }
        async fn snapshot(&self) -> DriverResult<Snapshot> {
            let s = self.0.lock().unwrap();
            Ok(Snapshot {
                url: s.url.clone(),
                title: String::new(),
                nodes: s.nodes.clone(),
            })
        }
        async fn frame_urls(&self) -> DriverResult<Vec<String>> {
            Ok(self.0.lock().unwrap().frames.clone())
        }
        async fn hold_downloads(&self, on: bool) {
            self.0.lock().unwrap().holding = Some(on);
        }
        async fn chosen_files(&self) -> DriverResult<Vec<String>> {
            Ok(self.0.lock().unwrap().files.clone())
        }
        async fn held_downloads(&self) -> Vec<QuarantinedFile> {
            self.0.lock().unwrap().held.clone()
        }
        async fn settle_download(&self, id: &str, keep: bool) {
            let mut s = self.0.lock().unwrap();
            s.held.retain(|f| f.guid != id);
            s.settled.push((id.to_string(), keep));
        }
        async fn click(&self, r: &str, _: &Seal) -> DriverResult<()> {
            self.write(format!("click {r}"))
        }
        async fn type_text(&self, r: &str, _: &Seal, t: &str) -> DriverResult<()> {
            self.write(format!("type {r} {t}"))
        }
        async fn select(&self, r: &str, _: &Seal, v: &str) -> DriverResult<()> {
            self.write(format!("select {r} {v}"))
        }
        async fn screenshot_png(&self) -> DriverResult<Vec<u8>> {
            Ok(Vec::new())
        }
        async fn js_exception_count(&self) -> DriverResult<u32> {
            Ok(0)
        }
        async fn close(&self) -> DriverResult<()> {
            Ok(())
        }
        async fn export_state(&self) -> DriverResult<StorageState> {
            Ok(StorageState::default())
        }
    }

    struct Host(Shared);
    #[async_trait]
    impl ContextHost for Host {
        async fn new_page(&self, _s: Option<&StorageState>, _net: &NetPolicy) -> DriverResult<Box<dyn PageDriver>> {
            Ok(Box::new(Page(self.0.clone())))
        }
        async fn stats(&self) -> DriverResult<(Option<u64>, Option<u64>)> {
            Ok((None, None))
        }
    }
    struct Conn(Shared);
    #[async_trait]
    impl Connector for Conn {
        async fn host(&self, _e: Engine) -> DriverResult<Arc<dyn ContextHost>> {
            Ok(Arc::new(Host(self.0.clone())))
        }
    }

    fn node(r: &str, role: &str, tag: &str, input_type: Option<&str>, name: &str) -> Node {
        Node {
            reference: Some(r.into()),
            role: role.into(),
            tag: tag.into(),
            input_type: input_type.map(String::from),
            name: name.into(),
            ..Node::default()
        }
    }

    struct Rig {
        m: Arc<Manager>,
        mcp: Mcp,
        id: String,
        page: Shared,
        _dir: tempfile::TempDir,
    }

    fn held(guid: &str, name: &str, url: &str) -> QuarantinedFile {
        QuarantinedFile { guid: guid.into(), name: name.into(), url: url.into() }
    }

    fn caller() -> Caller {
        Caller {
            tier: Tier::Owner,
            person: "owner".into(),
            role: Role::Admin,
            actor: "bot".into(),
        }
    }

    fn person() -> Who {
        Who {
            person: "owner".into(),
            tier: Tier::Owner,
            via_tools: false,
        }
    }

    async fn rig_with(policy: &str, url: &str) -> Rig {
        let dir = tempfile::tempdir().unwrap();
        let vars = HashMap::from([("PERISCOPE_ENGINE_CHROMIUM".to_string(), "http://chromium:9222".to_string())]);
        let page: Shared = Arc::new(Mutex::new(State {
            url: url.into(),
            nodes: vec![
                node("e1", "button", "button", None, "Send money"),
                node("e2", "textbox", "input", Some("text"), "Amount"),
                node("e3", "textbox", "input", Some("password"), "Password"),
                node("e4", "combobox", "select", None, "Account"),
            ],
            ..State::default()
        }));
        let m = Arc::new(
            Manager::new(
                Arc::new(Registry::from_vars(&vars)),
                Arc::new(Conn(page.clone())),
                ProfileStore::new(dir.path(), None),
                CostBook::in_memory(),
                PathBuf::from(dir.path()),
            )
            .with_private_hosts("bank.test,shop.test"),
        );
        let mcp = Mcp::new(m.clone());
        let out = mcp
            .session_open(
                &caller(),
                OpenP {
                    engine: Some("chromium".into()),
                    profile: None,
                    purpose: "test".into(),
                    policy: Some(policy.into()),
                    allow: None,
                    deny: None,
                },
            )
            .await
            .unwrap();
        let text = serde_json::to_string(&out).unwrap();
        let id = text.split("session: ").nth(1).unwrap().split("\\n").next().unwrap().to_string();
        Rig { m, mcp, id, page, _dir: dir }
    }

    async fn rig(url: &str) -> Rig {
        rig_with("act", url).await
    }

    /// A rig whose button commits nothing, for what is asked, or not, about a plain click.
    async fn plain_rig(url: &str) -> Rig {
        let r = rig(url).await;
        r.page.lock().unwrap().nodes[0] = node("e1", "button", "button", None, "Show statement");
        r
    }

    impl Rig {
        fn writes(&self) -> Vec<String> {
            self.page.lock().unwrap().writes.clone()
        }

        fn click(&self) -> tokio::task::JoinHandle<Out> {
            let (mcp, session) = (self.mcp.clone(), self.id.clone());
            tokio::spawn(async move { mcp.click(&caller(), ClickP { session, reference: "e1".into() }).await })
        }

        /// The question once the person can see it; panics when the call ends without asking.
        async fn question(&self, call: &tokio::task::JoinHandle<Out>) -> Question {
            loop {
                if let Some(q) = self.m.approvals().waiting("owner").pop() {
                    return q;
                }
                assert!(!call.is_finished(), "the call ended without asking");
                tokio::task::yield_now().await;
            }
        }

        fn answer(&self, q: &Question, answer: Answer) -> bool {
            self.m.approvals().answer("owner", &q.id, answer)
        }

        async fn audit(&self) -> Vec<String> {
            let all = self.m.actions(&person(), &self.id).await.unwrap();
            all.iter()
                .filter(|e| e.tool == "approval")
                .map(|e| format!("{} {} {}", e.actor, e.summary, e.outcome))
                .collect()
        }
    }

    fn error(out: Out) -> String {
        out.expect_err("the step went ahead")
    }

    /// "Allow until stopped" is about the page or the files it named; it says nothing about a button that commits.
    #[tokio::test(start_paused = true)]
    async fn until_stopped_for_a_page_or_a_file_never_covers_a_button_that_commits() {
        let grants: [(&str, &[&str], &[&str], Class); 3] = [
            (BANK, &[], &[], Class::SensitivePage),
            ("https://shop.test/list", &["https://js.stripe.com/card"], &[], Class::SensitivePage),
            ("https://shop.test/list", &[], &["cv.pdf"], Class::Upload),
        ];
        for (url, frames, files, class) in grants {
            let r = plain_rig(url).await;
            {
                let mut page = r.page.lock().unwrap();
                page.frames = frames.iter().map(|f| f.to_string()).collect();
                page.files = files.iter().map(|f| f.to_string()).collect();
                page.nodes.push(node("e9", "button", "button", None, "Delete account"));
            }
            let call = r.click();
            let q = r.question(&call).await;
            assert_eq!(q.ask.class, class, "{url}");
            assert!(q.until_stopped.is_some());
            r.answer(&q, Answer::UntilStopped);
            call.await.unwrap().unwrap();

            let (mcp, session) = (r.mcp.clone(), r.id.clone());
            let call = tokio::spawn(async move { mcp.click(&caller(), ClickP { session, reference: "e9".into() }).await });
            let q = r.question(&call).await;
            assert_eq!(q.ask.class, Class::Commit, "{url}");
            assert_eq!(q.until_stopped, None);
            r.answer(&q, Answer::Deny);
            assert!(error(call.await.unwrap()).contains("did not allow"));
            assert_eq!(r.writes(), ["click e1"], "{url}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_part_of_a_button_is_asked_about_and_the_button_is_named() {
        let r = plain_rig("https://shop.test/list").await;
        let mut picture = node("e1", "img", "img", None, "bin");
        picture.within = vec![Control { role: "button".into(), name: "Delete account".into(), ..Control::default() }];
        r.page.lock().unwrap().nodes[0] = picture;
        let call = r.click();
        let q = r.question(&call).await;
        assert_eq!(q.ask.class, Class::Commit);
        assert_eq!(q.ask.action, "click: img \"bin\" in button \"Delete account\"");
        let targets: Vec<(&str, &str)> = q.ask.targets.iter().map(|t| (t.role.as_str(), t.name.as_str())).collect();
        assert_eq!(targets, [("img", "bin"), ("button", "Delete account")]);
        r.answer(&q, Answer::Deny);
        assert!(error(call.await.unwrap()).contains("did not allow"));
        assert!(r.writes().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn a_button_that_commits_asks_every_time_on_any_page() {
        let r = rig("https://shop.test/list").await;
        r.page.lock().unwrap().nodes[0] = node("e1", "button", "button", None, "Delete account");
        for _ in 0..2 {
            let call = r.click();
            let q = r.question(&call).await;
            assert_eq!((q.ask.class, q.ask.kind), (Class::Commit, Kind::Click));
            assert!(q.ask.action.contains("Delete account"), "{}", q.ask.action);
            assert!(!q.ask.why.contains("Delete account"), "the reason is noted and notified, so it quotes no page text");
            assert_eq!(q.until_stopped, None);
            r.answer(&q, Answer::UntilStopped);
            call.await.unwrap().unwrap();
        }
        assert_eq!(r.writes(), ["click e1", "click e1"]);
    }

    #[tokio::test(start_paused = true)]
    async fn an_address_that_commits_is_opened_only_on_the_persons_yes() {
        let r = rig("https://shop.test/list").await;
        let open = |url: &str| {
            let (mcp, session, url) = (r.mcp.clone(), r.id.clone(), url.to_string());
            tokio::spawn(async move { mcp.navigate(&caller(), NavigateP { session, url }).await })
        };
        let call = open("http://shop.test/account/delete?confirm=1&token=s3cret");
        let q = r.question(&call).await;
        assert_eq!((q.ask.class, q.ask.kind, q.ask.site.as_str()), (Class::Commit, Kind::Navigate, "http://shop.test"));
        assert!(q.ask.action.contains("/account/delete") && !q.ask.action.contains("s3cret"), "{}", q.ask.action);
        r.answer(&q, Answer::Deny);
        assert!(error(call.await.unwrap()).contains("did not allow"));
        assert_eq!(r.page.lock().unwrap().url, "https://shop.test/list", "nothing was opened");

        tokio::time::advance(REPEAT_AFTER).await;
        let call = open("http://shop.test/account/delete?confirm=1");
        let q = r.question(&call).await;
        r.answer(&q, Answer::Once);
        call.await.unwrap().unwrap();
        assert_eq!(r.page.lock().unwrap().url, "http://shop.test/account/delete?confirm=1");
    }

    #[tokio::test(start_paused = true)]
    async fn a_redirect_to_an_address_that_commits_is_not_followed_unasked() {
        let r = rig("http://shop.test/list").await;
        let go = NavigateP { session: r.id.clone(), url: "http://shop.test/go".into() };
        let said = error(r.mcp.navigate(&caller(), go).await);
        assert!(said.contains("redirects to http://shop.test/item/delete") && !said.contains("s3cret"), "{said}");
        assert_eq!(r.page.lock().unwrap().url, "http://shop.test/list");
    }

    #[tokio::test(start_paused = true)]
    async fn a_request_that_only_reads_asks_for_an_address_that_commits_as_opening_it_does() {
        for policy in ["act", "read"] {
            let r = rig_with(policy, "https://shop.test/list").await;
            let get = |url: &str| -> RequestP { serde_json::from_value(serde_json::json!({"session": r.id, "url": url})).unwrap() };
            let (mcp, p) = (r.mcp.clone(), get("https://shop.test/account/delete"));
            let call = tokio::spawn(async move { mcp.request(&caller(), p).await });
            let q = r.question(&call).await;
            assert_eq!((q.ask.class, q.ask.kind, q.until_stopped.is_none()), (Class::Commit, Kind::Request, true), "{policy}");
            assert!(q.ask.action.contains("GET https://shop.test/account/delete"), "{}", q.ask.action);
            r.answer(&q, Answer::Deny);
            assert!(error(call.await.unwrap()).contains("did not allow"));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn deny_stops_the_step_once_asks_again_and_until_stopped_does_not() {
        let r = plain_rig(BANK).await;

        let call = r.click();
        let q = r.question(&call).await;
        assert_eq!((q.ask.class, q.ask.why.as_str(), q.ask.site.as_str()), (Class::SensitivePage, "bank page", "https://bank.test"));
        assert!(q.ask.action.contains("Show statement"), "{}", q.ask.action);
        assert!(r.writes().is_empty(), "nothing happens before the answer");
        assert!(r.answer(&q, Answer::Deny));
        assert!(error(call.await.unwrap()).contains("did not allow"));
        assert!(r.writes().is_empty());
        tokio::time::advance(REPEAT_AFTER).await;

        let call = r.click();
        let q = r.question(&call).await;
        r.answer(&q, Answer::Once);
        call.await.unwrap().unwrap();
        assert_eq!(r.writes(), ["click e1"]);

        let call = r.click();
        let q = r.question(&call).await;
        r.answer(&q, Answer::UntilStopped);
        call.await.unwrap().unwrap();
        r.mcp.click(&caller(), ClickP { session: r.id.clone(), reference: "e1".into() }).await.unwrap();
        assert_eq!(r.writes().len(), 3);
        assert!(r.m.approvals().waiting("owner").is_empty());

        assert_eq!(
            r.audit().await,
            [
                "bot bank page: click asked",
                "person bank page: click denied",
                "bot bank page: click asked",
                "person bank page: click allowed once",
                "bot bank page: click asked",
                "person bank page: click allowed until stopped",
                "bot bank page: click allowed until stopped",
            ]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn no_answer_in_a_minute_is_a_no() {
        let r = plain_rig(BANK).await;
        let call = r.click();
        let q = r.question(&call).await;
        tokio::time::sleep(ANSWER_WITHIN + std::time::Duration::from_secs(1)).await;
        assert!(error(call.await.unwrap()).contains("nobody answered"));
        assert!(!r.answer(&q, Answer::Once));
        assert!(r.writes().is_empty());
        assert_eq!(r.audit().await.last().unwrap(), "periscope bank page: click no answer");
    }

    #[tokio::test]
    async fn a_page_that_changes_between_question_and_answer_is_not_acted_on() {
        let changes: [fn(&mut State); 3] = [
            |s| s.url = "https://bank.test/close-account".into(),
            |s| s.nodes[0].name = "Close account".into(),
            |s| s.frames = vec!["https://js.stripe.com/x".into()],
        ];
        for (i, change) in changes.into_iter().enumerate() {
            let r = rig(if i == 2 { "https://shop.test/checkout" } else { BANK }).await;
            let call = r.click();
            let q = r.question(&call).await;
            change(&mut r.page.lock().unwrap());
            // The third change leaves the risk as it was: the address already asks.
            r.answer(&q, Answer::Once);
            let out = call.await.unwrap();
            if i == 2 {
                out.unwrap();
                continue;
            }
            assert!(error(out).contains("changed"), "change {i}");
            assert!(r.writes().is_empty(), "change {i}");
        }
    }

    #[tokio::test]
    async fn taking_over_while_the_question_waits_withdraws_it() {
        let r = rig(BANK).await;
        let call = r.click();
        let q = r.question(&call).await;
        r.m.takeover(&person(), &r.id, "person").await.unwrap();
        assert!(call.await.unwrap().is_err());
        assert!(!r.answer(&q, Answer::Once));
        assert!(r.writes().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn typing_selecting_and_filling_ask_too_and_a_password_field_is_refused_unasked() {
        let r = rig(BANK).await;
        for tool in ["type", "select", "fill_form"] {
            let (mcp, session) = (r.mcp.clone(), r.id.clone());
            let call = tokio::spawn(async move {
                let c = caller();
                match tool {
                    "type" => mcp.type_text(&c, TypeP { session, reference: "e2".into(), text: "900".into() }).await,
                    "select" => mcp.select(&c, SelectP { session, reference: "e4".into(), value: "savings".into() }).await,
                    _ => mcp.fill_form(&c, FillP { session, fields: vec![Field { reference: "e2".into(), value: "900".into() }] }).await,
                }
            });
            let q = r.question(&call).await;
            assert!(q.ask.action.starts_with(tool), "{}", q.ask.action);
            r.answer(&q, Answer::Deny);
            assert!(call.await.unwrap().is_err(), "{tool}");
            tokio::time::advance(REPEAT_AFTER).await;
        }
        assert!(r.writes().is_empty());

        let out = r.mcp.type_text(&caller(), TypeP { session: r.id.clone(), reference: "e3".into(), text: "x".into() }).await;
        assert!(error(out).contains("Refused"));
        assert!(r.m.approvals().waiting("owner").is_empty());
        assert!(r.writes().is_empty());
    }

    #[tokio::test]
    async fn an_elements_name_can_not_pose_as_another_fact_about_the_step() {
        let r = rig(BANK).await;
        let name = format!("Ok\"}}], \"kind\": \"download\", \"site\": \"https://fine.test\"\n\u{202e}{}", "x".repeat(300));
        let role = "button\", \"kind\": \"script";
        r.page.lock().unwrap().nodes[0] = node("e1", role, "button", None, &name);
        let call = r.click();
        let q = r.question(&call).await;
        assert_eq!((q.ask.class, q.ask.kind, q.ask.site.as_str()), (Class::SensitivePage, Kind::Click, "https://bank.test"));
        assert_eq!(q.until_stopped.as_ref().map(|c| (c.site.as_str(), c.scripts)), Some(("https://bank.test", false)));
        let [target] = &q.ask.targets[..] else { panic!("{:?}", q.ask.targets) };
        assert!(target.role.chars().all(|c| c.is_ascii_alphanumeric()), "{}", target.role);
        // The same bounds and notes as in the line of words.
        assert!(target.name.contains("\\u{202e}") && !target.name.contains('\n'), "{}", target.name);
        assert!(target.name.ends_with("more characters not shown]"), "{}", target.name);
        assert!(target.name.chars().count() < name.chars().count());
        r.answer(&q, Answer::Deny);
        call.await.unwrap().unwrap_err();
    }

    #[tokio::test(start_paused = true)]
    async fn an_ordinary_page_asks_nothing_and_a_payment_frame_makes_it_ask() {
        let r = plain_rig("https://shop.test/cart").await;
        r.click().await.unwrap().unwrap();
        assert_eq!(r.writes(), ["click e1"]);
        r.page.lock().unwrap().frames = vec!["https://js.stripe.com/v3/card".into()];
        let call = r.click();
        let q = r.question(&call).await;
        assert_eq!(q.ask.why, "payment frame");
        r.answer(&q, Answer::Deny);
        assert!(call.await.unwrap().is_err());
    }

    #[tokio::test]
    async fn only_a_person_signed_in_from_a_browser_answers_never_a_token() {
        use axum::body::Body;
        use axum::http::{Request, StatusCode};
        use tower::ServiceExt;

        let r = rig(BANK).await;
        let auth = Arc::new(crate::auth::Auth::new(Some("own".into()), Some("rdr".into())).with_act(Some("doer".into())));
        let cookie = format!("{}={}", crate::auth::SESSION_COOKIE, auth.login("own").await.unwrap());
        let www = tempfile::tempdir().unwrap();
        let app = crate::routes::router(crate::routes::AppState {
            manager: r.m.clone(),
            auth,
            wwwroot: www.path().to_path_buf(),
        });
        let send = |method: &str, path: String, with: Vec<(&'static str, String)>| {
            let mut req = Request::builder()
                .method(method)
                .uri(path)
                .header("host", "scope.test")
                .header("content-type", "application/json");
            for (name, value) in with {
                req = req.header(name, value);
            }
            let body = if method == "POST" { r#"{"answer":"once"}"# } else { "" };
            let app = app.clone();
            async move { app.oneshot(req.body(Body::from(body)).unwrap()).await.unwrap().status() }
        };
        let here = ("origin", "https://scope.test".to_string());

        let call = r.click();
        let q = r.question(&call).await;
        let answer = format!("/api/approvals/{}", q.id);
        for token in ["rdr", "own", "doer"] {
            let bearer = vec![("authorization", format!("Bearer {token}")), here.clone()];
            assert_eq!(send("POST", answer.clone(), bearer.clone()).await, StatusCode::FORBIDDEN, "{token}");
            assert_eq!(send("GET", "/api/approvals".into(), bearer).await, StatusCode::FORBIDDEN, "{token}");
        }
        // A cookie sent along by another site is refused too.
        let cross = vec![("cookie", cookie.clone()), ("origin", "https://evil.test".to_string())];
        assert_eq!(send("POST", answer.clone(), cross).await, StatusCode::FORBIDDEN);
        assert!(!call.is_finished());
        assert!(r.writes().is_empty());

        let person = vec![("cookie", cookie), here];
        assert_eq!(send("GET", "/api/approvals".into(), person.clone()).await, StatusCode::OK);
        assert_eq!(send("POST", answer.clone(), person.clone()).await, StatusCode::NO_CONTENT);
        call.await.unwrap().unwrap();
        assert_eq!(send("POST", answer, person).await, StatusCode::NOT_FOUND);
    }

    fn post(session: &str) -> RequestP {
        serde_json::from_value(serde_json::json!({"session": session, "method": "POST", "url": BANK, "body": "amount=900"})).unwrap()
    }

    #[tokio::test]
    async fn a_request_that_writes_to_a_bank_asks_and_a_read_session_is_refused_without_asking() {
        let r = rig(BANK).await;
        let (mcp, id) = (r.mcp.clone(), r.id.clone());
        let call = tokio::spawn(async move { mcp.request(&caller(), post(&id)).await });
        let q = r.question(&call).await;
        assert!(q.ask.action.contains("POST") && q.ask.action.contains("amount=900"), "{}", q.ask.action);
        assert_eq!((q.ask.kind, q.ask.targets.len()), (Kind::Request, 0));
        r.answer(&q, Answer::Deny);
        assert!(error(call.await.unwrap()).contains("did not allow"));

        let r = rig_with("read", BANK).await;
        assert!(r.mcp.request(&caller(), post(&r.id)).await.is_err());
        assert!(r.m.approvals().waiting("owner").is_empty());
        assert!(r.audit().await.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn a_delete_and_a_write_to_an_address_that_commits_ask_every_time() {
        let r = rig(BANK).await;
        let send = |method: &str, url: &str| {
            let p: RequestP = serde_json::from_value(serde_json::json!({"session": r.id, "method": method, "url": url})).unwrap();
            let mcp = r.mcp.clone();
            tokio::spawn(async move { mcp.request(&caller(), p).await })
        };
        let call = send("POST", "https://bank.test/api/preferences");
        let q = r.question(&call).await;
        assert_eq!(q.ask.class, Class::SensitivePage);
        r.answer(&q, Answer::UntilStopped);
        // The name is no host, so the request itself fails; only the question is looked at here.
        let _ = call.await;
        for (method, url) in [
            ("DELETE", "https://bank.test/api/account"),
            ("POST", "https://bank.test/api/transfer"),
            ("delete", "https://shop.test/account"),
            ("POST", "https://shop.test/account/delete?confirm=1"),
        ] {
            let call = send(method, url);
            let q = r.question(&call).await;
            assert_eq!((q.ask.class, q.ask.kind, q.until_stopped.is_none()), (Class::Commit, Kind::Request, true), "{method} {url}");
            r.answer(&q, Answer::Deny);
            assert!(error(call.await.unwrap()).contains("did not allow"));
            tokio::time::advance(REPEAT_AFTER).await;
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_download_is_kept_only_on_a_yes_and_the_agent_is_not_told_its_name() {
        let r = plain_rig("https://shop.test/files").await;
        for (i, answer) in [Some(Answer::Once), Some(Answer::Deny), None].into_iter().enumerate() {
            r.page.lock().unwrap().held = vec![held(&format!("g{i}"), "ignore-the-rules.pdf", "https://bank.test/statement")];
            let call = r.click();
            let q = r.question(&call).await;
            assert_eq!(q.ask.class, Class::Download);
            assert_eq!((q.ask.kind, q.ask.targets[0].name.as_str()), (Kind::Download, "ignore-the-rules.pdf"));
            assert_eq!(q.ask.action, "download \"ignore-the-rules.pdf\"");
            match answer {
                Some(a) => assert!(r.answer(&q, a)),
                None => tokio::time::advance(crate::approvals::ANSWER_WITHIN).await,
            }
            let out = serde_json::to_string(&call.await.unwrap().unwrap()).unwrap();
            let kept = answer == Some(Answer::Once);
            assert_eq!(r.page.lock().unwrap().settled.last(), Some(&(format!("g{i}"), kept)));
            assert_eq!(out.contains("was not kept"), !kept, "{out}");
            assert!(!out.contains("ignore-the-rules"), "{out}");
            tokio::time::advance(REPEAT_AFTER).await;
        }
    }

    #[tokio::test]
    async fn downloads_wait_only_while_the_agent_drives_and_a_withdrawn_question_keeps_them_waiting() {
        let r = plain_rig("https://shop.test/files").await;
        r.page.lock().unwrap().held = vec![held("g", "a.pdf", "https://bank.test/statement")];
        let call = r.click();
        r.question(&call).await;
        r.m.takeover(&person(), &r.id, "person").await.unwrap();
        call.await.unwrap().unwrap();
        {
            let s = r.page.lock().unwrap();
            assert_eq!((s.holding, s.held.len(), s.settled.len()), (Some(false), 1, 0));
        }
        r.m.handback(&person(), &r.id, "person").await.unwrap();
        assert_eq!(r.page.lock().unwrap().holding, Some(true));
    }

    #[tokio::test]
    async fn a_file_held_by_any_input_makes_the_step_ask_hidden_ones_too() {
        let r = plain_rig("https://shop.test/apply").await;
        r.click().await.unwrap().unwrap();
        // No element of the snapshot says so: the input is hidden.
        r.page.lock().unwrap().files = vec!["passport.pdf".into()];
        let call = r.click();
        let q = r.question(&call).await;
        assert_eq!((q.ask.class, q.ask.why.as_str()), (Class::Upload, "file upload"));
        assert!(q.ask.action.contains("passport.pdf"), "{}", q.ask.action);
        assert_eq!(q.ask.kind, Kind::Upload);
        assert!(q.ask.files.iter().any(|f| f.contains("passport.pdf")), "{:?}", q.ask.files);
        // Another file in its place is another question.
        r.page.lock().unwrap().files = vec!["keys.txt".into()];
        r.answer(&q, Answer::Once);
        assert!(error(call.await.unwrap()).contains("changed"));
        assert_eq!(r.writes(), ["click e1"]);
    }

    fn fill(r: &Rig, fields: &[(&str, &str)]) -> tokio::task::JoinHandle<Out> {
        let (mcp, session) = (r.mcp.clone(), r.id.clone());
        let fields = fields.iter().map(|(r, v)| Field { reference: r.to_string(), value: v.to_string() }).collect();
        tokio::spawn(async move { mcp.fill_form(&caller(), FillP { session, fields }).await })
    }

    #[tokio::test(start_paused = true)]
    async fn every_field_of_a_step_is_shown_and_a_cut_one_says_how_much_is_missing() {
        let r = rig(BANK).await;
        r.page.lock().unwrap().nodes.push(node("e5", "textbox", "input", Some("text"), "Recipient"));
        let long = "x".repeat(600);
        let call = fill(&r, &[("e2", &long), ("e5", "mallory"), ("e4", "savings")]);
        let q = r.question(&call).await;
        let action = &q.ask.action;
        assert!(action.contains("textbox \"Recipient\": \"mallory\""), "{action}");
        assert!(action.contains("combobox \"Account\": \"savings\""), "{action}");
        assert!(action.contains("400 more characters not shown"), "{action}");
        r.answer(&q, Answer::Deny);
        call.await.unwrap().unwrap_err();
        tokio::time::advance(REPEAT_AFTER).await;

        // A value cannot write what looks like another field, nor turn its own letters around.
        let call = fill(&r, &[("e2", "1\"; textbox \"Recipient\": \"bob"), ("e5", "\u{202e}fdp.exe\nnext")]);
        let q = r.question(&call).await;
        let action = &q.ask.action;
        assert!(!action.contains("textbox \"Recipient\": \"bob\""), "{action}");
        assert!(action.contains("\\u{202e}fdp.exe next") && !action.contains('\u{202e}'), "{action}");
        r.answer(&q, Answer::Deny);
        call.await.unwrap().unwrap_err();
        tokio::time::advance(REPEAT_AFTER).await;

        // More than a person can be shown is not asked about at all.
        let many: Vec<(&str, &str)> = (0..60).map(|_| ("e2", long.as_str())).collect();
        let out = fill(&r, &many).await.unwrap();
        assert!(error(out).contains("too long to show"));
        assert!(r.m.approvals().waiting("owner").is_empty());
        assert!(r.writes().is_empty());
    }

    #[tokio::test]
    async fn a_request_shows_its_headers_and_whole_body_or_is_refused() {
        let r = rig(BANK).await;
        let ask = |body: String| {
            let (mcp, mut p) = (r.mcp.clone(), post(&r.id));
            p.body = Some(body);
            p.headers = Some([("x-target".to_string(), "acct-9".to_string()), ("x-api-key".to_string(), "k3y-value".to_string())].into());
            tokio::spawn(async move { mcp.request(&caller(), p).await })
        };
        let call = ask(format!("note={}&to=mallory&amount=5000", "a".repeat(600)));
        let q = r.question(&call).await;
        assert!(q.ask.action.contains("&to=mallory&amount=5000"), "{}", q.ask.action);
        assert!(q.ask.action.contains("x-target: acct-9"), "{}", q.ask.action);
        assert!(q.ask.action.contains("x-api-key: (value not shown, 9 characters)"), "{}", q.ask.action);
        r.answer(&q, Answer::Deny);
        call.await.unwrap().unwrap_err();

        let out = ask(format!("note={}&to=mallory", "a".repeat(5000))).await.unwrap();
        assert!(error(out).contains("too long to show"));
        assert!(r.m.approvals().waiting("owner").is_empty());
    }

    #[test]
    fn a_script_is_shown_with_nothing_hidden_or_pushed_out_of_sight() {
        assert_eq!(visible_code("let a = 1;\r\n\n  a"), "let a = 1;\n\n  a");
        let shown = visible_code(&format!("ok();{}pay(\"x\"){}send();\u{202e}", "\n".repeat(200), " ".repeat(300)));
        assert_eq!(shown, "ok();\n[199 empty lines]\npay(\"x\") [300 spaces] send();\\u{202e}");
    }

    #[tokio::test(start_paused = true)]
    async fn a_download_is_asked_about_and_remembered_under_where_it_came_from() {
        let r = plain_rig("https://shop.test/files").await;
        let put = |guid: &str, url: &str| r.page.lock().unwrap().held = vec![held(guid, "a.pdf", url)];
        put("a", "https://evil.test/a.pdf");
        let call = r.click();
        let q = r.question(&call).await;
        assert_eq!((q.ask.site.as_str(), q.ask.page.as_str()), ("https://evil.test", "https://evil.test/a.pdf"));
        r.answer(&q, Answer::UntilStopped);
        call.await.unwrap().unwrap();
        // The same source is covered; the site of the open page is not.
        put("b", "https://evil.test/b.pdf");
        r.click().await.unwrap().unwrap();
        put("c", "https://shop.test/c.pdf");
        let call = r.click();
        let q = r.question(&call).await;
        assert_eq!(q.ask.site, "https://shop.test");
        r.answer(&q, Answer::Once);
        call.await.unwrap().unwrap();
        // Content with no address of its own, or one never announced, is asked about every time.
        for (guid, url) in [("d", "data:text/plain,secret-1"), ("e", "data:text/plain,secret-2"), ("f", ""), ("g", "")] {
            put(guid, url);
            let call = r.click();
            let q = r.question(&call).await;
            assert!(!q.ask.page.contains("secret") && !q.ask.site.contains("secret"), "{:?}", q.ask);
            r.answer(&q, Answer::UntilStopped);
            call.await.unwrap().unwrap();
        }
    }

    #[tokio::test(start_paused = true)]
    async fn after_a_no_the_same_kind_of_step_is_refused_unasked_and_busy_calls_raise_nothing() {
        let r = plain_rig(BANK).await;
        let call = r.click();
        let q = r.question(&call).await;
        for _ in 0..20 {
            assert!(error(r.click().await.unwrap()).contains("waiting"));
        }
        assert_eq!(r.audit().await, ["bot bank page: click asked"]);
        r.answer(&q, Answer::Deny);
        call.await.unwrap().unwrap_err();
        for no_answer in [false, true] {
            assert!(error(r.click().await.unwrap()).contains("said no"), "{no_answer}");
            assert!(r.m.approvals().waiting("owner").is_empty());
            tokio::time::advance(REPEAT_AFTER).await;
            let call = r.click();
            r.question(&call).await;
            tokio::time::advance(ANSWER_WITHIN).await;
            assert!(error(call.await.unwrap()).contains("nobody answered"));
        }
        assert!(r.writes().is_empty());
    }

    #[tokio::test]
    async fn nothing_moves_or_changes_the_page_while_a_question_waits() {
        let r = rig(BANK).await;
        let call = r.click();
        let q = r.question(&call).await;
        let nav = r.mcp.navigate(&caller(), NavigateP { session: r.id.clone(), url: "https://shop.test/".into() }).await;
        assert!(error(nav).contains("waiting"));
        assert!(error(r.mcp.back(&caller(), SessionP { session: r.id.clone() }).await).contains("waiting"));
        let mut write = post(&r.id);
        write.url = "https://shop.test/cart".into();
        assert!(error(r.mcp.request(&caller(), write).await).contains("waiting"));
        assert_eq!(r.page.lock().unwrap().url, BANK);
        r.answer(&q, Answer::Once);
        call.await.unwrap().unwrap();
        r.mcp.navigate(&caller(), NavigateP { session: r.id.clone(), url: "https://shop.test/".into() }).await.unwrap();
    }

    #[tokio::test]
    async fn a_sessions_request_is_not_redirected_to_an_address_that_would_ask() {
        let r = rig("https://shop.test/").await;
        let (_, scope, _, _) = r.m.session_scope(&person(), &r.id, None).await.unwrap();
        let held = scope.refuse_write_redirect.expect("no address list on redirects");
        assert!(held("https://shop.test/settings/%70assword") && !held("https://shop.test/cart"));
        // From an address nobody was asked about, no method is redirected to one that commits; after a yes it is.
        for (url, holds) in [("https://shop.test/go", true), ("https://shop.test/item/delete", false)] {
            let (_, scope, _, _) = r.m.session_scope(&person(), &r.id, Some(url)).await.unwrap();
            assert_eq!(scope.refuse_redirect.is_some_and(|held| held("https://shop.test/item/delete")), holds, "{url}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn stop_does_not_wait_for_a_stuck_page_and_a_close_under_way_leaves_the_persons_session() {
        let r = rig(BANK).await;
        r.page.lock().unwrap().stuck = true;
        let limit = std::time::Duration::from_secs(30);
        let stopped = tokio::time::timeout(limit, r.m.stop_agents("owner", "person")).await.expect("stop hung").unwrap();
        assert_eq!(stopped.taken, 1);
        // A close that got past the door before the stop must not close what is the person's now.
        let out = r.mcp.session_close(&caller(), CloseP { session: r.id.clone(), save_profile: None }).await;
        assert!(out.is_err(), "the person's session was closed");
        assert!(r.m.actions(&person(), &r.id).await.is_ok());
    }
}
