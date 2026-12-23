// SPDX-License-Identifier: GPL-3.0-or-later
//! Downloading a backup of the whole device and restoring one (ADR 0018).

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};

use super::App;
use super::transfer::{UploadError, receive_into, stream_file};

/// `GET /api/backup`: a whole-device backup (`.sursum-backup`, ADR 0018), streamed from a
/// temporary file (pictures can make it large) that is removed once sent.
pub(super) async fn download_backup(State(app): State<App>) -> Response {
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
pub(super) async fn restore_backup(State(app): State<App>, body: axum::body::Body) -> Response {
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
