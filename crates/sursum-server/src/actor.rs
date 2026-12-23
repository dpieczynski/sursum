// SPDX-License-Identifier: GPL-3.0-or-later
//! The state actor: the single owner of the server state (ADR 0005).
//!
//! It runs on its own thread (SQLite is synchronous), receives requests over a channel, applies
//! them one at a time, saves the program position and publishes whole snapshots through
//! `watch` channels. A slow client simply skips intermediate snapshots.

mod churches;
mod handle;
mod library;
mod program;
mod screen_setup;
mod sets;
mod snapshots;
mod songs;
#[cfg(test)]
mod test_device;

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use anyhow::Context as _;
use sursum_core::fit::Typeface;
use sursum_core::layout;
use sursum_core::model::{ItemKind, Song};
use sursum_core::program::Program;
use sursum_core::search::SearchIndex;
use sursum_core::slides::SlideRules;
use sursum_protocol::{
    ClientId, CmdOutcome, Command, DeckId, DisplayPowerState, EndOfItem, ErrorCode, Rect, Rev, SaveOutcome,
    ScreenLayout, ScreenProfile, SetId, SongId, TextFit,
};
use tokio::sync::{mpsc, watch};

use crate::config::Config;
use crate::db::{Base, Database};
use crate::demo;
use crate::platform::Platform;
use crate::sets::SetStore;
use churches::shown_here;
use handle::Request;
pub use handle::StateHandle;
use screen_setup::{LOGO_KEY, SCREEN_PROFILE_KEY, UNCALIBRATED, layout_or_fallback};
use sets::{SetWrite, checked_date, new_set_id, saved, stored_active_set};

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
}

/// A storage result as a command outcome: a failed write is logged and refused, so the change
/// is neither applied in memory nor reported as done (it would vanish at the next start).
fn stored<T>(result: anyhow::Result<T>, what: &str) -> Result<T, ErrorCode> {
    result.map_err(|error| {
        tracing::error!(?error, "could not store {what}");
        ErrorCode::StorageFailed
    })
}

/// Settings key of what "next" does after an item's last slide.
const END_OF_ITEM_KEY: &str = "end_of_item";

/// Settings key marking that the device has started once (the demo set is made only then).
const STARTED_KEY: &str = "started";
