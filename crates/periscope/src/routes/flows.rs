//! The owner's side of flows: list and edit them, record a session and run one with a button. All of it needs
//! the owner tier; writing a flow and running one need a person signed in from a browser, since an agent may
//! hold a token and never a sign-in. A run here is the person's own: it opens a session for them.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use axum::extract::{Path, State};
use axum::http::{StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use periscope_driver::{Node, Snapshot};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{ApiError, AppState, Caller, Res, in_browser};
use crate::driver_seam::{PageDriver, guarded_click, guarded_select, guarded_type};
use crate::flow::replay::{Facts, Limits, Report, Stopped, Surface, Unseen, facts_of, replay};
use crate::flow::store::StoreError;
use crate::flow::{By, Flow, Method, tidy};
use crate::manager::{Manager, OpenRequest, Who};
use crate::mcp::goto_question;
use crate::netpolicy::NetPolicy;
use crate::registry::Driver;
use crate::safety::{Policy, Write, check_write, mask_sensitive};

// derive: a list the owner scrolls; older runs are in each session's trail.
const KEPT_RUNS: usize = 50;
const STOPPED_ALL: &str =
    "the person stopped all agents, which ends this run; start it again if you still want it";

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Run {
    flow: String,
    session: String,
    #[serde(skip)]
    person: String,
    /// `running`, `waiting` (for the person), `done` or `stopped`.
    status: &'static str,
    step: usize,
    of: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
}

#[derive(Clone, Default)]
struct Runs(Arc<Mutex<VecDeque<Run>>>);

impl Runs {
    fn add(&self, run: Run) {
        let mut runs = self.0.lock().unwrap_or_else(|e| e.into_inner());
        runs.push_front(run);
        runs.truncate(KEPT_RUNS);
    }

    fn change(&self, session: &str, f: impl FnOnce(&mut Run)) {
        let mut runs = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(run) = runs.iter_mut().find(|r| r.session == session) {
            f(run);
        }
    }

    fn of(&self, person: &str) -> Vec<Run> {
        let runs = self.0.lock().unwrap_or_else(|e| e.into_inner());
        runs.iter()
            .filter(|r| r.person == person)
            .cloned()
            .collect()
    }
}

/// The session as its owner uses it in a run they started.
struct OwnerSurface {
    m: Arc<Manager>,
    runs: Runs,
    who: Who,
    actor: String,
    session: String,
    flow: String,
    /// The session's take-overs when the run began.
    takeovers: u64,
}

impl OwnerSurface {
    async fn page(&self) -> Result<(Arc<dyn PageDriver>, Policy), String> {
        self.m
            .owner_page(&self.who, &self.session)
            .await
            .map_err(|e| e.to_string())
    }
}

#[async_trait]
impl Surface for OwnerSurface {
    async fn look(&self) -> Result<Snapshot, Unseen> {
        let (page, _) = self.page().await.map_err(Unseen::Failed)?;
        let snap = page
            .snapshot()
            .await
            .map_err(|e| Unseen::Failed(e.to_string()))?;
        Ok(tidy(mask_sensitive(snap)))
    }

    async fn taken_over(&self) -> bool {
        self.m.takeovers(&self.session).await != self.takeovers
    }

    async fn facts(&self) -> Result<Facts, String> {
        facts_of(&*self.page().await?.0).await
    }

    async fn allow_goto(&self, url: &str) -> Result<(), String> {
        let ask = goto_question(url)?
            .ok_or("the address could not be shown to you, so it was not opened")?;
        let why = ask.why.clone();
        self.m.notify_question(&self.session, &why).await;
        self.runs.change(&self.session, |r| r.status = "waiting");
        let verdict = self
            .m
            .approvals()
            .ask(&self.who.person, &self.session, ask)
            .await;
        self.runs.change(&self.session, |r| r.status = "running");
        let _ = self
            .m
            .record(
                &self.session,
                &self.actor,
                "approval",
                &format!("{why}: navigate"),
                verdict.outcome(),
            )
            .await;
        match verdict.allowed() {
            true => Ok(()),
            false => Err(format!("{why}: it was not allowed, so it was not opened")),
        }
    }

    async fn goto(&self, url: &str) -> Result<(), String> {
        let (page, _) = self.page().await?;
        self.m
            .guard_navigate(url)
            .await
            .map_err(|e| format!("navigation refused: {e}"))?;
        if let Err(e) = page.goto(url).await {
            let blocked = self.m.blocked_note(&self.session).await.ok().flatten();
            return Err(blocked.map_or(e.to_string(), |b| format!("{e}\n{b}")));
        }
        if let Ok(Some(_)) = self.m.check_break(&self.session, &self.actor).await {
            self.m.snapshots.lock().await.remove(&self.session);
        }
        Ok(())
    }

    async fn back(&self) -> Result<(), String> {
        let (page, _) = self.page().await?;
        page.back().await.map_err(|e| e.to_string())
    }

    async fn click(&self, on: &Node) -> Result<(), String> {
        let (page, policy) = self.page().await?;
        guarded_click(&*page, policy, on)
            .await
            .map_err(|e| e.to_string())
    }

    async fn fill(&self, on: &Node, text: &str) -> Result<(), String> {
        let (page, policy) = self.page().await?;
        guarded_type(&*page, policy, on, text)
            .await
            .map_err(|e| e.to_string())
    }

    async fn select(&self, on: &Node, value: &str) -> Result<(), String> {
        let (page, policy) = self.page().await?;
        guarded_select(&*page, policy, on, value)
            .await
            .map_err(|e| e.to_string())
    }

    async fn press_enter(&self, on: &Node) -> Result<(), String> {
        let (page, policy) = self.page().await?;
        check_write(policy, Write::Type, on).map_err(|r| r.0)?;
        let reference = on.reference.as_deref().ok_or("the element has no ref")?;
        page.submit(reference, &on.seal)
            .await
            .map_err(|e| e.to_string())
    }

    async fn person(&self, reason: &str, done_url: Option<&str>) -> Result<(), String> {
        self.runs.change(&self.session, |r| r.status = "waiting");
        let back = self
            .m
            .flow_handoff(&self.who, &self.session, reason, done_url, &self.actor)
            .await;
        self.runs.change(&self.session, |r| r.status = "running");
        back
    }

    async fn note(&self, step: usize, of: usize, method: Method, outcome: &str) {
        self.runs.change(&self.session, |r| r.step = step);
        let summary = format!("{} step {step}/{of} {}", self.flow, method.name());
        let _ = self
            .m
            .record(&self.session, &self.actor, "flow", &summary, outcome)
            .await;
    }
}

fn stored(e: StoreError) -> ApiError {
    let code = match e {
        StoreError::NotFound => StatusCode::NOT_FOUND,
        StoreError::Taken => StatusCode::CONFLICT,
        StoreError::Invalid(_) => StatusCode::BAD_REQUEST,
        StoreError::Io(_) => StatusCode::INTERNAL_SERVER_ERROR,
    };
    ApiError(code, e.to_string())
}

async fn list(
    State(st): State<AppState>,
    Extension(c): Extension<Caller>,
) -> Res<Json<serde_json::Value>> {
    c.owner()?;
    let flows = st.manager.flows(&c.person).list().map_err(stored)?;
    Ok(Json(json!(flows)))
}

async fn show(
    State(st): State<AppState>,
    Extension(c): Extension<Caller>,
    Path(name): Path<String>,
) -> Res<impl IntoResponse> {
    c.owner()?;
    let text = st.manager.flows(&c.person).text(&name).map_err(stored)?;
    // The file holds text taken from web pages; it is never to be rendered.
    Ok(([(header::CONTENT_TYPE, "text/plain; charset=utf-8")], text))
}

async fn put_flow(
    State(st): State<AppState>,
    Extension(c): Extension<Caller>,
    Path(name): Path<String>,
    body: String,
) -> Res<StatusCode> {
    in_browser(&c)?;
    st.manager
        .flows(&c.person)
        .put(&name, &body)
        .map_err(stored)?;
    st.manager.record_admin(&c.person, "flow_edit", &name);
    Ok(StatusCode::NO_CONTENT)
}

async fn delete_flow(
    State(st): State<AppState>,
    Extension(c): Extension<Caller>,
    Path(name): Path<String>,
) -> Res<StatusCode> {
    c.owner()?;
    st.manager.flows(&c.person).delete(&name).map_err(stored)?;
    st.manager.record_admin(&c.person, "flow_delete", &name);
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct RecordBody {
    /// `start`, `stop` or `discard`.
    action: String,
    name: Option<String>,
}

async fn record(
    State(st): State<AppState>,
    Extension(c): Extension<Caller>,
    Path(id): Path<String>,
    Json(b): Json<RecordBody>,
) -> Res<Json<serde_json::Value>> {
    c.owner()?;
    let m = &st.manager;
    let out = match b.action.as_str() {
        "start" => {
            let name = b
                .name
                .ok_or_else(|| ApiError(StatusCode::BAD_REQUEST, "start needs a name".into()))?;
            m.start_recording(&c.who(), &id, &name, By::Person, &c.actor)
                .await?;
            json!(m.recording(&c.who(), &id).await?)
        }
        "stop" | "discard" => {
            let save = b.action == "stop";
            json!(
                m.stop_recording(&c.who(), &id, By::Person, &c.actor, save)
                    .await?
            )
        }
        _ => {
            return Err(ApiError(
                StatusCode::BAD_REQUEST,
                "action must be start, stop or discard".into(),
            ));
        }
    };
    Ok(Json(out))
}

async fn recording(
    State(st): State<AppState>,
    Extension(c): Extension<Caller>,
    Path(id): Path<String>,
) -> Res<Json<serde_json::Value>> {
    c.owner()?;
    Ok(Json(json!(st.manager.recording(&c.who(), &id).await?)))
}

#[derive(Deserialize, Default)]
struct RunBody {
    #[serde(default)]
    params: BTreeMap<String, String>,
}

async fn run_flow(
    State(st): State<AppState>,
    Extension(c): Extension<Caller>,
    Extension(runs): Extension<Runs>,
    Path(name): Path<String>,
    Json(b): Json<RunBody>,
) -> Res<(StatusCode, Json<serde_json::Value>)> {
    in_browser(&c)?;
    let flow: Flow = st.manager.flows(&c.person).load(&name).map_err(stored)?;
    let bad = |e: String| ApiError(StatusCode::BAD_REQUEST, e);
    // Watched from before the session opens, so no stop falls between the two.
    let mut latch = st.manager.stops().watch(&c.person);
    let stops = latch.borrow_and_update().stops;
    // Before a session is opened, so a missing value costs nothing.
    flow.bind(&b.params).map_err(bad)?;
    let net = NetPolicy::new(&flow.head.allow, &flow.head.deny).map_err(bad)?;
    let view = st
        .manager
        .open_persons_run(OpenRequest {
            engine: "auto".into(),
            profile: None,
            purpose: format!("flow {name}"),
            policy: Policy::Act,
            driver: Driver::Agent,
            actor: c.actor.clone(),
            net,
            person: c.person.clone(),
            owner_tier: c.tier,
        })
        .await?;
    runs.add(Run {
        flow: name.clone(),
        session: view.id.clone(),
        person: c.person.clone(),
        status: "running",
        step: 0,
        of: flow.steps.len(),
        reason: None,
    });
    let surface = OwnerSurface {
        m: st.manager.clone(),
        runs: runs.clone(),
        who: c.who(),
        actor: c.actor.clone(),
        session: view.id.clone(),
        flow: name,
        takeovers: st.manager.takeovers(&view.id).await,
    };
    tokio::spawn(async move {
        // Stop all drops the run, whatever it waits for: a later release or hand-back finds nothing to resume.
        let end = tokio::select! {
            biased;
            _ = latch.wait_for(|l| l.stops != stops) => None,
            end = replay(&flow, &b.params, &surface, Limits::default()) => Some(end),
        };
        runs.change(&surface.session, |r| match end {
            Some(end) => finish(r, end),
            None => {
                r.status = "stopped";
                r.reason = Some(STOPPED_ALL.into());
            }
        });
    });
    Ok((StatusCode::ACCEPTED, Json(json!({"session": view.id}))))
}

fn finish(run: &mut Run, end: Result<Report, Stopped>) {
    match end {
        Ok(report) => {
            run.status = "done";
            run.step = report.steps;
        }
        Err(stopped) => {
            run.status = "stopped";
            run.step = stopped.step;
            run.reason = Some(stopped.reason);
        }
    }
}

async fn list_runs(
    Extension(c): Extension<Caller>,
    Extension(runs): Extension<Runs>,
) -> Res<Json<serde_json::Value>> {
    c.owner()?;
    Ok(Json(json!(runs.of(&c.person))))
}

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/flows", get(list))
        .route("/flows/{name}", get(show).put(put_flow).delete(delete_flow))
        .route("/flows/{name}/run", post(run_flow))
        .route("/flow-runs", get(list_runs))
        .route("/sessions/{id}/record", get(recording).post(record))
        .layer(Extension(Runs::default()))
}
