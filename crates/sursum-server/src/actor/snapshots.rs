// SPDX-License-Identifier: GPL-3.0-or-later
//! The whole snapshots sent to the screen and to the remotes, with the decks fitted to the screen.

use sursum_core::fit::fit_deck;
use sursum_core::model::{ItemKind, ServiceSet, SetItem};
use sursum_core::program::{Context, Live};
use sursum_protocol::{Deck, LiveSlide, RemoteState, ScreenState, SetItemView, SetView, TextFit};

use super::AppState;
use super::churches::church_view;
use super::program::compile_item;

impl AppState {
    pub(super) fn screen_state(&self) -> ScreenState {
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

    pub(super) fn remote_state(&self) -> RemoteState {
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

    pub(super) fn item_kind(&self, item: &SetItem) -> sursum_protocol::SetItemKind {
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
    pub(super) fn item_song_number(&self, item: &SetItem) -> Option<String> {
        let ItemKind::Song { song_id, .. } = &item.kind else { return None };
        self.songs.get(song_id)?.songbooks.first().map(|entry| entry.entry.clone())
    }

    pub(super) fn item_title(&self, item: &SetItem) -> String {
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

/// How many fitted decks the state keeps (`AppState::fit`): more than a service shows.
const FIT_CACHE_DECKS: usize = 64;

#[cfg(test)]
mod tests {
    use crate::actor::test_device::{applied, started};
    use sursum_core::fit::fit_deck;
    use sursum_protocol::{Command, Rect, ScreenProfile};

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
}
