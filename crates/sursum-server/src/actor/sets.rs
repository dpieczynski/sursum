// SPDX-License-Identifier: GPL-3.0-or-later
//! The sets: every change stored before it is kept, the review of a set changed in two places,
//! and the items of the active set.

use anyhow::Context as _;
use sursum_core::model::{ItemKind, ServiceSet, SetItem};
use sursum_core::versions::VersionId;
use sursum_protocol::{ErrorCode, ItemId, SetId, SongId};

use super::churches::shown_here;
use super::{AppState, stored};
use crate::db::Database;
use crate::sets::SetStore;

impl AppState {
    /// Changes the sets write-first: `change` works on a copy, what it changed is stored together
    /// with which set is active (one transaction), and only then does the copy replace the sets.
    /// A failed write leaves the sets (and what undo can bring back) as they were and refuses the
    /// command, so the remote is never told about a change that would vanish at the next start.
    /// The copy is cheap: a parish has tens of sets of a few dozen items.
    pub(super) fn change_sets(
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

    /// Deletes a set unless an item of it is on screen.
    pub(super) fn delete_set(&mut self, set_id: &SetId) -> Result<(), ErrorCode> {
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

    pub(super) fn undo_delete_set(&mut self) -> Result<(), ErrorCode> {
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
    pub(super) fn copy_set(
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
    pub(super) fn set_versions(&self, set_id: &SetId) -> Option<sursum_protocol::SetVersions> {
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
    pub(super) fn keep_set_version(
        &mut self,
        set_id: &SetId,
        version: &str,
        add: &[ItemId],
    ) -> Result<(), ErrorCode> {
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
    pub(super) fn reload_sets(&mut self) {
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
    pub(super) fn add_text(&mut self, title: &str, text: &str) -> Result<(), ErrorCode> {
        let slides: Vec<String> =
            text.split("\n\n").map(str::trim).filter(|page| !page.is_empty()).map(str::to_owned).collect();
        if slides.is_empty() {
            return Err(ErrorCode::NotFound);
        }
        self.add_item(ItemKind::Text { title: title.trim().to_owned(), slides })
    }

    /// Adds an item at the end of the active set.
    pub(super) fn add_item(&mut self, kind: ItemKind) -> Result<(), ErrorCode> {
        self.change_sets(|sets| saved(sets.insert(None, new_item_id(), kind), ErrorCode::NoActiveSet))
    }

    /// Removes an item from the active set. A live item stays on screen: the program only keeps
    /// its place for "next" (hard rule 4), and only once the removal is stored.
    pub(super) fn remove_item(&mut self, item_id: &ItemId) -> Result<(), ErrorCode> {
        let index = self.sets.active().and_then(|set| set.position(item_id)).ok_or(ErrorCode::NotFound)?;
        self.change_sets(|sets| saved(sets.remove(item_id).map(|(_, set)| set), ErrorCode::NotFound))?;
        if let Some(set) = self.sets.active() {
            self.program.item_removed(item_id, index, set);
        }
        Ok(())
    }

    /// Inserts a song into the active set after `anchor` (or at the end); returns the new item.
    pub(super) fn insert_song(
        &mut self,
        song_id: &SongId,
        anchor: Option<&ItemId>,
    ) -> Result<ItemId, ErrorCode> {
        if !self.songs.contains_key(song_id) {
            return Err(ErrorCode::NotFound);
        }
        let item_id = new_item_id();
        let kind = ItemKind::Song { song_id: song_id.clone(), order_override: None };
        self.change_sets(|sets| saved(sets.insert(anchor, item_id.clone(), kind), ErrorCode::NoActiveSet))?;
        Ok(item_id)
    }
}

/// A set date from the remote, checked; `Err(InvalidDate)` for anything else than
/// `YYYY-MM-DD[THH:MM]`. Empty text clears the date.
pub(super) fn checked_date(date: Option<&str>) -> Result<Option<String>, ErrorCode> {
    match date.map(str::trim).filter(|date| !date.is_empty()) {
        None => Ok(None),
        Some(date) if sursum_core::model::is_set_date(date) => Ok(Some(date.to_owned())),
        Some(_) => Err(ErrorCode::InvalidDate),
    }
}

/// The set stored as active; `None` also when no set was left to be active (stored as `null`).
pub(super) fn stored_active_set(database: &Database) -> anyhow::Result<Option<SetId>> {
    Ok(database.setting::<Option<SetId>>(ACTIVE_SET_KEY)?.flatten())
}

/// What a set command changed, stored before the change is kept (`AppState::change_sets`).
/// Which set is active is always stored with it.
pub(super) enum SetWrite {
    /// Only which set is active.
    Active,
    /// A set's content: a new version on top of the shown one.
    Save(SetId),
    /// A set was deleted (a version replacing its heads).
    Delete(SetId),
}

/// The write for a command that changed one set, or `missing` if the store refused it (`None`:
/// no such set or item, or no active set).
pub(super) fn saved(set: Option<&ServiceSet>, missing: ErrorCode) -> Result<SetWrite, ErrorCode> {
    set.map(|set| SetWrite::Save(set.id.clone())).ok_or(missing)
}

/// A new, globally unique set id (sets travel between devices).
pub(super) fn new_set_id() -> SetId {
    SetId(format!("set-{}", uuid::Uuid::new_v4()))
}

/// A new, globally unique item id (sets travel between devices).
pub(super) fn new_item_id() -> ItemId {
    ItemId(format!("item-{}", uuid::Uuid::new_v4()))
}

/// The settings key holding the active set.
pub(super) const ACTIVE_SET_KEY: &str = "active_set";

#[cfg(test)]
mod tests {
    use super::stored_active_set;
    use crate::actor::test_device::{
        active_set, applied, apply, everything, item_number, learn_church, load, started,
    };
    use sursum_protocol::{CmdOutcome, Command, ErrorCode};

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
}
