// SPDX-License-Identifier: GPL-3.0-or-later
//! The session, the server's identity, pairing and the paired devices.

use axum::extract::{ConnectInfo, Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use sursum_protocol::{
    DeviceView, PairOutcome, PairRequest, PairingProof, PairingProofRequest, ServerIdentity, SessionInfo,
};

use super::{App, Connection};
use crate::auth::{self, PinCheck};

/// `GET /api/session`: whether a PIN is set and whether this browser is paired.
pub(super) async fn session(State(app): State<App>, headers: HeaderMap) -> Response {
    let info = SessionInfo {
        pin_required: app.access.pin_required(),
        paired: app.access.allows(&headers),
        setup_needed: app.access.setup_needed(),
        installation: app.installation,
    };
    axum::Json(info).into_response()
}

/// `GET /api/identity`: which sursum server answers here (ADR 0028).
pub(super) async fn identity(State(app): State<App>) -> Response {
    axum::Json(ServerIdentity { server_id: app.server_id.clone() }).into_response()
}

/// `POST /api/identity/proof`: proves that this server holds the pairing named by `key`, bound
/// to the launcher's nonce and to the address the request reached (ADR 0028). 404 when no
/// paired remote has that key: then the tablet must pair again anyway.
pub(super) async fn pairing_proof(
    State(app): State<App>,
    ConnectInfo(connection): ConnectInfo<Connection>,
    axum::Json(request): axum::Json<PairingProofRequest>,
) -> Response {
    if !crate::identity::valid_key(&request.key) || !crate::identity::valid_nonce(&request.nonce) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let Some(local) = connection.local else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let Some(token_hash) = app.access.token_hash_for_key(&request.key) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let address = crate::identity::canonical_address(local);
    let proof = crate::identity::proof(&token_hash, &app.server_id, &address, &request.nonce);
    axum::Json(PairingProof { server_id: app.server_id.clone(), address, proof }).into_response()
}

/// `GET /api/devices`: paired remotes.
pub(super) async fn list_devices(State(app): State<App>, headers: HeaderMap) -> Response {
    let this_device = app.access.device(&headers);
    let devices: Vec<DeviceView> = app
        .state
        .devices()
        .await
        .into_iter()
        .map(|(device_id, name, token_hash, paired_at)| DeviceView {
            device_id,
            name,
            paired_at,
            this_device: this_device.as_deref() == Some(token_hash.as_str()),
        })
        .collect();
    axum::Json(devices).into_response()
}

/// `POST /api/devices/{id}/revoke`: forgets a remote; it must pair again with the PIN.
pub(super) async fn revoke_device(State(app): State<App>, Path(device_id): Path<String>) -> Response {
    match app.state.revoke_device(device_id).await {
        Some(hash) => {
            app.access.revoke(&hash);
            StatusCode::NO_CONTENT.into_response()
        }
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

/// `POST /api/pair`: pairs this browser with the PIN (rate-limited per address).
pub(super) async fn pair(
    State(app): State<App>,
    ConnectInfo(connection): ConnectInfo<Connection>,
    axum::Json(request): axum::Json<PairRequest>,
) -> Response {
    match app.access.check_pin(connection.peer.ip(), &request.pin, std::time::Instant::now()) {
        PinCheck::Correct => {}
        PinCheck::Wrong => {
            return (StatusCode::UNAUTHORIZED, axum::Json(PairOutcome::WrongPin)).into_response();
        }
        PinCheck::Locked(wait) => {
            let retry_after_s = u32::try_from(wait.as_secs().max(1)).unwrap_or(u32::MAX);
            return (StatusCode::TOO_MANY_REQUESTS, axum::Json(PairOutcome::Locked { retry_after_s }))
                .into_response();
        }
    }
    match pair_this_browser(&app, &request.name).await {
        Ok(cookie) => ([(header::SET_COOKIE, cookie)], axum::Json(PairOutcome::Paired)).into_response(),
        Err(status) => status.into_response(),
    }
}

/// `POST /api/setup`: sets the first PIN (only while none is set), names the device's church
/// (ADR 0025) and pairs this browser, so whoever installs the device can go on configuring it.
pub(super) async fn setup(State(app): State<App>, axum::Json(request): axum::Json<PairRequest>) -> Response {
    let pin = request.pin.trim();
    if !auth::valid_pin(pin) {
        return (StatusCode::BAD_REQUEST, axum::Json(PairOutcome::InvalidPin)).into_response();
    }
    if sursum_core::churches::church_id(&request.church).is_none() {
        return (StatusCode::BAD_REQUEST, axum::Json(PairOutcome::ChurchMissing)).into_response();
    }
    let Ok(hash) = auth::PinHash::new(pin) else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    if !app.access.setup_needed() || !app.access.claim_pin(hash.clone()) {
        return (StatusCode::CONFLICT, axum::Json(PairOutcome::AlreadySet)).into_response();
    }
    if !app.state.set_pin(hash).await {
        app.access.release_pin();
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    let name_church = sursum_protocol::Command::NameChurch { name: request.church.clone() };
    let named = app
        .state
        .command(sursum_protocol::ClientId::from("setup"), sursum_protocol::Rev(u32::MAX), name_church)
        .await;
    if !matches!(named, sursum_protocol::CmdOutcome::Applied { .. }) {
        tracing::error!(?named, "could not name the church during setup");
    }
    match pair_this_browser(&app, &request.name).await {
        Ok(cookie) => ([(header::SET_COOKIE, cookie)], axum::Json(PairOutcome::Paired)).into_response(),
        Err(status) => status.into_response(),
    }
}

/// Stores a new device and returns the cookie that pairs the browser.
async fn pair_this_browser(app: &App, name: &str) -> Result<HeaderValue, StatusCode> {
    let (token, hash) = auth::new_token().map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let name = if name.trim().is_empty() { "Pilot".to_owned() } else { name.trim().to_owned() };
    if !app.state.add_device(name, hash.clone()).await {
        return Err(StatusCode::INTERNAL_SERVER_ERROR);
    }
    app.access.add_token(hash);
    Ok(HeaderValue::from_str(&auth::cookie_header(&token)).expect("token is hex"))
}
