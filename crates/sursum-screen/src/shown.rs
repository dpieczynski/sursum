// SPDX-License-Identifier: GPL-3.0-or-later
//! Which slide to draw for a live position. During the gap after an item's last slide the
//! screen draws an empty slide, so the congregation sees neither the old words nor the next
//! song's. When the server broke long lines into rows (`TextFit.wrapped`, ADR 0031), the slide
//! carries those rows.
//!
//! The remote's previews follow the same rule in `sursum-slide` (`shown_slide`, WebAssembly); a
//! test here checks that both give the same slide, so a preview never differs from the screen.

use sursum_protocol::{LiveSlide, Slide, SlideBody, SlideKey, SlidePart};

/// The slide to draw: the one at `slide_index` with the rows the server chose, or an empty
/// slide during the gap. The gap's key differs from every real key, so moving into or out of the
/// gap is a normal transition. `None` for an index past the deck (never sent by the server).
pub fn shown_slide(live: &LiveSlide) -> Option<Slide> {
    let index = live.slide_index as usize;
    let slide = live.deck.slides.get(index)?;
    if !live.gap {
        let rows = live.fit.wrapped.as_ref().and_then(|slides| slides.get(index));
        return Some(match (rows, &slide.body) {
            (Some(rows), SlideBody::Lyrics { .. }) => {
                Slide { body: SlideBody::Lyrics { lines: rows.clone() }, ..slide.clone() }
            }
            (Some(rows), SlideBody::Text { title, .. }) => {
                Slide { body: SlideBody::Text { title: title.clone(), lines: rows.clone() }, ..slide.clone() }
            }
            _ => slide.clone(),
        });
    }
    Some(Slide {
        key: SlideKey(format!("{}~gap", slide.key.as_str())),
        part: SlidePart::Pause,
        body: SlideBody::Text { title: None, lines: Vec::new() },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use sursum_protocol::{AssetId, Deck, DeckId, ItemId, TextFit};

    fn live(body: SlideBody, gap: bool, wrapped: Option<Vec<Vec<String>>>) -> LiveSlide {
        let slide = Slide { key: SlideKey("v1#0@0".into()), part: SlidePart::Page { number: 1 }, body };
        let deck = Deck {
            deck_id: DeckId("d".into()),
            item_id: ItemId::from("i"),
            title: "t".into(),
            slides: vec![slide],
        };
        LiveSlide { deck, slide_index: 0, gap, fit: TextFit { font_px: 80, wrapped } }
    }

    #[test]
    fn the_same_slide_as_the_remotes_previews_draw() {
        let lyrics = SlideBody::Lyrics { lines: vec!["a b".into()] };
        let text = SlideBody::Text { title: Some("T".into()), lines: vec!["a b".into()] };
        let picture = SlideBody::Image { asset_id: AssetId("p.png".into()) };
        let rows = Some(vec![vec!["a".into(), "b".into()]]);
        for body in [lyrics, text, picture] {
            for gap in [false, true] {
                for wrapped in [None, rows.clone()] {
                    let live = live(body.clone(), gap, wrapped);
                    assert_eq!(shown_slide(&live), sursum_slide::shown_slide(&live), "{live:?}");
                }
            }
        }
        let mut past_the_end = live(SlideBody::Lyrics { lines: vec![] }, false, None);
        past_the_end.slide_index = 3;
        assert_eq!(shown_slide(&past_the_end), None);
    }
}
