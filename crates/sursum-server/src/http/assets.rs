// SPDX-License-Identifier: GPL-3.0-or-later
//! Uploading, serving and cleaning up pictures.

use axum::extract::{Path, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};

use super::App;

/// `POST /api/assets`: stores an uploaded picture and returns its id (JSON string).
pub(super) async fn upload_asset(State(app): State<App>, body: axum::body::Bytes) -> Response {
    let data_dir = app.data_dir.clone();
    let uploads = app.uploads.clone();
    match tokio::task::spawn_blocking(move || crate::assets::receive(&data_dir, &body, &uploads)).await {
        Ok(Ok(id)) => axum::Json(id).into_response(),
        Ok(Err(error @ crate::assets::AssetError::UnsupportedType)) => {
            (StatusCode::UNSUPPORTED_MEDIA_TYPE, error.to_string()).into_response()
        }
        Ok(Err(error @ (crate::assets::AssetError::TooLarge | crate::assets::AssetError::TooManyPixels))) => {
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

/// `POST /api/assets/cleanup`: removes pictures nothing uses (or counts them first).
pub(super) async fn clean_up_pictures(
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
pub(super) async fn asset(State(app): State<App>, Path(id): Path<String>) -> Response {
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
