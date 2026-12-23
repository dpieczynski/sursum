// SPDX-License-Identifier: GPL-3.0-or-later
//! Importing an OpenSong library, and the `.sursum` library file.

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Deserialize;

use super::App;
use super::transfer::{UploadError, receive_into, stream_file};

/// Largest accepted ZIP upload (a large OpenSong library with images fits easily).
pub(super) const MAX_IMPORT_BYTES: usize = 256 * 1024 * 1024;

#[derive(Deserialize)]
pub(super) struct ImportQuery {
    #[serde(default = "default_songbook")]
    songbook: String,
}

fn default_songbook() -> String {
    "OpenSong".to_owned()
}

/// `POST /api/import/opensong`: the body is a ZIP of an OpenSong folder (or of `Songs/`).
pub(super) async fn import_opensong(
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

/// `GET /api/library/export`: the whole library as a `.sursum` file (also a backup).
pub(super) async fn export_library(State(app): State<App>) -> Response {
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

#[derive(Deserialize)]
pub(super) struct MergeQuery {
    #[serde(default)]
    dry_run: bool,
}

/// `POST /api/library/merge?dry_run=true`: merges a `.sursum` file (or reports what would happen).
pub(super) async fn merge_library(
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
