// SPDX-License-Identifier: GPL-3.0-or-later
//! Song search, the editor, and the versions of songs and sets in review.

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Deserialize;

use super::App;

#[derive(Deserialize)]
pub(super) struct SearchQuery {
    q: String,
    #[serde(default = "default_limit")]
    limit: usize,
}

fn default_limit() -> usize {
    30
}

/// `GET /api/songs?q=…`: search by songbook number, title or lyrics (ADR 0006).
pub(super) async fn search_songs(State(app): State<App>, Query(query): Query<SearchQuery>) -> Response {
    axum::Json(app.state.search(query.q, query.limit.min(100)).await).into_response()
}

/// `GET /api/songs/{id}/draft`: a song in the editor's text form.
pub(super) async fn song_draft(State(app): State<App>, Path(id): Path<String>) -> Response {
    match app.state.draft(sursum_protocol::SongId(id)).await {
        Some(draft) => axum::Json(draft).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

/// `GET /api/songs/review`: songs changed in two places that wait for review (ADR 0025).
pub(super) async fn songs_in_review(State(app): State<App>) -> Response {
    axum::Json(app.state.songs_in_review().await).into_response()
}

/// `GET /api/songs/{id}/versions`: every live version of a song, for the comparison screen.
pub(super) async fn song_versions(State(app): State<App>, Path(id): Path<String>) -> Response {
    match app.state.song_versions(sursum_protocol::SongId(id)).await {
        Some(versions) => axum::Json(versions).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

/// `GET /api/sets/{id}/versions`: every live version of a set, for the comparison screen (the
/// review ends with the `KeepSetVersion` command).
pub(super) async fn set_versions(State(app): State<App>, Path(id): Path<String>) -> Response {
    match app.state.set_versions(sursum_protocol::SetId(id)).await {
        Some(versions) => axum::Json(versions).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

/// `POST /api/songs/{id}/keep`: keeps one version and replaces the others.
pub(super) async fn keep_version(
    State(app): State<App>,
    Path(id): Path<String>,
    axum::Json(keep): axum::Json<sursum_protocol::KeepVersion>,
) -> Response {
    axum::Json(app.state.keep_version(sursum_protocol::SongId(id), keep.version).await).into_response()
}

/// `POST /api/songs/preview`: the slides a draft would produce (nothing is saved).
pub(super) async fn preview_song(
    State(app): State<App>,
    axum::Json(draft): axum::Json<sursum_protocol::SongDraft>,
) -> Response {
    match app.state.preview(draft).await {
        Some(preview) => axum::Json(preview).into_response(),
        None => StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
}

/// `POST /api/songs/save`: saves a new or edited song.
pub(super) async fn save_song(
    State(app): State<App>,
    axum::Json(draft): axum::Json<sursum_protocol::SongDraft>,
) -> Response {
    axum::Json(app.state.save_song(draft).await).into_response()
}
