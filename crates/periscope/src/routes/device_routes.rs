//! Pairing and signing in a device, and a person's list of devices. What a signed-in device may call is `device_may`.
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{delete, get, post};
use axum::{Extension, Json, Router};
use serde::Deserialize;
use serde_json::json;

use super::{ApiError, AppState, Caller, Res};
use crate::devices::{DeviceError, SIGNIN_LIFE};

/// The signature that shows the caller holds the key of a pairing.
const PROOF_HEADER: &str = "x-periscope-device-proof";

/// What an app calls before it is signed in: each is guarded by a signature, a limit or a person's accept.
pub(super) fn device() -> Router<AppState> {
    Router::new()
        .route("/devices/pairings", post(ask))
        .route("/devices/pairings/{id}", get(pairing))
        .route("/devices/{id}/challenge", post(challenge))
        .route("/devices/{id}/signin", post(sign_in))
}

/// What a signed-in person does from a browser; behind `require_auth`.
pub(super) fn person() -> Router<AppState> {
    Router::new()
        .route("/devices", get(list))
        .route("/devices/pairings", get(waiting))
        .route("/devices/pairings/{id}", delete(decline))
        .route("/devices/pairings/{id}/accept", post(accept))
        .route("/devices/{id}", delete(remove))
}

impl From<DeviceError> for ApiError {
    fn from(e: DeviceError) -> Self {
        let code = match e {
            DeviceError::Invalid(_) => StatusCode::BAD_REQUEST,
            DeviceError::Busy => StatusCode::TOO_MANY_REQUESTS,
            DeviceError::NotFound => StatusCode::NOT_FOUND,
            DeviceError::NoAddress => StatusCode::SERVICE_UNAVAILABLE,
            DeviceError::Refused => StatusCode::UNAUTHORIZED,
            DeviceError::Storage(_) => StatusCode::INTERNAL_SERVER_ERROR,
        };
        ApiError(code, e.to_string())
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AskBody {
    name: String,
    public_key: String,
}

/// The answer names the origin the hub will accept signatures for, so an app at another address can say so.
async fn ask(
    State(st): State<AppState>,
    h: HeaderMap,
    Json(b): Json<AskBody>,
) -> Res<Json<serde_json::Value>> {
    let origin = st.auth.device_origin(&h).ok_or(DeviceError::NoAddress)?;
    let id = st.auth.devices().ask(&b.name, &b.public_key)?;
    Ok(Json(json!({"id": id, "origin": origin})))
}

async fn pairing(
    State(st): State<AppState>,
    Path(id): Path<String>,
    h: HeaderMap,
) -> Res<Json<serde_json::Value>> {
    let origin = st.auth.device_origin(&h).ok_or(DeviceError::NotFound)?;
    let proof = h
        .get(PROOF_HEADER)
        .and_then(|v| v.to_str().ok())
        .ok_or(DeviceError::NotFound)?;
    let message = format!("periscope-device-pairing\n{origin}\n{id}");
    Ok(Json(match st.auth.devices().pairing(&id, &message, proof)? {
        Some(device) => json!({"state": "accepted", "deviceId": device}),
        None => json!({"state": "waiting"}),
    }))
}

async fn challenge(State(st): State<AppState>, Path(id): Path<String>) -> Res<Json<serde_json::Value>> {
    Ok(Json(json!({"challenge": st.auth.devices().challenge(&id)?})))
}

#[derive(Deserialize)]
struct SignInBody {
    challenge: String,
    signature: String,
}

async fn sign_in(
    State(st): State<AppState>,
    Path(id): Path<String>,
    h: HeaderMap,
    Json(b): Json<SignInBody>,
) -> Res<Json<serde_json::Value>> {
    let origin = st.auth.device_origin(&h).ok_or(DeviceError::Refused)?;
    let message = format!("periscope-device-signin\n{origin}\n{id}\n{}", b.challenge);
    let token = st
        .auth
        .devices()
        .sign_in(&id, &b.challenge, &message, &b.signature, |person| {
            st.auth.may_sign_in(person)
        })?;
    Ok(Json(json!({"token": token, "expiresIn": SIGNIN_LIFE.as_secs()})))
}

/// Devices are a person's: a token, an agent's or a device's own, does not manage them.
fn from_a_browser(c: &Caller) -> Res<()> {
    if c.ambient {
        Ok(())
    } else {
        Err(ApiError(
            StatusCode::FORBIDDEN,
            "devices are managed from a browser sign-in, not with a token".into(),
        ))
    }
}

async fn list(State(st): State<AppState>, Extension(c): Extension<Caller>) -> Res<Json<serde_json::Value>> {
    from_a_browser(&c)?;
    Ok(Json(json!(st.auth.devices().list(&c.person))))
}

async fn waiting(State(st): State<AppState>, Extension(c): Extension<Caller>) -> Res<Json<serde_json::Value>> {
    from_a_browser(&c)?;
    Ok(Json(json!(st.auth.devices().waiting())))
}

async fn accept(
    State(st): State<AppState>,
    Extension(c): Extension<Caller>,
    Path(id): Path<String>,
) -> Res<Json<serde_json::Value>> {
    from_a_browser(&c)?;
    let device = st.auth.devices().accept(&id, &c.person)?;
    tracing::info!(person = %c.person, device = %device, "a device was paired");
    Ok(Json(json!({"deviceId": device})))
}

async fn decline(
    State(st): State<AppState>,
    Extension(c): Extension<Caller>,
    Path(id): Path<String>,
) -> Res<StatusCode> {
    from_a_browser(&c)?;
    st.auth.devices().decline(&id)?;
    tracing::info!(person = %c.person, pairing = %id, "a pairing request was declined");
    Ok(StatusCode::NO_CONTENT)
}

async fn remove(
    State(st): State<AppState>,
    Extension(c): Extension<Caller>,
    Path(id): Path<String>,
) -> Res<StatusCode> {
    from_a_browser(&c)?;
    st.auth.devices().remove(&id, &c.person)?;
    tracing::info!(person = %c.person, device = %id, "a device was removed");
    Ok(StatusCode::NO_CONTENT)
}
