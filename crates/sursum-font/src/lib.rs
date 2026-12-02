// SPDX-License-Identifier: GPL-3.0-or-later
//! The font slide text is drawn with: Lato Bold from `assets/fonts/`, the very files the remote's
//! previews load (ADR 0031). The server measures with it to choose font sizes
//! (`sursum_core::fit`); the native screen (ADR 0032) shapes and draws with it. Both go through
//! [`Typeface`], so the screen draws every row exactly as wide as the server measured it.
//!
//! Only data and pure functions: the font files are compiled in, nothing is read at run time.

use std::collections::HashSet;

use harfrust::font::glyph::outline::DrawOptions;
use harfrust::{Buffer, Direction, Font, GlyphId, Script, ShapeOptions, ShapePlan, ShaperFont};

/// Receives a glyph's outline (re-exported so drawing code needs no font crate of its own).
pub use harfrust::font::glyph::outline::PathSink;

/// Lato Bold's latin subset (`assets/fonts/`, `unicode-range` U+0000-00FF and a few more in
/// `sursum-slide`'s `slide.css`).
const LATIN: &[u8] = include_bytes!("../../../assets/fonts/lato-latin-700-normal.woff2");
/// Lato Bold's latin-ext subset with the Polish letters.
const LATIN_EXT: &[u8] = include_bytes!("../../../assets/fonts/lato-latin-ext-700-normal.woff2");

/// What a [`Typeface`] could not read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum TypefaceError {
    #[error("font file {index} is not a font (sfnt) file")]
    NotAFont { index: usize },
    #[error("a typeface needs at least one font file")]
    NoFaces,
}

/// Why the bundled font could not be read.
#[derive(Debug, thiserror::Error)]
pub enum FontError {
    #[error("the bundled WOFF2 file could not be unpacked: {0}")]
    Woff2(wuff::WuffErr),
    #[error(transparent)]
    Typeface(#[from] TypefaceError),
}

/// Reads the bundled slide font (once at startup; the caller keeps it). The files are part of the
/// binary, so this fails only for a build with broken font files, which a unit test catches.
///
/// # Errors
/// [`FontError`] for a font file that cannot be unpacked or read.
pub fn bundled() -> Result<Typeface, FontError> {
    let unpack = |bytes: &[u8]| wuff::decompress_woff2(bytes).map_err(FontError::Woff2);
    // The latin-ext file also has a space, a no-break space, NUL and CR, outside its
    // `unicode-range`: a browser takes those from the latin file, so it is listed first.
    Ok(Typeface::new([unpack(LATIN)?, unpack(LATIN_EXT)?])?)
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

/// Which face of a [`Typeface`] a glyph comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FaceIndex(pub usize);

/// One glyph of a shaped row, placed along it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlacedGlyph {
    pub face: FaceIndex,
    pub glyph: u32,
    /// Where the glyph's origin is, from the row's start, in ems (multiply by the font size).
    pub x_em: f64,
    /// How far the glyph's origin is raised above the baseline, in ems.
    pub y_em: f64,
}

/// A row of text shaped for drawing: its glyphs and its whole advance, the width
/// [`Typeface::width_em`] measures.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ShapedRow {
    pub glyphs: Vec<PlacedGlyph>,
    /// Characters no face has, each with the start of the one-em slot it takes: the screen
    /// draws a placeholder there, so a character the font lacks never silently vanishes.
    pub missing: Vec<MissingGlyph>,
    pub width_em: f64,
}

/// A character the bundled font does not have, and where its one-em slot starts in the row.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MissingGlyph {
    pub character: char,
    pub x_em: f64,
}

/// How a line of text stands on its baseline, in ems: what a browser centres in the line box.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LineMetrics {
    /// Height above the baseline.
    pub ascent_em: f64,
    /// Depth below the baseline (positive).
    pub descent_em: f64,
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
        self.shape(text).width_em
    }

    /// `text` shaped as one row, as [`Typeface::width_em`] measures it. A character no face has
    /// takes its one em and is listed in [`ShapedRow::missing`]: the screen has no fallback font,
    /// so it draws a placeholder box there (a browser would draw some other font's glyph).
    pub fn shape(&self, text: &str) -> ShapedRow {
        // `white-space: pre` keeps tabs; a tab stop is at most eight spaces away.
        let text = text.replace('\t', "        ");
        let mut row = ShapedRow::default();
        let mut run_start = 0;
        let mut run_face = None;
        for (index, character) in text.char_indices() {
            let face = self.face_for(character);
            if face != run_face {
                self.shape_run(run_face, &text[run_start..index], &mut row);
                run_start = index;
                run_face = face;
            }
        }
        self.shape_run(run_face, &text[run_start..], &mut row);
        row
    }

    /// Draws a glyph's outline into `sink` in ems, y up from the baseline (the font's own
    /// orientation). Returns false for a glyph the face cannot draw.
    pub fn draw_glyph(&self, face: FaceIndex, glyph: u32, sink: &mut dyn PathSink) -> bool {
        let Some(face) = self.faces.get(face.0) else { return false };
        let Some(outline) = face.font.outline_glyphs().get(GlyphId::new(glyph)) else { return false };
        let mut em = EmSink { sink, scale: (1.0 / face.units_per_em) as f32 };
        outline.draw(&DrawOptions::new(), Default::default(), &mut em).is_ok()
    }

    /// The first face's line metrics (the latin file's; both subsets have the same): a browser
    /// sizes a line box from its primary font, whichever subset each character comes from.
    pub fn line_metrics(&self) -> LineMetrics {
        let face = &self.faces[0];
        let metrics = face.font.metrics();
        let line = if metrics.use_typo_metrics { metrics.typo_line } else { None }.or(metrics.hhea_line);
        let (ascent, descent) = line.map_or((0.8, 0.2), |line| {
            (f64::from(line.ascender.to_f32()), -f64::from(line.descender.to_f32()))
        });
        let scale = if line.is_some() { face.units_per_em } else { 1.0 };
        LineMetrics { ascent_em: ascent / scale, descent_em: descent / scale }
    }

    /// The first face that has a glyph for `character`; `None` for a character none has.
    fn face_for(&self, character: char) -> Option<usize> {
        self.faces.iter().position(|face| face.coverage.contains(&u32::from(character)))
    }

    /// Shapes `run`, all of whose characters come from `face`, and appends it to `row`.
    fn shape_run(&self, face: Option<usize>, run: &str, row: &mut ShapedRow) {
        if run.is_empty() {
            return;
        }
        let Some((index, face)) = face.map(|index| (index, &self.faces[index])) else {
            for character in run.chars().filter(|character| !is_invisible(*character)) {
                row.missing.push(MissingGlyph { character, x_em: row.width_em });
                row.width_em += 1.0;
            }
            return;
        };
        let shaper = ShaperFont::new(&face.font);
        let mut buffer = Buffer::new();
        buffer.push_str(run);
        buffer.set_direction(Direction::LeftToRight);
        buffer.set_script(Some(Script::LATIN));
        if harfrust::shape(&shaper, &mut buffer, ShapeOptions::new().plan(Some(&face.plan))).is_err() {
            // Shaping fails only for fonts it cannot handle; count one em per character then.
            row.width_em += run.chars().count() as f64;
            return;
        }
        // The run's advance is summed in whole font units and added to the row once, as the
        // server's fitter always measured it.
        let start_em = row.width_em;
        let mut pen: i64 = 0;
        for (info, position) in buffer.glyph_infos().iter().zip(buffer.glyph_positions()) {
            row.glyphs.push(PlacedGlyph {
                face: FaceIndex(index),
                glyph: info.glyph_id,
                x_em: start_em + (pen + i64::from(position.x_offset)) as f64 / face.units_per_em,
                y_em: f64::from(position.y_offset) / face.units_per_em,
            });
            pen += i64::from(position.x_advance);
        }
        row.width_em = start_em + pen as f64 / face.units_per_em;
    }
}

/// Scales an outline from font units to ems on its way to the caller's sink.
struct EmSink<'a> {
    sink: &'a mut dyn PathSink,
    scale: f32,
}

impl PathSink for EmSink<'_> {
    fn move_to(&mut self, x: f32, y: f32) {
        self.sink.move_to(x * self.scale, y * self.scale);
    }

    fn line_to(&mut self, x: f32, y: f32) {
        self.sink.line_to(x * self.scale, y * self.scale);
    }

    fn quad_to(&mut self, cx0: f32, cy0: f32, x: f32, y: f32) {
        let s = self.scale;
        self.sink.quad_to(cx0 * s, cy0 * s, x * s, y * s);
    }

    fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
        let s = self.scale;
        self.sink.curve_to(cx0 * s, cy0 * s, cx1 * s, cy1 * s, x * s, y * s);
    }

    fn close(&mut self) {
        self.sink.close();
    }
}

/// Characters a browser draws with no width even without a glyph: format controls such as a
/// zero-width space, a byte order mark from an imported file or a soft hyphen.
fn is_invisible(character: char) -> bool {
    character.is_control()
        || matches!(character, '\u{00AD}' | '\u{200B}'..='\u{200F}' | '\u{2060}'..='\u{2064}' | '\u{FEFF}')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bundled_font_reads_and_covers_polish() {
        let typeface = bundled().expect("the bundled font");
        // Every Polish letter comes from the font: none is counted as a missing glyph (one em).
        for letter in "ąćęłńóśźżĄĆĘŁŃÓŚŹŻ".chars() {
            let width = typeface.width_em(&letter.to_string());
            assert!(width > 0.2 && width < 0.9, "{letter}: {width}");
        }
    }

    #[test]
    fn a_shaped_row_places_its_glyphs_left_to_right_within_its_width() {
        let typeface = bundled().expect("the bundled font");
        let row = typeface.shape("Łąka AV");
        assert_eq!(row.width_em, typeface.width_em("Łąka AV"));
        assert_eq!(row.glyphs.len(), 7);
        assert!(row.glyphs.windows(2).all(|pair| pair[0].x_em < pair[1].x_em));
        assert!(row.glyphs.last().is_some_and(|glyph| glyph.x_em < row.width_em));
        // "Ł" and "ą" come from latin-ext, "k" from latin (listed first).
        assert_eq!(row.glyphs[0].face, FaceIndex(1));
        assert_eq!(row.glyphs[2].face, FaceIndex(0));
    }

    #[test]
    fn characters_both_subsets_have_come_from_the_latin_file_as_in_a_browser() {
        // The files' character maps overlap only where `slide.css` gives the characters to the
        // latin file (its `unicode-range` starts U+0000-00FF; the latin-ext one does not cover
        // them), so taking them from the latin file, listed first, is what a browser does.
        let typeface = bundled().expect("the bundled font");
        let both: Vec<u32> =
            typeface.faces[0].coverage.intersection(&typeface.faces[1].coverage).copied().collect();
        assert!(both.iter().all(|character| *character <= 0xFF), "{both:X?}");
        assert_eq!(typeface.face_for(' '), Some(0));
        assert_eq!(typeface.face_for('ł'), Some(1));
    }

    #[test]
    fn a_character_outside_the_font_takes_one_em_and_is_listed_as_missing() {
        let typeface = bundled().expect("the bundled font");
        let row = typeface.shape("a℟b");
        assert_eq!(row.glyphs.len(), 2);
        assert_eq!(row.missing.len(), 1);
        let missing = row.missing[0];
        assert_eq!(missing.character, '℟');
        assert_eq!(missing.x_em, typeface.width_em("a"));
        assert_eq!(row.width_em, typeface.width_em("a") + 1.0 + typeface.width_em("b"));
        // A zero-width space is not drawn by a browser either: not listed.
        assert!(typeface.shape("a\u{200B}").missing.is_empty());
    }

    /// Counts the outline's commands and keeps its extent.
    #[derive(Default)]
    struct Extent {
        commands: usize,
        top: f32,
    }

    impl PathSink for Extent {
        fn move_to(&mut self, _x: f32, y: f32) {
            self.commands += 1;
            self.top = self.top.max(y);
        }
        fn line_to(&mut self, _x: f32, y: f32) {
            self.move_to(0.0, y);
        }
        fn quad_to(&mut self, _cx0: f32, _cy0: f32, _x: f32, y: f32) {
            self.move_to(0.0, y);
        }
        fn curve_to(&mut self, _cx0: f32, _cy0: f32, _cx1: f32, _cy1: f32, _x: f32, y: f32) {
            self.move_to(0.0, y);
        }
        fn close(&mut self) {}
    }

    #[test]
    fn glyph_outlines_come_in_ems_and_capitals_stand_below_the_ascent() {
        let typeface = bundled().expect("the bundled font");
        let row = typeface.shape("H");
        let mut extent = Extent::default();
        assert!(typeface.draw_glyph(row.glyphs[0].face, row.glyphs[0].glyph, &mut extent));
        assert!(extent.commands > 4);
        let metrics = typeface.line_metrics();
        assert!(extent.top > 0.6 && f64::from(extent.top) < metrics.ascent_em, "{}", extent.top);
        assert!(metrics.descent_em > 0.1 && metrics.descent_em < 0.5, "{metrics:?}");
    }
}
