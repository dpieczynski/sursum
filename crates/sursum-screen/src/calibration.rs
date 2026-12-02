// SPDX-License-Identifier: GPL-3.0-or-later
//! The calibration test card (ADR 0008), as the remote's calibration panel draws it
//! (`sursum-slide`'s `CalibrationPattern`): a lettered and numbered 120 px grid over the whole
//! stage, the safe area (dashed yellow), the text rectangle (green) and the exclusion zones
//! (red, dashed when not masked), so what the operator drags on the tablet lines up with what
//! the person in the nave sees. The screen shows it only while someone calibrates.

use sursum_font::Typeface;
use sursum_protocol::{ExclusionZone, MaskMode, Rect, SCENE_HEIGHT, SCENE_WIDTH, ScreenProfile};
use tiny_skia::{Color, FillRule, Paint, PathBuilder, Pixmap, Stroke, StrokeDash, Transform};

use crate::text::label_path;

/// Size of one grid cell in scene pixels (16 × 9 cells), as on the remote.
const GRID_CELL: u32 = 120;
const BACKGROUND: [u8; 3] = [0x10, 0x10, 0x10];
const GRID: [u8; 3] = [0x5a, 0x5a, 0x5a];
const LABEL: [u8; 3] = [0x9a, 0x9a, 0x9a];
const SAFE_AREA: [u8; 3] = [0xfa, 0xcc, 0x15];
const CONTENT: [u8; 3] = [0x22, 0xc5, 0x5e];
const ZONE: [u8; 3] = [0xef, 0x44, 0x44];

/// Draws the card for `profile` (whose text rectangle the server computed as `content`) onto
/// `pixmap`, scene pixels mapped through `transform`.
pub fn draw_card(
    pixmap: &mut Pixmap,
    typeface: &Typeface,
    profile: &ScreenProfile,
    content: Rect,
    transform: Transform,
) {
    fill(pixmap, Rect::SCENE, BACKGROUND, 1.0, transform);
    for column in 0..=SCENE_WIDTH / GRID_CELL {
        fill(pixmap, Rect::new(column * GRID_CELL, 0, 2, SCENE_HEIGHT), GRID, 1.0, transform);
    }
    for row in 0..=SCENE_HEIGHT / GRID_CELL {
        fill(pixmap, Rect::new(0, row * GRID_CELL, SCENE_WIDTH, 2), GRID, 1.0, transform);
    }
    for column in 0..SCENE_WIDTH / GRID_CELL {
        let letter = char::from(b'A' + u8::try_from(column).unwrap_or(0));
        let x = column * GRID_CELL + GRID_CELL / 2 - 10;
        label(pixmap, typeface, &letter.to_string(), 28, (x, 6), LABEL, transform);
    }
    for row in 0..SCENE_HEIGHT / GRID_CELL {
        let y = row * GRID_CELL + GRID_CELL / 2 - 16;
        label(pixmap, typeface, &(row + 1).to_string(), 28, (8, y), LABEL, transform);
    }
    let insets = profile.safe_area;
    let safe = Rect::new(
        insets.left,
        insets.top,
        SCENE_WIDTH.saturating_sub(insets.left + insets.right),
        SCENE_HEIGHT.saturating_sub(insets.top + insets.bottom),
    );
    border(pixmap, safe, 4.0, SAFE_AREA, Some(dash(4.0)), transform);
    border(pixmap, content, 6.0, CONTENT, None, transform);
    for zone in &profile.exclusions {
        zone_card(pixmap, typeface, zone, transform);
    }
}

fn zone_card(pixmap: &mut Pixmap, typeface: &Typeface, zone: &ExclusionZone, transform: Transform) {
    let (opacity, dashes) = match zone.mask {
        MaskMode::Black => (0.45, None),
        MaskMode::None => (0.2, Some(dash(6.0))),
    };
    fill(pixmap, zone.rect, ZONE, opacity, transform);
    border(pixmap, zone.rect, 6.0, ZONE, dashes, transform);
    // The name sits 8 px from the zone's bottom left corner (32 px text, line box 1.2 em).
    let y = (zone.rect.y + zone.rect.height).saturating_sub(8 + 38);
    label(pixmap, typeface, &zone.name, 32, (zone.rect.x + 8, y), [0xff; 3], transform);
}

/// Dashes like a browser's `dashed` border: three widths on, as much off.
fn dash(width: f32) -> StrokeDash {
    StrokeDash::new(vec![width * 3.0, width * 3.0], 0.0).expect("a valid dash pattern")
}

fn paint(rgb: [u8; 3], opacity: f32) -> Paint<'static> {
    let mut paint = Paint::default();
    paint.set_color(Color::from_rgba8(rgb[0], rgb[1], rgb[2], (opacity * 255.0).round() as u8));
    paint.anti_alias = true;
    paint
}

fn fill(pixmap: &mut Pixmap, rect: Rect, rgb: [u8; 3], opacity: f32, transform: Transform) {
    if let Some(rect) = scene_rect(rect) {
        pixmap.fill_rect(rect, &paint(rgb, opacity), transform, None);
    }
}

/// A border of `width` drawn inside `rect` (`box-sizing: border-box`).
fn border(
    pixmap: &mut Pixmap,
    rect: Rect,
    width: f32,
    rgb: [u8; 3],
    dash: Option<StrokeDash>,
    transform: Transform,
) {
    let half = width / 2.0;
    let inner = tiny_skia::Rect::from_xywh(
        rect.x as f32 + half,
        rect.y as f32 + half,
        rect.width as f32 - width,
        rect.height as f32 - width,
    );
    let Some(path) = inner.map(PathBuilder::from_rect) else { return };
    let stroke = Stroke { width, dash, ..Stroke::default() };
    pixmap.stroke_path(&path, &paint(rgb, 1.0), &stroke, transform, None);
}

fn label(
    pixmap: &mut Pixmap,
    typeface: &Typeface,
    text: &str,
    font_px: u32,
    at: (u32, u32),
    rgb: [u8; 3],
    transform: Transform,
) {
    if let Some(path) = label_path(typeface, text, font_px, at.0 as f32, at.1 as f32) {
        pixmap.fill_path(&path, &paint(rgb, 1.0), FillRule::Winding, transform, None);
    }
}

fn scene_rect(rect: Rect) -> Option<tiny_skia::Rect> {
    tiny_skia::Rect::from_xywh(rect.x as f32, rect.y as f32, rect.width as f32, rect.height as f32)
}
