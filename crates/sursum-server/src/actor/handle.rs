// SPDX-License-Identifier: GPL-3.0-or-later
//! The handle through which the rest of the server talks to the state actor.

use std::sync::Arc;

use sursum_protocol::{
    ClientId, CmdOutcome, Command, DisplayPowerState, ErrorCode, RemoteState, Rev, SaveOutcome, ScreenState,
    SetId, SongDraft, SongId, SongSummary,
};
use tokio::sync::{mpsc, oneshot, watch};

/// Handle to the actor, cheap to clone; one per WebSocket session.
#[derive(Clone)]
pub struct StateHandle {
    pub(super) requests: mpsc::Sender<Request>,
    /// Latest screen snapshot.
    pub screen: watch::Receiver<Arc<ScreenState>>,
    /// Latest remote snapshot.
    pub remote: watch::Receiver<Arc<RemoteState>>,
}

impl StateHandle {
    /// Sends an operator command and waits for its outcome.
    pub async fn command(&self, actor: ClientId, base_rev: Rev, command: Command) -> CmdOutcome {
        let (reply, outcome) = oneshot::channel();
        let request = Request::Command { actor, base_rev, command, reply };
        if self.requests.send(request).await.is_err() {
            return CmdOutcome::Rejected { code: ErrorCode::Unsupported };
        }
        outcome.await.unwrap_or(CmdOutcome::Rejected { code: ErrorCode::Unsupported })
    }

    /// Searches the song library (ADR 0006).
    pub async fn search(&self, query: String, limit: usize) -> Vec<SongSummary> {
        let (reply, results) = oneshot::channel();
        if self.requests.send(Request::Search { query, limit, reply }).await.is_err() {
            return Vec::new();
        }
        results.await.unwrap_or_default()
    }

    /// The editor's text form of a stored song.
    pub async fn draft(&self, song_id: SongId) -> Option<SongDraft> {
        let (reply, draft) = oneshot::channel();
        self.requests.send(Request::Draft { song_id, reply }).await.ok()?;
        draft.await.ok().flatten()
    }

    /// The slides a draft would produce, fitted to the screen's current content rectangle
    /// (nothing is saved). `None` only while the server shuts down.
    pub async fn preview(&self, draft: SongDraft) -> Option<sursum_protocol::DraftPreview> {
        let (reply, preview) = oneshot::channel();
        self.requests.send(Request::Preview { draft, reply }).await.ok()?;
        preview.await.ok()
    }

    /// Stores imported songs (after a backup) and reloads the library.
    pub async fn import(
        &self,
        library: sursum_formats::opensong::LibraryImport,
    ) -> sursum_protocol::ImportReport {
        let (reply, report) = oneshot::channel();
        if self.requests.send(Request::Import { library, reply }).await.is_err() {
            return sursum_protocol::ImportReport::default();
        }
        report.await.unwrap_or_default()
    }

    /// Stores the PIN set from the first remote; false if it could not be stored.
    pub async fn set_pin(&self, pin: crate::auth::PinHash) -> bool {
        let (reply, stored) = oneshot::channel();
        if self.requests.send(Request::SetPin { pin, reply }).await.is_err() {
            return false;
        }
        stored.await.unwrap_or(false)
    }

    /// Records a newly paired device; false if it could not be stored.
    pub async fn add_device(&self, name: String, token_hash: String) -> bool {
        let (reply, stored) = oneshot::channel();
        if self.requests.send(Request::AddDevice { name, token_hash, reply }).await.is_err() {
            return false;
        }
        stored.await.unwrap_or(false)
    }

    /// Records whether a screen is connected (from the screen guard).
    pub async fn screen_connected(&self, connected: bool) {
        let _ = self.requests.send(Request::ScreenConnected { connected }).await;
    }

    /// Records that a remote's session ended (ends its calibration, if it was calibrating).
    pub async fn remote_gone(&self, client_id: ClientId) {
        let _ = self.requests.send(Request::RemoteGone { client_id }).await;
    }

    /// True if the state actor answers (for the systemd watchdog).
    pub async fn alive(&self) -> bool {
        let (reply, answer) = oneshot::channel();
        self.requests.send(Request::Ping { reply }).await.is_ok() && answer.await.is_ok()
    }

    /// Records the display's power state (from the display power task).
    pub async fn display_power_changed(&self, state: DisplayPowerState) {
        let _ = self.requests.send(Request::DisplayPower { state }).await;
    }

    /// Paired devices: `(id, name, token_hash, paired_at)`.
    pub async fn devices(&self) -> Vec<(String, String, String, String)> {
        let (reply, devices) = oneshot::channel();
        if self.requests.send(Request::Devices { reply }).await.is_err() {
            return Vec::new();
        }
        devices.await.unwrap_or_default()
    }

    /// Revokes a device; returns its token hash so access can be withdrawn at once.
    pub async fn revoke_device(&self, device_id: String) -> Option<String> {
        let (reply, hash) = oneshot::channel();
        self.requests.send(Request::RevokeDevice { device_id, reply }).await.ok()?;
        hash.await.ok().flatten()
    }

    /// The whole library as a `.sursum` file.
    pub async fn export_library(&self) -> Option<crate::library::Export> {
        let (reply, export) = oneshot::channel();
        self.requests.send(Request::Export { reply }).await.ok()?;
        export.await.ok().flatten()
    }

    /// Removes pictures nothing uses any more (or, with `dry_run`, counts them), except the
    /// fresh `uploads` that may be on their way into a set.
    pub async fn clean_up_pictures(
        &self,
        dry_run: bool,
        uploads: crate::assets::RecentUploads,
    ) -> Option<sursum_protocol::PictureCleanup> {
        let (reply, cleanup) = oneshot::channel();
        self.requests.send(Request::CleanUpPictures { dry_run, uploads, reply }).await.ok()?;
        cleanup.await.ok().flatten()
    }

    /// Merges a `.sursum` file (or only reports what would happen, with `dry_run`).
    pub async fn merge_library(
        &self,
        incoming: crate::library::Incoming,
        dry_run: bool,
    ) -> Option<sursum_protocol::MergeReport> {
        let (reply, report) = oneshot::channel();
        self.requests.send(Request::Merge { incoming, dry_run, reply }).await.ok()?;
        report.await.ok().flatten()
    }

    /// Songs changed in two places that wait for review, for the list in the remote.
    pub async fn songs_in_review(&self) -> Vec<SongSummary> {
        let (reply, songs) = oneshot::channel();
        if self.requests.send(Request::SongsInReview { reply }).await.is_err() {
            return Vec::new();
        }
        songs.await.unwrap_or_default()
    }

    /// Every live version of a song, for the comparison screen.
    pub async fn song_versions(&self, song_id: SongId) -> Option<sursum_protocol::SongVersions> {
        let (reply, versions) = oneshot::channel();
        self.requests.send(Request::SongVersions { song_id, reply }).await.ok()?;
        versions.await.ok().flatten()
    }

    /// Every live version of a set in review, for the comparison screen.
    pub async fn set_versions(&self, set_id: SetId) -> Option<sursum_protocol::SetVersions> {
        let (reply, versions) = oneshot::channel();
        self.requests.send(Request::SetVersions { set_id, reply }).await.ok()?;
        versions.await.ok().flatten()
    }

    /// Keeps one version of a song in review and replaces the others.
    pub async fn keep_version(&self, song_id: SongId, version: String) -> SaveOutcome {
        let (reply, outcome) = oneshot::channel();
        let unavailable = SaveOutcome::Invalid { reason: "server_unavailable".to_owned() };
        if self.requests.send(Request::KeepVersion { song_id, version, reply }).await.is_err() {
            return unavailable;
        }
        outcome.await.unwrap_or(unavailable)
    }

    /// Saves an edited or new song on the version the editor loaded (ADR 0025).
    pub async fn save_song(&self, draft: SongDraft) -> SaveOutcome {
        let (reply, outcome) = oneshot::channel();
        let unavailable = SaveOutcome::Invalid { reason: "server_unavailable".to_owned() };
        if self.requests.send(Request::SaveSong { draft, reply }).await.is_err() {
            return unavailable;
        }
        outcome.await.unwrap_or(unavailable)
    }
}

pub(super) enum Request {
    Command {
        actor: ClientId,
        base_rev: Rev,
        command: Command,
        reply: oneshot::Sender<CmdOutcome>,
    },
    Search {
        query: String,
        limit: usize,
        reply: oneshot::Sender<Vec<SongSummary>>,
    },
    Draft {
        song_id: SongId,
        reply: oneshot::Sender<Option<SongDraft>>,
    },
    Preview {
        draft: SongDraft,
        reply: oneshot::Sender<sursum_protocol::DraftPreview>,
    },
    SaveSong {
        draft: SongDraft,
        reply: oneshot::Sender<SaveOutcome>,
    },
    SongsInReview {
        reply: oneshot::Sender<Vec<SongSummary>>,
    },
    SongVersions {
        song_id: SongId,
        reply: oneshot::Sender<Option<sursum_protocol::SongVersions>>,
    },
    SetVersions {
        set_id: SetId,
        reply: oneshot::Sender<Option<sursum_protocol::SetVersions>>,
    },
    KeepVersion {
        song_id: SongId,
        version: String,
        reply: oneshot::Sender<SaveOutcome>,
    },
    Export {
        reply: oneshot::Sender<Option<crate::library::Export>>,
    },
    Merge {
        incoming: crate::library::Incoming,
        dry_run: bool,
        reply: oneshot::Sender<Option<sursum_protocol::MergeReport>>,
    },
    CleanUpPictures {
        dry_run: bool,
        uploads: crate::assets::RecentUploads,
        reply: oneshot::Sender<Option<sursum_protocol::PictureCleanup>>,
    },
    SetPin {
        pin: crate::auth::PinHash,
        reply: oneshot::Sender<bool>,
    },
    AddDevice {
        name: String,
        token_hash: String,
        reply: oneshot::Sender<bool>,
    },
    DisplayPower {
        state: DisplayPowerState,
    },
    Ping {
        reply: oneshot::Sender<()>,
    },
    ScreenConnected {
        connected: bool,
    },
    RemoteGone {
        client_id: ClientId,
    },
    Devices {
        reply: oneshot::Sender<Vec<(String, String, String, String)>>,
    },
    RevokeDevice {
        device_id: String,
        reply: oneshot::Sender<Option<String>>,
    },
    Import {
        library: sursum_formats::opensong::LibraryImport,
        reply: oneshot::Sender<sursum_protocol::ImportReport>,
    },
}
