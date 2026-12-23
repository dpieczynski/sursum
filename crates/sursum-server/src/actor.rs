// SPDX-License-Identifier: GPL-3.0-or-later
//! The state actor: the single owner of the server state (ADR 0005).
//!
//! It runs on its own thread (SQLite is synchronous), receives requests over a channel, applies
//! them one at a time, saves the program position and publishes whole snapshots through
//! `watch` channels. A slow client simply skips intermediate snapshots.

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use anyhow::Context as _;
use sursum_core::fit::{Typeface, fit_deck};
use sursum_core::layout;
use sursum_core::model::{ItemKind, ServiceSet, SetItem, Song};
use sursum_core::program::{Context, Live, Outcome, Program, Rejection};
use sursum_core::search::SearchIndex;
use sursum_core::slides::{SlideRules, compile_song};
use sursum_core::versions::VersionId;
use sursum_protocol::{
    ClientId, CmdOutcome, Command, Deck, DeckId, DisplayPowerState, EndOfItem, ErrorCode, ItemId, LiveSlide,
    Overlay, Rect, RemoteState, Rev, SaveOutcome, ScreenLayout, ScreenProfile, ScreenState, SetId,
    SetItemView, SetView, SongDraft, SongId, SongSummary, TextFit,
};
use tokio::sync::{mpsc, oneshot, watch};

use crate::config::Config;
use crate::db::{Base, Database, RuntimeRecord, SavedProgram, SongSave};
use crate::demo;
use crate::editor;
use crate::platform::Platform;
use crate::sets::SetStore;

/// Handle to the actor, cheap to clone; one per WebSocket session.
#[derive(Clone)]
pub struct StateHandle {
    requests: mpsc::Sender<Request>,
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

enum Request {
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

/// Starts the actor thread with restored state.
pub fn spawn(config: &Config, database: Database, platform: &dyn Platform) -> anyhow::Result<StateHandle> {
    let mut state = AppState::load(config, database, platform)?;

    let (screen_tx, screen_rx) = watch::channel(Arc::new(state.screen_state()));
    let (remote_tx, remote_rx) = watch::channel(Arc::new(state.remote_state()));
    let (requests, mut inbox) = mpsc::channel::<Request>(64);

    std::thread::Builder::new()
        .name("state-actor".to_owned())
        .spawn(move || {
            let _exit_on_panic = ExitIfActorPanics;
            while let Some(request) = inbox.blocking_recv() {
                match request {
                    Request::Command { actor, base_rev, command, reply } => {
                        let (outcome, changed) = state.handle_command(&actor, base_rev, &command);
                        if changed {
                            screen_tx.send_replace(Arc::new(state.screen_state()));
                            remote_tx.send_replace(Arc::new(state.remote_state()));
                        }
                        let _ = reply.send(outcome);
                    }
                    Request::Search { query, limit, reply } => {
                        let _ = reply.send(state.search(&query, limit));
                    }
                    Request::Draft { song_id, reply } => {
                        let _ = reply.send(state.draft(&song_id));
                    }
                    Request::Preview { draft, reply } => {
                        let _ = reply.send(state.preview(&draft));
                    }
                    Request::SongsInReview { reply } => {
                        let _ = reply.send(state.songs_in_review());
                    }
                    Request::SongVersions { song_id, reply } => {
                        let _ = reply.send(state.song_versions(&song_id));
                    }
                    Request::SetVersions { set_id, reply } => {
                        let _ = reply.send(state.set_versions(&set_id));
                    }
                    Request::KeepVersion { song_id, version, reply } => {
                        let outcome = state.keep_version(&song_id, &version);
                        if matches!(outcome, SaveOutcome::Saved { .. }) {
                            screen_tx.send_replace(Arc::new(state.screen_state()));
                            remote_tx.send_replace(Arc::new(state.remote_state()));
                        }
                        let _ = reply.send(outcome);
                    }
                    Request::Export { reply } => {
                        let export = crate::library::collect(&state.database);
                        if let Err(error) = &export {
                            tracing::error!(?error, "could not export the library");
                        }
                        let _ = reply.send(export.ok());
                    }
                    Request::CleanUpPictures { dry_run, uploads, reply } => {
                        // Without the full list of what is in use, nothing is removed.
                        let cleanup = state.pictures_in_use().and_then(|in_use| {
                            let keep = |id: &sursum_protocol::AssetId| {
                                in_use.contains(id) || uploads.is_fresh(id, std::time::Instant::now())
                            };
                            Ok(crate::assets::remove_unused(&state.data_dir, keep, dry_run)?)
                        });
                        if let Err(error) = &cleanup {
                            tracing::error!(?error, "could not clean up pictures");
                        }
                        let _ = reply.send(cleanup.ok());
                    }
                    Request::Merge { incoming, dry_run, reply } => {
                        let report = state.merge(&incoming, dry_run);
                        if !dry_run {
                            screen_tx.send_replace(Arc::new(state.screen_state()));
                            remote_tx.send_replace(Arc::new(state.remote_state()));
                        }
                        let _ = reply.send(report);
                    }
                    Request::RemoteGone { client_id } => {
                        // A remote that turned calibration on and went away (closed, reloaded,
                        // battery dead) must not leave the test card on the church screen.
                        if state.calibrating_by.as_ref() == Some(&client_id) {
                            state.calibrating_by = None;
                            state.rev = state.rev.next();
                            screen_tx.send_replace(Arc::new(state.screen_state()));
                            remote_tx.send_replace(Arc::new(state.remote_state()));
                        }
                    }
                    Request::ScreenConnected { connected } => {
                        state.screen_connected = connected;
                        state.rev = state.rev.next();
                        remote_tx.send_replace(Arc::new(state.remote_state()));
                    }
                    Request::Ping { reply } => {
                        let _ = reply.send(());
                    }
                    Request::DisplayPower { state: power } => {
                        state.display_power = power;
                        state.rev = state.rev.next();
                        remote_tx.send_replace(Arc::new(state.remote_state()));
                    }
                    Request::SetPin { pin, reply } => {
                        let stored = state.database.set_setting(crate::auth::PIN_SETTING, &pin);
                        if let Err(error) = &stored {
                            tracing::error!(?error, "could not store the PIN");
                        } else {
                            tracing::info!("the PIN was set from a remote");
                        }
                        let _ = reply.send(stored.is_ok());
                    }
                    Request::AddDevice { name, token_hash, reply } => {
                        let id = format!("device-{}", uuid::Uuid::new_v4());
                        let stored = state.database.add_device(&id, &name, &token_hash);
                        if let Err(error) = &stored {
                            tracing::error!(?error, "could not store a paired device");
                        }
                        tracing::info!(device = %name, "a remote was paired");
                        let _ = reply.send(stored.is_ok());
                    }
                    Request::Devices { reply } => {
                        let devices = state.database.devices();
                        if let Err(error) = &devices {
                            tracing::error!(?error, "could not list devices");
                        }
                        let _ = reply.send(devices.unwrap_or_default());
                    }
                    Request::RevokeDevice { device_id, reply } => {
                        let hash = state.database.revoke_device(&device_id);
                        match &hash {
                            Ok(Some(_)) => tracing::info!(%device_id, "a remote was revoked"),
                            Ok(None) => {}
                            Err(error) => tracing::error!(?error, "could not revoke a device"),
                        }
                        let _ = reply.send(hash.ok().flatten());
                    }
                    Request::Import { library, reply } => {
                        let report = state.import(&library);
                        screen_tx.send_replace(Arc::new(state.screen_state()));
                        remote_tx.send_replace(Arc::new(state.remote_state()));
                        let _ = reply.send(report);
                    }
                    Request::SaveSong { draft, reply } => {
                        let outcome = state.save_song(&draft);
                        if matches!(outcome, SaveOutcome::Saved { .. }) {
                            screen_tx.send_replace(Arc::new(state.screen_state()));
                            remote_tx.send_replace(Arc::new(state.remote_state()));
                        }
                        let _ = reply.send(outcome);
                    }
                }
            }
        })
        .context("starting the state actor thread")?;

    Ok(StateHandle { requests, screen: screen_rx, remote: remote_rx })
}

/// Ends the process if the state actor panics. Without its actor the server would keep running
/// but answer nothing; exiting lets the service manager restart it, and the screen gets its slide
/// back (same boot: full restore, ADR 0003).
struct ExitIfActorPanics;

impl Drop for ExitIfActorPanics {
    fn drop(&mut self) {
        if std::thread::panicking() {
            tracing::error!("the state actor panicked; exiting so the server is restarted");
            std::process::exit(70);
        }
    }
}

/// Everything the server knows, owned by the actor thread.
struct AppState {
    songs: HashMap<SongId, Song>,
    /// Songs changed in two places that wait for review (ADR 0025).
    reviews: BTreeSet<SongId>,
    /// Sets changed in two places that wait for review (ADR 0025).
    set_reviews: BTreeSet<SetId>,
    /// Every church this device knows, by name (ADR 0025).
    churches: Vec<crate::db::Church>,
    /// The church this device serves; `None` until it is named.
    church: Option<sursum_protocol::ChurchId>,
    /// A device with a screen, or the desktop program's library (which shows every set).
    installation: sursum_protocol::Installation,
    index: SearchIndex,
    data_dir: std::path::PathBuf,
    sets: SetStore,
    program: Program,
    rev: Rev,
    layout: ScreenLayout,
    /// The profile `layout` was computed from (shown in the calibration panel).
    profile: ScreenProfile,
    /// The remote calibrating, while the screen shows the calibration pattern; never persisted.
    /// Calibration ends when that remote turns it off or disconnects.
    calibrating_by: Option<ClientId>,
    /// Last state reported by the display power task.
    display_power: DisplayPowerState,
    /// The parish logo for the logo overlay.
    logo: Option<sursum_protocol::AssetId>,
    /// The logo removed last, while `UndoRemoveLogo` can still bring it back: until another logo
    /// is set or the server stops. Never persisted, like the set store's undo.
    removed_logo: Option<sursum_protocol::AssetId>,
    /// True while a screen is connected.
    screen_connected: bool,
    /// What "next" does after an item's last slide (a device setting).
    end_of_item: EndOfItem,
    transition_ms: u32,
    rules: SlideRules,
    /// The slide font, for choosing font sizes (ADR 0031).
    typeface: Typeface,
    /// Fits already chosen, by deck and content rectangle: every snapshot carries the live and
    /// the next deck's fit, and a long deck is measured once instead of at every snapshot.
    fits: RefCell<HashMap<(DeckId, Rect), TextFit>>,
    boot_id: Option<String>,
    database: Database,
}

impl AppState {
    /// The state restored from the database (on a device's very first start, with the demo
    /// library).
    fn load(config: &Config, mut database: Database, platform: &dyn Platform) -> anyhow::Result<Self> {
        // On a device's very first start (only then) the library gets the demo songs and a demo
        // set with an id of its own: with a fixed id, two devices' demo sets would be one set.
        if database.setting::<bool>(STARTED_KEY).context("loading the first-start mark")?.is_none() {
            let demo_songs = demo::songs();
            for song in &demo_songs {
                database.save_song(song, Base::Current).context("storing demo songs")?;
            }
            database.save_set(&demo::set(&demo_songs, new_set_id())).context("storing the demo set")?;
            database.set_setting(STARTED_KEY, &true).context("marking the first start")?;
        }
        let churches = database.churches().context("loading the churches")?;
        let church = database.this_church().context("loading this device's church")?;
        let sets = database.load_sets().context("loading sets")?;
        let sets =
            sets.into_iter().filter(|set| shown_here(config.installation, church.as_ref(), set)).collect();
        let active_set = stored_active_set(&database).context("loading the active set")?;
        let songs = database.load_songs().context("loading the song library")?;
        let reviews =
            database.songs_in_review().context("loading the songs in review")?.into_iter().collect();
        let set_reviews =
            database.sets_in_review().context("loading the sets in review")?.into_iter().collect();
        tracing::info!(songs = songs.len(), "song library loaded");
        let saved_profile: Option<ScreenProfile> =
            database.setting(SCREEN_PROFILE_KEY).context("loading the screen profile")?;
        let profile = layout::fit_to_scene(&saved_profile.unwrap_or(UNCALIBRATED));
        let logo: Option<sursum_protocol::AssetId> = database
            .setting::<Option<sursum_protocol::AssetId>>(LOGO_KEY)
            .context("loading the logo")?
            .flatten();
        let end_of_item: EndOfItem =
            database.setting(END_OF_ITEM_KEY).context("loading the end-of-item setting")?.unwrap_or_default();
        let mut state = AppState {
            index: SearchIndex::build(&songs),
            data_dir: config.data_dir.clone(),
            songs: songs.into_iter().map(|song| (song.id.clone(), song)).collect(),
            reviews,
            set_reviews,
            churches,
            church,
            installation: config.installation,
            sets: SetStore::new(sets, active_set),
            program: Program::default(),
            rev: Rev(1),
            layout: layout_or_fallback(&profile),
            profile,
            calibrating_by: None,
            display_power: DisplayPowerState::Unknown,
            logo,
            removed_logo: None,
            screen_connected: false,
            end_of_item,
            transition_ms: config.transition_ms,
            rules: SlideRules::default(),
            typeface: sursum_font::bundled().context("reading the bundled slide font")?,
            fits: RefCell::new(HashMap::new()),
            boot_id: platform.boot_id(),
            database,
        };
        let record = state.database.load_runtime().context("loading runtime state")?;
        state.restore(record);
        Ok(state)
    }

    /// Pictures that must stay: the logo, every picture in any version of any set in the
    /// database (other churches' and those in review too), what can still be undone (a removed
    /// logo too), and what is on screen (a frozen copy may outlive its item).
    fn pictures_in_use(&self) -> anyhow::Result<std::collections::HashSet<sursum_protocol::AssetId>> {
        let live = self.program.live.iter().flat_map(|live| &live.deck.slides);
        let on_screen = live.filter_map(|slide| match &slide.body {
            sursum_protocol::SlideBody::Image { asset_id, .. } => Some(asset_id),
            _ => None,
        });
        let mut in_use = self.database.pictures_in_sets()?;
        let logos = self.logo.iter().chain(&self.removed_logo);
        in_use.extend(logos.chain(self.sets.pictures()).chain(on_screen).cloned());
        Ok(in_use)
    }

    /// Applies one command; returns its outcome and whether the state changed.
    fn handle_command(&mut self, actor: &ClientId, base_rev: Rev, command: &Command) -> (CmdOutcome, bool) {
        let result = match command {
            Command::ShowNow { song_id } => return self.show_now(actor, song_id),
            Command::AddSong { song_id } => self.insert_song(song_id, None).map(|_| ()),
            Command::AddText { title, text } => self.add_text(title, text),
            Command::AddImage { title, asset_id } => {
                if !crate::assets::exists(&self.data_dir, asset_id) {
                    return (CmdOutcome::Rejected { code: ErrorCode::NotFound }, false);
                }
                let title = if title.trim().is_empty() { "Obraz" } else { title.trim() };
                self.add_item(ItemKind::Image { title: title.to_owned(), asset_id: asset_id.clone() })
            }
            Command::AddBlank { title } => {
                let title = if title.trim().is_empty() { "Przerwa" } else { title.trim() };
                self.add_item(ItemKind::Blank { title: title.to_owned() })
            }
            Command::RemoveItem { item_id } => self.remove_item(item_id),
            Command::MoveItem { item_id, to_index } => {
                let to_index = *to_index as usize;
                self.change_sets(|sets| saved(sets.move_item(item_id, to_index), ErrorCode::NotFound))
            }
            Command::UndoRemove => self.change_sets(|sets| saved(sets.undo_remove(), ErrorCode::NotFound)),
            Command::NewSet { name, date } => checked_date(date.as_deref()).and_then(|date| {
                let church = self.church.clone();
                self.change_sets(|sets| {
                    Ok(SetWrite::Save(sets.create(new_set_id(), name, date, church).id.clone()))
                })
            }),
            Command::DateSet { set_id, date } => checked_date(date.as_deref()).and_then(|date| {
                self.change_sets(|sets| saved(sets.set_date(set_id, date), ErrorCode::NotFound))
            }),
            Command::CopySet { set_id, name, date, church } => {
                self.copy_set(set_id, name, date.as_deref(), church)
            }
            Command::ActivateSet { set_id } => self.change_sets(|sets| {
                if sets.activate(set_id) { Ok(SetWrite::Active) } else { Err(ErrorCode::NotFound) }
            }),
            Command::RenameSet { set_id, name } => {
                self.change_sets(|sets| saved(sets.rename(set_id, name), ErrorCode::NotFound))
            }
            Command::DeleteSet { set_id } => self.delete_set(set_id),
            Command::KeepSetVersion { set_id, version, add } => self.keep_set_version(set_id, version, add),
            Command::UndoDeleteSet => self.undo_delete_set(),
            Command::SetEndOfItem { mode } => {
                stored(self.database.set_setting(END_OF_ITEM_KEY, mode), "the end-of-item setting")
                    .map(|()| self.end_of_item = *mode)
            }
            Command::SetScreenProfile { profile } => self.set_screen_profile(profile),
            Command::DeleteSong { song_id } => match self.database.delete_song(song_id.as_str()) {
                Ok(true) => {
                    tracing::info!(%song_id, "song deleted");
                    self.reload_library();
                    Ok(())
                }
                Ok(false) => Err(ErrorCode::NotFound),
                Err(error) => stored(Err(error), "a song's deletion"),
            },
            Command::SetLogo { asset_id } => self.set_logo(asset_id.as_ref()),
            Command::UndoRemoveLogo => self.undo_remove_logo(),
            Command::Calibrate { on } => {
                self.calibrating_by = on.then(|| actor.clone());
                Ok(())
            }
            Command::NameChurch { name } => self.name_church(name),
            Command::UseChurch { church_id } => self.use_church(church_id),
            _ => return self.run_program_command(actor, base_rev, command),
        };
        match result {
            Ok(()) => {
                self.rev = self.rev.next();
                (CmdOutcome::Applied { rev: self.rev }, true)
            }
            Err(code) => (CmdOutcome::Rejected { code }, false),
        }
    }

    /// Changes the sets write-first: `change` works on a copy, what it changed is stored together
    /// with which set is active (one transaction), and only then does the copy replace the sets.
    /// A failed write leaves the sets (and what undo can bring back) as they were and refuses the
    /// command, so the remote is never told about a change that would vanish at the next start.
    /// The copy is cheap: a parish has tens of sets of a few dozen items.
    fn change_sets(
        &mut self,
        change: impl FnOnce(&mut SetStore) -> Result<SetWrite, ErrorCode>,
    ) -> Result<(), ErrorCode> {
        let mut staged = self.sets.clone();
        let write = change(&mut staged)?;
        let written = self.database.in_transaction(|database| {
            match &write {
                SetWrite::Active => {}
                SetWrite::Save(set_id) => {
                    database.save_set(staged.get(set_id).context("the changed set is missing")?)?;
                }
                SetWrite::Delete(set_id) => database.delete_set(set_id.as_str())?,
            }
            database.set_setting(ACTIVE_SET_KEY, &staged.active_id())
        });
        stored(written, "the sets")?;
        self.sets = staged;
        Ok(())
    }

    /// The church this device serves gets a name; the sets made before are moved to it in the
    /// same transaction.
    fn name_church(&mut self, name: &str) -> Result<(), ErrorCode> {
        let named = self.database.in_transaction(|database| {
            let church = database.name_church(name)?;
            if let Some(church) = &church {
                adopt_sets(database, church, None)?;
            }
            Ok(church)
        });
        stored(named, "the church's name")?.ok_or(ErrorCode::Unsupported)?;
        self.reload_churches();
        self.reload_sets();
        Ok(())
    }

    /// This device serves another church it knows. A device with a screen takes the sets it
    /// showed along (in the same transaction); the desktop program prepares sets for any church,
    /// so choosing one only changes which sets it lists and whose new sets are.
    fn use_church(&mut self, church_id: &sursum_protocol::ChurchId) -> Result<(), ErrorCode> {
        let left = self.church.clone();
        let takes_sets_along = self.installation == sursum_protocol::Installation::Screen;
        let used = self.database.in_transaction(|database| {
            let known = database.use_church(church_id)?;
            if known && takes_sets_along {
                adopt_sets(database, church_id, left.as_ref())?;
            }
            Ok(known)
        });
        if !stored(used, "this device's church")? {
            return Err(ErrorCode::NotFound);
        }
        self.reload_churches();
        self.reload_sets();
        Ok(())
    }

    /// Sets or (with `None`) removes the parish logo. A removed logo is remembered for
    /// `UndoRemoveLogo`; setting any logo forgets it, so undo never replaces a newer logo.
    fn set_logo(&mut self, asset_id: Option<&sursum_protocol::AssetId>) -> Result<(), ErrorCode> {
        if asset_id.is_some_and(|id| !crate::assets::exists(&self.data_dir, id)) {
            return Err(ErrorCode::NotFound);
        }
        stored(self.database.set_setting(LOGO_KEY, &asset_id), "the logo")?;
        let previous = std::mem::replace(&mut self.logo, asset_id.cloned());
        if asset_id.is_some() {
            self.removed_logo = None;
        } else if previous.is_some() {
            self.removed_logo = previous;
        }
        if self.program.settle_cover(self.logo.as_ref()) {
            self.save_program();
        }
        Ok(())
    }

    /// Brings back the logo removed last. The cover stays as it is: removing the logo turned a
    /// logo cover black, and undo does not put the logo back on screen by itself.
    fn undo_remove_logo(&mut self) -> Result<(), ErrorCode> {
        // A picture whose file is gone is refused by `set_logo` with `NotFound`, and undo is
        // over; a storage failure keeps undo possible, so the operator can try again.
        let removed = self.removed_logo.take().ok_or(ErrorCode::NotFound)?;
        let result = self.set_logo(Some(&removed));
        if matches!(result, Err(ErrorCode::StorageFailed)) {
            self.removed_logo = Some(removed);
        }
        result
    }

    /// Fits a new screen profile to the stage, validates, applies and stores it.
    fn set_screen_profile(&mut self, profile: &ScreenProfile) -> Result<(), ErrorCode> {
        let profile = layout::fit_to_scene(profile);
        let layout = layout::screen_layout(&profile).map_err(|_| ErrorCode::InvalidProfile)?;
        stored(self.database.set_setting(SCREEN_PROFILE_KEY, &profile), "the screen profile")?;
        self.layout = layout;
        self.profile = profile;
        Ok(())
    }

    /// Shows a song at once: its next occurrence in the active set if it is there (no
    /// duplicates), otherwise it is inserted right after the live item (or at the end).
    fn show_now(&mut self, actor: &ClientId, song_id: &SongId) -> (CmdOutcome, bool) {
        let anchor = self.program.live.as_ref().map(|live| live.item_id.clone());
        if let Some(item_id) = self.occurrence_of(song_id, anchor.as_ref()) {
            let command = Command::GoTo { item_id, slide_index: 0 };
            return self.run_program_command(actor, Rev(u32::MAX), &command);
        }
        // Checked before the song is inserted: a refused command must leave the set as it was.
        let has_slides = |song| !compile_song(song, &ItemId::from(""), None, self.rules).slides.is_empty();
        if !self.songs.get(song_id).is_some_and(has_slides) {
            return (CmdOutcome::Rejected { code: ErrorCode::NotFound }, false);
        }
        match self.insert_song(song_id, anchor.as_ref()) {
            Ok(item_id) => {
                // An explicit choice of the operator: never stale.
                let (outcome, _) = self.run_program_command(
                    actor,
                    Rev(u32::MAX),
                    &Command::GoTo { item_id, slide_index: 0 },
                );
                (outcome, true)
            }
            Err(code) => (CmdOutcome::Rejected { code }, false),
        }
    }

    /// The item of the active set showing `song_id`: the first one after `after` (the live item),
    /// else the first one at all.
    fn occurrence_of(&self, song_id: &SongId, after: Option<&ItemId>) -> Option<ItemId> {
        let set = self.sets.active()?;
        let shows =
            |item: &&SetItem| matches!(&item.kind, ItemKind::Song { song_id: id, .. } if id == song_id);
        let start = after.and_then(|id| set.position(id)).map_or(0, |position| position + 1);
        let later = set.items.iter().skip(start).find(shows);
        later.or_else(|| set.items.iter().find(shows)).map(|item| item.id.clone())
    }

    /// Deletes a set unless an item of it is on screen.
    fn delete_set(&mut self, set_id: &SetId) -> Result<(), ErrorCode> {
        let set = self.sets.get(set_id).ok_or(ErrorCode::NotFound)?;
        let live = self.program.live.as_ref().map(|live| &live.item_id);
        if live.is_some_and(|item_id| set.position(item_id).is_some()) {
            return Err(ErrorCode::SetOnScreen);
        }
        self.change_sets(|sets| {
            sets.delete(set_id);
            Ok(SetWrite::Delete(set_id.clone()))
        })?;
        self.set_reviews.remove(set_id);
        tracing::info!(%set_id, "set deleted");
        Ok(())
    }

    fn undo_delete_set(&mut self) -> Result<(), ErrorCode> {
        // Saving it again puts a live version on top of the deletion.
        let mut restored = None;
        self.change_sets(|sets| {
            let set = sets.undo_delete().ok_or(ErrorCode::NotFound)?;
            restored = Some(set.id.clone());
            Ok(SetWrite::Save(set.id.clone()))
        })?;
        tracing::info!(set_id = ?restored, "set restored");
        Ok(())
    }

    /// "Nowy zestaw z tego": a new, independent set with the same items (new item ids), for this
    /// device's church; the desktop program may choose the church. It becomes active.
    fn copy_set(
        &mut self,
        set_id: &SetId,
        name: &str,
        date: Option<&str>,
        church: &Option<sursum_protocol::ChurchId>,
    ) -> Result<(), ErrorCode> {
        let date = checked_date(date)?;
        let source = self.sets.get(set_id).ok_or(ErrorCode::NotFound)?;
        let church = match self.installation {
            sursum_protocol::Installation::Library => {
                church.clone().or_else(|| self.church.clone()).or_else(|| source.church.clone())
            }
            sursum_protocol::Installation::Screen => self.church.clone(),
        };
        let items =
            source.items.iter().map(|item| SetItem { id: new_item_id(), kind: item.kind.clone() }).collect();
        let name = if name.trim().is_empty() { source.name.clone() } else { name.trim().to_owned() };
        let copy = ServiceSet { id: new_set_id(), name, items, date, church };
        self.change_sets(|sets| Ok(SetWrite::Save(sets.add(copy).id.clone())))
    }

    /// The live versions of a set and the set each holds, best first (the shown one first);
    /// `None` for a set the database does not know.
    fn set_version_bodies(
        &self,
        set_id: &SetId,
    ) -> anyhow::Result<Option<Vec<(VersionId, bool, ServiceSet)>>> {
        let heads = self.database.set_heads(set_id)?;
        let Some(shown) = heads.current().map(|version| version.id().clone()) else { return Ok(None) };
        let versions = heads
            .ranked()
            .into_iter()
            .filter_map(|version| {
                let set = crate::db::set_from_body(set_id, version.live_body()?).ok()?;
                Some((version.id().clone(), version.id() == &shown, set))
            })
            .collect();
        Ok(Some(versions))
    }

    /// Every live version of a set this device shows, for the comparison screen.
    fn set_versions(&self, set_id: &SetId) -> Option<sursum_protocol::SetVersions> {
        self.sets.get(set_id)?;
        let versions = match self.set_version_bodies(set_id) {
            Ok(versions) => versions?,
            Err(error) => {
                tracing::error!(?error, "could not read a set's versions");
                return None;
            }
        };
        let sets: Vec<ServiceSet> = versions.iter().map(|(_, _, set)| set.clone()).collect();
        let views = versions
            .iter()
            .map(|(version, shown, set)| {
                let missing = sursum_core::set_review::items_missing_elsewhere(set, &sets);
                let items = set
                    .items
                    .iter()
                    .zip(missing)
                    .map(|(item, missing_elsewhere)| sursum_protocol::SetVersionItem {
                        item_id: item.id.clone(),
                        title: self.item_title(item),
                        kind: self.item_kind(item),
                        song_number: self.item_song_number(item),
                        missing_elsewhere,
                    })
                    .collect();
                sursum_protocol::SetVersionView {
                    version: version.as_str().to_owned(),
                    shown: *shown,
                    name: set.name.clone(),
                    date: set.date.clone(),
                    items,
                }
            })
            .collect();
        Some(sursum_protocol::SetVersions { set_id: set_id.clone(), versions: views })
    }

    /// The set review's "Zostaw tę": one version, with the items chosen from the others, replaces
    /// every version. Like an edit from another remote, it never changes the program (ADR 0005).
    fn keep_set_version(&mut self, set_id: &SetId, version: &str, add: &[ItemId]) -> Result<(), ErrorCode> {
        self.sets.get(set_id).ok_or(ErrorCode::NotFound)?;
        let keep = VersionId::parse(version).ok_or(ErrorCode::NotFound)?;
        let versions =
            stored(self.set_version_bodies(set_id), "the set review")?.ok_or(ErrorCode::NotFound)?;
        let (kept, others): (Vec<_>, Vec<_>) = versions.into_iter().partition(|(id, _, _)| id == &keep);
        let (_, _, kept) = kept.into_iter().next().ok_or(ErrorCode::NotFound)?;
        let others: Vec<ServiceSet> = others.into_iter().map(|(_, _, set)| set).collect();
        let result = sursum_core::set_review::keep_with_items(&kept, &others, add);
        // One write (a savepoint): the review ends completely or not at all.
        stored(self.database.resolve_set(&result), "a kept set version")?;
        tracing::info!(%set_id, "set reviewed");
        self.reload_sets();
        Ok(())
    }

    /// Reads the sets this device shows again, and which one is active, as a start would: memory
    /// and the next start then agree (after the desktop program chose another church and back,
    /// the set stored as active, not a fallback of the church in between).
    fn reload_sets(&mut self) {
        match self.database.sets_in_review() {
            Ok(reviews) => self.set_reviews = reviews.into_iter().collect(),
            Err(error) => tracing::error!(?error, "could not read the sets in review"),
        }
        match self.database.load_sets() {
            Ok(sets) => {
                let shown =
                    sets.into_iter().filter(|set| shown_here(self.installation, self.church.as_ref(), set));
                let active = stored_active_set(&self.database).unwrap_or_else(|error| {
                    tracing::error!(?error, "could not read the active set");
                    self.sets.active_id().cloned()
                });
                self.sets = SetStore::new(shown.collect(), active);
            }
            Err(error) => tracing::error!(?error, "could not read the sets"),
        }
    }

    /// Adds announcement slides; pages are separated by an empty line.
    fn add_text(&mut self, title: &str, text: &str) -> Result<(), ErrorCode> {
        let slides: Vec<String> =
            text.split("\n\n").map(str::trim).filter(|page| !page.is_empty()).map(str::to_owned).collect();
        if slides.is_empty() {
            return Err(ErrorCode::NotFound);
        }
        self.add_item(ItemKind::Text { title: title.trim().to_owned(), slides })
    }

    /// Adds an item at the end of the active set.
    fn add_item(&mut self, kind: ItemKind) -> Result<(), ErrorCode> {
        self.change_sets(|sets| saved(sets.insert(None, new_item_id(), kind), ErrorCode::NoActiveSet))
    }

    /// Removes an item from the active set. A live item stays on screen: the program only keeps
    /// its place for "next" (hard rule 4), and only once the removal is stored.
    fn remove_item(&mut self, item_id: &ItemId) -> Result<(), ErrorCode> {
        let index = self.sets.active().and_then(|set| set.position(item_id)).ok_or(ErrorCode::NotFound)?;
        self.change_sets(|sets| saved(sets.remove(item_id).map(|(_, set)| set), ErrorCode::NotFound))?;
        if let Some(set) = self.sets.active() {
            self.program.item_removed(item_id, index, set);
        }
        Ok(())
    }

    /// Inserts a song into the active set after `anchor` (or at the end); returns the new item.
    fn insert_song(&mut self, song_id: &SongId, anchor: Option<&ItemId>) -> Result<ItemId, ErrorCode> {
        if !self.songs.contains_key(song_id) {
            return Err(ErrorCode::NotFound);
        }
        let item_id = new_item_id();
        let kind = ItemKind::Song { song_id: song_id.clone(), order_override: None };
        self.change_sets(|sets| saved(sets.insert(anchor, item_id.clone(), kind), ErrorCode::NoActiveSet))?;
        Ok(item_id)
    }

    /// Runs a command that only changes the program (navigation, overlay).
    fn run_program_command(
        &mut self,
        actor: &ClientId,
        base_rev: Rev,
        command: &Command,
    ) -> (CmdOutcome, bool) {
        let new_rev = self.rev.next();
        let (songs, rules) = (&self.songs, self.rules);
        let deck_for = |item: &SetItem| compile_item(songs, rules, item);
        let context = Context {
            set: self.sets.active(),
            deck_for: &deck_for,
            end_of_item: self.end_of_item,
            logo: self.logo.as_ref(),
        };
        match self.program.execute(command, base_rev, actor, new_rev, &context) {
            Ok(Outcome::Changed) => {
                self.rev = new_rev;
                self.save_program();
                (CmdOutcome::Applied { rev: self.rev }, true)
            }
            Ok(Outcome::Unchanged) => (CmdOutcome::Applied { rev: self.rev }, false),
            Err(Rejection::Stale) => (CmdOutcome::Stale { rev: self.rev }, false),
            Err(Rejection::NotFound) => (CmdOutcome::Rejected { code: ErrorCode::NotFound }, false),
            Err(Rejection::NoActiveSet) => (CmdOutcome::Rejected { code: ErrorCode::NoActiveSet }, false),
            Err(Rejection::NotAProgramCommand) => {
                (CmdOutcome::Rejected { code: ErrorCode::Unsupported }, false)
            }
        }
    }

    /// Merges a library file after backing up the database, then reloads the library.
    fn merge(
        &mut self,
        incoming: &crate::library::Incoming,
        dry_run: bool,
    ) -> Option<sursum_protocol::MergeReport> {
        if !dry_run && let Err(error) = self.database.backup(&self.data_dir, "before-merge") {
            tracing::error!(?error, "could not back up before merging");
        }
        let (installation, church) = (self.installation, self.church.clone());
        let ours = move |set: &ServiceSet| shown_here(installation, church.as_ref(), set);
        let report = crate::library::merge(&mut self.database, incoming, dry_run, &ours);
        if let Err(error) = &report {
            tracing::error!(?error, "merging failed");
        }
        if !dry_run {
            self.reload_library();
            self.reload_churches();
            self.reload_sets();
        }
        report.ok()
    }

    /// Re-reads the churches and which one this device serves.
    fn reload_churches(&mut self) {
        match (self.database.churches(), self.database.this_church()) {
            (Ok(churches), Ok(church)) => {
                self.churches = churches;
                self.church = church;
            }
            (Err(error), _) | (_, Err(error)) => tracing::error!(?error, "could not read the churches"),
        }
    }

    /// Re-reads all songs from the database and rebuilds the search index.
    fn reload_library(&mut self) {
        match self.database.load_songs() {
            Ok(songs) => {
                self.index = SearchIndex::build(&songs);
                self.songs = songs.into_iter().map(|song| (song.id.clone(), song)).collect();
            }
            Err(error) => tracing::error!(?error, "could not reload the song library"),
        }
        match self.database.songs_in_review() {
            Ok(reviews) => self.reviews = reviews.into_iter().collect(),
            Err(error) => tracing::error!(?error, "could not read the songs in review"),
        }
        self.rev = self.rev.next();
    }

    /// Imports songs after backing up the database, then reloads the library and the index.
    fn import(&mut self, library: &sursum_formats::opensong::LibraryImport) -> sursum_protocol::ImportReport {
        if let Err(error) = self.database.backup(&self.data_dir, "before-import") {
            tracing::error!(?error, "could not back up before importing");
        }
        let report = match crate::import::store(&mut self.database, library, self.church.as_ref()) {
            Ok((report, sets)) => {
                for set in sets {
                    self.sets.upsert(set);
                }
                // A start without a stored choice would pick the newest set instead. Only with new
                // sets: the stored choice may be another church's.
                if !library.sets.is_empty() {
                    let active = self.database.set_setting(ACTIVE_SET_KEY, &self.sets.active_id());
                    let _ = stored(active, "the active set");
                }
                report
            }
            Err(error) => {
                tracing::error!(?error, "could not store the import");
                let problem = sursum_protocol::ImportProblem {
                    file: String::new(),
                    line: None,
                    code: sursum_protocol::ImportProblemCode::StorageFailed,
                };
                sursum_protocol::ImportReport { problems: vec![problem], ..Default::default() }
            }
        };
        self.reload_library();
        report
    }

    fn draft(&self, song_id: &SongId) -> Option<SongDraft> {
        let song = self.songs.get(song_id)?;
        let version = self.database.song_version(song_id.as_str()).ok().flatten()?;
        Some(editor::draft_of(song, &version))
    }

    fn preview(&self, draft: &SongDraft) -> sursum_protocol::DraftPreview {
        editor::preview(draft, &self.layout, &self.typeface)
    }

    /// Saves a draft as a new version built on the one the editor loaded (ADR 0025); refused if
    /// that version was replaced meanwhile. The program keeps its frozen deck until the next
    /// navigation (ADR 0005).
    fn save_song(&mut self, draft: &SongDraft) -> SaveOutcome {
        let loaded = match (&draft.song_id, &draft.base_version) {
            (Some(_), Some(version)) => match VersionId::parse(version) {
                Some(version) => Some(version),
                None => return SaveOutcome::Invalid { reason: "bad_version".to_owned() },
            },
            (Some(_), None) => return SaveOutcome::Invalid { reason: "bad_version".to_owned() },
            (None, _) => None,
        };
        let id = draft.song_id.clone().unwrap_or_else(|| SongId(format!("song-{}", uuid::Uuid::new_v4())));
        let (song, _) = editor::song_from_draft(draft, id.clone(), self.songs.get(&id));
        if let Some(reason) = editor::validation_error(&song) {
            return SaveOutcome::Invalid { reason: reason.to_owned() };
        }
        let base = loaded.as_ref().map_or(Base::Current, Base::Loaded);
        let version = match self.database.save_song(&song, base) {
            Ok(SongSave::Created(version) | SongSave::Changed(version) | SongSave::Unchanged(version)) => {
                version
            }
            Ok(SongSave::Outdated) => return SaveOutcome::Conflict,
            Err(error) => return SaveOutcome::Invalid { reason: format!("database: {error}") },
        };
        self.reload_library();
        SaveOutcome::Saved { song_id: id, version: version.as_str().to_owned() }
    }

    /// The songs in review, by title.
    fn songs_in_review(&self) -> Vec<SongSummary> {
        let mut songs: Vec<SongSummary> = self
            .reviews
            .iter()
            .filter_map(|id| self.songs.get(id))
            .map(|song| song_summary(song, true))
            .collect();
        songs.sort_by(|a, b| a.title.cmp(&b.title));
        songs
    }

    /// Every live version of a song, best first (the shown one first), in the editor's text
    /// form.
    fn song_versions(&self, song_id: &SongId) -> Option<sursum_protocol::SongVersions> {
        let heads = self.database.song_heads(song_id).ok()?;
        let shown = heads.current()?.id().clone();
        let versions = heads
            .ranked()
            .into_iter()
            .filter_map(|version| {
                let song = crate::db::song_from_body(song_id, version.live_body()?).ok()?;
                let draft = editor::draft_of(&song, version.id());
                Some(sursum_protocol::SongVersionView {
                    version: version.id().as_str().to_owned(),
                    shown: version.id() == &shown,
                    title: draft.title,
                    number: draft.number,
                    presentation: draft.presentation,
                    lyrics: draft.lyrics,
                })
            })
            .collect();
        Some(sursum_protocol::SongVersions { song_id: song_id.clone(), versions })
    }

    /// The review's "Zostaw tę": one version replaces the others.
    fn keep_version(&mut self, song_id: &SongId, version: &str) -> SaveOutcome {
        let Some(keep) = VersionId::parse(version) else {
            return SaveOutcome::Invalid { reason: "bad_version".to_owned() };
        };
        match self.database.keep_song_version(song_id, &keep) {
            Ok(Some(resolved)) => {
                self.reload_library();
                SaveOutcome::Saved { song_id: song_id.clone(), version: resolved.as_str().to_owned() }
            }
            Ok(None) => SaveOutcome::Conflict,
            Err(error) => SaveOutcome::Invalid { reason: format!("database: {error}") },
        }
    }

    fn search(&self, query: &str, limit: usize) -> Vec<SongSummary> {
        self.index
            .query(query, limit)
            .into_iter()
            .filter_map(|hit| self.songs.get(&hit.song_id))
            .map(|song| song_summary(song, self.reviews.contains(&song.id)))
            .collect()
    }

    /// Restores the program position saved before the last stop (ADR 0003): after a process
    /// restart in the same boot everything comes back; after a reboot the position comes back
    /// under the logo, or under black on a device without a logo.
    fn restore(&mut self, record: Option<RuntimeRecord>) {
        let Some(record) = record else { return };
        let same_boot = self.boot_id.is_some() && record.boot_id == self.boot_id;
        self.program.overlay = if same_boot { record.program.overlay } else { Overlay::Logo };
        let settled = self.program.settle_cover(self.logo.as_ref());
        let saved = record.program;
        if !same_boot || settled {
            // Store the cover this boot starts with: a restart later in the same boot must not
            // take it for a reboot, nor bring back a logo cover that was settled to black (a logo
            // uploaded meanwhile would then appear on screen without anyone pressing LOGO).
            let now = SavedProgram { overlay: self.program.overlay, ..saved.clone() };
            if let Err(error) = self.database.save_runtime(&now, self.boot_id.as_deref()) {
                tracing::error!(?error, "could not save the restored cover");
            }
        }
        // The record names the set holding the live item; if that set no longer holds it (or the
        // record named the active set, as before the live item's own set was stored), look in
        // every set: item ids are unique across sets.
        let item = saved.item_id.as_ref().and_then(|item_id| {
            let in_set = |set: &ServiceSet| set.items.iter().find(|item| &item.id == item_id).cloned();
            saved
                .set_id
                .as_ref()
                .and_then(|set_id| self.sets.get(set_id))
                .and_then(in_set)
                .or_else(|| self.sets.holding(item_id).and_then(in_set))
        });
        let Some(item) = item else { return };
        let Some(deck) = compile_item(&self.songs, self.rules, &item).filter(|deck| !deck.slides.is_empty())
        else {
            return;
        };
        let slide_index = saved
            .slide_key
            .as_ref()
            .and_then(|key| deck.slides.iter().position(|slide| &slide.key == key))
            .unwrap_or(0);
        self.program.live = Some(Live { gap: saved.gap, ..Live::at(item.id, deck, slide_index) });
        tracing::info!(same_boot, "restored the program position");
    }

    fn save_program(&self) {
        let live = self.program.live.as_ref();
        let saved = SavedProgram {
            // The set holding the live item, which need not be the active set: switching sets
            // leaves the program alone (ADR 0005).
            set_id: live.and_then(|live| self.sets.holding(&live.item_id)).map(|set| set.id.clone()),
            item_id: live.map(|live| live.item_id.clone()),
            slide_key: live.map(|live| live.deck.slides[live.slide_index].key.clone()),
            overlay: self.program.overlay,
            gap: live.is_some_and(|live| live.gap),
        };
        if let Err(error) = self.database.save_runtime(&saved, self.boot_id.as_deref()) {
            tracing::error!(?error, "could not save the program position");
        }
    }

    fn screen_state(&self) -> ScreenState {
        ScreenState {
            rev: self.rev,
            live: self.program.live.as_ref().map(|live| self.live_slide(live)),
            overlay: self.program.overlay,
            transition_ms: self.transition_ms,
            layout: self.layout.clone(),
            calibration: self.calibrating_by.as_ref().map(|_| self.profile.clone()),
            logo: self.logo.clone(),
        }
    }

    fn remote_state(&self) -> RemoteState {
        let (songs, rules) = (&self.songs, self.rules);
        let deck_for = |item: &SetItem| compile_item(songs, rules, item);
        let context = Context {
            set: self.sets.active(),
            deck_for: &deck_for,
            end_of_item: self.end_of_item,
            logo: self.logo.as_ref(),
        };
        let next = self.program.peek_next(&context);
        RemoteState {
            rev: self.rev,
            program: self.screen_state(),
            next: next.as_ref().map(|live| self.live_slide(live)),
            active_set: self.sets.active().map(|set| self.set_view(set)),
            sets: self.sets.summaries(&self.set_reviews),
            can_undo: self.sets.can_undo(),
            display_power: self.display_power.clone(),
            screen_profile: self.profile.clone(),
            screen_connected: self.screen_connected,
            next_step: self.program.step_to(next.as_ref()),
            steps: self.program.available_steps(&context),
            end_of_item: self.end_of_item,
            songs_to_review: u32::try_from(self.reviews.len()).unwrap_or(u32::MAX),
            church: self
                .church
                .as_ref()
                .and_then(|id| self.churches.iter().find(|church| &church.id == id))
                .map(church_view),
            churches: self.churches.iter().map(church_view).collect(),
        }
    }

    fn set_view(&self, set: &ServiceSet) -> SetView {
        let items = set
            .items
            .iter()
            .enumerate()
            .map(|(index, item)| SetItemView {
                item_id: item.id.clone(),
                number: index as u32 + 1,
                title: self.item_title(item),
                kind: self.item_kind(item),
                song_id: match &item.kind {
                    ItemKind::Song { song_id, .. } => Some(song_id.clone()),
                    _ => None,
                },
                song_number: self.item_song_number(item),
            })
            .collect();
        SetView {
            set_id: set.id.clone(),
            name: set.name.clone(),
            items,
            date: set.date.clone(),
            review: self.set_reviews.contains(&set.id),
        }
    }

    fn item_kind(&self, item: &SetItem) -> sursum_protocol::SetItemKind {
        use sursum_protocol::SetItemKind;
        match &item.kind {
            ItemKind::Song { song_id, .. } if self.songs.contains_key(song_id) => SetItemKind::Song,
            ItemKind::Song { .. } => SetItemKind::MissingSong,
            ItemKind::Text { .. } => SetItemKind::Text,
            ItemKind::Image { .. } => SetItemKind::Image,
            ItemKind::Blank { .. } => SetItemKind::Pause,
        }
    }

    /// The songbook number of a song item's song, if it has one.
    fn item_song_number(&self, item: &SetItem) -> Option<String> {
        let ItemKind::Song { song_id, .. } = &item.kind else { return None };
        self.songs.get(song_id)?.songbooks.first().map(|entry| entry.entry.clone())
    }

    fn item_title(&self, item: &SetItem) -> String {
        match &item.kind {
            ItemKind::Song { song_id, .. } => {
                self.songs.get(song_id).map(|song| song.title().to_owned()).unwrap_or_default()
            }
            other => other.own_title().unwrap_or_default().to_owned(),
        }
    }

    /// A live position as the clients get it, with its deck fitted to the content rectangle.
    fn live_slide(&self, live: &Live) -> LiveSlide {
        LiveSlide {
            deck: live.deck.clone(),
            slide_index: live.slide_index as u32,
            gap: live.gap,
            fit: self.fit(&live.deck),
        }
    }

    /// The fit of `deck` in the current content rectangle, from the cache when it was chosen
    /// before. A deck id is a hash of everything drawn, so an edited song is a new entry; the
    /// cache is emptied when it grows past a service's worth of decks.
    fn fit(&self, deck: &Deck) -> TextFit {
        let key = (deck.deck_id.clone(), self.layout.content);
        if let Some(fit) = self.fits.borrow().get(&key) {
            return fit.clone();
        }
        let fit = fit_deck(deck, self.layout.content, &self.typeface);
        let mut fits = self.fits.borrow_mut();
        if fits.len() >= FIT_CACHE_DECKS {
            fits.clear();
        }
        fits.insert(key, fit.clone());
        fit
    }
}

/// How a church is listed in the remote.
fn church_view(church: &crate::db::Church) -> sursum_protocol::ChurchView {
    sursum_protocol::ChurchView { church_id: church.id.clone(), name: church.name.clone() }
}

/// How a song is listed in search results.
fn song_summary(song: &Song, review: bool) -> SongSummary {
    let first_line =
        song.verses.iter().flat_map(|verse| &verse.blocks).flat_map(|block| block.texts()).next();
    SongSummary {
        song_id: song.id.clone(),
        title: song.title().to_owned(),
        number: song.songbooks.first().map(|entry| entry.entry.clone()),
        first_line: first_line.unwrap_or_default().to_owned(),
        review,
    }
}

/// A set date from the remote, checked; `Err(InvalidDate)` for anything else than
/// `YYYY-MM-DD[THH:MM]`. Empty text clears the date.
fn checked_date(date: Option<&str>) -> Result<Option<String>, ErrorCode> {
    match date.map(str::trim).filter(|date| !date.is_empty()) {
        None => Ok(None),
        Some(date) if sursum_core::model::is_set_date(date) => Ok(Some(date.to_owned())),
        Some(_) => Err(ErrorCode::InvalidDate),
    }
}

/// True if this device shows `set`: its church's sets and those made before a church was named
/// (ADR 0025). The desktop program shows the sets of the church chosen in its Zestaw view, or
/// every set until one is chosen.
fn shown_here(
    installation: sursum_protocol::Installation,
    church: Option<&sursum_protocol::ChurchId>,
    set: &ServiceSet,
) -> bool {
    let nothing_chosen = installation == sursum_protocol::Installation::Library && church.is_none();
    nothing_chosen || set.church.is_none() || set.church.as_ref() == church
}

/// A storage result as a command outcome: a failed write is logged and refused, so the change
/// is neither applied in memory nor reported as done (it would vanish at the next start).
fn stored<T>(result: anyhow::Result<T>, what: &str) -> Result<T, ErrorCode> {
    result.map_err(|error| {
        tracing::error!(?error, "could not store {what}");
        ErrorCode::StorageFailed
    })
}

/// The set stored as active; `None` also when no set was left to be active (stored as `null`).
fn stored_active_set(database: &Database) -> anyhow::Result<Option<SetId>> {
    Ok(database.setting::<Option<SetId>>(ACTIVE_SET_KEY)?.flatten())
}

/// What a set command changed, stored before the change is kept (`AppState::change_sets`).
/// Which set is active is always stored with it.
enum SetWrite {
    /// Only which set is active.
    Active,
    /// A set's content: a new version on top of the shown one.
    Save(SetId),
    /// A set was deleted (a version replacing its heads).
    Delete(SetId),
}

/// The write for a command that changed one set, or `missing` if the store refused it (`None`:
/// no such set or item, or no active set).
fn saved(set: Option<&ServiceSet>, missing: ErrorCode) -> Result<SetWrite, ErrorCode> {
    set.map(|set| SetWrite::Save(set.id.clone())).ok_or(missing)
}

/// After the device's church changed: sets made before it was named, or for the church it left,
/// become `church`'s sets (a version each). Runs inside the transaction that changed the church.
fn adopt_sets(
    database: &mut Database,
    church: &sursum_protocol::ChurchId,
    left: Option<&sursum_protocol::ChurchId>,
) -> anyhow::Result<()> {
    for mut set in database.load_sets()? {
        if set.church.is_none() || set.church.as_ref() == left {
            set.church = Some(church.clone());
            database.save_set(&set).with_context(|| format!("moving set {} to this church", set.id))?;
        }
    }
    Ok(())
}

/// A new, globally unique set id (sets travel between devices).
fn new_set_id() -> SetId {
    SetId(format!("set-{}", uuid::Uuid::new_v4()))
}

/// A new, globally unique item id (sets travel between devices).
fn new_item_id() -> ItemId {
    ItemId(format!("item-{}", uuid::Uuid::new_v4()))
}

/// How many fitted decks the state keeps (`AppState::fit`): more than a service shows.
const FIT_CACHE_DECKS: usize = 64;

/// The settings key holding the active set.
const ACTIVE_SET_KEY: &str = "active_set";
/// Settings key of what "next" does after an item's last slide.
const END_OF_ITEM_KEY: &str = "end_of_item";
/// Settings key of the parish logo (an asset id).
const LOGO_KEY: &str = "logo";
/// Settings key of the screen profile calibrated from a remote (its only source, ADR 0008).
const SCREEN_PROFILE_KEY: &str = "screen_profile";
/// Settings key marking that the device has started once (the demo set is made only then).
const STARTED_KEY: &str = "started";
/// The screen until the calibration panel saves a profile: 48 px margins, no exclusion zones.
const UNCALIBRATED: ScreenProfile =
    ScreenProfile { safe_area: sursum_protocol::Insets::uniform(48), exclusions: Vec::new() };

/// Compiles the deck for a set item.
fn compile_item(songs: &HashMap<SongId, Song>, rules: SlideRules, item: &SetItem) -> Option<Deck> {
    sursum_core::slides::compile_item(item, |song_id| songs.get(song_id), rules)
}

/// The layout for a profile, or the plain safe area if the profile is invalid (logged).
fn layout_or_fallback(profile: &ScreenProfile) -> ScreenLayout {
    match layout::screen_layout(profile) {
        Ok(layout) => layout,
        Err(error) => {
            tracing::error!(%error, "invalid screen profile; ignoring exclusion zones");
            let without_zones = ScreenProfile { exclusions: Vec::new(), ..profile.clone() };
            let content = layout::content_region(&without_zones).unwrap_or(Rect::SCENE);
            ScreenLayout { content, masks: Vec::new() }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::FixedPlatform;

    /// A freshly started device with a screen (demo songs and the demo set, which is active)
    /// with its data folder.
    fn started() -> (tempfile::TempDir, AppState) {
        started_as(sursum_protocol::Installation::Screen)
    }

    fn started_as(installation: sursum_protocol::Installation) -> (tempfile::TempDir, AppState) {
        let dir = tempfile::tempdir().unwrap();
        let state = load(dir.path(), installation);
        (dir, state)
    }

    /// The state as a start in `data_dir` restores it.
    fn load(data_dir: &std::path::Path, installation: sursum_protocol::Installation) -> AppState {
        let config = Config { installation, ..Config::with_data_dir(data_dir) };
        let platform = FixedPlatform(Some("boot-1".to_owned()));
        AppState::load(&config, Database::open(data_dir).unwrap(), &platform).unwrap()
    }

    /// Makes the device know another church, as a library file from its devices would.
    fn learn_church(state: &mut AppState, name: &str) -> sursum_protocol::ChurchId {
        let elsewhere = Database::in_memory().unwrap();
        let church = elsewhere.name_church(name).unwrap().unwrap();
        let heads = elsewhere.church_heads(&church).unwrap();
        let known = state.database.church_heads(&church).unwrap();
        state.database.store_church_heads(&church, &known, &heads).unwrap();
        state.reload_churches();
        church
    }

    fn apply(state: &mut AppState, command: &Command) -> CmdOutcome {
        let rev = state.rev;
        state.handle_command(&ClientId::from("organist"), rev, command).0
    }

    fn applied(state: &mut AppState, command: &Command) {
        let outcome = apply(state, command);
        assert!(matches!(outcome, CmdOutcome::Applied { .. }), "{command:?}: {outcome:?}");
    }

    fn active_set(state: &AppState) -> SetId {
        state.sets.active_id().cloned().unwrap()
    }

    /// The id of the active set's item at 1-based `number`.
    fn item_number(state: &AppState, number: usize) -> ItemId {
        state.sets.active().unwrap().items[number - 1].id.clone()
    }

    /// Everything a remote, the screen, the program and the next start would see.
    #[derive(Debug, PartialEq)]
    struct Everything {
        remote: RemoteState,
        screen: ScreenState,
        program: Program,
        stored_sets: Vec<ServiceSet>,
        stored_active: Option<SetId>,
        stored_churches: Vec<crate::db::Church>,
        stored_church: Option<sursum_protocol::ChurchId>,
    }

    fn everything(state: &AppState) -> Everything {
        Everything {
            remote: state.remote_state(),
            screen: state.screen_state(),
            program: state.program.clone(),
            stored_sets: state.database.load_sets().unwrap(),
            stored_active: stored_active_set(&state.database).unwrap(),
            stored_churches: state.database.churches().unwrap(),
            stored_church: state.database.this_church().unwrap(),
        }
    }

    #[test]
    fn set_commands_are_refused_and_change_nothing_when_a_write_fails() {
        let (dir, mut state) = started();
        let demo = active_set(&state);
        applied(&mut state, &Command::NameChurch { name: "Tulce".into() });
        let elsewhere = learn_church(&mut state, "Gowarzewo");
        applied(&mut state, &Command::NewSet { name: "Środa".into(), date: None });
        let other = active_set(&state);
        applied(&mut state, &Command::NewSet { name: "Piątek".into(), date: None });
        let doomed = active_set(&state);
        applied(&mut state, &Command::ActivateSet { set_id: demo.clone() });
        applied(&mut state, &Command::DeleteSet { set_id: doomed });
        applied(&mut state, &Command::Next);
        // The second song leaves the set (undo can bring it back), so "show now" inserts it.
        let (first, third) = (item_number(&state, 1), item_number(&state, 3));
        let second = item_number(&state, 2);
        applied(&mut state, &Command::RemoveItem { item_id: second });
        let removed_song = state.songs.keys().find(|id| state.occurrence_of(id, None).is_none()).cloned();
        let picture = crate::assets::store(dir.path(), b"\x89PNG\r\n\x1a\nsynthetic").unwrap();
        let version = state.database.set_heads(&demo).unwrap().current().unwrap().id().as_str().to_owned();
        let before = everything(&state);

        state.database.refuse_writes(true).unwrap();
        let commands = [
            Command::ShowNow { song_id: removed_song.unwrap() },
            Command::AddSong { song_id: state.songs.keys().next().cloned().unwrap() },
            Command::AddText { title: "Ogłoszenia".into(), text: "Kolekta".into() },
            Command::AddImage { title: String::new(), asset_id: picture },
            Command::AddBlank { title: String::new() },
            // The live item: the program must not move its place for "next" either.
            Command::RemoveItem { item_id: first },
            Command::MoveItem { item_id: third, to_index: 0 },
            Command::UndoRemove,
            Command::NewSet { name: "Niedziela".into(), date: Some("2026-11-29".into()) },
            Command::DateSet { set_id: demo.clone(), date: Some("2026-11-29".into()) },
            Command::CopySet { set_id: demo.clone(), name: "Kopia".into(), date: None, church: None },
            Command::ActivateSet { set_id: other.clone() },
            Command::RenameSet { set_id: demo.clone(), name: "Niedziela".into() },
            Command::DeleteSet { set_id: other },
            Command::UndoDeleteSet,
            Command::KeepSetVersion { set_id: demo, version, add: Vec::new() },
            Command::NameChurch { name: "Parafia w Tulcach".into() },
            Command::UseChurch { church_id: elsewhere },
        ];
        for command in commands {
            let outcome = apply(&mut state, &command);
            assert_eq!(outcome, CmdOutcome::Rejected { code: ErrorCode::StorageFailed }, "{command:?}");
            assert_eq!(everything(&state), before, "{command:?} changed the state");
        }

        // What undo can bring back survived the refused attempts.
        state.database.refuse_writes(false).unwrap();
        applied(&mut state, &Command::UndoRemove);
        applied(&mut state, &Command::UndoDeleteSet);
        assert_eq!(state.database.load_sets().unwrap().len(), 3);
    }

    #[test]
    fn show_now_of_a_song_without_slides_is_refused_and_changes_nothing() {
        let (_dir, mut state) = started();
        let song_id = SongId::from("no-lyrics");
        let (song, _) = editor::song_from_draft(&SongDraft::default(), song_id.clone(), None);
        state.songs.insert(song_id.clone(), song);
        let before = everything(&state);
        let outcome = apply(&mut state, &Command::ShowNow { song_id });
        assert_eq!(outcome, CmdOutcome::Rejected { code: ErrorCode::NotFound });
        assert_eq!(everything(&state), before);
    }

    #[test]
    fn a_stored_set_change_is_kept_together_with_the_active_set() {
        let (_dir, mut state) = started();
        applied(&mut state, &Command::NewSet { name: "Środa".into(), date: None });
        let created = active_set(&state);
        applied(&mut state, &Command::AddText { title: "Ogłoszenia".into(), text: "Kolekta".into() });
        let stored = state.database.load_sets().unwrap();
        let stored = stored.iter().find(|set| set.id == created).unwrap();
        assert_eq!(Some(stored), state.sets.get(&created));
        assert_eq!(stored_active_set(&state.database).unwrap(), Some(created));
    }

    #[test]
    fn a_device_whose_last_set_was_deleted_starts_again_without_an_active_set() {
        let (dir, mut state) = started();
        let demo = active_set(&state);
        applied(&mut state, &Command::DeleteSet { set_id: demo });
        assert_eq!(state.sets.active_id(), None);
        drop(state);
        let state = load(dir.path(), sursum_protocol::Installation::Screen);
        assert_eq!(state.sets.active_id(), None);
        assert!(state.remote_state().sets.is_empty());
    }

    #[test]
    fn the_set_active_after_an_import_is_still_active_after_a_restart() {
        let mut library = sursum_formats::opensong::LibraryImport::default();
        for name in ["Niedziela", "Środa"] {
            let set = format!("<set name=\"{name}\"><slide_groups/></set>");
            sursum_formats::opensong::add_set_file(&mut library, name, set.as_bytes());
        }
        // With the demo set still active, and with no set left.
        for delete_demo in [false, true] {
            let (dir, mut state) = started();
            if delete_demo {
                let demo = active_set(&state);
                applied(&mut state, &Command::DeleteSet { set_id: demo });
            }
            assert_eq!(state.import(&library).sets, 2);
            let active = active_set(&state);
            drop(state);
            let restarted = load(dir.path(), sursum_protocol::Installation::Screen);
            assert_eq!(restarted.sets.active_id(), Some(&active), "demo set deleted: {delete_demo}");
        }
    }

    #[test]
    fn after_choosing_another_church_and_back_the_active_set_is_the_one_a_start_picks() {
        let installation = sursum_protocol::Installation::Library;
        let (dir, mut state) = started_as(installation);
        applied(&mut state, &Command::NameChurch { name: "Tulce".into() });
        let tulce = state.church.clone().unwrap();
        let gowarzewo = learn_church(&mut state, "Gowarzewo");
        applied(&mut state, &Command::NewSet { name: "Środa".into(), date: None });
        let chosen = active_set(&state);
        applied(&mut state, &Command::NewSet { name: "Piątek".into(), date: None });
        applied(&mut state, &Command::ActivateSet { set_id: chosen.clone() });

        // Gowarzewo has no sets yet: nothing is active there, and nothing is stored about it.
        applied(&mut state, &Command::UseChurch { church_id: gowarzewo });
        assert_eq!(state.sets.active_id(), None);
        state.import(&sursum_formats::opensong::LibraryImport::default());
        applied(&mut state, &Command::UseChurch { church_id: tulce });
        assert_eq!(state.sets.active_id(), Some(&chosen));
        drop(state);
        assert_eq!(load(dir.path(), installation).sets.active_id(), Some(&chosen));
    }

    #[test]
    fn the_live_deck_is_fitted_to_the_content_rectangle_and_refitted_when_it_changes() {
        let (_dir, mut state) = started();
        applied(&mut state, &Command::GoToItemNumber { number: 2 });
        applied(&mut state, &Command::Next);
        let screen = state.screen_state();
        let live = screen.live.expect("a live slide");
        assert_eq!(live.fit, fit_deck(&live.deck, screen.layout.content, &state.typeface));
        let next = state.remote_state().next.expect("a next slide");
        assert_eq!(next.fit, fit_deck(&next.deck, screen.layout.content, &state.typeface));

        // A zone takes most of the width: the same frozen deck gets smaller text.
        let zone = sursum_protocol::ExclusionZone {
            name: "Filar".into(),
            rect: Rect::new(0, 0, 1200, 1080),
            mask: sursum_protocol::MaskMode::Black,
        };
        let profile =
            ScreenProfile { safe_area: sursum_protocol::Insets::uniform(48), exclusions: vec![zone] };
        applied(&mut state, &Command::SetScreenProfile { profile });
        let narrow = state.screen_state().live.expect("a live slide");
        assert_eq!(narrow.deck, live.deck);
        assert!(narrow.fit.font_px < live.fit.font_px, "{:?} vs {:?}", narrow.fit, live.fit);
    }

    #[test]
    fn the_editor_preview_is_fitted_like_the_screen() {
        let (_dir, state) = started();
        let draft =
            SongDraft { title: "Próba".into(), lyrics: "[V1]\n Krótko".into(), ..SongDraft::default() };
        let preview = state.preview(&draft);
        assert_eq!(preview.fit, fit_deck(&preview.deck, state.layout.content, &state.typeface));
        assert_eq!(preview.layout, state.layout, "the layout it was fitted for");
    }
}
