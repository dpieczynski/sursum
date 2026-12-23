// SPDX-License-Identifier: GPL-3.0-or-later
//! The running build and installing a system update (ADR 0019).

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};

use super::App;
use super::transfer::{UploadError, blocking, receive_into};

/// `GET /api/update/status`: the running build and the state of system updates.
pub(super) async fn update_status(State(app): State<App>) -> Response {
    let data_dir = app.data_dir.clone();
    let system = app.maintenance.system.clone();
    match tokio::task::spawn_blocking(move || system.status(&data_dir)).await {
        Ok(system) => axum::Json(sursum_protocol::UpdateStatus { build: crate::BUILD_ID.to_owned(), system })
            .into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

/// `POST /api/system/update` (ADR 0019): receives a `.sursum-system` into the data
/// directory (streamed: it is hundreds of megabytes), verifies it and asks the root unit to write
/// it to the other slot; the device then restarts into it on trial.
pub(super) async fn install_system_update(State(app): State<App>, body: axum::body::Body) -> Response {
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

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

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
}
