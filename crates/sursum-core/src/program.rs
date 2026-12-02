// SPDX-License-Identifier: GPL-3.0-or-later
//! The program: what the congregation sees, and how operator commands change it.
//!
//! The live deck is a **frozen copy** (ADR 0005). Editing the set or a song never changes what
//! is on screen; only navigation does. When the operator navigates inside an item whose song
//! was edited meanwhile, the fresh deck is used and the current slide is found again by its
//! [`SlideKey`].
//!
//! After an item's last slide, "next" can first show a **gap** (an empty slide) before the next
//! item, so the congregation does not see the next song's words before it starts. The gap is
//! part of the content, not an overlay: black and logo stay the operator's own tools.
//!
//! Commands that name what to show (`GoTo`, `GoToItemNumber`, `GoToSlide`) lift black or the
//! logo; relative steps keep them, so a slide can be prepared under black (ADR 0004).
//!
//! The logo cover needs a logo (see [`Program::settle_cover`]): without one it is black, so a
//! logo set later never appears on screen without anyone asking for it (hard rule 3).

use sursum_protocol::{
    AssetId, AvailableSteps, ClientId, Command, Deck, EndOfItem, ItemId, NextStep, Overlay, Rev, SlideKey,
    SlidePart,
};

use crate::model::{ServiceSet, SetItem};

/// The slide on screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Live {
    pub item_id: ItemId,
    pub deck: Deck,
    /// The slide shown, or (during the gap) the last slide the gap follows.
    pub slide_index: usize,
    /// True during the gap after the item's last slide: the screen shows an empty slide.
    pub gap: bool,
}

impl Live {
    /// A slide of an item, not in the gap.
    pub fn at(item_id: ItemId, deck: Deck, slide_index: usize) -> Live {
        Live { item_id, deck, slide_index, gap: false }
    }

    /// Where on screen this is: item, slide (by key, so picking up an edited deck at the same
    /// slide is not a move) and gap.
    fn place(&self) -> (&ItemId, Option<&SlideKey>, bool) {
        (&self.item_id, self.deck.slides.get(self.slide_index).map(|slide| &slide.key), self.gap)
    }
}

/// What the congregation sees, plus who changed it last.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Program {
    pub live: Option<Live>,
    /// The cover over the slide. `Logo` only while a logo is set; [`Program::settle_cover`]
    /// keeps it so.
    pub overlay: Overlay,
    /// Revision at which the program last changed (base for the `Stale` rule).
    pub updated_rev: Rev,
    /// Client that made the last change; may keep pressing "next" without being stale.
    pub last_actor: Option<ClientId>,
    /// The neighbours the live item had when someone removed it from the set (the "ghost
    /// position"): the screen keeps showing it, and "next" continues with the item that followed
    /// it.
    pub ghost: Option<Ghost>,
}

/// The neighbours of a removed live item. Kept by id, not by index, so later removals, moves
/// and insertions in the set (or switching to another set) never send "next" somewhere random.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Ghost {
    /// The item before it ("previous" goes there); none if it was the first.
    pub preceding: Option<ItemId>,
    /// The item after it ("next" goes there); none if it was the last.
    pub following: Option<ItemId>,
}

/// Where the live item is in the set, for next/previous item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Anchor {
    At(usize),
    /// The live item is gone; this is where the item that followed it is (or would be).
    RemovedAt(usize),
}

/// Why a command was not applied.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Rejection {
    #[error("another operator changed the program since this command was issued")]
    Stale,
    #[error("the requested item or slide does not exist")]
    NotFound,
    #[error("there is no active set")]
    NoActiveSet,
    #[error("this command changes the set and is applied by the caller, not by the program")]
    NotAProgramCommand,
}

/// Inputs a command needs besides the program itself.
pub struct Context<'a> {
    /// The active set, if any.
    pub set: Option<&'a ServiceSet>,
    /// Compiles the deck for a set item (the program does not know about songs or rules).
    pub deck_for: &'a dyn Fn(&SetItem) -> Option<Deck>,
    /// What "next" does after an item's last slide.
    pub end_of_item: EndOfItem,
    /// The parish logo, if one is set: asking for the logo cover without one gives black.
    pub logo: Option<&'a AssetId>,
}

/// Result of a successfully applied command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Changed,
    /// The command was valid but there was nothing to do (e.g. "next" on the last slide).
    Unchanged,
}

impl Program {
    /// The `Stale` rule (ADR 0005): a relative command is accepted if the operator saw the
    /// current program, or if they made the last change themselves (fast repeated presses).
    pub fn accepts(&self, command: &Command, base_rev: Rev, actor: &ClientId) -> bool {
        !command.is_relative() || base_rev >= self.updated_rev || self.last_actor.as_ref() == Some(actor)
    }

    /// Applies a command, checking the `Stale` rule first. On change, records `new_rev` and the
    /// actor.
    pub fn execute(
        &mut self,
        command: &Command,
        base_rev: Rev,
        actor: &ClientId,
        new_rev: Rev,
        context: &Context<'_>,
    ) -> Result<Outcome, Rejection> {
        if !self.accepts(command, base_rev, actor) {
            return Err(Rejection::Stale);
        }
        // All or nothing: a rejected command leaves the program exactly as it was (a step may
        // already have switched to an edited deck before finding nothing to show).
        let before = self.clone();
        if let Err(rejection) = self.apply(command, context) {
            *self = before;
            return Err(rejection);
        }
        if self.live == before.live && self.overlay == before.overlay {
            return Ok(Outcome::Unchanged);
        }
        self.updated_rev = new_rev;
        self.last_actor = Some(actor.clone());
        Ok(Outcome::Changed)
    }

    /// Applies a command without the `Stale` check or bookkeeping.
    pub fn apply(&mut self, command: &Command, context: &Context<'_>) -> Result<(), Rejection> {
        match command {
            Command::Next => self.next(context),
            Command::Prev => self.prev(context),
            Command::NextItem => self.step_item(context, 1),
            Command::PrevItem => self.step_item(context, -1),
            Command::GoTo { item_id, slide_index } => {
                self.go_to(context, item_id, *slide_index as usize)?;
                self.overlay = Overlay::None;
                Ok(())
            }
            Command::GoToItemNumber { number } => {
                self.go_to_number(context, *number)?;
                self.overlay = Overlay::None;
                Ok(())
            }
            Command::GoToSlide { slide_index } => {
                self.go_to_slide(*slide_index as usize)?;
                self.overlay = Overlay::None;
                Ok(())
            }
            Command::SetOverlay { overlay } => {
                self.overlay = *overlay;
                // Another remote may have removed the logo a moment ago: the operator meant to
                // cover the screen, so cover it, with black.
                self.settle_cover(context.logo);
                Ok(())
            }
            Command::ToggleBlack => {
                self.overlay = if self.overlay == Overlay::Black { Overlay::None } else { Overlay::Black };
                Ok(())
            }
            // Set changes: the server edits the set first (see the state actor).
            Command::ShowNow { .. }
            | Command::AddSong { .. }
            | Command::AddText { .. }
            | Command::AddImage { .. }
            | Command::AddBlank { .. }
            | Command::RemoveItem { .. }
            | Command::MoveItem { .. }
            | Command::UndoRemove
            | Command::NewSet { .. }
            | Command::DateSet { .. }
            | Command::CopySet { .. }
            | Command::ActivateSet { .. }
            | Command::RenameSet { .. }
            | Command::DeleteSet { .. }
            | Command::UndoDeleteSet
            | Command::KeepSetVersion { .. }
            | Command::SetEndOfItem { .. }
            | Command::SetScreenProfile { .. }
            | Command::Calibrate { .. }
            | Command::DisplayPower { .. }
            | Command::SetLogo { .. }
            | Command::UndoRemoveLogo
            | Command::DeleteSong { .. }
            | Command::NameChurch { .. }
            | Command::UseChurch { .. } => Err(Rejection::NotAProgramCommand),
        }
    }

    /// Keeps the rule that the logo cover needs a logo: without one, `Logo` becomes `Black`. The
    /// screen would show black anyway, but a logo set later (an upload, an undo, a restored
    /// backup) would then appear on screen by itself. The server calls this whenever the cover or
    /// the logo may change: on commands, after a reboot (ADR 0003) and when the logo is removed.
    /// Returns whether the cover changed.
    pub fn settle_cover(&mut self, logo: Option<&AssetId>) -> bool {
        let empty = self.overlay == Overlay::Logo && logo.is_none();
        if empty {
            self.overlay = Overlay::Black;
        }
        empty
    }

    /// What "next" would show, without changing anything (for the remote's preview). `None` if
    /// "next" would not move the screen, even if it would pick up an edited deck in place (that
    /// is still a change [`Program::execute`] reports, but nothing to announce).
    pub fn peek_next(&self, context: &Context<'_>) -> Option<Live> {
        self.probe(&Command::Next, context)
    }

    /// What kind of step "next" takes from here, so the remote can announce it.
    /// With nothing live, "next" starts the set only if some item has something to show.
    pub fn next_step(&self, context: &Context<'_>) -> NextStep {
        self.step_to(self.peek_next(context).as_ref())
    }

    /// What kind of step leads from here to `next`, the result of [`Program::peek_next`]; for a
    /// caller that needs both and should probe "next" only once.
    pub fn step_to(&self, next: Option<&Live>) -> NextStep {
        match (&self.live, next) {
            (_, None) => NextStep::End,
            (None, Some(_)) => NextStep::Start,
            (Some(_), Some(next)) if next.gap => NextStep::Gap,
            (Some(live), Some(next)) if next.item_id != live.item_id => NextStep::Item,
            (Some(_), Some(_)) => NextStep::Slide,
        }
    }

    /// Which of "previous", "previous item" and "next item" would move the screen from here, so
    /// the remote can enable its buttons without working out the set's order itself (hard
    /// rule 1). Each is found by trying the command on a copy, so the answer is exactly what the
    /// command would do, including at the ghost position and over unplayable items.
    pub fn available_steps(&self, context: &Context<'_>) -> AvailableSteps {
        AvailableSteps {
            prev: self.moves(&Command::Prev, context),
            prev_item: self.moves(&Command::PrevItem, context),
            next_item: self.moves(&Command::NextItem, context),
        }
    }

    /// True if `command` would show something else than what is on screen now.
    fn moves(&self, command: &Command, context: &Context<'_>) -> bool {
        self.probe(command, context).is_some()
    }

    /// What `command` would show, tried on a copy; `None` if it would not move the screen
    /// (compared by [`Live::place`], so a deck refreshed in place is no move).
    fn probe(&self, command: &Command, context: &Context<'_>) -> Option<Live> {
        let mut probe = self.clone();
        probe.apply(command, context).ok()?;
        probe.live.filter(|live| Some(live.place()) != self.live.as_ref().map(Live::place))
    }

    /// Tells the program that an item was removed from `set` (already without it) at `index`.
    /// If it was the live item, the screen keeps it (frozen) and navigation continues between
    /// its former neighbours.
    pub fn item_removed(&mut self, item_id: &ItemId, index: usize, set: &ServiceSet) {
        if self.live.as_ref().is_some_and(|live| &live.item_id == item_id) {
            let id_at = |index: usize| set.items.get(index).map(|item| item.id.clone());
            self.ghost =
                Some(Ghost { preceding: index.checked_sub(1).and_then(id_at), following: id_at(index) });
        }
    }

    fn next(&mut self, context: &Context<'_>) -> Result<(), Rejection> {
        let Some(live) = self.refreshed_live(context) else {
            return self.show_playable(context, 0, 1, SlidePick::First);
        };
        if live.gap {
            self.live = Some(live);
            return self.step_item(context, 1);
        }
        if live.slide_index + 1 < live.deck.slides.len() {
            self.live = Some(Live { slide_index: live.slide_index + 1, ..live });
            return Ok(());
        }
        let gap = context.end_of_item == EndOfItem::Gap && !ends_with_pause(&live);
        self.live = Some(Live { gap, ..live });
        if gap { Ok(()) } else { self.step_item(context, 1) }
    }

    fn prev(&mut self, context: &Context<'_>) -> Result<(), Rejection> {
        let Some(live) = self.refreshed_live(context) else {
            return Ok(());
        };
        if live.gap {
            self.live = Some(Live { gap: false, ..live });
            return Ok(());
        }
        if live.slide_index > 0 {
            self.live = Some(Live { slide_index: live.slide_index - 1, ..live });
            return Ok(());
        }
        let previous = match self.anchor(context) {
            Some(Anchor::At(position) | Anchor::RemovedAt(position)) => position.checked_sub(1),
            None => None,
        };
        self.live = Some(live);
        match previous {
            Some(previous) => self.show_playable(context, previous, -1, SlidePick::Last),
            None => Ok(()),
        }
    }

    fn step_item(&mut self, context: &Context<'_>, delta: isize) -> Result<(), Rejection> {
        let set = context.set.ok_or(Rejection::NoActiveSet)?;
        let target = match self.anchor(context) {
            Some(Anchor::At(position)) => position.checked_add_signed(delta),
            // The item now at the removed item's place is the one that followed it.
            Some(Anchor::RemovedAt(position)) if delta > 0 => Some(position),
            Some(Anchor::RemovedAt(position)) => position.checked_sub(1),
            None if delta > 0 => Some(0),
            None => None,
        };
        match target {
            Some(index) if index < set.items.len() => {
                self.show_playable(context, index, delta.signum(), SlidePick::First)
            }
            _ => Ok(()),
        }
    }

    /// Shows the first item from `start`, moving by `step`, that has something to show. A
    /// missing song (deleted from the library) or an empty item is stepped over, so one broken
    /// item never stops "next" during a service. Nothing to show in that direction: no change.
    fn show_playable(
        &mut self,
        context: &Context<'_>,
        start: usize,
        step: isize,
        pick: SlidePick,
    ) -> Result<(), Rejection> {
        let set = context.set.ok_or(Rejection::NoActiveSet)?;
        let mut index = Some(start);
        while let Some(current) = index.filter(|index| *index < set.items.len()) {
            if self.show_item_at(context, current, pick).is_ok() {
                return Ok(());
            }
            index = current.checked_add_signed(step);
        }
        Ok(())
    }

    fn go_to(
        &mut self,
        context: &Context<'_>,
        item_id: &ItemId,
        slide_index: usize,
    ) -> Result<(), Rejection> {
        let set = context.set.ok_or(Rejection::NoActiveSet)?;
        let position = set.position(item_id).ok_or(Rejection::NotFound)?;
        self.show_item_at(context, position, SlidePick::Index(slide_index))
    }

    fn go_to_number(&mut self, context: &Context<'_>, number: u32) -> Result<(), Rejection> {
        let set = context.set.ok_or(Rejection::NoActiveSet)?;
        let index = (number as usize)
            .checked_sub(1)
            .filter(|index| *index < set.items.len())
            .ok_or(Rejection::NotFound)?;
        self.show_item_at(context, index, SlidePick::First)
    }

    fn go_to_slide(&mut self, slide_index: usize) -> Result<(), Rejection> {
        let live = self.live.as_mut().ok_or(Rejection::NotFound)?;
        if slide_index >= live.deck.slides.len() {
            return Err(Rejection::NotFound);
        }
        live.slide_index = slide_index;
        live.gap = false;
        Ok(())
    }

    /// Shows the item at `index` of the active set.
    fn show_item_at(
        &mut self,
        context: &Context<'_>,
        index: usize,
        pick: SlidePick,
    ) -> Result<(), Rejection> {
        let set = context.set.ok_or(Rejection::NoActiveSet)?;
        let item = set.items.get(index).ok_or(Rejection::NotFound)?;
        let deck = (context.deck_for)(item).ok_or(Rejection::NotFound)?;
        if deck.slides.is_empty() {
            return Err(Rejection::NotFound);
        }
        let last = deck.slides.len() - 1;
        let slide_index = match pick {
            SlidePick::First => 0,
            SlidePick::Last => last,
            SlidePick::Index(index) => index.min(last),
        };
        self.live = Some(Live::at(item.id.clone(), deck, slide_index));
        self.ghost = None;
        Ok(())
    }

    /// Position of the live item in the active set. For a removed live item: where the item
    /// that followed it is now, found through whichever former neighbour is still in the set.
    /// None if the live item and both neighbours are gone (e.g. another set became active), so
    /// "next" starts that set from the top.
    fn anchor(&self, context: &Context<'_>) -> Option<Anchor> {
        let live = self.live.as_ref()?;
        let set = context.set?;
        if let Some(position) = set.position(&live.item_id) {
            return Some(Anchor::At(position));
        }
        let ghost = self.ghost.as_ref()?;
        let after_preceding =
            || ghost.preceding.as_ref().and_then(|id| set.position(id)).map(|index| index + 1);
        ghost
            .following
            .as_ref()
            .and_then(|id| set.position(id))
            .or_else(after_preceding)
            .map(Anchor::RemovedAt)
    }

    /// The live slide, switched to a freshly compiled deck if the item's content changed.
    /// The current slide is found again by key; if it vanished, the index is clamped.
    fn refreshed_live(&self, context: &Context<'_>) -> Option<Live> {
        let live = self.live.clone()?;
        let fresh = context
            .set
            .and_then(|set| set.items.iter().find(|item| item.id == live.item_id))
            .and_then(|item| (context.deck_for)(item))
            .filter(|deck| !deck.slides.is_empty());
        let Some(fresh) = fresh else {
            return Some(live);
        };
        if fresh.deck_id == live.deck.deck_id {
            return Some(live);
        }
        let current_key = &live.deck.slides[live.slide_index].key;
        let slide_index = fresh
            .slides
            .iter()
            .position(|slide| &slide.key == current_key)
            .unwrap_or(live.slide_index.min(fresh.slides.len() - 1));
        Some(Live { item_id: live.item_id, deck: fresh, slide_index, gap: live.gap })
    }
}

/// True if the live slide is a pause: the screen is empty already, so no gap follows it. Read
/// from the frozen deck, not the set (ADR 0005): a pause item removed from the set, or one of a
/// set no longer active, is still a pause.
fn ends_with_pause(live: &Live) -> bool {
    live.deck.slides.get(live.slide_index).is_some_and(|slide| slide.part == SlidePart::Pause)
}

/// Which slide to show when entering an item.
#[derive(Debug, Clone, Copy)]
enum SlidePick {
    First,
    Last,
    Index(usize),
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ItemKind, Song, Verse};
    use crate::slides::{SlideRules, compile_item, compile_song};
    use sursum_protocol::{SetId, SongId};

    fn song(id: &str) -> Song {
        Song {
            id: SongId::from(id),
            titles: vec![id.to_owned()],
            authors: vec![],
            songbooks: vec![],
            copyright: None,
            ccli: None,
            themes: vec![],
            extra: Default::default(),
            verse_order: vec![],
            verses: vec![
                Verse::simple("v1", &["a"]),
                Verse::simple("c", &["r"]),
                Verse::simple("v2", &["b"]),
            ],
        }
    }

    fn set() -> ServiceSet {
        let item = |id: &str, song_id: &str| SetItem {
            id: ItemId::from(id),
            kind: ItemKind::Song { song_id: SongId::from(song_id), order_override: None },
        };
        ServiceSet {
            id: SetId::from("set"),
            name: "Msza".to_owned(),
            items: vec![
                item("i1", "s1"),
                item("i2", "s2"),
                SetItem {
                    id: ItemId::from("i3"),
                    kind: ItemKind::Text { title: "Ogł.".to_owned(), slides: vec!["x".to_owned()] },
                },
            ],
            date: None,
            church: None,
        }
    }

    fn deck_for(item: &SetItem) -> Option<Deck> {
        match &item.kind {
            ItemKind::Song { song_id, .. } => {
                Some(compile_song(&song(song_id.as_str()), &item.id, None, SlideRules::default()))
            }
            _ => compile_item(item, |_| None, SlideRules::default()),
        }
    }

    // Tests read better with commands passed by value.
    #[allow(clippy::needless_pass_by_value)]
    fn run(program: &mut Program, set: &ServiceSet, command: Command) -> Result<(), Rejection> {
        let logo = AssetId::from("logo.png");
        let context = Context {
            set: Some(set),
            deck_for: &deck_for,
            end_of_item: EndOfItem::Continue,
            logo: Some(&logo),
        };
        program.apply(&command, &context)
    }

    fn position(program: &Program) -> (String, usize) {
        let live = program.live.as_ref().expect("live");
        (live.item_id.0.clone(), live.slide_index)
    }

    #[test]
    fn next_walks_through_slides_and_items() {
        let set = set();
        let mut program = Program::default();
        run(&mut program, &set, Command::Next).unwrap();
        assert_eq!(position(&program), ("i1".into(), 0));
        for _ in 0..2 {
            run(&mut program, &set, Command::Next).unwrap();
        }
        assert_eq!(position(&program), ("i1".into(), 2));
        run(&mut program, &set, Command::Next).unwrap();
        assert_eq!(position(&program), ("i2".into(), 0));
    }

    #[test]
    fn next_on_the_last_slide_of_the_set_does_nothing() {
        let set = set();
        let mut program = Program::default();
        run(&mut program, &set, Command::GoToItemNumber { number: 3 }).unwrap();
        let before = program.clone();
        run(&mut program, &set, Command::Next).unwrap();
        assert_eq!(program, before);
    }

    #[test]
    fn prev_from_first_slide_goes_to_last_slide_of_previous_item() {
        let set = set();
        let mut program = Program::default();
        run(&mut program, &set, Command::GoToItemNumber { number: 2 }).unwrap();
        run(&mut program, &set, Command::Prev).unwrap();
        assert_eq!(position(&program), ("i1".into(), 2));
    }

    #[test]
    fn item_steps_land_on_first_slides() {
        let set = set();
        let mut program = Program::default();
        run(&mut program, &set, Command::NextItem).unwrap();
        run(&mut program, &set, Command::GoToSlide { slide_index: 2 }).unwrap();
        run(&mut program, &set, Command::NextItem).unwrap();
        assert_eq!(position(&program), ("i2".into(), 0));
        run(&mut program, &set, Command::PrevItem).unwrap();
        assert_eq!(position(&program), ("i1".into(), 0));
    }

    #[test]
    fn invalid_targets_are_rejected() {
        let set = set();
        let mut program = Program::default();
        assert_eq!(run(&mut program, &set, Command::GoToItemNumber { number: 0 }), Err(Rejection::NotFound));
        assert_eq!(run(&mut program, &set, Command::GoToItemNumber { number: 9 }), Err(Rejection::NotFound));
        assert_eq!(run(&mut program, &set, Command::GoToSlide { slide_index: 0 }), Err(Rejection::NotFound));
        let command = Command::GoTo { item_id: ItemId::from("nope"), slide_index: 0 };
        assert_eq!(run(&mut program, &set, command), Err(Rejection::NotFound));
    }

    #[test]
    fn no_set_means_no_navigation() {
        let mut program = Program::default();
        let context =
            Context { set: None, deck_for: &deck_for, end_of_item: EndOfItem::Continue, logo: None };
        assert_eq!(program.apply(&Command::NextItem, &context), Err(Rejection::NoActiveSet));
    }

    #[test]
    fn toggle_black_switches_between_black_and_none() {
        let set = set();
        let mut program = Program::default();
        run(&mut program, &set, Command::ToggleBlack).unwrap();
        assert_eq!(program.overlay, Overlay::Black);
        run(&mut program, &set, Command::ToggleBlack).unwrap();
        assert_eq!(program.overlay, Overlay::None);
    }

    fn with_gap(program: &mut Program, set: &ServiceSet, command: &Command) {
        program
            .apply(
                command,
                &Context { set: Some(set), deck_for: &deck_for, end_of_item: EndOfItem::Gap, logo: None },
            )
            .unwrap();
    }

    fn gap_context(set: &ServiceSet) -> Context<'_> {
        Context { set: Some(set), deck_for: &deck_for, end_of_item: EndOfItem::Gap, logo: None }
    }

    #[test]
    fn a_gap_follows_the_last_slide_before_the_next_item() {
        let set = set();
        let mut program = Program::default();
        with_gap(&mut program, &set, &Command::GoTo { item_id: ItemId::from("i1"), slide_index: 2 });
        assert_eq!(program.next_step(&gap_context(&set)), NextStep::Gap);
        with_gap(&mut program, &set, &Command::Next);
        let live = program.live.as_ref().unwrap();
        assert!(live.gap && live.item_id.as_str() == "i1" && live.slide_index == 2, "{live:?}");
        assert_eq!(program.next_step(&gap_context(&set)), NextStep::Item);
        with_gap(&mut program, &set, &Command::Prev);
        assert_eq!(position(&program), ("i1".into(), 2), "back to the last slide");
        assert!(!program.live.as_ref().unwrap().gap);
        with_gap(&mut program, &set, &Command::Next);
        with_gap(&mut program, &set, &Command::Next);
        assert_eq!(position(&program), ("i2".into(), 0));
        assert!(!program.live.as_ref().unwrap().gap);
    }

    #[test]
    fn the_last_item_of_the_set_ends_with_a_gap_and_then_nothing() {
        let set = set();
        let mut program = Program::default();
        with_gap(&mut program, &set, &Command::GoToItemNumber { number: 3 });
        with_gap(&mut program, &set, &Command::Next);
        assert!(program.live.as_ref().unwrap().gap);
        assert_eq!(program.next_step(&gap_context(&set)), NextStep::End);
        let before = program.clone();
        with_gap(&mut program, &set, &Command::Next);
        assert_eq!(program, before);
    }

    #[test]
    fn no_gap_after_a_pause_item_and_item_steps_skip_the_gap() {
        let mut set = set();
        set.items
            .insert(1, SetItem { id: ItemId::from("p"), kind: ItemKind::Blank { title: "Przerwa".into() } });
        let mut program = Program::default();
        with_gap(&mut program, &set, &Command::GoToItemNumber { number: 2 });
        assert_eq!(program.next_step(&gap_context(&set)), NextStep::Item, "a pause is empty already");
        with_gap(&mut program, &set, &Command::Next);
        assert_eq!(position(&program), ("i2".into(), 0));
        with_gap(&mut program, &set, &Command::GoTo { item_id: ItemId::from("i1"), slide_index: 2 });
        with_gap(&mut program, &set, &Command::NextItem);
        assert_eq!(position(&program), ("p".into(), 0), "the next-item button never stops in a gap");
    }

    #[test]
    fn next_step_names_what_comes() {
        let set = set();
        let mut program = Program::default();
        assert_eq!(program.next_step(&gap_context(&set)), NextStep::Start);
        with_gap(&mut program, &set, &Command::Next);
        assert_eq!(program.next_step(&gap_context(&set)), NextStep::Slide);
        let empty = ServiceSet { items: vec![], ..set.clone() };
        assert_eq!(Program::default().next_step(&gap_context(&empty)), NextStep::End);
    }

    #[test]
    fn choosing_what_to_show_lifts_black_and_the_logo_but_steps_do_not() {
        let set = set();
        let mut program = Program::default();
        run(&mut program, &set, Command::Next).unwrap();
        for jump in [
            Command::GoToItemNumber { number: 2 },
            Command::GoTo { item_id: ItemId::from("i1"), slide_index: 1 },
            Command::GoToSlide { slide_index: 0 },
        ] {
            run(&mut program, &set, Command::SetOverlay { overlay: Overlay::Logo }).unwrap();
            run(&mut program, &set, jump.clone()).unwrap();
            assert_eq!(program.overlay, Overlay::None, "{jump:?}");
        }
        for step in [Command::Next, Command::Prev, Command::NextItem, Command::PrevItem] {
            run(&mut program, &set, Command::SetOverlay { overlay: Overlay::Black }).unwrap();
            run(&mut program, &set, step.clone()).unwrap();
            assert_eq!(program.overlay, Overlay::Black, "{step:?}");
        }
    }

    #[test]
    fn asking_for_the_logo_without_one_covers_the_screen_with_black() {
        let set = set();
        let context =
            Context { set: Some(&set), deck_for: &deck_for, end_of_item: EndOfItem::Continue, logo: None };
        let mut program = Program::default();
        let logo = Command::SetOverlay { overlay: Overlay::Logo };
        let alice = ClientId::from("alice");
        assert_eq!(program.execute(&logo, Rev(0), &alice, Rev(1), &context), Ok(Outcome::Changed));
        assert_eq!(program.overlay, Overlay::Black);
        // Already black: nothing changes, so no new revision.
        assert_eq!(program.execute(&logo, Rev(1), &alice, Rev(2), &context), Ok(Outcome::Unchanged));
    }

    #[test]
    fn the_logo_cover_settles_to_black_only_without_a_logo() {
        let logo = AssetId::from("logo.png");
        let mut program = Program { overlay: Overlay::Logo, ..Program::default() };
        assert!(!program.settle_cover(Some(&logo)));
        assert_eq!(program.overlay, Overlay::Logo);
        assert!(program.settle_cover(None));
        assert_eq!(program.overlay, Overlay::Black);
        for overlay in [Overlay::None, Overlay::Black] {
            let mut program = Program { overlay, ..Program::default() };
            assert!(!program.settle_cover(None));
            assert_eq!(program.overlay, overlay);
        }
    }

    #[test]
    fn navigation_under_black_keeps_the_overlay() {
        let set = set();
        let mut program = Program::default();
        run(&mut program, &set, Command::SetOverlay { overlay: Overlay::Black }).unwrap();
        run(&mut program, &set, Command::Next).unwrap();
        assert_eq!(program.overlay, Overlay::Black);
        assert!(program.live.is_some());
    }

    #[test]
    fn stale_rule_blocks_other_operators_but_not_the_last_actor() {
        let set = set();
        let context =
            Context { set: Some(&set), deck_for: &deck_for, end_of_item: EndOfItem::Continue, logo: None };
        let (alice, bob) = (ClientId::from("alice"), ClientId::from("bob"));
        let mut program = Program::default();
        let first = program.execute(&Command::Next, Rev(0), &alice, Rev(1), &context);
        assert_eq!(first, Ok(Outcome::Changed));
        // Bob saw revision 0 and pressed "next" at the same moment: stale.
        assert_eq!(program.execute(&Command::Next, Rev(0), &bob, Rev(2), &context), Err(Rejection::Stale));
        // Alice presses again quickly, still based on revision 0: accepted.
        assert_eq!(program.execute(&Command::Next, Rev(0), &alice, Rev(2), &context), Ok(Outcome::Changed));
        // Absolute commands are never stale.
        let black = Command::SetOverlay { overlay: Overlay::Black };
        assert_eq!(program.execute(&black, Rev(0), &bob, Rev(3), &context), Ok(Outcome::Changed));
    }

    #[test]
    fn edits_never_change_the_frozen_deck_until_navigation() {
        let mut set = set();
        let mut program = Program::default();
        run(&mut program, &set, Command::GoTo { item_id: ItemId::from("i1"), slide_index: 1 }).unwrap();
        let frozen = program.clone();
        // Removing and reordering items does not touch the program.
        set.items.swap(0, 1);
        set.items.pop();
        assert_eq!(program, frozen);
        run(&mut program, &set, Command::Next).unwrap();
        assert_eq!(position(&program), ("i1".into(), 2));
    }

    #[test]
    fn edited_song_is_picked_up_on_next_navigation_by_slide_key() {
        let set = set();
        let mut program = Program::default();
        run(&mut program, &set, Command::GoTo { item_id: ItemId::from("i1"), slide_index: 1 }).unwrap();
        // The song gets a new first verse; the chorus moves from index 1 to index 2.
        let edited = |item: &SetItem| {
            let mut song = song("s1");
            song.verses.insert(0, Verse::simple("v0", &["new"]));
            Some(compile_song(&song, &item.id, None, SlideRules::default()))
        };
        program
            .apply(
                &Command::Next,
                &Context { set: Some(&set), deck_for: &edited, end_of_item: EndOfItem::Continue, logo: None },
            )
            .unwrap();
        let live = program.live.as_ref().unwrap();
        assert_eq!(live.deck.slides[live.slide_index].key.as_str(), "v2#0@0");
    }

    #[test]
    fn removing_the_live_item_keeps_it_and_next_continues_with_the_following_one() {
        let mut set = set();
        let mut program = Program::default();
        run(&mut program, &set, Command::GoToItemNumber { number: 2 }).unwrap();
        let index = set.position(&ItemId::from("i2")).unwrap();
        set.items.remove(index);
        program.item_removed(&ItemId::from("i2"), index, &set);
        assert_eq!(position(&program), ("i2".into(), 0), "the screen keeps the removed item");
        run(&mut program, &set, Command::NextItem).unwrap();
        assert_eq!(position(&program), ("i3".into(), 0));
    }

    #[test]
    fn previous_from_a_removed_item_goes_to_the_one_before_it() {
        let mut set = set();
        let mut program = Program::default();
        run(&mut program, &set, Command::GoToItemNumber { number: 2 }).unwrap();
        set.items.remove(1);
        program.item_removed(&ItemId::from("i2"), 1, &set);
        run(&mut program, &set, Command::Prev).unwrap();
        assert_eq!(position(&program), ("i1".into(), 2));
    }

    /// Like [`deck_for`], but the song `missing` is not in the library (deleted after it was
    /// added to the set).
    fn deck_without_missing(item: &SetItem) -> Option<Deck> {
        match &item.kind {
            ItemKind::Song { song_id, .. } if song_id.as_str() == "missing" => None,
            _ => deck_for(item),
        }
    }

    fn song_item(id: &str, song_id: &str) -> SetItem {
        SetItem {
            id: ItemId::from(id),
            kind: ItemKind::Song { song_id: SongId::from(song_id), order_override: None },
        }
    }

    #[test]
    fn a_missing_song_is_stepped_over_in_both_directions() {
        let mut set = set();
        set.items.insert(1, song_item("gone", "missing"));
        let context = Context {
            set: Some(&set),
            deck_for: &deck_without_missing,
            end_of_item: EndOfItem::Continue,
            logo: None,
        };
        let mut program = Program::default();
        program.apply(&Command::GoToItemNumber { number: 1 }, &context).unwrap();
        program.apply(&Command::GoToSlide { slide_index: 2 }, &context).unwrap();
        assert_eq!(program.next_step(&context), NextStep::Item, "the item after the missing one comes next");
        program.apply(&Command::Next, &context).unwrap();
        assert_eq!(position(&program), ("i2".into(), 0));
        program.apply(&Command::Prev, &context).unwrap();
        assert_eq!(position(&program), ("i1".into(), 2));
        program.apply(&Command::NextItem, &context).unwrap();
        assert_eq!(position(&program), ("i2".into(), 0));
        program.apply(&Command::PrevItem, &context).unwrap();
        assert_eq!(position(&program), ("i1".into(), 0));
        // Naming the missing item itself is still refused.
        assert_eq!(program.apply(&Command::GoToItemNumber { number: 2 }, &context), Err(Rejection::NotFound));
    }

    #[test]
    fn a_step_that_picks_up_an_edit_is_reported_even_when_nothing_follows() {
        // The live song was edited, and only a missing song follows: "next" has nowhere to go,
        // but the screen switches to the edited deck, and that must be a reported change (so it
        // is broadcast), never a silent one.
        let set = ServiceSet { items: vec![song_item("i1", "s1"), song_item("gone", "missing")], ..set() };
        let mut old = song("s1");
        old.verses[2] = Verse::simple("v2", &["stary"]);
        let old_deck = compile_song(&old, &ItemId::from("i1"), None, SlideRules::default());
        let mut program =
            Program { live: Some(Live::at(ItemId::from("i1"), old_deck, 2)), ..Program::default() };
        let context = Context {
            set: Some(&set),
            deck_for: &deck_without_missing,
            end_of_item: EndOfItem::Continue,
            logo: None,
        };
        let outcome = program.execute(&Command::Next, Rev(0), &ClientId::from("c"), Rev(1), &context);
        assert_eq!(outcome, Ok(Outcome::Changed));
        assert_eq!(program.updated_rev, Rev(1));
    }

    #[test]
    fn the_ghost_position_survives_later_set_edits() {
        let mut set = set();
        set.items.push(song_item("i4", "s4"));
        let mut program = Program::default();
        run(&mut program, &set, Command::GoToItemNumber { number: 3 }).unwrap();
        // Remove the live i3, then the earlier i1, then move i4 to the top.
        set.items.remove(2);
        program.item_removed(&ItemId::from("i3"), 2, &set);
        set.items.remove(0);
        program.item_removed(&ItemId::from("i1"), 0, &set);
        assert_eq!(position(&program), ("i3".into(), 0), "the screen keeps the removed item");
        let i4 = set.items.remove(1);
        set.items.insert(0, i4);
        run(&mut program, &set, Command::NextItem).unwrap();
        assert_eq!(position(&program), ("i4".into(), 0), "next goes to the item that followed i3");
    }

    #[test]
    fn after_switching_sets_a_removed_live_item_continues_from_the_top() {
        let mut set = set();
        let mut program = Program::default();
        run(&mut program, &set, Command::GoToItemNumber { number: 2 }).unwrap();
        set.items.remove(1);
        program.item_removed(&ItemId::from("i2"), 1, &set);
        let other = ServiceSet { items: vec![song_item("x1", "s1"), song_item("x2", "s2")], ..set.clone() };
        run(&mut program, &other, Command::NextItem).unwrap();
        assert_eq!(position(&program), ("x1".into(), 0));
    }

    #[test]
    fn with_nothing_playable_next_does_not_offer_to_start() {
        let set = ServiceSet { items: vec![song_item("gone", "missing")], ..set() };
        let context = Context {
            set: Some(&set),
            deck_for: &deck_without_missing,
            end_of_item: EndOfItem::Gap,
            logo: None,
        };
        let mut program = Program::default();
        assert_eq!(program.next_step(&context), NextStep::End, "\"next\" would do nothing");
        program.apply(&Command::Next, &context).unwrap();
        assert_eq!(program.live, None);
        assert_eq!(program.available_steps(&context), AvailableSteps::default());
    }

    #[test]
    fn a_removed_pause_is_still_a_pause_and_gets_no_gap() {
        let mut set = set();
        set.items
            .insert(1, SetItem { id: ItemId::from("p"), kind: ItemKind::Blank { title: "Przerwa".into() } });
        let mut program = Program::default();
        with_gap(&mut program, &set, &Command::GoToItemNumber { number: 2 });
        set.items.remove(1);
        program.item_removed(&ItemId::from("p"), 1, &set);
        assert_eq!(program.next_step(&gap_context(&set)), NextStep::Item, "the frozen deck is a pause");
        with_gap(&mut program, &set, &Command::Next);
        assert_eq!(position(&program), ("i2".into(), 0));
        assert!(!program.live.as_ref().unwrap().gap);
    }

    fn steps(prev: bool, prev_item: bool, next_item: bool) -> AvailableSteps {
        AvailableSteps { prev, prev_item, next_item }
    }

    #[test]
    fn available_steps_say_what_the_buttons_would_do() {
        let set = set();
        let context = gap_context(&set);
        let mut program = Program::default();
        assert_eq!(program.available_steps(&context), steps(false, false, true), "nothing live");
        with_gap(&mut program, &set, &Command::GoToItemNumber { number: 1 });
        assert_eq!(program.available_steps(&context), steps(false, false, true), "first slide of the set");
        with_gap(&mut program, &set, &Command::GoToSlide { slide_index: 1 });
        assert_eq!(program.available_steps(&context), steps(true, false, true));
        with_gap(&mut program, &set, &Command::GoToItemNumber { number: 3 });
        assert_eq!(program.available_steps(&context), steps(true, true, false), "the last item");
        with_gap(&mut program, &set, &Command::Next);
        assert!(program.live.as_ref().unwrap().gap);
        assert_eq!(program.available_steps(&context), steps(true, true, false), "out of the closing gap");
        assert_eq!(
            Program::default().available_steps(&Context { set: None, ..gap_context(&set) }),
            steps(false, false, false)
        );
    }

    #[test]
    fn available_steps_at_a_removed_live_item_follow_its_former_neighbours() {
        let mut set = set();
        let mut program = Program::default();
        run(&mut program, &set, Command::GoToItemNumber { number: 3 }).unwrap();
        set.items.remove(2);
        program.item_removed(&ItemId::from("i3"), 2, &set);
        let context = gap_context(&set);
        assert_eq!(
            program.available_steps(&context),
            steps(true, true, false),
            "items stand before the ghost"
        );
        set.items.clear();
        assert_eq!(program.available_steps(&gap_context(&set)), steps(false, false, false));
    }

    #[test]
    fn an_edit_picked_up_in_place_is_not_an_available_step() {
        let set = set();
        let mut old = song("s1");
        old.verses[0] = Verse::simple("v1", &["stary"]);
        let old_deck = compile_song(&old, &ItemId::from("i1"), None, SlideRules::default());
        let program = Program { live: Some(Live::at(ItemId::from("i1"), old_deck, 0)), ..Program::default() };
        assert_eq!(program.available_steps(&gap_context(&set)), steps(false, false, true));
    }

    #[test]
    fn an_edit_picked_up_at_the_end_of_the_set_announces_no_step() {
        // The live song (the last item) was edited: "next" would only pick up the edit in place,
        // so the remote must say the set ends, not "→ 4 z 3".
        let set = ServiceSet { items: vec![song_item("i1", "s1")], ..set() };
        let mut old = song("s1");
        old.verses[2] = Verse::simple("v2", &["stary"]);
        let old_deck = compile_song(&old, &ItemId::from("i1"), None, SlideRules::default());
        let mut program =
            Program { live: Some(Live::at(ItemId::from("i1"), old_deck, 2)), ..Program::default() };
        let continuing = Context { end_of_item: EndOfItem::Continue, ..gap_context(&set) };
        assert_eq!(program.peek_next(&continuing), None);
        assert_eq!(program.next_step(&continuing), NextStep::End);
        // In the closing gap, too.
        program.live.as_mut().unwrap().gap = true;
        assert_eq!(program.next_step(&gap_context(&set)), NextStep::End);
        // The step itself is still a reported change, so the refreshed deck is broadcast.
        let outcome = program.execute(&Command::Next, Rev(0), &ClientId::from("c"), Rev(1), &continuing);
        assert_eq!(outcome, Ok(Outcome::Changed));
    }

    #[test]
    fn peek_next_does_not_mutate() {
        let set = set();
        let context =
            Context { set: Some(&set), deck_for: &deck_for, end_of_item: EndOfItem::Continue, logo: None };
        let mut program = Program::default();
        run(&mut program, &set, Command::GoToItemNumber { number: 1 }).unwrap();
        let before = program.clone();
        let next = program.peek_next(&context).unwrap();
        assert_eq!(next.slide_index, 1);
        assert_eq!(program, before);
    }
}
