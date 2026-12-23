// SPDX-License-Identifier: GPL-3.0-or-later
//! The songs: search, the editor's drafts and saving, and the review of a song changed in two
//! places (ADR 0025).

use sursum_core::model::Song;
use sursum_core::search::SearchIndex;
use sursum_core::versions::VersionId;
use sursum_protocol::{SaveOutcome, SongDraft, SongId, SongSummary};

use super::AppState;
use crate::db::{Base, SongSave};
use crate::editor;

impl AppState {
    /// Re-reads all songs from the database and rebuilds the search index.
    pub(super) fn reload_library(&mut self) {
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

    pub(super) fn draft(&self, song_id: &SongId) -> Option<SongDraft> {
        let song = self.songs.get(song_id)?;
        let version = self.database.song_version(song_id.as_str()).ok().flatten()?;
        Some(editor::draft_of(song, &version))
    }

    pub(super) fn preview(&self, draft: &SongDraft) -> sursum_protocol::DraftPreview {
        editor::preview(draft, &self.layout, &self.typeface)
    }

    /// Saves a draft as a new version built on the one the editor loaded (ADR 0025); refused if
    /// that version was replaced meanwhile. The program keeps its frozen deck until the next
    /// navigation (ADR 0005).
    pub(super) fn save_song(&mut self, draft: &SongDraft) -> SaveOutcome {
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
    pub(super) fn songs_in_review(&self) -> Vec<SongSummary> {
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
    pub(super) fn song_versions(&self, song_id: &SongId) -> Option<sursum_protocol::SongVersions> {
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
    pub(super) fn keep_version(&mut self, song_id: &SongId, version: &str) -> SaveOutcome {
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

    pub(super) fn search(&self, query: &str, limit: usize) -> Vec<SongSummary> {
        self.index
            .query(query, limit)
            .into_iter()
            .filter_map(|hit| self.songs.get(&hit.song_id))
            .map(|song| song_summary(song, self.reviews.contains(&song.id)))
            .collect()
    }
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

#[cfg(test)]
mod tests {
    use crate::actor::test_device::started;
    use sursum_core::fit::fit_deck;
    use sursum_protocol::SongDraft;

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
