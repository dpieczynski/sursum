// SPDX-License-Identifier: GPL-3.0-or-later
//! Choosing how big a deck's text is drawn (ADR 0031): one font size for the whole deck, so the
//! text does not jump between verses, chosen here from the glyph metrics of the bundled font, so
//! every renderer (the screen, each remote's previews) draws the same size and never measures.
//!
//! Lines come from the slide compiler and are not re-flowed: the fitter looks for the largest size
//! at which every line fits on one row. Only if even the smallest size is too wide are long lines
//! broken into rows, here too, so the renderers never wrap text either.

use std::collections::HashSet;

use harfrust::{Buffer, Direction, Font, Script, ShapeOptions, ShapePlan, ShaperFont};
use sursum_protocol::{Deck, LINE_HEIGHT_PERMILLE, Rect, SlideBody, TextFit};

/// Smallest font size the fitter chooses, in scene pixels: still readable from the back pew.
pub const MIN_FONT_PX: u32 = 36;
/// Largest font size the fitter chooses, in scene pixels.
pub const MAX_FONT_PX: u32 = 120;

/// Width kept free at the right of the content rectangle, in thousandths of its width. The
/// browsers lay text out with the same shaping (HarfBuzz) and font files, but each engine rounds
/// glyph advances and box widths its own way; the end-to-end test that text drawn at the chosen
/// size does not overflow measured the engines against this fitter (ADR 0031).
pub const WIDTH_MARGIN_PERMILLE: u32 = 10;

/// What a [`Typeface`] could not read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum TypefaceError {
    #[error("font file {index} is not a font (sfnt) file")]
    NotAFont { index: usize },
    #[error("a typeface needs at least one font file")]
    NoFaces,
}

/// The font slide text is drawn with, as the browsers have it: one face per font file of the
/// family (the bundled Lato comes as subsets, each covering some characters).
pub struct Typeface {
    faces: Vec<Face>,
}

struct Face {
    font: Font,
    units_per_em: f64,
    /// The characters the face has a glyph for, looked up for every character measured.
    coverage: HashSet<u32>,
    /// How to shape with this face, built once: every text it draws is Latin (the bundled
    /// subsets hold no other script), laid out left to right.
    plan: ShapePlan,
}

impl Typeface {
    /// Reads the faces from sfnt (TrueType/OpenType) bytes. A character is measured with the
    /// first face whose character map has it, so where two files' maps overlap, list first the
    /// face a browser takes those characters from (the one whose `@font-face` `unicode-range`
    /// covers them).
    ///
    /// # Errors
    /// [`TypefaceError`] when a file is not a font or no file is given.
    pub fn new(files: impl IntoIterator<Item = Vec<u8>>) -> Result<Self, TypefaceError> {
        let faces = files
            .into_iter()
            .enumerate()
            .map(|(index, bytes)| {
                let font = Font::new(bytes, 0).ok_or(TypefaceError::NotAFont { index })?;
                let units_per_em = f64::from(font.units_per_em().max(1));
                let coverage = font.charmap().unicodes().map(|(character, _)| character).collect();
                let plan = ShapePlan::new(&font, Direction::LeftToRight, Some(Script::LATIN), None, &[]);
                Ok(Face { font, units_per_em, coverage, plan })
            })
            .collect::<Result<Vec<_>, _>>()?;
        if faces.is_empty() {
            return Err(TypefaceError::NoFaces);
        }
        Ok(Typeface { faces })
    }

    /// The advance width of `text` drawn on one row, in ems (multiply by the font size for
    /// pixels). Each run of characters is shaped (kerning, ligatures) with the face a browser
    /// would take it from; like in a browser, there is no kerning between runs of two faces.
    /// A character no face has is drawn by the browser in a fallback font the server does not
    /// know: it counts one em, wider than nearly any glyph, so the text is never too large.
    pub fn width_em(&self, text: &str) -> f64 {
        // `white-space: pre` keeps tabs; a tab stop is at most eight spaces away.
        let text = text.replace('\t', "        ");
        let mut width = 0.0;
        let mut run_start = 0;
        let mut run_face = None;
        for (index, character) in text.char_indices() {
            let face = self.face_for(character);
            if face != run_face {
                width += self.run_width(run_face, &text[run_start..index]);
                run_start = index;
                run_face = face;
            }
        }
        width + self.run_width(run_face, &text[run_start..])
    }

    /// The first face that has a glyph for `character`; `None` for a character none has.
    fn face_for(&self, character: char) -> Option<usize> {
        self.faces.iter().position(|face| face.coverage.contains(&u32::from(character)))
    }

    fn run_width(&self, face: Option<usize>, run: &str) -> f64 {
        if run.is_empty() {
            return 0.0;
        }
        let Some(face) = face.map(|index| &self.faces[index]) else {
            return run.chars().filter(|character| !is_invisible(*character)).count() as f64;
        };
        let shaper = ShaperFont::new(&face.font);
        let mut buffer = Buffer::new();
        buffer.push_str(run);
        buffer.set_direction(Direction::LeftToRight);
        buffer.set_script(Some(Script::LATIN));
        if harfrust::shape(&shaper, &mut buffer, ShapeOptions::new().plan(Some(&face.plan))).is_err() {
            // Shaping fails only for fonts it cannot handle; count one em per character then.
            return run.chars().count() as f64;
        }
        let units: i64 = buffer.glyph_positions().iter().map(|position| i64::from(position.x_advance)).sum();
        units as f64 / face.units_per_em
    }
}

/// Characters a browser draws with no width even without a glyph: format controls such as a
/// zero-width space, a byte order mark from an imported file or a soft hyphen.
fn is_invisible(character: char) -> bool {
    character.is_control()
        || matches!(character, '\u{00AD}' | '\u{200B}'..='\u{200F}' | '\u{2060}'..='\u{2064}' | '\u{FEFF}')
}

/// The largest size in `[min, max]` for which `fits` holds, by binary search.
///
/// `fits` must be monotonic (if a size fits, every smaller size fits). Returns `None` when even
/// `min` does not fit.
pub fn fit_font_size(min: u32, max: u32, mut fits: impl FnMut(u32) -> bool) -> Option<u32> {
    let (mut low, mut high) = (min, max.max(min));
    if !fits(low) {
        return None;
    }
    // Invariant: `low` fits; the answer is in `[low, high]`.
    while low < high {
        let middle = low + (high - low).div_ceil(2);
        if fits(middle) {
            low = middle;
        } else {
            high = middle - 1;
        }
    }
    Some(low)
}

/// How `deck`'s text is drawn in `content`: the largest size from [`MIN_FONT_PX`] to
/// [`MAX_FONT_PX`] at which every line of every slide fits on one row and every slide's rows fit
/// in the height; if even the smallest size does not fit, the smallest size with long lines
/// broken into rows (a slide that is too tall stays too tall: its rows are cut at the edges, as
/// the compiler's line limit makes that rare).
pub fn fit_deck(deck: &Deck, content: Rect, typeface: &Typeface) -> TextFit {
    let slides: Vec<&[String]> = deck.slides.iter().map(|slide| text_lines(&slide.body)).collect();
    // Each different line is measured once: a refrain repeats, and so may an announcement.
    let distinct: HashSet<&str> = slides.iter().flat_map(|lines| lines.iter()).map(String::as_str).collect();
    let widest_em = distinct.into_iter().map(|line| typeface.width_em(line)).fold(0.0, f64::max);
    let most_rows = slides.iter().map(|lines| lines.len()).max().unwrap_or(0);
    let width = usable_width(content);
    let fits = |font_px: u32| {
        widest_em * f64::from(font_px) <= f64::from(width) && rows_fit(most_rows, font_px, content.height)
    };
    if let Some(font_px) = fit_font_size(MIN_FONT_PX, MAX_FONT_PX, fits) {
        return TextFit { font_px, wrapped: None };
    }
    let rows: Vec<Vec<String>> = slides
        .iter()
        .map(|lines| lines.iter().flat_map(|line| wrap(line, MIN_FONT_PX, width, typeface)).collect())
        .collect();
    let changed = rows.iter().zip(&slides).any(|(rows, lines)| rows.as_slice() != *lines);
    TextFit { font_px: MIN_FONT_PX, wrapped: changed.then_some(rows) }
}

/// The lines a slide draws; a picture has none.
fn text_lines(body: &SlideBody) -> &[String] {
    match body {
        SlideBody::Lyrics { lines } | SlideBody::Text { lines, .. } => lines,
        SlideBody::Image { .. } => &[],
    }
}

/// The width text may take: the content rectangle less the safety margin.
fn usable_width(content: Rect) -> u32 {
    let margin = (u64::from(content.width) * u64::from(WIDTH_MARGIN_PERMILLE)).div_ceil(1000);
    content.width.saturating_sub(u32::try_from(margin).unwrap_or(u32::MAX))
}

/// Whether `rows` rows at `font_px` fit in `height`, with the renderers' line height.
fn rows_fit(rows: usize, font_px: u32, height: u32) -> bool {
    let rows = u64::try_from(rows).unwrap_or(u64::MAX);
    rows.saturating_mul(u64::from(font_px)).saturating_mul(u64::from(LINE_HEIGHT_PERMILLE))
        <= u64::from(height) * 1000
}

/// `line` broken into rows no wider than `width` at `font_px`: at spaces where it can, inside a
/// word only when the word alone is too wide. A line that fits stays one row.
fn wrap(line: &str, font_px: u32, width: u32, typeface: &Typeface) -> Vec<String> {
    let fits = |text: &str| typeface.width_em(text) * f64::from(font_px) <= f64::from(width);
    if fits(line) {
        return vec![line.to_owned()];
    }
    let mut rows = Vec::new();
    let mut row = String::new();
    for word in line.split(' ') {
        let candidate = if row.is_empty() { word.to_owned() } else { format!("{row} {word}") };
        if fits(&candidate) {
            row = candidate;
            continue;
        }
        if !row.is_empty() {
            rows.push(std::mem::take(&mut row));
        }
        // The word starts a new row; a word too wide even alone is broken between characters.
        for character in word.chars() {
            let longer = format!("{row}{character}");
            if row.is_empty() || fits(&longer) {
                row = longer;
            } else {
                rows.push(std::mem::replace(&mut row, character.to_string()));
            }
        }
    }
    if !row.is_empty() {
        rows.push(row);
    }
    // A line of spaces only loses them all at the breaks; one space keeps its place on the slide
    // (an empty row would be drawn with no height).
    if rows.is_empty() {
        rows.push(" ".to_owned());
    }
    rows
}

#[cfg(test)]
mod tests {
    use std::sync::LazyLock;

    use super::*;
    use sursum_protocol::{DeckId, ItemId, Slide, SlideKey, SlidePart};

    /// Lato Bold as the server reads it (`sursum_server::typeface`): the latin file first.
    static LATO: LazyLock<Typeface> = LazyLock::new(|| {
        let file = |bytes: &[u8]| wuff::decompress_woff2(bytes).expect("a valid WOFF2 file");
        Typeface::new([
            file(include_bytes!("../../../assets/fonts/lato-latin-700-normal.woff2")),
            file(include_bytes!("../../../assets/fonts/lato-latin-ext-700-normal.woff2")),
        ])
        .expect("the bundled fonts")
    });

    const SCENE: Rect = Rect::new(48, 48, 1824, 984);

    fn deck(slides: &[&[&str]]) -> Deck {
        Deck {
            deck_id: DeckId("d".into()),
            item_id: ItemId::from("i"),
            title: "t".into(),
            slides: slides
                .iter()
                .enumerate()
                .map(|(index, lines)| Slide {
                    key: SlideKey(format!("v{index}")),
                    part: SlidePart::Page { number: 1 },
                    body: SlideBody::Lyrics { lines: lines.iter().map(|line| (*line).to_owned()).collect() },
                })
                .collect(),
        }
    }

    const SHORT: &[&str] = &["Krótka linia", "druga"];
    const LONG: &[&str] = &["Ta linia jest wyraźnie dłuższa od pozostałych, żeby wymusić mniejszą czcionkę"];

    #[test]
    fn finds_the_largest_fitting_size() {
        assert_eq!(fit_font_size(10, 100, |size| size <= 57), Some(57));
    }

    #[test]
    fn returns_max_when_everything_fits() {
        assert_eq!(fit_font_size(10, 100, |_| true), Some(100));
    }

    #[test]
    fn returns_none_when_even_min_is_too_large() {
        assert_eq!(fit_font_size(10, 100, |size| size < 10), None);
    }

    #[test]
    fn handles_inverted_range() {
        assert_eq!(fit_font_size(40, 20, |_| true), Some(40));
    }

    proptest::proptest! {
        #[test]
        fn matches_a_linear_scan(min in 1u32..100, span in 0u32..200, limit in 0u32..400) {
            let max = min + span;
            let expected = (min..=max).rev().find(|size| *size <= limit);
            proptest::prop_assert_eq!(fit_font_size(min, max, |size| size <= limit), expected);
        }
    }

    #[test]
    fn widths_come_from_the_font_with_kerning() {
        // Lato Bold's advances: an em is 2000 units. "AV" kerns closer than its two letters apart.
        let pair = LATO.width_em("AV");
        assert!(pair < LATO.width_em("A") + LATO.width_em("V"), "no kerning: {pair}");
        assert!(LATO.width_em("Mmmm") > LATO.width_em("iiii"));
        assert_eq!(LATO.width_em(""), 0.0);
        // Polish letters come from the latin-ext subset; they are measured, not guessed.
        let polish = LATO.width_em("Łąkę żółć");
        assert!(polish > 3.0 && polish < 6.0, "{polish}");
    }

    #[test]
    fn a_character_outside_the_font_counts_one_em() {
        assert_eq!(LATO.width_em("中"), 1.0);
        assert_eq!(LATO.width_em("a\u{FEFF}"), LATO.width_em("a"));
    }

    #[test]
    fn the_chosen_size_fits_and_one_size_more_does_not() {
        let fit = fit_deck(&deck(&[SHORT, LONG]), SCENE, &LATO);
        assert_eq!(fit.wrapped, None);
        let width = |font_px: u32| LATO.width_em(LONG[0]) * f64::from(font_px);
        assert!(width(fit.font_px) <= f64::from(usable_width(SCENE)), "{fit:?} overflows");
        assert!(width(fit.font_px + 1) > f64::from(usable_width(SCENE)), "{fit:?} is not the largest size");
    }

    #[test]
    fn longer_lines_and_narrower_areas_get_smaller_text() {
        let short = fit_deck(&deck(&[SHORT]), SCENE, &LATO);
        let long = fit_deck(&deck(&[LONG]), SCENE, &LATO);
        assert!(long.font_px < short.font_px, "{long:?} vs {short:?}");
        // The same song next to an exclusion zone: less width, smaller text.
        let narrow = fit_deck(&deck(&[LONG]), Rect::new(648, 48, 1224, 984), &LATO);
        assert!(narrow.font_px < long.font_px, "{narrow:?} vs {long:?}");
    }

    #[test]
    fn one_size_for_the_whole_deck_is_set_by_its_longest_slide() {
        let alone = fit_deck(&deck(&[LONG]), SCENE, &LATO);
        assert_eq!(fit_deck(&deck(&[SHORT, LONG, SHORT]), SCENE, &LATO), alone);
    }

    #[test]
    fn short_text_gets_the_largest_size_and_many_lines_a_smaller_one() {
        assert_eq!(fit_deck(&deck(&[&["Amen"]]), SCENE, &LATO).font_px, MAX_FONT_PX);
        // Nine rows of 1.25 lines in 984 px: at most 87 px.
        let tall = fit_deck(&deck(&[&["a"; 9]]), SCENE, &LATO);
        assert_eq!(tall, TextFit { font_px: 87, wrapped: None });
    }

    #[test]
    fn a_deck_without_text_gets_the_largest_size() {
        let mut pictures = deck(&[]);
        pictures.slides.push(Slide {
            key: SlideKey("img#0".into()),
            part: SlidePart::Picture,
            body: SlideBody::Image { asset_id: sursum_protocol::AssetId("p".into()) },
        });
        assert_eq!(fit_deck(&pictures, SCENE, &LATO), TextFit { font_px: MAX_FONT_PX, wrapped: None });
    }

    #[test]
    fn lines_too_long_for_the_smallest_size_are_broken_into_rows_that_fit() {
        let narrow = Rect::new(0, 0, 600, 1080);
        let fit = fit_deck(&deck(&[SHORT, LONG]), narrow, &LATO);
        assert_eq!(fit.font_px, MIN_FONT_PX);
        let rows = fit.wrapped.expect("rows");
        assert_eq!(rows.len(), 2, "one entry per slide");
        assert_eq!(rows[0], SHORT, "lines that fit stay as they are");
        assert!(rows[1].len() > 1);
        assert_eq!(rows[1].join(" "), LONG[0], "broken at spaces, nothing lost");
        for row in &rows[1] {
            assert!(LATO.width_em(row) * f64::from(MIN_FONT_PX) <= f64::from(usable_width(narrow)), "{row}");
        }
    }

    #[test]
    fn a_word_too_wide_alone_is_broken_between_characters() {
        let rows = wrap("Konstantynopolitańczykowianeczka", MIN_FONT_PX, 300, &LATO);
        assert!(rows.len() > 1, "{rows:?}");
        assert_eq!(rows.concat(), "Konstantynopolitańczykowianeczka");
        assert!(rows.iter().all(|row| LATO.width_em(row) * f64::from(MIN_FONT_PX) <= 300.0), "{rows:?}");
    }

    #[test]
    fn a_padded_line_broken_into_as_many_rows_is_still_sent() {
        // The padding goes at the break, the row count stays one: the rows must still be sent,
        // or the browser would draw the padded line and cut it off.
        let narrow = Rect::new(0, 0, 600, 1080);
        let padded = format!("{}Ogłoszenia", " ".repeat(150));
        let fit = fit_deck(&deck(&[&[padded.as_str()]]), narrow, &LATO);
        assert_eq!(fit, TextFit { font_px: MIN_FONT_PX, wrapped: Some(vec![vec!["Ogłoszenia".to_owned()]]) });
    }

    #[test]
    fn a_line_of_spaces_too_wide_stays_one_row() {
        let spaces = " ".repeat(400);
        assert_eq!(wrap(&spaces, MIN_FONT_PX, 600, &LATO), [" "]);
        // Next to a long line broken into two rows, the slide keeps three rows, not two.
        let long = LONG[0];
        let fit = fit_deck(&deck(&[&[spaces.as_str(), long]]), Rect::new(0, 0, 900, 1080), &LATO);
        let rows = &fit.wrapped.expect("rows")[0];
        assert_eq!(rows[0], " ");
        assert_eq!(rows[1..].join(" "), long);
    }

    #[test]
    fn characters_both_subsets_have_come_from_the_latin_file_as_in_a_browser() {
        // The files' character maps overlap only where `slide.css` gives the characters to the
        // latin file (its `unicode-range` starts U+0000-00FF; the latin-ext one does not cover
        // them), so taking them from the latin file, listed first, is what a browser does.
        let both: Vec<u32> = LATO.faces[0].coverage.intersection(&LATO.faces[1].coverage).copied().collect();
        assert!(both.iter().all(|character| *character <= 0xFF), "{both:X?}");
        assert_eq!(LATO.face_for(' '), Some(0));
        assert_eq!(LATO.face_for('ł'), Some(1));
    }

    #[test]
    fn too_many_lines_at_the_smallest_size_are_not_wrapped() {
        let fit = fit_deck(&deck(&[&["a"; 40]]), SCENE, &LATO);
        assert_eq!(fit, TextFit { font_px: MIN_FONT_PX, wrapped: None });
    }

    #[test]
    fn the_margin_is_a_small_part_of_the_width() {
        assert_eq!(usable_width(Rect::new(0, 0, 1824, 984)), 1824 - 19);
        assert_eq!(usable_width(Rect::new(0, 0, 0, 984)), 0);
    }
}
