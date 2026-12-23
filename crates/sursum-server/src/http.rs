// SPDX-License-Identifier: GPL-3.0-or-later
//! HTTP routes: the embedded remote, the WebSocket endpoints and a health check, behind a
//! guard that only lets local-network clients in.

mod access;
mod assets;
mod device_backup;
mod embedded;
mod library;
mod pairing;
mod songs;
mod system_update;
mod transfer;

use std::net::SocketAddr;
use std::sync::Arc;

use axum::Router;
use axum::extract::connect_info::Connected;
use axum::extract::{ConnectInfo, State, WebSocketUpgrade};
use axum::http::{HeaderMap, StatusCode};
use axum::middleware;
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::get;
use sursum_protocol::{Role, ServerId};
use tokio::net::TcpListener;

use crate::actor::StateHandle;
use crate::auth::Access;
use crate::config::Config;
use crate::ws;
pub use access::UPLOAD_HEADER;
use access::{known_host, local_network_only, require_pairing, require_upload_header};
use assets::{asset, clean_up_pictures, upload_asset};
use device_backup::{download_backup, restore_backup};
use embedded::{remote_asset, remote_index};
use library::{MAX_IMPORT_BYTES, export_library, import_opensong, merge_library};
use pairing::{identity, list_devices, pair, pairing_proof, revoke_device, session, setup};
use songs::{
    keep_version, preview_song, save_song, search_songs, set_versions, song_draft, song_versions,
    songs_in_review,
};
use system_update::{install_system_update, update_status};

/// Both ends of a request's TCP connection: who asked, and which of this device's addresses
/// they reached (the pairing proof is bound to it; ADR 0028).
#[derive(Debug, Clone, Copy)]
pub struct Connection {
    pub peer: SocketAddr,
    /// None only if the system could not say, which no request on a working socket meets.
    pub local: Option<SocketAddr>,
}

impl Connected<axum::serve::IncomingStream<'_, TcpListener>> for Connection {
    fn connect_info(stream: axum::serve::IncomingStream<'_, TcpListener>) -> Self {
        Connection { peer: *stream.remote_addr(), local: stream.io().local_addr().ok() }
    }
}

#[derive(Clone)]
struct App {
    state: StateHandle,
    data_dir: Arc<std::path::PathBuf>,
    access: Arc<Access>,
    server_id: ServerId,
    allowed_origins: Arc<Vec<String>>,
    allowed_hosts: Arc<Vec<String>>,
    power: crate::display_power::PowerHandle,
    presence: crate::screen_guard::ScreenPresence,
    allow_public_clients: bool,
    maintenance: Maintenance,
    installation: sursum_protocol::Installation,
    uploads: crate::assets::RecentUploads,
}

/// `GET /healthz/trial`: whether a system on trial works (ADR 0019): the state actor answers
/// and the screen (`sursum-screen` on this machine, ADR 0032) is connected, so a release whose
/// server hangs or whose screen does not start is rolled back instead of committed. 503 otherwise.
async fn trial_health(State(app): State<App>) -> Response {
    // A stuck actor (its channel still open) must fail the check, not hang it.
    let actor =
        tokio::time::timeout(std::time::Duration::from_secs(2), app.state.alive()).await.unwrap_or(false);
    let screen = app.presence.any();
    if actor && screen {
        "ok".into_response()
    } else {
        let why = if actor { "no screen connected" } else { "the state actor does not answer" };
        (StatusCode::SERVICE_UNAVAILABLE, why).into_response()
    }
}

/// What the server needs for work that ends in a restart: a system update (ADR 0019, ADR 0022)
/// or restoring a device backup (ADR 0018).
#[derive(Clone)]
pub struct Maintenance {
    /// Whether a service manager starts the server again after it exits.
    pub supervised: bool,
    /// Notified once a backup is staged: the server should exit so the next start restores it.
    pub restart: Arc<tokio::sync::Notify>,
    /// One update or restore at a time.
    pub busy: Arc<tokio::sync::Mutex<()>>,
    /// System updates; off unless the device runs the sursum image.
    pub system: crate::system_update::SystemUpdates,
}

/// Builds the router.
pub fn router(
    state: StateHandle,
    config: &Config,
    access: Arc<Access>,
    server_id: ServerId,
    power: crate::display_power::PowerHandle,
    presence: crate::screen_guard::ScreenPresence,
    maintenance: Maintenance,
) -> Router {
    let app = App {
        power,
        presence,
        state,
        data_dir: Arc::new(config.data_dir.clone()),
        access,
        server_id,
        allowed_origins: Arc::new(config.allowed_origins.clone()),
        allowed_hosts: Arc::new(config.allowed_hosts.clone()),
        allow_public_clients: config.allow_public_clients,
        maintenance,
        installation: config.installation,
        uploads: crate::assets::RecentUploads::new(config.fresh_upload),
    };
    // Everything that controls the screen or changes data needs a paired device (once a PIN is
    // set); a paired device may do all of it (ADR 0024).
    let protected = Router::new()
        .route("/ws/remote", get(remote_socket))
        .route("/api/songs", get(search_songs))
        .route("/api/songs/preview", axum::routing::post(preview_song))
        .route("/api/songs/save", axum::routing::post(save_song))
        .route("/api/songs/{id}/draft", get(song_draft))
        .route("/api/songs/review", get(songs_in_review))
        .route("/api/songs/{id}/versions", get(song_versions))
        .route("/api/sets/{id}/versions", get(set_versions))
        .route("/api/songs/{id}/keep", axum::routing::post(keep_version))
        .route("/api/library/export", get(export_library))
        .route("/api/backup", get(download_backup))
        .route("/api/update/status", get(update_status))
        .route(
            "/api/assets",
            axum::routing::post(upload_asset)
                .layer(axum::extract::DefaultBodyLimit::max(crate::assets::MAX_ASSET_BYTES + 1))
                .layer(middleware::from_fn(require_upload_header)),
        )
        .route(
            "/api/import/opensong",
            axum::routing::post(import_opensong)
                .layer(axum::extract::DefaultBodyLimit::max(MAX_IMPORT_BYTES))
                .layer(middleware::from_fn(require_upload_header)),
        )
        .route(
            "/api/library/merge",
            axum::routing::post(merge_library)
                .layer(axum::extract::DefaultBodyLimit::disable())
                .layer(middleware::from_fn(require_upload_header)),
        )
        .route(
            "/api/backup/restore",
            axum::routing::post(restore_backup)
                .layer(axum::extract::DefaultBodyLimit::disable())
                .layer(middleware::from_fn(require_upload_header)),
        )
        .route(
            "/api/system/update",
            axum::routing::post(install_system_update)
                .layer(axum::extract::DefaultBodyLimit::disable())
                .layer(middleware::from_fn(require_upload_header)),
        )
        .route("/api/assets/cleanup", axum::routing::post(clean_up_pictures))
        .route("/api/devices", get(list_devices))
        .route("/api/devices/{id}/revoke", axum::routing::post(revoke_device))
        .route_layer(middleware::from_fn_with_state(app.clone(), require_pairing));
    Router::new()
        .route("/", get(|| async { Redirect::temporary("/remote/") }))
        .route("/healthz", get(|| async { "ok" }))
        .route("/healthz/trial", get(trial_health))
        .route("/licenses", get(|| async { axum::response::Html(crate::licenses::PAGE.as_str()) }))
        .route("/api/session", get(session))
        .route("/api/identity", get(identity))
        .route("/api/identity/proof", axum::routing::post(pairing_proof))
        .route("/api/pair", axum::routing::post(pair))
        .route("/api/setup", axum::routing::post(setup))
        .route("/ws/screen", get(screen_socket))
        .route("/assets/{id}", get(asset))
        .route("/remote", get(|| async { Redirect::permanent("/remote/") }))
        .route("/remote/", get(remote_index))
        .route("/remote/{*path}", get(remote_asset))
        .merge(protected)
        .layer(middleware::from_fn_with_state(app.clone(), known_host))
        .layer(middleware::from_fn_with_state(app.clone(), local_network_only))
        .with_state(app)
}

async fn screen_socket(
    State(app): State<App>,
    ConnectInfo(connection): ConnectInfo<Connection>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Response {
    socket(app, &headers, upgrade, Role::Screen, connection.peer.ip().is_loopback())
}

async fn remote_socket(State(app): State<App>, headers: HeaderMap, upgrade: WebSocketUpgrade) -> Response {
    socket(app, &headers, upgrade, Role::Remote, false)
}

fn socket(
    app: App,
    headers: &HeaderMap,
    upgrade: WebSocketUpgrade,
    role: Role,
    local_peer: bool,
) -> Response {
    if !ws::origin_allowed(headers, &app.allowed_origins) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let guard = ws::Guard {
        access: app.access.clone(),
        headers: headers.clone(),
        power: app.power.clone(),
        presence: app.presence.clone(),
        local_peer,
    };
    let limit = match role {
        Role::Screen => ws::MAX_SCREEN_MESSAGE,
        Role::Remote => ws::MAX_REMOTE_MESSAGE,
    };
    upgrade
        .max_message_size(limit)
        .max_frame_size(limit)
        .on_upgrade(move |socket| ws::session(socket, app.state, role, guard))
}
