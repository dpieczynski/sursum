// SPDX-License-Identifier: GPL-3.0-or-later
//! Text as a browser lays out the slide's `pre` rows: each row on its own line box, the stack of
//! rows centred in the box, every row centred on its own. The rows and their size come from the
//! server (ADR 0031): nothing here measures or wraps; shaping is only to know where each glyph
//! goes, with the very shaping the server measured with (`sursum-font`).

use sursum_font::{LineMetrics, PathSink, Typeface};
use sursum_protocol::LINE_HEIGHT_PERMILLE;
use tiny_skia::{Path, PathBuilder};

/// A box in scene pixels (the text box or a label's position), as floats.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextBox {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// The outlines of `rows` at `font_px`, centred in `area` like `.sursum-lines` (a flex column,
/// centred both ways, line height 1.25), in scene pixels. A row wider than the box overflows on
/// both sides; the caller clips it to the box. An empty row takes no height, like an empty `pre`
/// block in a browser.
pub fn rows_path(typeface: &Typeface, rows: &[String], font_px: u32, area: TextBox) -> Option<Path> {
    let size = font_px as f32;
    let line_height = size * LINE_HEIGHT_PERMILLE as f32 / 1000.0;
    let total: f32 = rows.iter().filter(|row| !row.is_empty()).map(|_| line_height).sum();
    let mut top = area.y + (area.height - total) / 2.0;
    let metrics = typeface.line_metrics();
    let mut builder = PathBuilder::new();
    for row in rows.iter().filter(|row| !row.is_empty()) {
        let baseline = top + baseline_in_line_box(metrics, size, line_height);
        let shaped = typeface.shape(row);
        let left = area.x + (area.width - shaped.width_em as f32 * size) / 2.0;
        add_glyphs(typeface, &shaped, size, (left, baseline), &mut builder);
        top += line_height;
    }
    builder.finish()
}

/// The outlines of one line of `text` at `font_px` whose line box (`line-height: normal`) has
/// its top left corner at `(x, y)`, in scene pixels: a label on the calibration card.
pub fn label_path(typeface: &Typeface, text: &str, font_px: u32, x: f32, y: f32) -> Option<Path> {
    let size = font_px as f32;
    let metrics = typeface.line_metrics();
    let mut builder = PathBuilder::new();
    let shaped = typeface.shape(text);
    add_glyphs(typeface, &shaped, size, (x, y + metrics.ascent_em as f32 * size), &mut builder);
    builder.finish()
}

/// Where the baseline sits below the top of a line box: a browser centres the font's ascent and
/// descent in the line height (half the leading above, half below).
fn baseline_in_line_box(metrics: LineMetrics, size: f32, line_height: f32) -> f32 {
    let ascent = metrics.ascent_em as f32 * size;
    let descent = metrics.descent_em as f32 * size;
    (line_height - ascent - descent) / 2.0 + ascent
}

fn add_glyphs(
    typeface: &Typeface,
    shaped: &sursum_font::ShapedRow,
    size: f32,
    (left, baseline): (f32, f32),
    builder: &mut PathBuilder,
) {
    for glyph in &shaped.glyphs {
        let mut sink = GlyphSink {
            builder,
            origin: (left + glyph.x_em as f32 * size, baseline - glyph.y_em as f32 * size),
            size,
        };
        typeface.draw_glyph(glyph.face, glyph.glyph, &mut sink);
    }
    for missing in &shaped.missing {
        add_placeholder(builder, left + missing.x_em as f32 * size, baseline, size);
    }
}

/// A hollow box in the one-em slot of a character the font lacks, standing on the baseline
/// about as tall as a capital, so the gap shows instead of looking like a space. The outer
/// square runs clockwise and the inner one the other way, so the non-zero fill leaves it hollow.
fn add_placeholder(builder: &mut PathBuilder, slot_left: f32, baseline: f32, size: f32) {
    let (left, right) = (slot_left + 0.15 * size, slot_left + 0.85 * size);
    let (top, bottom) = (baseline - 0.72 * size, baseline);
    let stroke = 0.08 * size;
    builder.move_to(left, top);
    builder.line_to(right, top);
    builder.line_to(right, bottom);
    builder.line_to(left, bottom);
    builder.close();
    builder.move_to(left + stroke, top + stroke);
    builder.line_to(left + stroke, bottom - stroke);
    builder.line_to(right - stroke, bottom - stroke);
    builder.line_to(right - stroke, top + stroke);
    builder.close();
}

/// Places a glyph outline (ems, y up) at its origin in scene pixels (y down).
struct GlyphSink<'a> {
    builder: &'a mut PathBuilder,
    origin: (f32, f32),
    size: f32,
}

impl GlyphSink<'_> {
    fn at(&self, x: f32, y: f32) -> (f32, f32) {
        (self.origin.0 + x * self.size, self.origin.1 - y * self.size)
    }
}

impl PathSink for GlyphSink<'_> {
    fn move_to(&mut self, x: f32, y: f32) {
        let (x, y) = self.at(x, y);
        self.builder.move_to(x, y);
    }

    fn line_to(&mut self, x: f32, y: f32) {
        let (x, y) = self.at(x, y);
        self.builder.line_to(x, y);
    }

    fn quad_to(&mut self, cx0: f32, cy0: f32, x: f32, y: f32) {
        let ((cx, cy), (x, y)) = (self.at(cx0, cy0), self.at(x, y));
        self.builder.quad_to(cx, cy, x, y);
    }

    fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
        let ((ax, ay), (bx, by), (x, y)) = (self.at(cx0, cy0), self.at(cx1, cy1), self.at(x, y));
        self.builder.cubic_to(ax, ay, bx, by, x, y);
    }

    fn close(&mut self) {
        self.builder.close();
    }
}
