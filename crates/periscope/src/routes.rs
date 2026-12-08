//! REST + live WebSocket (contract). The router is built from `AppState` so tests drive it directly.
use std::path::PathBuf;
use std::sync::Arc;

use axum::extract::ws::rejection::WebSocketUpgradeRejection;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, Request, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Extension, Json, Router};
use serde::Deserialize;
use serde_json::json;
use tower_http::services::{ServeDir, ServeFile};

use crate::auth::{agent_name, Auth, AuthError, Tier};
use crate::driver_seam::InputEvent;
use crate::manager::{Manager, ManagerError, OpenRequest};
use crate::registry::{Driver, Engine};
use crate::safety::Policy;
use crate::util;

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
            ManagerError::Profile(_) => StatusCode::INTERNAL_SERVER_ERROR,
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
    actor: String,
}

impl Caller {
    fn owner(&self) -> Res<()> {
        if self.tier == Tier::Owner {
            Ok(())
        } else {
            Err(ApiError(StatusCode::FORBIDDEN, "this needs the owner token".into()))
        }
    }
}

async fn require_auth(State(st): State<AppState>, mut req: Request, next: Next) -> Result<Response, ApiError> {
    let authz = req.headers().get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).map(String::from);
    let name = req.headers().get("x-periscope-agent").and_then(|v| v.to_str().ok()).map(String::from);
    let tier = st.auth.authenticate(authz.as_deref())?;
    let actor = agent_name(name.as_deref());
    req.extensions_mut().insert(Caller { tier, actor });
    Ok(next.run(req).await)
}

pub fn router(st: AppState) -> Router {
    let api = Router::new()
        .route("/stats", get(stats))
        .route("/engines", get(engines))
        .route("/sessions", get(list_sessions).post(open_session))
        .route("/sessions/{id}", get(get_session).delete(close_session))
        .route("/sessions/{id}/takeover", post(takeover))
        .route("/sessions/{id}/handback", post(handback))
        .route("/sessions/{id}/actions", get(actions))
        .route("/sessions/{id}/snapshot", get(snapshot))
        .route("/sessions/{id}/screenshot", get(screenshot))
        .route("/sessions/{id}/live", get(live))
        .route("/profiles", get(list_profiles))
        .route("/profiles/{name}", delete(delete_profile))
        .route("/profiles/{name}/save-from/{id}", post(save_profile))
        .layer(middleware::from_fn_with_state(st.clone(), require_auth));
    let index = st.wwwroot.join("index.html");
    let statics = ServeDir::new(&st.wwwroot).fallback(ServeFile::new(index));
    Router::new().route("/healthz", get(|| async { "ok" })).nest("/api", api).fallback_service(statics).with_state(st.clone()).merge(crate::mcp::router(st.manager.clone(), st.auth.clone()))
}

async fn stats() -> Json<serde_json::Value> {
    Json(json!({"rssMb": util::self_rss_bytes().map(|b| b / (1024 * 1024))}))
}

async fn engines(State(st): State<AppState>) -> Json<serde_json::Value> {
    Json(json!(st.manager.engines().await))
}

async fn list_sessions(State(st): State<AppState>, Extension(c): Extension<Caller>) -> Json<serde_json::Value> {
    Json(json!(st.manager.list(c.tier).await))
}

async fn get_session(State(st): State<AppState>, Extension(c): Extension<Caller>, Path(id): Path<String>) -> Res<Json<serde_json::Value>> {
    Ok(Json(json!(st.manager.get(c.tier, &id).await?)))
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

async fn open_session(State(st): State<AppState>, Extension(c): Extension<Caller>, Json(b): Json<OpenBody>) -> Res<(StatusCode, Json<serde_json::Value>)> {
    c.tier.may_open(b.policy, b.profile.is_some())?;
    let driver = match b.driver.as_str() {
        "agent" => Driver::Agent,
        "human" => Driver::Human,
        o => return Err(ApiError(StatusCode::BAD_REQUEST, format!("driver must be agent or human, not {o}"))),
    };
    if b.engine != "auto" && Engine::parse(&b.engine).is_none() {
        return Err(ApiError(StatusCode::BAD_REQUEST, format!("unknown engine {}", b.engine)));
    }
    let v = st.manager.open(OpenRequest { engine: b.engine, profile: b.profile, purpose: b.purpose, policy: b.policy, driver, actor: c.actor, net: Default::default(), owner_tier: c.tier }).await?;
    Ok((StatusCode::CREATED, Json(json!(v))))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CloseQuery {
    save_profile: Option<String>,
}

async fn close_session(State(st): State<AppState>, Extension(c): Extension<Caller>, Path(id): Path<String>, Query(q): Query<CloseQuery>) -> Res<StatusCode> {
    if q.save_profile.is_some() {
        c.owner()?;
    }
    st.manager.close(c.tier, &id, q.save_profile.as_deref(), &c.actor).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn takeover(State(st): State<AppState>, Extension(c): Extension<Caller>, Path(id): Path<String>) -> Res<Json<serde_json::Value>> {
    c.owner()?;
    Ok(Json(json!(st.manager.takeover(&id, &c.actor).await?)))
}

async fn handback(State(st): State<AppState>, Extension(c): Extension<Caller>, Path(id): Path<String>) -> Res<Json<serde_json::Value>> {
    c.owner()?;
    Ok(Json(json!(st.manager.handback(&id, &c.actor).await?.0)))
}

async fn actions(State(st): State<AppState>, Extension(c): Extension<Caller>, Path(id): Path<String>) -> Res<Json<serde_json::Value>> {
    Ok(Json(json!(st.manager.actions(c.tier, &id).await?)))
}

#[derive(Deserialize)]
struct SnapshotQuery {
    #[serde(rename = "ref")]
    reference: Option<String>,
    depth: Option<u32>,
}

/// The page tree, whole or only the subtree under `ref` (to `depth` levels). Never a diff.
async fn snapshot(State(st): State<AppState>, Extension(c): Extension<Caller>, Path(id): Path<String>, Query(q): Query<SnapshotQuery>) -> Res<Json<serde_json::Value>> {
    let page = st.manager.page(c.tier, &id).await?;
    let url = page.url().await.map_err(|e| ApiError(StatusCode::BAD_GATEWAY, e.to_string()))?;
    if st.manager.is_blocked(&id, &url).await? {
        return Err(ApiError(StatusCode::FORBIDDEN, "the page is withheld from the agent".into()));
    }
    let snap = page.snapshot().await.map_err(|e| ApiError(StatusCode::BAD_GATEWAY, e.to_string()))?;
    let (snap, text) = match q.reference.as_deref() {
        None => {
            let t = page.snapshot_text().await.map_err(|e| ApiError(StatusCode::BAD_GATEWAY, e.to_string()))?;
            (snap, t)
        }
        Some(r) => {
            let sub = snap.subtree(r, q.depth).ok_or_else(|| ApiError(StatusCode::NOT_FOUND, format!("unknown ref {r}")))?;
            let t = sub.text();
            (sub, t)
        }
    };
    let (tokens, page_tokens) = st.manager.meter(&id, &url, text.len());
    Ok(Json(json!({"url": url, "title": snap.title, "nodes": snap.node_count(), "text": text, "tokens": tokens, "pageTokens": page_tokens})))
}

async fn screenshot(State(st): State<AppState>, Extension(c): Extension<Caller>, Path(id): Path<String>) -> Res<impl IntoResponse> {
    c.owner()?;
    let page = st.manager.page(c.tier, &id).await?;
    let url = page.url().await.map_err(|e| ApiError(StatusCode::BAD_GATEWAY, e.to_string()))?;
    if st.manager.is_blocked(&id, &url).await? {
        return Err(ApiError(StatusCode::FORBIDDEN, "the page is withheld from the agent".into()));
    }
    let png = st.manager.screenshot(c.tier, &id).await?;
    Ok(([(header::CONTENT_TYPE, "image/png")], png))
}

async fn list_profiles(State(st): State<AppState>, Extension(c): Extension<Caller>) -> Res<Json<serde_json::Value>> {
    c.owner()?;
    Ok(Json(json!(st.manager.list_profiles()?)))
}

async fn delete_profile(State(st): State<AppState>, Extension(c): Extension<Caller>, Path(name): Path<String>) -> Res<StatusCode> {
    c.owner()?;
    st.manager.delete_profile(&name)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn save_profile(State(st): State<AppState>, Extension(c): Extension<Caller>, Path((name, id)): Path<(String, String)>) -> Res<StatusCode> {
    c.owner()?;
    st.manager.save_profile(&name, &id, &c.actor).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn live(State(st): State<AppState>, Extension(c): Extension<Caller>, Path(id): Path<String>, ws: Result<WebSocketUpgrade, WebSocketUpgradeRejection>, _h: HeaderMap) -> Res<Response> {
    // Owner check first: a malformed upgrade must not let an Agent tell "not an upgrade" from "not allowed".
    c.owner()?;
    st.manager.get(c.tier, &id).await?;
    let ws = ws.map_err(|e| ApiError(StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(ws.on_upgrade(move |sock| live_socket(st, c, id, sock)))
}

/// Frames and events out; input in, honoured only while the person drives.
async fn live_socket(st: AppState, c: Caller, id: String, mut sock: WebSocket) {
    let Ok((mut events, _guard, page, hello)) = st.manager.subscribe(c.tier, &id).await else { return };
    if sock.send(Message::Text(hello.to_string().into())).await.is_err() {
        return;
    }
    let mut frames = true;
    loop {
        tokio::select! {
            frame = page.next_frame(), if frames => match frame {
                Ok(Some(jpeg)) => {
                    if sock.send(Message::Binary(jpeg.into())).await.is_err() { return; }
                }
                _ => frames = false,
            },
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
                    let reply = match serde_json::from_str::<InputEvent>(&t) {
                        Ok(ev) => st.manager.input(&id, &ev).await.err().map(|e| e.to_string()),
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
