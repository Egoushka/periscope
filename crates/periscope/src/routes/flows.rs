//! The owner's side of flows: list and edit them, and record a session. All of it needs the owner token.

use axum::extract::{Path, State};
use axum::http::{StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::get;
use axum::{Extension, Json, Router};
use serde::Deserialize;
use serde_json::json;

use super::{ApiError, AppState, Caller, Res};
use crate::flow::By;
use crate::flow::store::StoreError;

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
    c.owner()?;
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

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/flows", get(list))
        .route("/flows/{name}", get(show).put(put_flow).delete(delete_flow))
        .route("/sessions/{id}/record", get(recording).post(record))
}
