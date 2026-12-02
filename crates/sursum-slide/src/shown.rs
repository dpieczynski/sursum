// SPDX-License-Identifier: GPL-3.0-or-later
//! Which slide to draw for a live position. During the gap after an item's last slide the
//! screen draws an empty slide on the deck's background, so the congregation sees neither the
//! old words nor the next song's. When the server broke long lines into rows (`TextFit.wrapped`,
//! ADR 0031), the slide carries those rows.

use sursum_protocol::{LiveSlide, Slide, SlideBody, SlideKey, SlidePart};

/// The slide to draw: the one at `slide_index` with the rows the server chose, or an empty
/// slide during the gap. The gap's key differs from every real key, so moving into or out of the
/// gap is a normal transition.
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
    use sursum_protocol::{Deck, DeckId, ItemId, TextFit};

    fn live(gap: bool) -> LiveSlide {
        let slide = Slide {
            key: SlideKey("v1#0@0".into()),
            part: SlidePart::Page { number: 1 },
            body: SlideBody::Lyrics { lines: vec!["a".into()] },
        };
        let deck = Deck {
            deck_id: DeckId("d".into()),
            item_id: ItemId::from("i"),
            title: "t".into(),
            slides: vec![slide],
        };
        LiveSlide { deck, slide_index: 0, gap, fit: TextFit { font_px: 80, wrapped: None } }
    }

    #[test]
    fn the_gap_is_an_empty_slide_with_its_own_key() {
        assert_eq!(shown_slide(&live(false)).unwrap().key.as_str(), "v1#0@0");
        let gap = shown_slide(&live(true)).unwrap();
        assert_eq!(gap.key.as_str(), "v1#0@0~gap");
        assert_eq!(gap.body, SlideBody::Text { title: None, lines: Vec::new() });
    }

    #[test]
    fn the_rows_the_server_broke_replace_the_lines() {
        let mut wrapped = live(false);
        wrapped.fit.wrapped = Some(vec![vec!["a".into(), "b".into()]]);
        assert_eq!(
            shown_slide(&wrapped).unwrap().body,
            SlideBody::Lyrics { lines: vec!["a".into(), "b".into()] }
        );
        wrapped.gap = true;
        assert_eq!(shown_slide(&wrapped).unwrap().body, SlideBody::Text { title: None, lines: Vec::new() });
    }
}
