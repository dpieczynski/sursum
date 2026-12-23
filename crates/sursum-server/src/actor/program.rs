// SPDX-License-Identifier: GPL-3.0-or-later
//! The program: showing a song at once, navigation, and the position kept over a restart.

use std::collections::HashMap;

use sursum_core::model::{ItemKind, SetItem, Song};
use sursum_core::program::{Context, Live, Outcome, Rejection};
use sursum_core::slides::{SlideRules, compile_song};
use sursum_protocol::{ClientId, CmdOutcome, Command, Deck, ErrorCode, ItemId, Overlay, Rev, SongId};

use super::AppState;
use crate::db::{RuntimeRecord, SavedProgram};

impl AppState {
    /// Shows a song at once: its next occurrence in the active set if it is there (no
    /// duplicates), otherwise it is inserted right after the live item (or at the end).
    pub(super) fn show_now(&mut self, actor: &ClientId, song_id: &SongId) -> (CmdOutcome, bool) {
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
    pub(super) fn occurrence_of(&self, song_id: &SongId, after: Option<&ItemId>) -> Option<ItemId> {
        let set = self.sets.active()?;
        let shows =
            |item: &&SetItem| matches!(&item.kind, ItemKind::Song { song_id: id, .. } if id == song_id);
        let start = after.and_then(|id| set.position(id)).map_or(0, |position| position + 1);
        let later = set.items.iter().skip(start).find(shows);
        later.or_else(|| set.items.iter().find(shows)).map(|item| item.id.clone())
    }

    /// Runs a command that only changes the program (navigation, overlay).
    pub(super) fn run_program_command(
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

    /// Restores the program position saved before the last stop (ADR 0003): after a process
    /// restart in the same boot everything comes back; after a reboot the position comes back
    /// under the logo, or under black on a device without a logo.
    pub(super) fn restore(&mut self, record: Option<RuntimeRecord>) {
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
        // The set holding the live item need not be the active one (ADR 0005).
        let item = saved.item_id.as_ref().and_then(|item_id| {
            self.sets.holding(item_id)?.items.iter().find(|item| &item.id == item_id).cloned()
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

    pub(super) fn save_program(&self) {
        let live = self.program.live.as_ref();
        let saved = SavedProgram {
            item_id: live.map(|live| live.item_id.clone()),
            slide_key: live.map(|live| live.deck.slides[live.slide_index].key.clone()),
            overlay: self.program.overlay,
            gap: live.is_some_and(|live| live.gap),
        };
        if let Err(error) = self.database.save_runtime(&saved, self.boot_id.as_deref()) {
            tracing::error!(?error, "could not save the program position");
        }
    }
}

/// Compiles the deck for a set item.
pub(super) fn compile_item(songs: &HashMap<SongId, Song>, rules: SlideRules, item: &SetItem) -> Option<Deck> {
    sursum_core::slides::compile_item(item, |song_id| songs.get(song_id), rules)
}

#[cfg(test)]
mod tests {
    use crate::actor::test_device::{apply, everything, started};
    use crate::editor;
    use sursum_protocol::{CmdOutcome, Command, ErrorCode, SongDraft, SongId};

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
}
