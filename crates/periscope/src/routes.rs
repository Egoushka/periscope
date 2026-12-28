//! REST + live WebSocket (contract). The router is built from `AppState` so tests drive it directly.

mod flows;

use std::path::PathBuf;
use std::sync::Arc;

use axum::extract::ws::rejection::WebSocketUpgradeRejection;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{MatchedPath, Path, Query, Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Extension, Json, Router};
use futures_util::StreamExt;
use serde::Deserialize;
use serde_json::{Value, json};
use tower_http::services::{ServeDir, ServeFile};

use crate::approvals::{Answer, Question};
use crate::auth::{Auth, AuthError, Role, Tier, Via, agent_name};
use crate::devices::DeviceSignin;
use crate::driver_seam::InputEvent;
use crate::manager::{Manager, ManagerError, OpenRequest, Stopped, Who};
use crate::mcp::{Read, ReadError, read_checked};
use crate::people::TokenError;
use crate::registry::{Driver, Engine};
use crate::safety::{Policy, redact_url};
use crate::util;

mod device_routes;

#[derive(Clone)]
pub struct AppState {
    pub manager: Arc<Manager>,
    pub auth: Arc<Auth>,
    pub wwwroot: PathBuf,
}

pub struct ApiError(StatusCode, String);

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(json!({"error": self.1}))).into_response()
    }
}

impl From<ManagerError> for ApiError {
    fn from(e: ManagerError) -> Self {
        let code = match &e {
            ManagerError::NotFound => StatusCode::NOT_FOUND,
            ManagerError::Invalid(_) => StatusCode::BAD_REQUEST,
            ManagerError::Conflict(_) | ManagerError::NotDriving => StatusCode::CONFLICT,
            ManagerError::Capacity(_) => StatusCode::SERVICE_UNAVAILABLE,
            ManagerError::Driver(_) => StatusCode::BAD_GATEWAY,
            ManagerError::Profile(_) | ManagerError::Storage(_) => StatusCode::INTERNAL_SERVER_ERROR,
            ManagerError::Request(_) => StatusCode::BAD_REQUEST,
        };
        ApiError(code, e.to_string())
    }
}

impl From<AuthError> for ApiError {
    fn from(e: AuthError) -> Self {
        let code = match e {
            AuthError::Unauthorized => StatusCode::UNAUTHORIZED,
            AuthError::Forbidden(_) => StatusCode::FORBIDDEN,
        };
        ApiError(code, e.to_string())
    }
}

type Res<T> = Result<T, ApiError>;

#[derive(Clone)]
struct Caller {
    tier: Tier,
    person: String,
    role: Role,
    /// Signed in from a browser (cookie or proxy), not a bearer token.
    ambient: bool,
    actor: String,
    /// The paired device that signed in, when one did.
    device: Option<DeviceSignin>,
}

impl Caller {
    /// A device stands for its person, so it sees that person's sessions as they do. What it may call at all is
    /// decided in `require_auth`.
    fn who(&self) -> Who {
        let tier = match self.tier {
            Tier::Device => Tier::Owner,
            t => t,
        };
        Who::new(self.person.clone(), tier)
    }

    /// Watching, taking over and handing back: the owner or a paired device of theirs.
    fn drives(&self) -> Res<()> {
        match self.tier {
            Tier::Device => Ok(()),
            _ => self.owner(),
        }
    }

    fn owner(&self) -> Res<()> {
        if self.tier == Tier::Owner {
            Ok(())
        } else {
            Err(ApiError(
                StatusCode::FORBIDDEN,
                "this needs the owner token".into(),
            ))
        }
    }
}

async fn require_auth(
    State(st): State<AppState>,
    mut req: Request,
    next: Next,
) -> Result<Response, ApiError> {
    let name = req
        .headers()
        .get("x-periscope-agent")
        .and_then(|v| v.to_str().ok())
        .map(String::from);
    let p = st.auth.authenticate_request(req.headers())?;
    if p.tier == Tier::Device && !device_may(&req) {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "a device watches and drives tabs only".into(),
        ));
    }
    if p.via == Via::Ambient && needs_origin(&req) && !st.auth.origin_ok(req.headers()) {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "cross-site request refused".into(),
        ));
    }
    // The token of an agent that acts is for `/mcp`, where every step passes the approval rules.
    if p.tier == Tier::Act {
        return Err(ApiError(StatusCode::FORBIDDEN, "this token is for /mcp only".into()));
    }
    // Agent tokens are shut out while the person has the agents stopped. The owner token stays for the person's own
    // app; `/mcp` refuses it there, and no session opens for an agent.
    let mut latch = (p.via == Via::Bearer && p.tier == Tier::Agent).then(|| st.manager.stops().watch(&p.person));
    let at_start = latch.as_mut().map(|l| *l.borrow_and_update());
    let stopped = || ApiError(StatusCode::LOCKED, crate::stop::REFUSAL.into());
    if at_start.is_some_and(|l| l.since.is_some()) {
        return Err(stopped());
    }
    let actor = agent_name(name.as_deref());
    req.extensions_mut().insert(Caller {
        tier: p.tier,
        person: p.person,
        role: p.role,
        ambient: p.via == Via::Ambient,
        actor,
        device: p.device,
    });
    let res = next.run(req).await;
    // A call that was under way when the person pressed stop gives the agent nothing.
    if latch.is_some_and(|l| Some(l.borrow().stops) != at_start.map(|a| a.stops)) {
        return Err(stopped());
    }
    Ok(res)
}

/// Everything a device may call. A route is closed to it until it is named here.
fn device_may(req: &Request) -> bool {
    let Some(path) = req.extensions().get::<MatchedPath>() else {
        return false;
    };
    let path = path.as_str();
    let path = path.strip_prefix("/api").unwrap_or(path);
    matches!(
        (req.method().as_str(), path),
        ("GET", "/me")
            | ("GET", "/sessions")
            | ("GET", "/sessions/{id}/live")
            | ("POST", "/sessions/{id}/takeover")
            | ("POST", "/sessions/{id}/handback")
    )
}

/// Everything that is not a plain read, and every WebSocket upgrade.
fn needs_origin(req: &Request) -> bool {
    !matches!(
        *req.method(),
        axum::http::Method::GET | axum::http::Method::HEAD | axum::http::Method::OPTIONS
    ) || req.headers().contains_key(header::UPGRADE)
}

#[derive(Deserialize)]
struct LoginBody {
    token: String,
}

fn secure_request(h: &HeaderMap) -> bool {
    h.get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| {
            v.split(',')
                .next()
                .is_some_and(|p| p.trim().eq_ignore_ascii_case("https"))
        })
}

fn session_cookie(value: &str, max_age: u64, secure: bool) -> String {
    format!(
        "{}={value}; HttpOnly; SameSite=Strict; Path=/; Max-Age={max_age}{}",
        crate::auth::SESSION_COOKIE,
        if secure { "; Secure" } else { "" }
    )
}

async fn login(
    State(st): State<AppState>,
    headers: HeaderMap,
    Json(b): Json<LoginBody>,
) -> Res<Response> {
    let Some(id) = st.auth.login(&b.token).await else {
        return Err(AuthError::Unauthorized.into());
    };
    let cookie = session_cookie(
        &id,
        st.auth.login_life().as_secs(),
        secure_request(&headers),
    );
    Ok((
        [(header::SET_COOKIE, cookie)],
        Json(json!({"tier": "owner"})),
    )
        .into_response())
}

async fn logout(State(st): State<AppState>, headers: HeaderMap) -> Res<Response> {
    // A cookie holder must prove same-origin, like any other state change.
    if st.auth.session_valid(&headers) && !st.auth.origin_ok(&headers) {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "cross-site request refused".into(),
        ));
    }
    st.auth.logout(&headers);
    Ok((
        [(
            header::SET_COOKIE,
            session_cookie("", 0, secure_request(&headers)),
        )],
        StatusCode::NO_CONTENT,
    )
        .into_response())
}

/// The person's side of `approvals`. A token is what an agent holds, so only a browser sign-in sees or answers.
fn in_browser(c: &Caller) -> Res<()> {
    if c.ambient && c.tier == Tier::Owner {
        Ok(())
    } else {
        Err(ApiError(
            StatusCode::FORBIDDEN,
            "this is done in the web UI, not with a token".into(),
        ))
    }
}

async fn stop_state(State(st): State<AppState>, Extension(c): Extension<Caller>) -> Res<Json<Value>> {
    in_browser(&c)?;
    let since = st.manager.stops().since(&c.person);
    Ok(Json(json!({"stopped": since.is_some(), "since": since})))
}

async fn stop_agents(State(st): State<AppState>, Extension(c): Extension<Caller>) -> Res<Json<Stopped>> {
    in_browser(&c)?;
    Ok(Json(st.manager.stop_agents(&c.person, &c.actor).await?))
}

async fn release_agents(State(st): State<AppState>, Extension(c): Extension<Caller>) -> Res<Json<Value>> {
    in_browser(&c)?;
    st.manager.release_agents(&c.person)?;
    Ok(Json(json!({"stopped": false, "since": null})))
}

async fn list_approvals(
    State(st): State<AppState>,
    Extension(c): Extension<Caller>,
) -> Res<Json<Vec<Question>>> {
    in_browser(&c)?;
    Ok(Json(st.manager.approvals().waiting(&c.person)))
}

#[derive(Deserialize)]
struct AnswerBody {
    answer: Answer,
}

async fn answer_approval(
    State(st): State<AppState>,
    Extension(c): Extension<Caller>,
    Path(id): Path<String>,
    Json(b): Json<AnswerBody>,
) -> Res<StatusCode> {
    in_browser(&c)?;
    if st.manager.approvals().answer(&c.person, &id, b.answer) {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError(
            StatusCode::NOT_FOUND,
            "no such question; it may have run out of time".into(),
        ))
    }
}

async fn me(Extension(c): Extension<Caller>) -> Json<serde_json::Value> {
    let tier = match c.tier {
        Tier::Owner => "owner",
        // An act token is turned away before any route; it is an agent's.
        Tier::Act | Tier::Agent => "agent",
        Tier::Device => "device",
    };
    Json(json!({"tier": tier, "person": c.person, "role": c.role.as_str()}))
}

fn browser_only(c: &Caller) -> Res<()> {
    if c.ambient {
        Ok(())
    } else {
        Err(ApiError(
            StatusCode::FORBIDDEN,
            "tokens are managed from a browser sign-in, not with a token".into(),
        ))
    }
}

#[derive(Deserialize)]
struct TokenBody {
    name: String,
}

fn token_error(e: TokenError) -> ApiError {
    match e {
        TokenError::Invalid(m) => ApiError(StatusCode::BAD_REQUEST, m),
        TokenError::Exists => ApiError(StatusCode::CONFLICT, e.to_string()),
        TokenError::Storage(_) => ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

async fn create_token(
    State(st): State<AppState>,
    Extension(c): Extension<Caller>,
    Json(b): Json<TokenBody>,
) -> Res<(StatusCode, Json<serde_json::Value>)> {
    browser_only(&c)?;
    let token = st
        .auth
        .tokens()
        .create(&c.person, &b.name)
        .map_err(token_error)?;
    Ok((
        StatusCode::CREATED,
        Json(json!({"name": b.name, "token": token})),
    ))
}

async fn list_tokens(
    State(st): State<AppState>,
    Extension(c): Extension<Caller>,
) -> Res<Json<serde_json::Value>> {
    browser_only(&c)?;
    Ok(Json(json!(st.auth.tokens().list(&c.person))))
}

async fn delete_token(
    State(st): State<AppState>,
    Extension(c): Extension<Caller>,
    Path(name): Path<String>,
) -> Res<StatusCode> {
    browser_only(&c)?;
    if st
        .auth
        .tokens()
        .revoke(&c.person, &name)
        .map_err(token_error)?
    {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError(StatusCode::NOT_FOUND, "no such token".into()))
    }
}

fn admin_only(c: &Caller) -> Res<()> {
    if c.ambient && c.role == Role::Admin && c.tier == Tier::Owner {
        Ok(())
    } else {
        Err(ApiError(StatusCode::NOT_FOUND, "not found".into()))
    }
}

/// Counts per person, never ids, URLs or content. Anyone but an admin signed in from a browser gets NotFound.
async fn admin_people(
    State(st): State<AppState>,
    Extension(c): Extension<Caller>,
) -> Res<Json<serde_json::Value>> {
    admin_only(&c)?;
    let sessions = st.manager.session_counts().await;
    let tokens = st.auth.tokens().counts();
    let off = st.auth.tokens().disabled_people();
    let mut people: Vec<&String> = sessions
        .keys()
        .chain(tokens.keys())
        .chain(off.iter())
        .collect();
    people.sort();
    people.dedup();
    Ok(Json(json!(people.into_iter().map(|p| json!({"person": p, "sessions": sessions.get(p).copied().unwrap_or(0), "tokens": tokens.get(p).copied().unwrap_or(0), "disabled": off.contains(p)})).collect::<Vec<_>>())))
}

/// A person an admin may act on: valid, and already known here by a session, a token or a switch.
async fn known_person(st: &AppState, person: &str) -> Res<()> {
    let known = crate::people::valid_person(person)
        && (st.auth.tokens().counts().contains_key(person)
            || st.auth.tokens().is_disabled(person)
            || st.manager.session_counts().await.contains_key(person));
    if known {
        Ok(())
    } else {
        Err(ApiError(StatusCode::NOT_FOUND, "no such person".into()))
    }
}

/// The built-in owner and the caller cannot be switched off or on from here.
fn not_self_or_owner(c: &Caller, person: &str) -> Res<()> {
    if person == crate::people::BUILT_IN || person == c.person {
        Err(ApiError(
            StatusCode::CONFLICT,
            "this person cannot be changed from here".into(),
        ))
    } else {
        Ok(())
    }
}

async fn disable_person(
    State(st): State<AppState>,
    Extension(c): Extension<Caller>,
    Path(person): Path<String>,
) -> Res<StatusCode> {
    admin_only(&c)?;
    not_self_or_owner(&c, &person)?;
    known_person(&st, &person).await?;
    // Refuse first, then end what is open: nothing new can start in between.
    let stored = st.auth.disable_person(&person);
    st.manager.close_person(&person).await;
    st.manager.record_admin(&c.person, "disable", &person);
    stored.map_err(token_error)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn enable_person(
    State(st): State<AppState>,
    Extension(c): Extension<Caller>,
    Path(person): Path<String>,
) -> Res<StatusCode> {
    admin_only(&c)?;
    not_self_or_owner(&c, &person)?;
    known_person(&st, &person).await?;
    st.auth.enable_person(&person).map_err(token_error)?;
    st.manager.allow_person(&person);
    st.manager.record_admin(&c.person, "enable", &person);
    Ok(StatusCode::NO_CONTENT)
}

async fn revoke_person_tokens(
    State(st): State<AppState>,
    Extension(c): Extension<Caller>,
    Path(person): Path<String>,
) -> Res<StatusCode> {
    admin_only(&c)?;
    known_person(&st, &person).await?;
    st.auth.tokens().revoke_all(&person).map_err(token_error)?;
    st.manager.record_admin(&c.person, "revoke_tokens", &person);
    Ok(StatusCode::NO_CONTENT)
}

pub fn router(st: AppState) -> Router {
    let api = Router::new()
        .route("/me", get(me))
        .route("/stop", get(stop_state).post(stop_agents).delete(release_agents))
        .route("/approvals", get(list_approvals))
        .route("/approvals/{id}", post(answer_approval))
        .route("/tokens", get(list_tokens).post(create_token))
        .route("/tokens/{name}", delete(delete_token))
        .route("/admin/people", get(admin_people))
        .route("/admin/people/{person}/disable", post(disable_person))
        .route("/admin/people/{person}/enable", post(enable_person))
        .route(
            "/admin/people/{person}/tokens",
            delete(revoke_person_tokens),
        )
        .route("/stats", get(stats))
        .route("/engines", get(engines))
        .route("/sessions", get(list_sessions).post(open_session))
        .route("/sessions/{id}", get(get_session).delete(close_session))
        .route("/sessions/{id}/takeover", post(takeover))
        .route("/sessions/{id}/handback", post(handback))
        .route("/sessions/{id}/actions", get(actions))
        .route("/sessions/{id}/snapshot", get(snapshot))
        .route("/sessions/{id}/screenshot", get(screenshot))
        .route("/sessions/{id}/downloads", get(downloads))
        .route("/sessions/{id}/downloads/{file}", get(download))
        .route("/sessions/{id}/live", get(live))
        .route("/profiles", get(list_profiles))
        .route("/profiles/{name}", delete(delete_profile))
        .route("/profiles/{name}/save-from/{id}", post(save_profile))
        .merge(device_routes::person())
        .merge(flows::routes())
        .layer(middleware::from_fn_with_state(st.clone(), require_auth));
    let index = st.wwwroot.join("index.html");
    let statics = ServeDir::new(&st.wwwroot).fallback(ServeFile::new(index));
    Router::new()
        .route("/healthz", get(|| async { "ok" }))
        .nest(
            "/api",
            api.merge(
                Router::new()
                    .route("/login", post(login))
                    .route("/logout", post(logout))
                    .merge(device_routes::device()),
            ),
        )
        .fallback_service(statics)
        .with_state(st.clone())
        .merge(crate::mcp::router(st.manager.clone(), st.auth.clone()))
        .layer(middleware::from_fn(security_headers))
}

/// Every response: no framing, no caching, no cross-origin reads, scripts from this origin only.
/// The UI shows the owner's signed-in pages, so a copy in a browser cache or a frame on another site is a leak.
async fn security_headers(req: Request, next: Next) -> Response {
    let mut res = next.run(req).await;
    let h = res.headers_mut();
    for (name, value) in [
        (
            "content-security-policy",
            "default-src 'self'; img-src 'self' data: blob:; style-src 'self' 'unsafe-inline'; connect-src 'self'; object-src 'none'; base-uri 'self'; form-action 'self'; frame-ancestors 'none'",
        ),
        ("x-frame-options", "DENY"),
        ("x-content-type-options", "nosniff"),
        ("referrer-policy", "no-referrer"),
        ("cache-control", "no-store"),
        (
            "strict-transport-security",
            "max-age=63072000; includeSubDomains",
        ),
        (
            "permissions-policy",
            "camera=(), microphone=(), geolocation=(), payment=(), usb=(), clipboard-read=()",
        ),
        ("cross-origin-opener-policy", "same-origin"),
        ("cross-origin-resource-policy", "same-origin"),
    ] {
        h.insert(
            header::HeaderName::from_static(name),
            header::HeaderValue::from_static(value),
        );
    }
    res
}

async fn stats() -> Json<serde_json::Value> {
    Json(json!({"rssMb": util::self_rss_bytes().map(|b| b / (1024 * 1024))}))
}

async fn engines(State(st): State<AppState>) -> Json<serde_json::Value> {
    Json(json!(st.manager.engines().await))
}

async fn list_sessions(
    State(st): State<AppState>,
    Extension(c): Extension<Caller>,
) -> Json<serde_json::Value> {
    Json(json!(st.manager.list(&c.who()).await))
}

async fn get_session(
    State(st): State<AppState>,
    Extension(c): Extension<Caller>,
    Path(id): Path<String>,
) -> Res<Json<serde_json::Value>> {
    Ok(Json(json!(st.manager.get(&c.who(), &id).await?)))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OpenBody {
    #[serde(default = "auto")]
    engine: String,
    profile: Option<String>,
    #[serde(default)]
    purpose: String,
    policy: Policy,
    #[serde(default = "agent")]
    driver: String,
}
fn auto() -> String {
    "auto".into()
}
fn agent() -> String {
    "agent".into()
}

async fn open_session(
    State(st): State<AppState>,
    Extension(c): Extension<Caller>,
    Json(b): Json<OpenBody>,
) -> Res<(StatusCode, Json<serde_json::Value>)> {
    c.tier.may_open(b.policy, b.profile.is_some())?;
    let driver = match b.driver.as_str() {
        "agent" => Driver::Agent,
        "human" => Driver::Human,
        o => {
            return Err(ApiError(
                StatusCode::BAD_REQUEST,
                format!("driver must be agent or human, not {o}"),
            ));
        }
    };
    if b.engine != "auto" && Engine::parse(&b.engine).is_none() {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            format!("unknown engine {}", b.engine),
        ));
    }
    let v = st
        .manager
        .open(OpenRequest {
            engine: b.engine,
            profile: b.profile,
            purpose: b.purpose,
            policy: b.policy,
            driver,
            actor: c.actor,
            net: Default::default(),
            person: c.person.clone(),
            owner_tier: c.tier,
        })
        .await?;
    Ok((StatusCode::CREATED, Json(json!(v))))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CloseQuery {
    save_profile: Option<String>,
}

async fn close_session(
    State(st): State<AppState>,
    Extension(c): Extension<Caller>,
    Path(id): Path<String>,
    Query(q): Query<CloseQuery>,
) -> Res<StatusCode> {
    if q.save_profile.is_some() {
        c.owner()?;
    }
    if c.tier == Tier::Owner {
        st.manager.close(&c.who(), &id, q.save_profile.as_deref(), &c.actor).await?;
    } else {
        st.manager.close_by_agent(&c.who(), &id, q.save_profile.as_deref(), &c.actor).await?;
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn takeover(
    State(st): State<AppState>,
    Extension(c): Extension<Caller>,
    Path(id): Path<String>,
) -> Res<Json<serde_json::Value>> {
    c.drives()?;
    Ok(Json(json!(
        st.manager.takeover(&c.who(), &id, &c.actor).await?
    )))
}

async fn handback(
    State(st): State<AppState>,
    Extension(c): Extension<Caller>,
    Path(id): Path<String>,
    body: axum::body::Bytes,
) -> Res<Json<serde_json::Value>> {
    c.drives()?;
    // The body is optional: `{"private": true}` keeps the pages the person acted on from the agent.
    let private = serde_json::from_slice::<serde_json::Value>(&body)
        .ok()
        .and_then(|v| v["private"].as_bool())
        .unwrap_or(false);
    Ok(Json(json!(
        st.manager
            .handback_as(&c.who(), &id, &c.actor, private)
            .await?
            .0
    )))
}

async fn actions(
    State(st): State<AppState>,
    Extension(c): Extension<Caller>,
    Path(id): Path<String>,
) -> Res<Json<serde_json::Value>> {
    Ok(Json(json!(st.manager.actions(&c.who(), &id).await?)))
}

#[derive(Deserialize)]
struct SnapshotQuery {
    #[serde(rename = "ref")]
    reference: Option<String>,
    depth: Option<u32>,
}

/// The page tree, whole or only the subtree under `ref` (to `depth` levels). Never a diff.
fn read_error(e: ReadError) -> ApiError {
    match e {
        ReadError::Manager(e) => e.into(),
        ReadError::Driver(e) => ApiError(StatusCode::BAD_GATEWAY, e),
        ReadError::Navigating => ApiError(StatusCode::CONFLICT, ReadError::Navigating.to_string()),
    }
}

async fn snapshot(
    State(st): State<AppState>,
    Extension(c): Extension<Caller>,
    Path(id): Path<String>,
    Query(q): Query<SnapshotQuery>,
) -> Res<Json<serde_json::Value>> {
    let page = st.manager.page(&c.who(), &id).await?;
    let want_text = q.reference.is_none();
    let read = read_checked(&st.manager, &c.who(), &id, &*page, || async {
        let snap = page.snapshot().await.map_err(|e| e.to_string())?;
        let t = if want_text {
            Some(page.snapshot_text().await.map_err(|e| e.to_string())?)
        } else {
            None
        };
        Ok((snap, t))
    })
    .await
    .map_err(read_error)?;
    let (url, (snap, whole)) = match read {
        Read::Withheld(_) => {
            return Err(ApiError(
                StatusCode::FORBIDDEN,
                "the page is withheld from the agent".into(),
            ));
        }
        Read::Content(url, v) => (url, v),
    };
    let (snap, text) = match q.reference.as_deref() {
        None => {
            let t = whole.unwrap_or_default();
            (snap, t)
        }
        Some(r) => {
            let sub = snap
                .subtree(r, q.depth)
                .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, format!("unknown ref {r}")))?;
            let t = sub.text();
            (sub, t)
        }
    };
    let (tokens, page_tokens) = st.manager.meter(&id, &url, text.len());
    Ok(Json(
        json!({"url": redact_url(&url), "title": snap.title, "nodes": snap.node_count(), "text": text, "tokens": tokens, "pageTokens": page_tokens}),
    ))
}

async fn screenshot(
    State(st): State<AppState>,
    Extension(c): Extension<Caller>,
    Path(id): Path<String>,
) -> Res<impl IntoResponse> {
    c.owner()?;
    let page = st.manager.page(&c.who(), &id).await?;
    let read = read_checked(&st.manager, &c.who(), &id, &*page, || async {
        st.manager
            .screenshot(&c.who(), &id)
            .await
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(read_error)?;
    let png = match read {
        Read::Withheld(_) => {
            return Err(ApiError(
                StatusCode::FORBIDDEN,
                "the page is withheld from the agent".into(),
            ));
        }
        Read::Content(_, png) => png,
    };
    Ok(([(header::CONTENT_TYPE, "image/png")], png))
}

/// Quarantined files are for the person alone: signed in from a browser. A bearer token is what agents hold, the
/// owner's included, so it is not enough.
fn person_only(c: &Caller) -> Res<()> {
    c.owner()?;
    if c.ambient {
        Ok(())
    } else {
        Err(ApiError(
            StatusCode::FORBIDDEN,
            "downloads are fetched by a person signed in from a browser".into(),
        ))
    }
}

async fn downloads(
    State(st): State<AppState>,
    Extension(c): Extension<Caller>,
    Path(id): Path<String>,
) -> Res<Json<serde_json::Value>> {
    person_only(&c)?;
    let page = st.manager.page(&c.who(), &id).await?;
    let files = page.downloads().await.map_err(download_error)?;
    Ok(Json(json!(files)))
}

fn download_error(e: periscope_driver::Error) -> ApiError {
    tracing::warn!("a quarantined file could not be read: {e}");
    ApiError(StatusCode::NOT_FOUND, "no such download".into())
}

/// The page chose the name: only characters that cannot end the header or name a path are kept.
fn plain_file_name(name: &str) -> String {
    let kept: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || ".-_ ".contains(c) {
                c
            } else {
                '_'
            }
        })
        .collect();
    match kept.trim_matches([' ', '.']) {
        "" => "download".into(),
        k => k.into(),
    }
}

/// Always an attachment of no particular type, so the browser saves it and never opens it on this origin.
async fn download(
    State(st): State<AppState>,
    Extension(c): Extension<Caller>,
    Path((id, file)): Path<(String, String)>,
) -> Res<impl IntoResponse> {
    person_only(&c)?;
    let page = st.manager.page(&c.who(), &id).await?;
    let files = page.downloads().await.map_err(download_error)?;
    let found = files.into_iter().find(|f| f.id == file).ok_or(ApiError(
        StatusCode::NOT_FOUND,
        "no such download".into(),
    ))?;
    let body = page
        .download_content(&found.id)
        .await
        .map_err(download_error)?;
    st.manager
        .record(
            &id,
            &c.actor,
            "download_fetch",
            &format!("{} bytes, sha256 {}", found.size, found.sha256),
            "ok",
        )
        .await?;
    Ok((
        [
            (
                header::CONTENT_TYPE,
                "application/octet-stream".to_string(),
            ),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{}\"", plain_file_name(&found.name)),
            ),
        ],
        axum::body::Body::from_stream(body),
    ))
}

async fn list_profiles(
    State(st): State<AppState>,
    Extension(c): Extension<Caller>,
) -> Res<Json<serde_json::Value>> {
    c.owner()?;
    Ok(Json(json!(st.manager.list_profiles(&c.who())?)))
}

async fn delete_profile(
    State(st): State<AppState>,
    Extension(c): Extension<Caller>,
    Path(name): Path<String>,
) -> Res<StatusCode> {
    c.owner()?;
    st.manager.delete_profile(&c.who(), &name)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn save_profile(
    State(st): State<AppState>,
    Extension(c): Extension<Caller>,
    Path((name, id)): Path<(String, String)>,
) -> Res<StatusCode> {
    c.owner()?;
    st.manager
        .save_profile(&c.who(), &name, &id, &c.actor)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn live(
    State(st): State<AppState>,
    Extension(c): Extension<Caller>,
    Path(id): Path<String>,
    ws: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
    h: HeaderMap,
) -> Res<Response> {
    // Owner check first: a malformed upgrade must not let an Agent tell "not an upgrade" from "not allowed".
    c.drives()?;
    st.manager.get(&c.who(), &id).await?;
    let ws = ws.map_err(|e| ApiError(StatusCode::BAD_REQUEST, e.to_string()))?;
    // Subscribe before reading the sign-in, so a logout in between is not missed.
    let ended = st.auth.signins_ended();
    let off = st.auth.people_disabled();
    let removed = st.auth.devices().removed();
    let signin = match &c.device {
        Some(d) => Some((Held::Device(d.device.clone()), d.until)),
        None => st
            .auth
            .cookie_signin(&h)
            .map(|(id, exp)| (Held::Cookie(id), tokio::time::Instant::from_std(exp))),
    };
    Ok(ws.on_upgrade(move |sock| live_socket(st, c, id, sock, signin, Gone { ended, off, removed })))
}

/// The sign-in a live socket stands on, when it is one that can end.
enum Held {
    Cookie(String),
    Device(String),
}

/// What tells a live socket that its caller is no longer signed in.
struct Gone {
    ended: tokio::sync::broadcast::Receiver<String>,
    off: tokio::sync::broadcast::Receiver<String>,
    removed: tokio::sync::broadcast::Receiver<String>,
}

/// How often the live socket asks a page where it is, and how long the page has to say it.
const ADDRESS_EVERY: std::time::Duration = std::time::Duration::from_millis(250);
const ADDRESS_WITHIN: std::time::Duration = std::time::Duration::from_secs(2);

/// Frames and events out; input in, honoured only while the person drives.
/// The page's address goes out when it changes, and as an empty one when the page does not say it: a window that shows
/// the picture must not name the page that was there before.
/// A sign-in that ends (logout, expiry, a removed device) closes its socket, and no input is delivered after.
async fn live_socket(
    st: AppState,
    c: Caller,
    id: String,
    mut sock: WebSocket,
    signin: Option<(Held, tokio::time::Instant)>,
    Gone {
        mut ended,
        mut off,
        mut removed,
    }: Gone,
) {
    let (held, expiry) = match signin {
        Some((held, until)) => (Some(held), Some(until)),
        None => (None, None),
    };
    let signed_out = || {
        let over = match &held {
            Some(Held::Cookie(id)) => !st.auth.signin_holds(id),
            Some(Held::Device(id)) => !st.auth.devices().is_paired(id),
            None => false,
        };
        over || st.auth.is_disabled(&c.person)
    };
    let expired = async move {
        match expiry {
            Some(t) => tokio::time::sleep_until(t).await,
            None => std::future::pending().await,
        }
    };
    tokio::pin!(expired);
    // The person may have been switched off, or the device removed, between the sign-in check and the subscriptions.
    if signed_out() {
        return;
    }
    let Ok((mut events, _guard, page, hello)) = st.manager.subscribe(&c.who(), &id).await else {
        return;
    };
    if sock
        .send(Message::Text(hello.to_string().into()))
        .await
        .is_err()
    {
        return;
    }
    let mut frames = page
        .frames()
        .unwrap_or_else(|_| futures_util::stream::empty().boxed())
        .chain(futures_util::stream::pending());
    let addresses = futures_util::stream::unfold((page.clone(), None), |(page, told)| async move {
        loop {
            if told.is_some() {
                tokio::time::sleep(ADDRESS_EVERY).await;
            }
            let url = tokio::time::timeout(ADDRESS_WITHIN, page.url()).await;
            let url = url.ok().and_then(Result::ok).unwrap_or_default();
            if told.as_ref() != Some(&url) {
                return Some((url.clone(), (page, Some(url))));
            }
        }
    });
    tokio::pin!(addresses);
    loop {
        tokio::select! {
            Some(url) = addresses.next() => {
                if sock.send(Message::Text(json!({"type": "url", "url": url}).to_string().into())).await.is_err() { return; }
            }
            _ = &mut expired => return,
            gone = ended.recv() => match gone {
                Ok(g) if matches!(&held, Some(Held::Cookie(id)) if *id == g) => return,
                Ok(_) => {}
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => if signed_out() { return; },
                Err(_) => return,
            },
            gone = removed.recv() => match gone {
                Ok(g) if matches!(&held, Some(Held::Device(id)) if *id == g) => return,
                Ok(_) => {}
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => if signed_out() { return; },
                Err(_) => return,
            },
            gone = off.recv() => match gone {
                Ok(p) if p != c.person => {}
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) if !st.auth.is_disabled(&c.person) => {}
                _ => return,
            },
            Some(jpeg) = frames.next() => {
                if sock.send(Message::Binary(jpeg.into())).await.is_err() { return; }
            }
            ev = events.recv() => match ev {
                Ok(v) => {
                    let closed = v["state"] == "closed";
                    if sock.send(Message::Text(v.to_string().into())).await.is_err() || closed { return; }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                Err(_) => return,
            },
            msg = sock.recv() => match msg {
                Some(Ok(Message::Text(t))) => {
                    if signed_out() { return; }
                    let reply = match serde_json::from_str::<InputEvent>(&t) {
                        Ok(ev) => st.manager.input(&c.who(), &id, &ev).await.err().map(|e| e.to_string()),
                        Err(e) => Some(format!("bad input: {e}")),
                    };
                    if let Some(r) = reply {
                        let _ = sock.send(Message::Text(json!({"type": "rejected", "reason": r}).to_string().into())).await;
                    }
                }
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => return,
                _ => {}
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tower::ServiceExt;

    /// Issue #25: the UI build must fit the policy, never the policy bend to the build. `ui/scripts/check-csp.mjs` reads the
    /// same string and checks the built HTML against it; this pins the scripts side so loosening it fails here.
    #[tokio::test]
    async fn csp_allows_scripts_from_this_origin_only() {
        let app = Router::new()
            .route("/", get(|| async { "ok" }))
            .layer(middleware::from_fn(security_headers));
        let res = app
            .oneshot(
                Request::builder()
                    .uri("/")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let csp = res
            .headers()
            .get("content-security-policy")
            .unwrap()
            .to_str()
            .unwrap()
            .to_owned();
        let directives: std::collections::HashMap<&str, Vec<&str>> = csp
            .split(';')
            .filter_map(|d| {
                let mut p = d.split_whitespace();
                p.next().map(|name| (name, p.collect()))
            })
            .collect();
        assert_eq!(directives["default-src"], ["'self'"], "{csp}");
        assert!(
            !directives.contains_key("script-src"),
            "script-src must fall back to default-src 'self': {csp}"
        );
        assert!(
            !directives.contains_key("script-src-elem")
                && !directives.contains_key("script-src-attr"),
            "{csp}"
        );
        for (name, sources) in &directives {
            if matches!(*name, "default-src" | "script-src") || name.starts_with("script-src-") {
                for s in sources {
                    assert!(
                        *s == "'self'",
                        "{name} may only allow 'self', found {s}: {csp}"
                    );
                }
            }
        }
        assert!(
            !csp.contains("unsafe-eval") && !csp.contains("nonce-") && !csp.contains("sha256-"),
            "{csp}"
        );
        // Inline styles stay allowed (Angular component styles); that is the only 'unsafe-inline'.
        let inline: Vec<_> = directives
            .iter()
            .filter(|(_, v)| v.contains(&"'unsafe-inline'"))
            .map(|(k, _)| *k)
            .collect();
        assert_eq!(inline, ["style-src"], "{csp}");
    }
}
