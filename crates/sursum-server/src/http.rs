// SPDX-License-Identifier: GPL-3.0-or-later
//! HTTP routes: the embedded web apps, the WebSocket endpoints and a health check, behind a
//! guard that only lets local-network clients in.

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

use axum::Router;
use axum::extract::connect_info::Connected;
use axum::extract::{ConnectInfo, Path, Query, Request, State, WebSocketUpgrade};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::get;
use rust_embed::{Embed, EmbeddedFile};
use serde::Deserialize;
use sursum_protocol::{
    DeviceView, PairOutcome, PairRequest, PairingProof, PairingProofRequest, Role, ServerId, ServerIdentity,
    SessionInfo,
};
use tokio::net::TcpListener;

use crate::actor::StateHandle;
use crate::auth::{self, Access, PinCheck};
use crate::config::Config;
use crate::precompressed;
use crate::ws;

/// The screen app as built by Trunk (`apps/screen/dist`).
#[derive(Embed)]
#[folder = "../../apps/screen/dist"]
#[allow_missing = true]
struct ScreenAssets;

/// The remote app as built by Trunk (`apps/remote/dist`).
#[derive(Embed)]
#[folder = "../../apps/remote/dist"]
#[allow_missing = true]
struct RemoteAssets;

/// Shown on `/screen/` if the screen app was not built: black, never an error message.
const SCREEN_FALLBACK: &str = "<!doctype html><html style=\"background:#000\"><head><meta charset=\"utf-8\">\
<style>html,body{margin:0;background:#000;cursor:none}</style></head><body></body></html>";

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
    wasm_delay_ms: u64,
    protocol_version: u16,
    maintenance: Maintenance,
    installation: sursum_protocol::Installation,
    uploads: crate::assets::RecentUploads,
}

/// `GET /healthz/trial`: whether a system on trial works (ADR 0019): the state actor answers
/// and the kiosk's screen page is connected, so a release whose server hangs or whose screen app
/// does not load is rolled back instead of committed. 503 otherwise.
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
        wasm_delay_ms: config.wasm_delay_ms,
        protocol_version: config.protocol_version,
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
        .route("/screen", get(|| async { Redirect::permanent("/screen/") }))
        .route("/screen/", get(screen_index))
        .route("/screen/{*path}", get(screen_asset))
        .route("/remote", get(|| async { Redirect::permanent("/remote/") }))
        .route("/remote/", get(remote_index))
        .route("/remote/{*path}", get(remote_asset))
        .merge(protected)
        .layer(middleware::from_fn_with_state(app.clone(), known_host))
        .layer(middleware::from_fn_with_state(app.clone(), local_network_only))
        .with_state(app)
}

/// Refuses requests from unpaired browsers once a PIN is set.
async fn require_pairing(State(app): State<App>, request: Request, next: Next) -> Response {
    if app.access.allows(request.headers()) {
        next.run(request).await
    } else {
        StatusCode::UNAUTHORIZED.into_response()
    }
}

/// `GET /api/session`: whether a PIN is set and whether this browser is paired.
async fn session(State(app): State<App>, headers: HeaderMap) -> Response {
    let info = SessionInfo {
        pin_required: app.access.pin_required(),
        paired: app.access.allows(&headers),
        setup_needed: app.access.setup_needed(),
        installation: app.installation,
    };
    axum::Json(info).into_response()
}

/// `GET /api/identity`: which sursum server answers here (ADR 0028).
async fn identity(State(app): State<App>) -> Response {
    axum::Json(ServerIdentity { server_id: app.server_id.clone() }).into_response()
}

/// `POST /api/identity/proof`: proves that this server holds the pairing named by `key`, bound
/// to the launcher's nonce and to the address the request reached (ADR 0028). 404 when no
/// paired remote has that key: then the tablet must pair again anyway.
async fn pairing_proof(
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
async fn list_devices(State(app): State<App>, headers: HeaderMap) -> Response {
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
async fn revoke_device(State(app): State<App>, Path(device_id): Path<String>) -> Response {
    match app.state.revoke_device(device_id).await {
        Some(hash) => {
            app.access.revoke(&hash);
            StatusCode::NO_CONTENT.into_response()
        }
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

/// `POST /api/pair`: pairs this browser with the PIN (rate-limited per address).
async fn pair(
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
async fn setup(State(app): State<App>, axum::Json(request): axum::Json<PairRequest>) -> Response {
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

#[derive(Deserialize)]
struct SearchQuery {
    q: String,
    #[serde(default = "default_limit")]
    limit: usize,
}

fn default_limit() -> usize {
    30
}

/// `GET /api/songs?q=…`: search by songbook number, title or lyrics (ADR 0006).
async fn search_songs(State(app): State<App>, Query(query): Query<SearchQuery>) -> Response {
    axum::Json(app.state.search(query.q, query.limit.min(100)).await).into_response()
}

/// Largest accepted ZIP upload (a large OpenSong library with images fits easily).
const MAX_IMPORT_BYTES: usize = 256 * 1024 * 1024;

#[derive(Deserialize)]
struct ImportQuery {
    #[serde(default = "default_songbook")]
    songbook: String,
}

fn default_songbook() -> String {
    "OpenSong".to_owned()
}

/// `POST /api/import/opensong`: the body is a ZIP of an OpenSong folder (or of `Songs/`).
async fn import_opensong(
    State(app): State<App>,
    Query(query): Query<ImportQuery>,
    body: axum::body::Bytes,
) -> Response {
    let parsed = tokio::task::spawn_blocking(move || crate::import::read_zip(&body, &query.songbook)).await;
    match parsed {
        Ok(Ok(library)) => axum::Json(app.state.import(library).await).into_response(),
        Ok(Err(error)) => (StatusCode::BAD_REQUEST, error.to_string()).into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

/// `GET /api/update/status`: the running build and the state of system updates.
async fn update_status(State(app): State<App>) -> Response {
    let data_dir = app.data_dir.clone();
    let system = app.maintenance.system.clone();
    match tokio::task::spawn_blocking(move || system.status(&data_dir)).await {
        Ok(system) => axum::Json(sursum_protocol::UpdateStatus { build: crate::BUILD_ID.to_owned(), system })
            .into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

/// `POST /api/assets`: stores an uploaded picture and returns its id (JSON string).
async fn upload_asset(State(app): State<App>, body: axum::body::Bytes) -> Response {
    let data_dir = app.data_dir.clone();
    let uploads = app.uploads.clone();
    match tokio::task::spawn_blocking(move || crate::assets::receive(&data_dir, &body, &uploads)).await {
        Ok(Ok(id)) => axum::Json(id).into_response(),
        Ok(Err(error @ crate::assets::AssetError::UnsupportedType)) => {
            (StatusCode::UNSUPPORTED_MEDIA_TYPE, error.to_string()).into_response()
        }
        Ok(Err(error @ crate::assets::AssetError::TooLarge)) => {
            (StatusCode::PAYLOAD_TOO_LARGE, error.to_string()).into_response()
        }
        Ok(Err(error @ crate::assets::AssetError::Full)) => {
            (StatusCode::INSUFFICIENT_STORAGE, error.to_string()).into_response()
        }
        Ok(Err(error)) => {
            tracing::error!(%error, "could not store an uploaded picture");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

/// `POST /api/system/update` (ADR 0019): receives a `.sursum-system` into the data
/// directory (streamed: it is hundreds of megabytes), verifies it and asks the root unit to write
/// it to the other slot; the device then restarts into it on trial.
async fn install_system_update(State(app): State<App>, body: axum::body::Body) -> Response {
    use sursum_protocol::{InstallOutcome, InstallRefusal};
    let refuse = |reason| axum::Json(InstallOutcome::Refused { reason }).into_response();
    let system = app.maintenance.system.clone();
    let data_dir = app.data_dir.clone();
    // One upload at a time: a second one must not overwrite the first while it is staged or
    // installed, so the status is read only while holding the lock. The lock is owned and goes
    // with the received file into the blocking work: if this request is dropped (the client
    // leaves, the server stops) while that work runs, it is released only once the work and its
    // clean-up are done, so a retried upload can never truncate or lose the file under it.
    let Ok(busy) = app.maintenance.busy.clone().try_lock_owned() else {
        return refuse(InstallRefusal::Busy);
    };
    // Reading the status and creating the file touch the SD card: off the async workers.
    let opened = {
        let (system, data_dir) = (system.clone(), data_dir.clone());
        tokio::task::spawn_blocking(move || {
            match system.status(&data_dir) {
                None => return Err(InstallRefusal::NotSupervised),
                Some(_) if system.key.is_none() => return Err(InstallRefusal::NoKey),
                Some(status) if !status.can_install && system.supervised => return Err(InstallRefusal::Busy),
                Some(status) if !status.can_install => return Err(InstallRefusal::NotSupervised),
                Some(_) => {}
            }
            system.incoming(&data_dir).and_then(|path| IncomingUpdate::create(path, busy)).map_err(|error| {
                tracing::error!(?error, "could not receive a system update");
                InstallRefusal::Failed
            })
        })
        .await
    };
    let (file, incoming) = match opened {
        Ok(Ok(opened)) => opened,
        Ok(Err(refusal)) => return refuse(refusal),
        Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    };
    let received = async {
        let file = receive_into(body, file, crate::system_update::MAX_SYSTEM_BYTES).await?;
        blocking(move || file.sync_all()).await.map_err(UploadError::Storage)
    }
    .await;
    if let Err(error) = received {
        tracing::warn!(?error, "system update upload failed");
        return refuse(InstallRefusal::Failed);
    }
    let staged = {
        let path = incoming.path.clone();
        tokio::task::spawn_blocking(move || {
            let staged = system.stage(&data_dir, &path);
            // Staging moved the file on success; whatever is left is removed here, on the
            // blocking pool, and only then is the lock released.
            drop(incoming);
            staged
        })
        .await
    };
    match staged {
        Ok(Ok(version)) => {
            tracing::info!(%version, "system update verified; the device writes it and restarts into it");
            axum::Json(InstallOutcome::Installed { version }).into_response()
        }
        Ok(Err(crate::system_update::SystemUpdateError::AlreadyCurrent)) => {
            refuse(InstallRefusal::AlreadyCurrent)
        }
        Ok(Err(error @ crate::system_update::SystemUpdateError::BadFile(_))) => {
            tracing::warn!(%error, "system update refused");
            refuse(InstallRefusal::BadBundle)
        }
        Ok(Err(error)) => {
            tracing::error!(%error, "could not stage a system update");
            refuse(InstallRefusal::Failed)
        }
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

/// A system update being received (`system-update/incoming.part`, hundreds of megabytes), with
/// the maintenance lock. Dropping it removes the file and then releases the lock, so an upload
/// that breaks off leaves nothing behind (even when the request's future is simply dropped
/// mid-stream) and the next upload cannot start before the clean-up is done. Staging moves the
/// file away first, so after a successful stage there is nothing left to remove.
struct IncomingUpdate {
    path: std::path::PathBuf,
    /// Released after `drop` has removed the file (fields drop after `Drop::drop` runs).
    _busy: tokio::sync::OwnedMutexGuard<()>,
}

impl IncomingUpdate {
    /// Creates (or truncates) the file an upload is received into at `path`.
    fn create(
        path: std::path::PathBuf,
        busy: tokio::sync::OwnedMutexGuard<()>,
    ) -> std::io::Result<(std::fs::File, Self)> {
        let file = std::fs::File::create(&path)?;
        Ok((file, IncomingUpdate { path, _busy: busy }))
    }
}

impl Drop for IncomingUpdate {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// `POST /api/assets/cleanup`: removes pictures nothing uses (or counts them first).
async fn clean_up_pictures(
    State(app): State<App>,
    axum::Json(request): axum::Json<sursum_protocol::PictureCleanupRequest>,
) -> Response {
    match app.state.clean_up_pictures(request.dry_run, app.uploads.clone()).await {
        Some(cleanup) => axum::Json(cleanup).into_response(),
        None => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

/// `GET /assets/{id}`: a stored picture. Open like the screen itself (the screen needs it); ids
/// are content hashes, so the answer never changes and may be cached forever.
async fn asset(State(app): State<App>, Path(id): Path<String>) -> Response {
    let Some((path, mime)) = crate::assets::locate(&app.data_dir, &id) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    match tokio::task::spawn_blocking(move || std::fs::read(path)).await {
        Ok(Ok(bytes)) => (
            [
                (header::CONTENT_TYPE, HeaderValue::from_static(mime)),
                (header::CACHE_CONTROL, HeaderValue::from_static("public, max-age=31536000, immutable")),
            ],
            bytes,
        )
            .into_response(),
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}

/// `GET /api/library/export`: the whole library as a `.sursum` file (also a backup).
async fn export_library(State(app): State<App>) -> Response {
    let Some(export) = app.state.export_library().await else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    // The pictures are read from the store here, outside the state actor.
    let data_dir = app.data_dir.clone();
    let written = tokio::task::spawn_blocking(move || -> anyhow::Result<_> {
        let mut temporary = crate::device_backup::TemporaryFile::new(&data_dir)?;
        crate::library::write(&export, &data_dir, temporary.file())?;
        std::io::Seek::rewind(temporary.file())?;
        Ok(temporary)
    })
    .await;
    match written {
        Ok(Ok(temporary)) => stream_file(temporary, "attachment; filename=\"biblioteka.sursum\""),
        Ok(Err(error)) => {
            tracing::error!(?error, "could not write the library file");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

/// Sends a temporary file in chunks (it is removed when the response is done) as a download.
/// The length is sent too, so the browser shows progress and clients need no chunked decoding.
fn stream_file(mut temporary: crate::device_backup::TemporaryFile, disposition: &'static str) -> Response {
    let length = temporary.file().metadata().map(|metadata| metadata.len()).ok();
    let chunks = futures_util::stream::try_unfold(temporary, |mut temporary| async move {
        let read = tokio::task::spawn_blocking(move || {
            let mut chunk = vec![0; 256 * 1024];
            let read = std::io::Read::read(temporary.file(), &mut chunk)?;
            chunk.truncate(read);
            Ok::<_, std::io::Error>((chunk, temporary))
        })
        .await
        .map_err(std::io::Error::other)??;
        let (chunk, temporary) = read;
        Ok::<_, std::io::Error>((!chunk.is_empty()).then(|| (axum::body::Bytes::from(chunk), temporary)))
    });
    let mut response = (
        [
            (header::CONTENT_TYPE, HeaderValue::from_static("application/zip")),
            (header::CONTENT_DISPOSITION, HeaderValue::from_static(disposition)),
        ],
        axum::body::Body::from_stream(chunks),
    )
        .into_response();
    if let Some(length) = length {
        response.headers_mut().insert(header::CONTENT_LENGTH, HeaderValue::from(length));
    }
    response
}

/// `GET /api/backup`: a whole-device backup (`.sursum-backup`, ADR 0018), streamed from a
/// temporary file (pictures can make it large) that is removed once sent.
async fn download_backup(State(app): State<App>) -> Response {
    let data_dir = app.data_dir.clone();
    let created = tokio::task::spawn_blocking(move || -> anyhow::Result<_> {
        let mut temporary = crate::device_backup::TemporaryFile::new(&data_dir)?;
        crate::device_backup::create(&data_dir, temporary.file())?;
        std::io::Seek::rewind(temporary.file())?;
        Ok(temporary)
    })
    .await;
    let temporary = match created {
        Ok(Ok(temporary)) => temporary,
        Ok(Err(error)) => {
            tracing::error!(?error, "could not create a device backup");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
        Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    };
    stream_file(temporary, "attachment; filename=\"kopia.sursum-backup\"")
}

/// `POST /api/backup/restore`: checks and stages a backup, answers, then restarts so the
/// next start puts it in place.
async fn restore_backup(State(app): State<App>, body: axum::body::Body) -> Response {
    use sursum_protocol::{RestoreOutcome, RestoreRefusal};
    let refuse = |reason| axum::Json(RestoreOutcome::Refused { reason }).into_response();
    if !app.maintenance.supervised {
        return refuse(RestoreRefusal::NotSupervised);
    }
    // Asked, never queued: a remote waiting minutes behind an update upload helps nobody. The
    // lock is owned so it can outlive this request until the restart (below).
    let Ok(busy) = app.maintenance.busy.clone().try_lock_owned() else {
        return refuse(RestoreRefusal::Busy);
    };
    let data_dir = app.data_dir.clone();
    // A system update about to restart the device, or one on trial (whose rollback would put the
    // database copied before it back), would undo or race the restore.
    let system = app.maintenance.system.clone();
    let updating = {
        let data_dir = data_dir.clone();
        tokio::task::spawn_blocking(move || {
            system.status(&data_dir).is_some_and(|status| status.installing || status.on_trial)
        })
        .await
    };
    match updating {
        Ok(false) => {}
        Ok(true) => return refuse(RestoreRefusal::Busy),
        Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
    let mut upload = match crate::device_backup::TemporaryFile::new(&data_dir) {
        Ok(upload) => upload,
        Err(error) => {
            tracing::error!(?error, "could not store an uploaded backup");
            return refuse(RestoreRefusal::Failed);
        }
    };
    let received = match upload.file().try_clone() {
        Ok(file) => receive_into(body, file, crate::device_backup::MAX_BACKUP_BYTES).await,
        Err(error) => Err(UploadError::Storage(error)),
    };
    match received {
        Ok(_) => {}
        Err(UploadError::Interrupted) => return StatusCode::BAD_REQUEST.into_response(),
        Err(UploadError::TooLarge) => return refuse(RestoreRefusal::TooLarge),
        Err(UploadError::Storage(error)) => {
            tracing::error!(?error, "could not store an uploaded backup");
            return refuse(RestoreRefusal::Failed);
        }
    }
    let uploads = app.uploads.clone();
    let staged = tokio::task::spawn_blocking(move || {
        std::io::Seek::rewind(upload.file())
            .map_err(|error| crate::device_backup::RestoreError::Failed(error.into()))?;
        // The lock goes along, so a dropped request releases it only once staging is done.
        crate::device_backup::stage(&data_dir, upload.file(), &uploads).map(|summary| (summary, busy))
    })
    .await;
    match staged {
        Ok(Ok((summary, busy))) => {
            tracing::info!(
                songs = summary.songs,
                sets = summary.sets,
                "device backup staged; restarting into it"
            );
            let restart = app.maintenance.restart.clone();
            tokio::spawn(async move {
                // Nothing else may start (another restore, a system update) between this answer
                // and the exit: the lock is held until the process ends.
                let _busy = busy;
                // Let the answer reach the remote first.
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                restart.notify_one();
                std::future::pending::<()>().await;
            });
            axum::Json(RestoreOutcome::Restored { summary }).into_response()
        }
        Ok(Err(error)) => {
            tracing::warn!(%error, "device backup refused");
            refuse(error.refusal())
        }
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

/// Why an upload could not be received.
#[derive(Debug)]
enum UploadError {
    /// The client's request broke off.
    Interrupted,
    /// More bytes than the limit.
    TooLarge,
    /// Writing to the device's storage failed.
    Storage(std::io::Error),
}

/// How much of an upload is collected before it is written out.
const UPLOAD_WRITE_BYTES: usize = 1 << 20;

/// Streams a request body into `file`, at most `limit` bytes, and returns the file. The writes
/// run on the blocking pool, so a slow SD card never holds up the async workers that also serve
/// the live controls.
async fn receive_into(
    body: axum::body::Body,
    file: std::fs::File,
    limit: u64,
) -> Result<std::fs::File, UploadError> {
    use futures_util::StreamExt as _;
    let write = |mut file: std::fs::File, pending: Vec<u8>| async move {
        blocking(move || std::io::Write::write_all(&mut file, &pending).map(|()| file))
            .await
            .map_err(UploadError::Storage)
    };
    let mut file = file;
    let mut pending = Vec::with_capacity(UPLOAD_WRITE_BYTES);
    let mut total: u64 = 0;
    let mut stream = body.into_data_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|_| UploadError::Interrupted)?;
        total += chunk.len() as u64;
        if total > limit {
            return Err(UploadError::TooLarge);
        }
        pending.extend_from_slice(&chunk);
        if pending.len() >= UPLOAD_WRITE_BYTES {
            let full = std::mem::replace(&mut pending, Vec::with_capacity(UPLOAD_WRITE_BYTES));
            file = write(file, full).await?;
        }
    }
    write(file, pending).await
}

/// Runs blocking file work on the blocking pool.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> std::io::Result<T> + Send + 'static,
) -> std::io::Result<T> {
    tokio::task::spawn_blocking(work).await.map_err(std::io::Error::other)?
}

#[derive(Deserialize)]
struct MergeQuery {
    #[serde(default)]
    dry_run: bool,
}

/// `POST /api/library/merge?dry_run=true`: merges a `.sursum` file (or reports what would happen).
async fn merge_library(
    State(app): State<App>,
    Query(query): Query<MergeQuery>,
    body: axum::body::Body,
) -> Response {
    // The file goes to disk as it arrives: with pictures it can be large.
    let data_dir = app.data_dir.clone();
    let Ok(mut upload) = crate::device_backup::TemporaryFile::new(&data_dir) else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let received = match upload.file().try_clone() {
        Ok(file) => receive_into(body, file, MAX_LIBRARY_FILE_BYTES).await,
        Err(error) => Err(UploadError::Storage(error)),
    };
    match received {
        Ok(_) => {}
        Err(UploadError::Interrupted) => return StatusCode::BAD_REQUEST.into_response(),
        Err(UploadError::TooLarge) => {
            return (StatusCode::PAYLOAD_TOO_LARGE, "the file is too large").into_response();
        }
        Err(UploadError::Storage(_)) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
    let dry_run = query.dry_run;
    let uploads = app.uploads.clone();
    // Read the documents; store the pictures first (unless trying), so sets never point at a
    // picture that is not there yet.
    let read = tokio::task::spawn_blocking(move || -> anyhow::Result<_> {
        std::io::Seek::rewind(upload.file())?;
        let incoming = crate::library::read_bundle(&mut *upload.file())?;
        let pictures = if dry_run {
            crate::library::missing_pictures(&incoming, &data_dir)
        } else {
            std::io::Seek::rewind(upload.file())?;
            crate::library::store_pictures(&mut *upload.file(), &data_dir, &uploads)?
        };
        Ok((incoming, pictures))
    })
    .await;
    let (incoming, pictures) = match read {
        Ok(Ok(read)) => read,
        Ok(Err(error)) => return (StatusCode::BAD_REQUEST, error.to_string()).into_response(),
        Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    };
    match app.state.merge_library(incoming, dry_run).await {
        Some(mut report) => {
            report.pictures_added = pictures;
            axum::Json(report).into_response()
        }
        None => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

/// Largest library file accepted: every picture the store may hold, and room for the rest.
const MAX_LIBRARY_FILE_BYTES: u64 = crate::assets::MAX_TOTAL_BYTES + 256 * 1024 * 1024;

/// `GET /api/songs/{id}/draft`: a song in the editor's text form.
async fn song_draft(State(app): State<App>, Path(id): Path<String>) -> Response {
    match app.state.draft(sursum_protocol::SongId(id)).await {
        Some(draft) => axum::Json(draft).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

/// `GET /api/songs/review`: songs changed in two places that wait for review (ADR 0025).
async fn songs_in_review(State(app): State<App>) -> Response {
    axum::Json(app.state.songs_in_review().await).into_response()
}

/// `GET /api/songs/{id}/versions`: every live version of a song, for the comparison screen.
async fn song_versions(State(app): State<App>, Path(id): Path<String>) -> Response {
    match app.state.song_versions(sursum_protocol::SongId(id)).await {
        Some(versions) => axum::Json(versions).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

/// `GET /api/sets/{id}/versions`: every live version of a set, for the comparison screen (the
/// review ends with the `KeepSetVersion` command).
async fn set_versions(State(app): State<App>, Path(id): Path<String>) -> Response {
    match app.state.set_versions(sursum_protocol::SetId(id)).await {
        Some(versions) => axum::Json(versions).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

/// `POST /api/songs/{id}/keep`: keeps one version and replaces the others.
async fn keep_version(
    State(app): State<App>,
    Path(id): Path<String>,
    axum::Json(keep): axum::Json<sursum_protocol::KeepVersion>,
) -> Response {
    axum::Json(app.state.keep_version(sursum_protocol::SongId(id), keep.version).await).into_response()
}

/// `POST /api/songs/preview`: the slides a draft would produce (nothing is saved).
async fn preview_song(
    State(app): State<App>,
    axum::Json(draft): axum::Json<sursum_protocol::SongDraft>,
) -> Response {
    match app.state.preview(draft).await {
        Some(preview) => axum::Json(preview).into_response(),
        None => StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
}

/// `POST /api/songs/save`: saves a new or edited song.
async fn save_song(
    State(app): State<App>,
    axum::Json(draft): axum::Json<sursum_protocol::SongDraft>,
) -> Response {
    axum::Json(app.state.save_song(draft).await).into_response()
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
        protocol: app.protocol_version,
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

async fn screen_index(State(app): State<App>, request: HeaderMap) -> Response {
    serve::<ScreenAssets>(&app, "index.html", &request)
        .await
        .unwrap_or_else(|| html_response(SCREEN_FALLBACK))
}

async fn screen_asset(State(app): State<App>, Path(path): Path<String>, request: HeaderMap) -> Response {
    serve::<ScreenAssets>(&app, &path, &request)
        .await
        .unwrap_or_else(|| StatusCode::NOT_FOUND.into_response())
}

async fn remote_index(State(app): State<App>, request: HeaderMap) -> Response {
    serve::<RemoteAssets>(&app, "index.html", &request).await.unwrap_or_else(|| {
        (StatusCode::SERVICE_UNAVAILABLE, "The remote app is not built. Run `just build`.").into_response()
    })
}

async fn remote_asset(State(app): State<App>, Path(path): Path<String>, request: HeaderMap) -> Response {
    serve::<RemoteAssets>(&app, &path, &request)
        .await
        .unwrap_or_else(|| StatusCode::NOT_FOUND.into_response())
}

/// Serves an embedded file of one of the apps, compressed when the request accepts it.
async fn serve<A: Embed>(app: &App, path: &str, request: &HeaderMap) -> Option<Response> {
    let file = A::get(path)?;
    if cfg!(feature = "e2e-hooks") && app.wasm_delay_ms > 0 && path.ends_with(".wasm") {
        tokio::time::sleep(std::time::Duration::from_millis(app.wasm_delay_ms)).await;
    }
    embedded_response::<precompressed::AppCopies>(path, file, request)
}

/// The answer for an embedded file: its copy from `C` in a coding the request accepts, or the
/// file as it is. `index.html` is never cached (it names the hashed assets); the hashed assets
/// Trunk produces are cached for a long time. A file that has copies says `Vary:
/// Accept-Encoding`, so a cache never hands a brotli copy to a client that asked for gzip. A
/// request that refuses the file as it is and every coding it has gets 406 Not Acceptable (no
/// browser sends that).
fn embedded_response<C: Embed>(path: &str, file: EmbeddedFile, request: &HeaderMap) -> Option<Response> {
    // Several header lines are one comma-separated list (RFC 9110 §5.3).
    let accept_encoding = request
        .get_all(header::ACCEPT_ENCODING)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .collect::<Vec<_>>()
        .join(",");
    let Some(chosen) = precompressed::choose::<C>(&file.metadata.sha256_hash(), file.data, &accept_encoding)
    else {
        let offered = "Available as it is (identity), gzip or br; Accept-Encoding refused all of them.\n";
        let mut response = (StatusCode::NOT_ACCEPTABLE, offered).into_response();
        response.headers_mut().insert(header::VARY, HeaderValue::from_static("accept-encoding"));
        return Some(response);
    };
    let mime = mime_guess::from_path(path).first_or_octet_stream();
    let cache = if path == "index.html" { "no-cache" } else { "public, max-age=31536000, immutable" };
    let mut response = chosen.body.into_response();
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_str(mime.as_ref()).ok()?);
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
    if let Some(encoding) = chosen.encoding {
        headers.insert(header::CONTENT_ENCODING, HeaderValue::from_static(encoding.token()));
    }
    if chosen.varies {
        headers.insert(header::VARY, HeaderValue::from_static("accept-encoding"));
    }
    Some(response)
}

fn html_response(body: &'static str) -> Response {
    ([(header::CONTENT_TYPE, "text/html; charset=utf-8")], body).into_response()
}

/// The header the remote sends with file uploads. Pages on other sites cannot add a custom header
/// without a CORS preflight, which this server never grants, so they cannot post files here even
/// while no PIN is set (raw bodies would otherwise pass as "simple" cross-site requests).
pub const UPLOAD_HEADER: &str = "x-sursum-upload";

async fn require_upload_header(request: Request, next: Next) -> Response {
    if request.headers().contains_key(UPLOAD_HEADER) {
        next.run(request).await
    } else {
        StatusCode::FORBIDDEN.into_response()
    }
}

/// Answers only to host names this device can have: IP addresses, `localhost`, `*.local` (mDNS)
/// and configured names. A page on the internet that re-points its own name to the device (DNS
/// rebinding) arrives with its own name in `Host` and is refused, and so is a `Host` that is not
/// plain ASCII (no host name this device answers to has other bytes). A request without `Host`
/// (HTTP/1.0) cannot come from a browser page and passes.
async fn known_host(State(app): State<App>, request: Request, next: Next) -> Response {
    let host = request.headers().get(header::HOST);
    let allowed =
        host.is_none_or(|host| host.to_str().is_ok_and(|host| host_allowed(host, &app.allowed_hosts)));
    if allowed {
        next.run(request).await
    } else {
        tracing::warn!(?host, "refused a request for an unknown host name");
        StatusCode::MISDIRECTED_REQUEST.into_response()
    }
}

fn host_allowed(host: &str, allowed: &[String]) -> bool {
    let name = match host.strip_prefix('[') {
        Some(rest) => rest.split(']').next().unwrap_or_default(),
        None => host.rsplit_once(':').map_or(host, |(name, port)| {
            if port.bytes().all(|byte| byte.is_ascii_digit()) { name } else { host }
        }),
    };
    let name = name.trim_end_matches('.').to_ascii_lowercase();
    name.parse::<IpAddr>().is_ok()
        || name == "localhost"
        || name.ends_with(".local")
        || allowed.iter().any(|allowed| allowed.eq_ignore_ascii_case(&name))
}

/// Rejects clients outside loopback and private networks (unless configured otherwise).
async fn local_network_only(
    State(app): State<App>,
    ConnectInfo(Connection { peer, .. }): ConnectInfo<Connection>,
    request: Request,
    next: Next,
) -> Response {
    if app.allow_public_clients || is_local(peer.ip()) {
        next.run(request).await
    } else {
        tracing::warn!(%peer, "refused a client from outside the local network");
        StatusCode::FORBIDDEN.into_response()
    }
}

/// True for loopback, private (RFC 1918 / ULA) and link-local addresses.
fn is_local(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_loopback() || v4.is_private() || v4.is_link_local(),
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => is_local(IpAddr::V4(v4)),
            None => v6.is_loopback() || v6.is_unique_local() || v6.is_unicast_link_local(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A few files standing in for an app (`tests/web`) ...
    #[derive(Embed)]
    #[folder = "tests/web"]
    struct TestWeb;

    /// ... and their copies, made by `build.rs` like the apps' ones.
    #[derive(Embed)]
    #[folder = "$OUT_DIR/precompressed-test"]
    struct TestCopies;

    const SCRIPT: &str = "app-0123456789abcdef.js";

    /// The answer for `path` to a request with this `Accept-Encoding` (none for `None`).
    async fn fetch(path: &str, accept_encoding: Option<&str>) -> (HeaderMap, Vec<u8>) {
        fetch_with_lines(path, accept_encoding.as_slice()).await
    }

    /// The answer for `path` to a request with one `Accept-Encoding` line per item.
    async fn fetch_with_lines(path: &str, accept_encoding: &[&str]) -> (HeaderMap, Vec<u8>) {
        let mut request = HeaderMap::new();
        for value in accept_encoding {
            request.append(header::ACCEPT_ENCODING, HeaderValue::from_str(value).unwrap());
        }
        let file = TestWeb::get(path).unwrap();
        let response = embedded_response::<TestCopies>(path, file, &request).unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let headers = response.headers().clone();
        let body = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        (headers, body.to_vec())
    }

    fn decode(encoding: Option<&HeaderValue>, body: &[u8]) -> Vec<u8> {
        let mut decoded = Vec::new();
        match encoding.map(|value| value.to_str().unwrap()) {
            None => decoded.extend_from_slice(body),
            Some("br") => {
                std::io::Read::read_to_end(&mut brotli::Decompressor::new(body, 4096), &mut decoded).unwrap();
            }
            Some("gzip") => {
                std::io::Read::read_to_end(&mut flate2::read::GzDecoder::new(body), &mut decoded).unwrap();
            }
            Some(other) => panic!("unexpected Content-Encoding {other}"),
        }
        decoded
    }

    #[tokio::test]
    async fn each_client_gets_the_coding_it_accepts() {
        let original = TestWeb::get(SCRIPT).unwrap().data.into_owned();
        for (accept, expected) in [
            (Some("gzip, deflate, br"), Some("br")),
            // What Chromium and the Android WebView send over plain HTTP.
            (Some("gzip, deflate"), Some("gzip")),
            (Some("br;q=0.5, gzip"), Some("gzip")),
            (Some("identity"), None),
            (Some("br;q=0, gzip;q=0"), None),
            (None, None),
        ] {
            let (headers, body) = fetch(SCRIPT, accept).await;
            let encoding = headers.get(header::CONTENT_ENCODING);
            assert_eq!(encoding.map(|value| value.to_str().unwrap()), expected, "for {accept:?}");
            if expected.is_some() {
                assert!(body.len() < original.len(), "a copy is smaller than the file");
            }
            assert_eq!(decode(encoding, &body), original, "decoded, it is the file for {accept:?}");
            assert_eq!(headers[header::CONTENT_TYPE], "text/javascript", "the file's type, not the coding's");
            assert_eq!(headers[header::VARY], "accept-encoding", "for {accept:?}");
            assert_eq!(headers[header::CACHE_CONTROL], "public, max-age=31536000, immutable");
        }
    }

    #[tokio::test]
    async fn several_accept_encoding_lines_are_read_as_one_list() {
        let (headers, _) = fetch_with_lines(SCRIPT, &["deflate", "gzip"]).await;
        assert_eq!(headers[header::CONTENT_ENCODING], "gzip");
        let (headers, _) = fetch_with_lines(SCRIPT, &["*", "br;q=0"]).await;
        assert_eq!(headers[header::CONTENT_ENCODING], "gzip", "brotli was refused on the second line");
        let (headers, body) = fetch_with_lines(SCRIPT, &["br;q=0", "gzip;q=0"]).await;
        assert!(headers.get(header::CONTENT_ENCODING).is_none());
        assert_eq!(body, TestWeb::get(SCRIPT).unwrap().data.as_ref());
    }

    /// The status, the headers and the body for `path` and this `Accept-Encoding`.
    async fn status_of(path: &str, accept_encoding: &str) -> (StatusCode, HeaderMap, Vec<u8>) {
        let mut request = HeaderMap::new();
        request.insert(header::ACCEPT_ENCODING, HeaderValue::from_str(accept_encoding).unwrap());
        let response = embedded_response::<TestCopies>(path, TestWeb::get(path).unwrap(), &request).unwrap();
        let (status, headers) = (response.status(), response.headers().clone());
        let body = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        (status, headers, body.to_vec())
    }

    #[tokio::test]
    async fn refusing_the_file_as_it_is_still_gets_an_accepted_copy() {
        let (status, headers, _) = status_of(SCRIPT, "gzip, identity;q=0").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(headers[header::CONTENT_ENCODING], "gzip");
        let (status, headers, _) = status_of(SCRIPT, "br, *;q=0").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(headers[header::CONTENT_ENCODING], "br");
    }

    #[tokio::test]
    async fn refusing_everything_available_is_not_acceptable() {
        for accept in ["identity;q=0, *;q=0", "*;q=0", "deflate, identity;q=0", "zstd, *;q=0"] {
            let (status, headers, body) = status_of(SCRIPT, accept).await;
            assert_eq!(status, StatusCode::NOT_ACCEPTABLE, "for {accept:?}");
            assert_eq!(headers[header::VARY], "accept-encoding");
            assert!(headers.get(header::CONTENT_ENCODING).is_none());
            assert!(String::from_utf8(body).unwrap().contains("gzip"), "the answer names what there is");
        }
        // A file without copies has only itself to offer.
        let (status, _, _) = status_of("short.txt", "gzip, identity;q=0").await;
        assert_eq!(status, StatusCode::NOT_ACCEPTABLE);
        let (status, _, body) = status_of("short.txt", "gzip, identity;q=0.5").await;
        assert_eq!((status, body.as_slice()), (StatusCode::OK, b"ok\n".as_slice()));
    }

    #[tokio::test]
    async fn the_page_is_compressed_and_still_never_cached() {
        let (headers, body) = fetch("index.html", Some("gzip")).await;
        assert_eq!(headers[header::CONTENT_ENCODING], "gzip");
        assert_eq!(headers[header::CACHE_CONTROL], "no-cache");
        assert_eq!(headers[header::VARY], "accept-encoding");
        assert_eq!(headers[header::CONTENT_TYPE], "text/html");
        let page = decode(headers.get(header::CONTENT_ENCODING), &body);
        assert!(page.starts_with(b"<!doctype html>"));
    }

    #[tokio::test]
    async fn a_file_compression_would_not_shrink_goes_out_as_it_is() {
        let (headers, body) = fetch("short.txt", Some("gzip, deflate, br")).await;
        assert!(headers.get(header::CONTENT_ENCODING).is_none());
        assert!(headers.get(header::VARY).is_none(), "the answer does not depend on the request");
        assert_eq!(body, b"ok\n");
    }

    #[test]
    fn an_incoming_update_is_removed_before_its_lock_is_released() {
        let dir = tempfile::tempdir().unwrap();
        let lock = Arc::new(tokio::sync::Mutex::new(()));
        let path = dir.path().join("incoming.part");
        let (file, incoming) =
            IncomingUpdate::create(path.clone(), lock.clone().try_lock_owned().unwrap()).unwrap();
        drop(file);
        assert!(path.exists() && lock.try_lock().is_err(), "the upload holds the lock");
        drop(incoming);
        assert!(!path.exists(), "a broken-off upload leaves nothing behind");
        assert!(lock.try_lock().is_ok(), "and the next one may start");
    }

    #[test]
    fn a_staged_update_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let lock = Arc::new(tokio::sync::Mutex::new(()));
        let path = dir.path().join("incoming.part");
        let (mut file, incoming) =
            IncomingUpdate::create(path.clone(), lock.try_lock_owned().unwrap()).unwrap();
        std::io::Write::write_all(&mut file, b"an update").unwrap();
        drop(file);
        // What `SystemUpdates::stage` does with a good upload.
        let ready = dir.path().join("ready.sursum-system");
        std::fs::rename(&path, &ready).unwrap();
        drop(incoming);
        assert_eq!(std::fs::read(&ready).unwrap(), b"an update");
    }

    #[test]
    fn local_addresses_are_recognized() {
        for ip in [
            "127.0.0.1",
            "10.1.2.3",
            "192.168.0.5",
            "172.16.0.1",
            "169.254.1.1",
            "::1",
            "fd00::1",
            "fe80::1",
            "::ffff:192.168.1.2",
        ] {
            assert!(is_local(ip.parse().unwrap()), "{ip} should be local");
        }
        for ip in ["8.8.8.8", "2001:4860:4860::8888", "::ffff:8.8.8.8"] {
            assert!(!is_local(ip.parse().unwrap()), "{ip} should not be local");
        }
    }

    #[test]
    fn only_names_of_this_device_are_answered() {
        let allowed = vec!["sursum.parafia.lan".to_owned()];
        for host in [
            "192.168.1.50",
            "192.168.1.50:8080",
            "[fd00::5]:8080",
            "localhost:8080",
            "sursum.local",
            "SURSUM.LOCAL.",
            "sursum.parafia.lan:80",
        ] {
            assert!(host_allowed(host, &allowed), "{host} should be allowed");
        }
        for host in
            ["evil.example.com", "evil.example.com:8080", "192.168.1.50.evil.com", "localhost.evil.com"]
        {
            assert!(!host_allowed(host, &allowed), "{host} should be refused");
        }
    }
}
