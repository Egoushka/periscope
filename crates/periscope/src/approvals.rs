//! Asking the person before a risky step. The agent's call waits here until the person answers in the web UI, and a
//! minute without an answer is a no. A question belongs to one person and one session; "allow until stopped" covers
//! later steps of the same class, site and reason in that session only. A no is wider: it holds for the person, class
//! and site in every session, so that a new session is not a way to ask again. Nothing here is reachable by the agent:
//! the answer comes in through a REST route that takes a browser sign-in and no token.
//!
//! The page-tool approvals in `webmcp.rs` were not reused: they are tied to page tool registrations, never block the
//! call and know neither deny nor a standing answer.

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use periscope_driver::ElementBox;
use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;
use tokio::time::Instant;

use crate::util;

/// derive: the owner's ask, "no answer in a minute is a no".
pub const ANSWER_WITHIN: Duration = Duration::from_secs(60);

/// derive: as long as a question waits, so an agent gets at most one question of a kind a minute after a no.
pub const REPEAT_AFTER: Duration = ANSWER_WITHIN;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Class {
    Upload,
    Download,
    Script,
    SensitivePage,
    /// A step that pays, sends or deletes, asked every time: one yes says nothing about the next.
    Commit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Answer {
    Deny,
    Once,
    UntilStopped,
}

/// What the agent is about to do, for the card's heading.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Click,
    Type,
    Select,
    /// A click, a choice or typing that would send the files chosen in the page.
    Upload,
    Download,
    Script,
    Request,
    Navigate,
}

/// An element or a file the step acts on. Both words come from the page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Target {
    pub role: String,
    pub name: String,
}

/// What is asked. `page` is already redacted; `action` holds the page's own words and is shown as such. `kind`,
/// `targets` and `files` say the same as `action` piece by piece, from the values that are acted on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Ask {
    pub class: Class,
    /// Origin of the page the step acts on.
    pub site: String,
    /// Why this step asks, such as "bank page" or "file upload".
    pub why: String,
    pub page: String,
    pub action: String,
    pub kind: Kind,
    pub targets: Vec<Target>,
    /// Names of the files the step would send.
    pub files: Vec<String>,
}

/// What "allow until stopped" would let through without another question.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Covers {
    pub class: Class,
    pub site: String,
    pub why: String,
    pub session: String,
    /// Later scripts, which the person is not shown.
    pub scripts: bool,
}

/// An [`Ask`] that is waiting for its answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Question {
    pub id: String,
    pub session: String,
    #[serde(flatten)]
    pub ask: Ask,
    /// Where the element the step acts on lies in the picture of the page, followed while the question waits. None
    /// for a step without one element, or when none of it shows. Display only: nothing is decided by it.
    pub target: Option<ElementBox>,
    /// Unix seconds after which the answer is no.
    pub deadline: u64,
    /// None when "until stopped" would cover nothing: the step has no site of its own, so it is asked every time.
    pub until_stopped: Option<Covers>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Once,
    UntilStopped,
    Denied,
    NoAnswer,
    /// The question stopped mattering before an answer: the person took over, the session closed, all were stopped.
    Withdrawn,
    /// Another question of this session, or of the same class and site, is already waiting; one at a time, so the
    /// person knows what they answer.
    Busy,
    /// The same kind of step was asked about less than [`REPEAT_AFTER`] ago and not allowed; nothing is asked.
    Refused,
}

impl Verdict {
    pub fn allowed(self) -> bool {
        matches!(self, Verdict::Once | Verdict::UntilStopped)
    }

    /// The words the audit trail holds.
    pub fn outcome(self) -> &'static str {
        match self {
            Verdict::Once => "allowed once",
            Verdict::UntilStopped => "allowed until stopped",
            Verdict::Denied => "denied",
            Verdict::NoAnswer => "no answer",
            Verdict::Withdrawn => "withdrawn",
            Verdict::Busy => "refused: a question is already waiting",
            Verdict::Refused => "refused: not allowed a moment ago",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Standing {
    person: String,
    session: String,
    class: Class,
    site: String,
    why: String,
}

/// What a no holds for.
type Refusal = (String, Class, String);

impl Standing {
    fn refusal(&self) -> Refusal {
        (self.person.clone(), self.class, self.site.clone())
    }

    fn of(person: &str, session: &str, ask: &Ask) -> Standing {
        Standing {
            person: person.into(),
            session: session.into(),
            class: ask.class,
            site: ask.site.clone(),
            why: ask.why.clone(),
        }
    }
}

struct Pending {
    person: String,
    question: Question,
    standing: Standing,
    answer: oneshot::Sender<Answer>,
}

#[derive(Default)]
struct State {
    pending: HashMap<String, Pending>,
    standing: HashSet<Standing>,
    /// When each person, class and site was last not allowed.
    denied: HashMap<Refusal, Instant>,
}

impl State {
    fn deny(&mut self, standing: &Standing) {
        self.denied.retain(|_, at| at.elapsed() < REPEAT_AFTER);
        self.denied.insert(standing.refusal(), Instant::now());
    }
}

#[derive(Default)]
pub struct Approvals {
    state: Mutex<State>,
}

/// Takes the question back when the waiting call ends for any reason, also when the client hung up. A question that
/// nobody answered or withdrew counts as a no, so hanging up is not a way to ask again at once.
struct Waiting<'a>(&'a Approvals, String);

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        let mut state = self.0.locked();
        if let Some(p) = state.pending.remove(&self.1) {
            state.deny(&p.standing);
        }
    }
}

/// A question the person can see now.
pub struct Raised<'a> {
    waiting: Waiting<'a>,
    answer: oneshot::Receiver<Answer>,
    until: Instant,
}

impl Raised<'_> {
    pub fn id(&self) -> &str {
        &self.waiting.1
    }

    pub async fn answer(self) -> Verdict {
        match tokio::time::timeout_at(self.until, self.answer).await {
            Ok(Ok(Answer::Once)) => Verdict::Once,
            Ok(Ok(Answer::UntilStopped)) => Verdict::UntilStopped,
            Ok(Ok(Answer::Deny)) => Verdict::Denied,
            // A dropped sender is a question that was withdrawn.
            Ok(Err(_)) => Verdict::Withdrawn,
            Err(_) => Verdict::NoAnswer,
        }
    }
}

impl Approvals {
    fn locked(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// True when the person already allowed this kind of step until stopped.
    pub fn allowed_until_stopped(&self, person: &str, session: &str, ask: &Ask) -> bool {
        self.locked()
            .standing
            .contains(&Standing::of(person, session, ask))
    }

    /// Puts the question in front of the person. The error says why nothing was asked.
    pub fn raise(&self, person: &str, session: &str, ask: Ask) -> Result<Raised<'_>, Verdict> {
        let standing = Standing::of(person, session, &ask);
        let (tx, rx) = oneshot::channel();
        let id = util::random_id(16);
        let mut state = self.locked();
        let refusal = standing.refusal();
        if state.pending.values().any(|p| p.question.session == session || p.standing.refusal() == refusal) {
            return Err(Verdict::Busy);
        }
        if state.denied.get(&refusal).is_some_and(|at| at.elapsed() < REPEAT_AFTER) {
            return Err(Verdict::Refused);
        }
        // A step with no site of its own can not be told from the next one, so it is asked every time.
        let until_stopped = (!ask.site.is_empty() && ask.class != Class::Commit).then(|| Covers {
            class: ask.class,
            site: ask.site.clone(),
            why: ask.why.clone(),
            session: session.into(),
            scripts: ask.class == Class::Script,
        });
        let question = Question {
            id: id.clone(),
            session: session.into(),
            ask,
            target: None,
            deadline: util::unix_now() + ANSWER_WITHIN.as_secs(),
            until_stopped,
        };
        state.pending.insert(
            id.clone(),
            Pending {
                person: person.into(),
                question,
                standing,
                answer: tx,
            },
        );
        drop(state);
        Ok(Raised { waiting: Waiting(self, id), answer: rx, until: Instant::now() + ANSWER_WITHIN })
    }

    /// Moves the mark on a waiting question's picture. Nothing else about the question changes.
    pub fn point_at(&self, id: &str, target: Option<ElementBox>) {
        if let Some(p) = self.locked().pending.get_mut(id) {
            p.question.target = target;
        }
    }

    /// Puts the question in front of the person and waits for the answer.
    pub async fn ask(&self, person: &str, session: &str, ask: Ask) -> Verdict {
        match self.raise(person, session, ask) {
            Ok(raised) => raised.answer().await,
            Err(v) => v,
        }
    }

    /// Whether a question of this session waits for its answer.
    pub fn waiting_for(&self, session: &str) -> bool {
        self.locked().pending.values().any(|p| p.question.session == session)
    }

    /// The person's answer. False when there is no such question for them any more.
    pub fn answer(&self, person: &str, id: &str, answer: Answer) -> bool {
        let pending = {
            let mut state = self.locked();
            if !state.pending.get(id).is_some_and(|p| p.person == person) {
                return false;
            }
            let pending = state.pending.remove(id);
            // Kept under the same lock as the question leaves, so a stop either takes both or comes after.
            if let Some(p) = &pending {
                match answer {
                    Answer::UntilStopped if p.question.until_stopped.is_some() => {
                        state.standing.insert(p.standing.clone());
                    }
                    Answer::Deny => state.deny(&p.standing),
                    _ => {}
                }
            }
            pending
        };
        pending.is_some_and(|p| p.answer.send(answer).is_ok())
    }

    pub fn waiting(&self, person: &str) -> Vec<Question> {
        let mut all: Vec<Question> = self
            .locked()
            .pending
            .values()
            .filter(|p| p.person == person)
            .map(|p| p.question.clone())
            .collect();
        all.sort_by(|a, b| (a.deadline, &a.id).cmp(&(b.deadline, &b.id)));
        all
    }

    /// Answers this session's waiting question with no.
    pub fn withdraw(&self, session: &str) {
        self.locked()
            .pending
            .retain(|_, p| p.question.session != session);
    }

    /// The person stopped their agents: no waiting question and no standing answer of theirs survives.
    pub fn stop(&self, person: &str) {
        let mut state = self.locked();
        state.pending.retain(|_, p| p.person != person);
        state.standing.retain(|s| s.person != person);
    }

    /// The session is gone: its standing answers end and its waiting question counts as not allowed.
    pub fn forget_session(&self, session: &str) {
        let mut state = self.locked();
        let waiting: Vec<Standing> =
            state.pending.values().filter(|p| p.question.session == session).map(|p| p.standing.clone()).collect();
        for standing in &waiting {
            state.deny(standing);
        }
        state.pending.retain(|_, p| p.question.session != session);
        state.standing.retain(|s| s.session != session);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    fn ask() -> Ask {
        Ask {
            class: Class::SensitivePage,
            site: "https://bank.example".into(),
            why: "bank page".into(),
            page: "https://bank.example/pay".into(),
            action: "click: button \"Send\"".into(),
            kind: Kind::Click,
            targets: vec![Target { role: "button".into(), name: "Send".into() }],
            files: Vec::new(),
        }
    }

    /// Starts a question and returns it once the person can see it.
    async fn asked(a: &Arc<Approvals>, session: &str) -> (tokio::task::JoinHandle<Verdict>, Question) {
        asked_for(a, session, ask()).await
    }

    async fn asked_for(a: &Arc<Approvals>, session: &str, what: Ask) -> (tokio::task::JoinHandle<Verdict>, Question) {
        let (waiter, name) = (a.clone(), session.to_string());
        let task = tokio::spawn(async move { waiter.ask("ann", &name, what).await });
        loop {
            if let Some(q) = a.waiting("ann").into_iter().find(|q| q.session == session) {
                return (task, q);
            }
            tokio::task::yield_now().await;
        }
    }

    #[tokio::test]
    async fn each_answer_reaches_the_call_that_asked() {
        for (answer, verdict) in [
            (Answer::Deny, Verdict::Denied),
            (Answer::Once, Verdict::Once),
            (Answer::UntilStopped, Verdict::UntilStopped),
        ] {
            let a = Arc::new(Approvals::default());
            let (task, q) = asked(&a, "s1").await;
            assert!(a.answer("ann", &q.id, answer));
            assert_eq!(task.await.unwrap(), verdict);
            assert!(!a.answer("ann", &q.id, Answer::Once), "one answer per question");
            assert_eq!(
                a.allowed_until_stopped("ann", "s1", &ask()),
                answer == Answer::UntilStopped
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_minute_without_an_answer_is_a_no_and_a_late_answer_counts_for_nothing() {
        let a = Arc::new(Approvals::default());
        let (task, q) = asked(&a, "s1").await;
        tokio::time::sleep(ANSWER_WITHIN - Duration::from_secs(1)).await;
        assert_eq!(a.waiting("ann").len(), 1);
        tokio::time::sleep(Duration::from_secs(2)).await;
        assert_eq!(task.await.unwrap(), Verdict::NoAnswer);
        assert!(!a.answer("ann", &q.id, Answer::UntilStopped));
        assert!(!a.allowed_until_stopped("ann", "s1", &ask()));
        assert!(a.waiting("ann").is_empty());
    }

    #[tokio::test]
    async fn another_person_can_neither_see_nor_answer_a_question() {
        let a = Arc::new(Approvals::default());
        let (task, q) = asked(&a, "s1").await;
        assert!(a.waiting("bob").is_empty());
        assert!(!a.answer("bob", &q.id, Answer::Once));
        assert!(a.answer("ann", &q.id, Answer::Deny));
        assert_eq!(task.await.unwrap(), Verdict::Denied);
    }

    #[tokio::test]
    async fn one_question_per_session_and_a_call_that_ends_takes_its_question_with_it() {
        let a = Arc::new(Approvals::default());
        let (task, q) = asked(&a, "s1").await;
        assert_eq!(a.ask("ann", "s1", ask()).await, Verdict::Busy);
        task.abort();
        let _ = task.await;
        assert!(a.waiting("ann").is_empty());
        assert!(!a.answer("ann", &q.id, Answer::Once));
    }

    #[tokio::test]
    async fn a_standing_answer_is_for_its_session_class_site_and_reason_only() {
        let a = Arc::new(Approvals::default());
        let (task, q) = asked(&a, "s1").await;
        a.answer("ann", &q.id, Answer::UntilStopped);
        task.await.unwrap();
        assert!(!a.allowed_until_stopped("ann", "s2", &ask()));
        assert!(!a.allowed_until_stopped("bob", "s1", &ask()));
        for other in [
            Ask { class: Class::Upload, ..ask() },
            Ask { site: "https://evil.example".into(), ..ask() },
            Ask { why: "payment frame".into(), ..ask() },
        ] {
            assert!(!a.allowed_until_stopped("ann", "s1", &other), "{other:?}");
        }
        let (task, _) = asked(&a, "s1").await;
        a.forget_session("s1");
        assert_eq!(task.await.unwrap(), Verdict::Withdrawn);
        assert!(!a.allowed_until_stopped("ann", "s1", &ask()));
    }

    #[tokio::test(start_paused = true)]
    async fn a_no_holds_for_the_person_class_and_site_in_every_session_until_the_minute_is_over() {
        // Every way a question ends without a yes.
        for ending in ["deny", "no answer", "hung up", "session closed"] {
            let a = Arc::new(Approvals::default());
            let (task, q) = asked(&a, "s1").await;
            match ending {
                "deny" => assert!(a.answer("ann", &q.id, Answer::Deny)),
                "no answer" => tokio::time::advance(ANSWER_WITHIN).await,
                "hung up" => task.abort(),
                _ => a.forget_session("s1"),
            }
            let _ = task.await;
            // The session that was told no is closed; a new one words the step its own way.
            a.forget_session("s1");
            let reworded = Ask { action: "click: button \"Now\"".into(), why: "payment page".into(), ..ask() };
            assert_eq!(a.ask("ann", "s2", reworded).await, Verdict::Refused, "{ending}");
            for other in [
                Ask { class: Class::Upload, ..ask() },
                Ask { site: "https://other.example".into(), ..ask() },
            ] {
                let (task, q) = asked_for(&a, "s2", other).await;
                assert!(a.answer("ann", &q.id, Answer::Once), "{ending}");
                assert_eq!(task.await.unwrap(), Verdict::Once);
            }
            assert!(!matches!(a.raise("bob", "s3", ask()), Err(_)), "another person is not held: {ending}");
            tokio::time::advance(REPEAT_AFTER).await;
            assert!(a.raise("ann", "s4", ask()).is_ok(), "{ending}");
        }
    }

    #[tokio::test]
    async fn sessions_can_not_queue_up_the_same_question() {
        let a = Arc::new(Approvals::default());
        let (task, q) = asked(&a, "s1").await;
        assert_eq!(a.ask("ann", "s2", ask()).await, Verdict::Busy);
        assert_eq!(a.waiting("ann").len(), 1);
        a.answer("ann", &q.id, Answer::Deny);
        task.await.unwrap();
        assert_eq!(a.ask("ann", "s2", ask()).await, Verdict::Refused);
    }

    #[tokio::test]
    async fn until_stopped_says_what_it_would_cover() {
        let a = Arc::new(Approvals::default());
        let script = Ask { class: Class::Script, why: "run a script".into(), kind: Kind::Script, ..ask() };
        for (what, scripts) in [(ask(), false), (script, true)] {
            let (task, q) = asked_for(&a, "s1", what.clone()).await;
            let covers = Covers { class: what.class, site: what.site, why: what.why, session: "s1".into(), scripts };
            assert_eq!(q.until_stopped, Some(covers));
            a.answer("ann", &q.id, Answer::Once);
            task.await.unwrap();
        }
        let (task, q) = asked_for(&a, "s1", Ask { site: String::new(), ..ask() }).await;
        assert_eq!(q.until_stopped, None);
        a.answer("ann", &q.id, Answer::UntilStopped);
        task.await.unwrap();
        assert!(!a.allowed_until_stopped("ann", "s1", &Ask { site: String::new(), ..ask() }));
    }

    #[test]
    fn the_shape_a_screen_reads_and_the_three_answers_it_sends() {
        let covers = Covers {
            class: Class::SensitivePage,
            site: ask().site,
            why: ask().why,
            session: "s1".into(),
            scripts: false,
        };
        // derive: any time will do; the test reads the words and the session.
        let q = Question { id: "q1".into(), session: "s1".into(), ask: ask(), target: None, deadline: 90, until_stopped: Some(covers) };
        assert_eq!(
            serde_json::to_value(&q).unwrap(),
            serde_json::json!({
                "id": "q1",
                "session": "s1",
                "class": "sensitive_page",
                "site": "https://bank.example",
                "why": "bank page",
                "page": "https://bank.example/pay",
                "action": "click: button \"Send\"",
                "kind": "click",
                "targets": [{ "role": "button", "name": "Send" }],
                "files": [],
                "target": null,
                "deadline": 90,
                "untilStopped": {
                    "class": "sensitive_page",
                    "site": "https://bank.example",
                    "why": "bank page",
                    "session": "s1",
                    "scripts": false
                }
            })
        );
        let kinds = [Kind::Click, Kind::Type, Kind::Select, Kind::Upload, Kind::Download, Kind::Script, Kind::Request];
        assert_eq!(
            serde_json::to_string(&kinds).unwrap(),
            r#"["click","type","select","upload","download","script","request"]"#
        );
        for (sent, answer) in [("deny", Answer::Deny), ("once", Answer::Once), ("until_stopped", Answer::UntilStopped)] {
            assert_eq!(serde_json::from_value::<Answer>(serde_json::json!(sent)).unwrap(), answer);
        }
        let classes = [Class::Upload, Class::Download, Class::Script, Class::SensitivePage];
        assert_eq!(serde_json::to_string(&classes).unwrap(), r#"["upload","download","script","sensitive_page"]"#);
    }

    #[tokio::test]
    async fn a_stop_ends_the_persons_questions_and_standing_answers_and_nobody_elses() {
        let a = Arc::new(Approvals::default());
        for session in ["s1", "s2"] {
            let (task, q) = asked(&a, session).await;
            assert!(a.answer("ann", &q.id, Answer::UntilStopped));
            task.await.unwrap();
        }
        let (waiting, q) = asked(&a, "s3").await;
        a.stop("bob");
        assert!(a.allowed_until_stopped("ann", "s1", &ask()) && !a.waiting("ann").is_empty());
        a.stop("ann");
        assert_eq!(waiting.await.unwrap(), Verdict::Withdrawn);
        assert!(!a.answer("ann", &q.id, Answer::Once));
        assert!(!a.allowed_until_stopped("ann", "s1", &ask()) && !a.allowed_until_stopped("ann", "s2", &ask()));
    }
}
