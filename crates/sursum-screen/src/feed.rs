// SPDX-License-Identifier: GPL-3.0-or-later
//! From the server's snapshots to what the renderer shows: for each snapshot, the pictures it
//! needs (the live picture slide and the logo) are fetched from the server and decoded first, so
//! nothing appears half-loaded. Only the newest snapshot matters: one that arrives while pictures
//! load replaces the one waiting, which is then never shown.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use http_body_util::{BodyExt, Empty, Limited};
use hyper::body::Bytes;
use sursum_protocol::{AssetId, Overlay, ScreenState, SlideBody};
use tokio::sync::watch;

use crate::connection::{self, Event};
use crate::health::Health;
use crate::picture::Picture;
use crate::stage::Target;

/// What the renderer is told.
#[derive(Debug, Clone)]
pub enum Update {
    /// Show this snapshot.
    Show(Box<Target>),
    /// The server cannot be followed (another protocol): black.
    Blank,
}

/// The largest picture file fetched: more than the server takes in an upload (25 MB).
const MAX_PICTURE_BYTES: usize = 32 * 1024 * 1024;
/// A picture that takes longer is shown as black: the server is on this machine.
const FETCH_LIMIT: Duration = Duration::from_secs(10);

/// Follows the server at `address` and sends every update to `updates` until the receiver is
/// gone.
/// It connects only while `health` says the screen draws.
pub async fn run(address: String, health: Health, updates: std::sync::mpsc::Sender<Update>) {
    let (events, mut latest) = watch::channel(None::<Event>);
    tokio::spawn(connection::follow(address.clone(), health, move |event| {
        events.send_replace(Some(event));
    }));
    let mut pictures: HashMap<AssetId, Arc<Picture>> = HashMap::new();
    // Set when a newer event interrupted loading: it is already waiting in `latest`.
    let mut pending = false;
    loop {
        if !pending && latest.changed().await.is_err() {
            return;
        }
        pending = false;
        let Some(event) = latest.borrow_and_update().clone() else { continue };
        let update = match event {
            Event::Incompatible => Update::Blank,
            Event::Snapshot(state) => {
                for asset_id in visible_pictures(&state) {
                    if pictures.contains_key(asset_id) {
                        continue;
                    }
                    // A newer snapshot (black, the next slide) cancels the fetch at once.
                    tokio::select! {
                        biased;
                        changed = latest.changed() => {
                            if changed.is_err() {
                                return;
                            }
                            pending = true;
                            break;
                        }
                        loaded = load(&address, asset_id) => {
                            if let Some(picture) = loaded {
                                pictures.insert(asset_id.clone(), Arc::new(picture));
                            }
                        }
                    }
                }
                // A newer snapshot came while loading: it goes next, this one is never shown.
                if pending {
                    continue;
                }
                let picture = live_picture(&state).and_then(|asset_id| pictures.get(asset_id).cloned());
                let logo = state.logo.as_ref().and_then(|asset_id| pictures.get(asset_id).cloned());
                // Keep what this snapshot may show; the layers drawn keep their own copies.
                let referenced = needed_pictures(&state);
                pictures.retain(|asset_id, _| referenced.contains(asset_id));
                Update::Show(Box::new(Target { state: *state, picture, logo }))
            }
        };
        if updates.send(update).is_err() {
            return;
        }
    }
}

/// The pictures `state` may show: the live slide's and the logo.
pub fn needed_pictures(state: &ScreenState) -> Vec<AssetId> {
    live_picture(state).into_iter().chain(state.logo.as_ref()).cloned().collect()
}

/// The pictures `state` shows at once, which it waits for: the live picture when no overlay
/// covers it, the logo under "logo". Black, the logo over a picture slide, nothing live and the
/// calibration card never wait for a picture they hide (one loaded meanwhile is passed on).
pub fn visible_pictures(state: &ScreenState) -> Vec<&AssetId> {
    if state.calibration.is_some() {
        return Vec::new();
    }
    match state.overlay {
        Overlay::None => live_picture(state).into_iter().collect(),
        Overlay::Logo => state.logo.iter().collect(),
        Overlay::Black => Vec::new(),
    }
}

/// The picture of the live slide, unless the gap after it is shown.
fn live_picture(state: &ScreenState) -> Option<&AssetId> {
    let live = state.live.as_ref().filter(|live| !live.gap)?;
    match &live.deck.slides.get(live.slide_index as usize)?.body {
        SlideBody::Image { asset_id } => Some(asset_id),
        SlideBody::Lyrics { .. } | SlideBody::Text { .. } => None,
    }
}

/// Fetches and decodes a picture; `None` (logged) if it cannot be had: the screen shows black
/// instead, and the next snapshot tries again.
async fn load(address: &str, asset_id: &AssetId) -> Option<Picture> {
    let bytes = match tokio::time::timeout(FETCH_LIMIT, fetch(address, asset_id)).await {
        Ok(Ok(bytes)) => bytes,
        Ok(Err(error)) => {
            tracing::warn!(%asset_id, %error, "could not fetch a picture");
            return None;
        }
        Err(_) => {
            tracing::warn!(%asset_id, "fetching a picture took too long");
            return None;
        }
    };
    match tokio::task::spawn_blocking(move || Picture::decode(&bytes)).await {
        Ok(Ok(picture)) => Some(picture),
        Ok(Err(error)) => {
            tracing::warn!(%asset_id, %error, "could not decode a picture");
            None
        }
        Err(_) => None,
    }
}

/// Why a picture could not be fetched.
#[derive(Debug, thiserror::Error)]
enum FetchError {
    #[error("connecting: {0}")]
    Connect(#[from] std::io::Error),
    #[error("HTTP: {0}")]
    Http(#[from] hyper::Error),
    #[error("the request could not be built: {0}")]
    Request(#[from] hyper::http::Error),
    #[error("the server answered {0}")]
    Status(hyper::StatusCode),
    #[error("the picture is larger than {MAX_PICTURE_BYTES} bytes or broke off")]
    Body,
}

/// `GET /assets/<id>` from the server, over one HTTP/1.1 connection.
async fn fetch(address: &str, asset_id: &AssetId) -> Result<Bytes, FetchError> {
    let stream = tokio::net::TcpStream::connect(address).await?;
    let (mut sender, connection) =
        hyper::client::conn::http1::handshake(hyper_util::rt::TokioIo::new(stream)).await?;
    tokio::spawn(async move {
        let _ = connection.await;
    });
    let request = hyper::Request::get(format!("/assets/{}", asset_id.as_str()))
        .header(hyper::header::HOST, address)
        .body(Empty::<Bytes>::new())?;
    let response = sender.send_request(request).await?;
    if !response.status().is_success() {
        return Err(FetchError::Status(response.status()));
    }
    let body = Limited::new(response.into_body(), MAX_PICTURE_BYTES)
        .collect()
        .await
        .map_err(|_| FetchError::Body)?;
    Ok(body.to_bytes())
}
