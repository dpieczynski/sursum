// SPDX-License-Identifier: GPL-3.0-or-later
//! Turning a [`View`] into pixels. Every content layer, the logo cover and the calibration card
//! is drawn once, when it first appears, into an opaque image of the display's size; each frame
//! only mixes those images, so a crossfade costs one pass over the frame per layer, which a
//! Raspberry Pi 5 does well within a frame without a GPU.
//!
//! The 1920×1080 stage is scaled to the display and centred (black bars if the aspect differs),
//! like the web screen's `Stage`. Frames are XRGB8888 (`B, G, R, X` bytes), the format of the
//! KMS dumb buffers.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use sursum_font::Typeface;
use sursum_protocol::{Rect, SCENE_HEIGHT, SCENE_WIDTH, ScreenProfile, SlideBody};
use tiny_skia::{Color, FillRule, FilterQuality, Paint, Pixmap, PixmapPaint, Transform};

use crate::calibration::draw_card;
use crate::picture::Picture;
use crate::stage::{Cover, LayerId, Shown, View};
use crate::text::{TextBox, rows_path};

/// Bytes per pixel of a frame.
pub const BYTES_PER_PIXEL: usize = 4;

/// How the stage maps onto a display of `width`×`height` pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Geometry {
    pub width: u32,
    pub height: u32,
    scale: f32,
    offset: (f32, f32),
}

impl Geometry {
    /// The stage scaled to fit `width`×`height`, centred.
    pub fn new(width: u32, height: u32) -> Geometry {
        let scale = (width as f32 / SCENE_WIDTH as f32).min(height as f32 / SCENE_HEIGHT as f32);
        let scale = if scale.is_finite() && scale > 0.0 { scale } else { 1.0 };
        let offset = (
            (width as f32 - SCENE_WIDTH as f32 * scale) / 2.0,
            (height as f32 - SCENE_HEIGHT as f32 * scale) / 2.0,
        );
        Geometry { width, height, scale, offset }
    }

    /// From scene pixels to display pixels.
    pub fn transform(&self) -> Transform {
        Transform::from_row(self.scale, 0.0, 0.0, self.scale, self.offset.0, self.offset.1)
    }

    /// A scene rectangle in whole display pixels, clamped to the display: left, top, right,
    /// bottom.
    pub fn pixels(&self, rect: Rect) -> (usize, usize, usize, usize) {
        let x = |value: u32| {
            (value as f32 * self.scale + self.offset.0).round().clamp(0.0, self.width as f32) as usize
        };
        let y = |value: u32| {
            (value as f32 * self.scale + self.offset.1).round().clamp(0.0, self.height as f32) as usize
        };
        (x(rect.x), y(rect.y), x(rect.x.saturating_add(rect.width)), y(rect.y.saturating_add(rect.height)))
    }

    /// The length in bytes of one frame.
    pub fn frame_len(&self) -> usize {
        self.width as usize * self.height as usize * BYTES_PER_PIXEL
    }
}

/// Draws views, keeping what it drew for the layers still shown.
pub struct Painter {
    typeface: Typeface,
    geometry: Geometry,
    layers: HashMap<LayerId, Vec<u8>>,
    logo: Option<(Arc<Picture>, Rect, Vec<u8>)>,
    card: Option<(ScreenProfile, Rect, Vec<u8>)>,
    /// Characters outside the font already reported, so each is logged once.
    reported: HashSet<char>,
}

impl Painter {
    /// A painter for a display of the given geometry.
    pub fn new(typeface: Typeface, geometry: Geometry) -> Painter {
        Painter {
            typeface,
            geometry,
            layers: HashMap::new(),
            logo: None,
            card: None,
            reported: HashSet::new(),
        }
    }

    /// The display's geometry.
    pub fn geometry(&self) -> Geometry {
        self.geometry
    }

    /// Draws for another display size from now on (a new mode after a hotplug).
    pub fn resize(&mut self, geometry: Geometry) {
        if geometry != self.geometry {
            self.geometry = geometry;
            self.layers.clear();
            self.logo = None;
            self.card = None;
        }
    }

    /// Draws `view` into `frame` ([`Geometry::frame_len`] bytes, XRGB8888).
    pub fn paint(&mut self, view: &View<'_>, frame: &mut [u8]) {
        debug_assert_eq!(frame.len(), self.geometry.frame_len());
        if let Some((profile, content)) = view.calibration {
            // The card covers everything (ADR 0008), so nothing under it needs drawing.
            frame.copy_from_slice(self.card(profile, content));
            return;
        }
        self.keep_layers(view);
        match (view.front, view.incoming) {
            (None, None) => frame.fill(0),
            (Some(front), None) => frame.copy_from_slice(&self.layers[&front.id]),
            (front, Some((incoming, opacity))) => {
                let incoming = &self.layers[&incoming.id];
                match front {
                    Some(front) => mix(frame, &self.layers[&front.id], incoming, opacity),
                    None => scale(frame, incoming, opacity),
                }
            }
        }
        for mask in view.masks {
            self.black(frame, *mask);
        }
        if view.overlay_opacity > 0.0 {
            match view.cover {
                Cover::Black => darken(frame, view.overlay_opacity),
                Cover::Logo { picture, content } => {
                    cover(frame, self.logo(picture, content), view.overlay_opacity);
                }
            }
        }
    }

    /// Draws the layers of `view` not drawn yet and forgets those no longer shown.
    fn keep_layers(&mut self, view: &View<'_>) {
        let shown: Vec<&Shown> =
            view.front.into_iter().chain(view.incoming.map(|(shown, _)| shown)).collect();
        self.layers.retain(|id, _| shown.iter().any(|shown| shown.id == *id));
        for shown in shown {
            if !self.layers.contains_key(&shown.id) {
                self.report_missing(shown);
                let pixels = self.draw_layer(shown);
                self.layers.insert(shown.id, pixels);
            }
        }
    }

    /// Logs, once per character, text the bundled font cannot draw: the screen shows a box
    /// there (`text.rs`), the remote's preview another font's glyph.
    fn report_missing(&mut self, shown: &Shown) {
        let (SlideBody::Lyrics { lines } | SlideBody::Text { lines, .. }) = &shown.slide.body else { return };
        for line in lines {
            for missing in self.typeface.shape(line).missing {
                if self.reported.insert(missing.character) {
                    let code = format!("U+{:04X}", u32::from(missing.character));
                    tracing::warn!(character = %missing.character, %code, line, "the slide font has no glyph for a character; drawing a box");
                }
            }
        }
    }

    /// One content layer: black, with the slide drawn inside its content rectangle and clipped
    /// to it (`overflow: hidden`). Only that rectangle is rasterised.
    fn draw_layer(&self, shown: &Shown) -> Vec<u8> {
        let content = shown.layout.content;
        let mut area = ContentArea::new(self.geometry, content);
        match &shown.slide.body {
            SlideBody::Lyrics { lines } | SlideBody::Text { lines, .. } => {
                let text_box = TextBox {
                    x: content.x as f32,
                    y: content.y as f32,
                    width: content.width as f32,
                    height: content.height as f32,
                };
                if let Some(path) = rows_path(&self.typeface, lines, shown.font_px, text_box) {
                    let mut paint = Paint::default();
                    paint.set_color(Color::WHITE);
                    paint.anti_alias = true;
                    area.pixmap.fill_path(&path, &paint, FillRule::Winding, area.transform, None);
                }
            }
            SlideBody::Image { .. } => {
                if let Some(picture) = &shown.picture {
                    let (width, height) = (picture.pixels.width() as f32, picture.pixels.height() as f32);
                    // `object-fit: contain`: the whole picture, as large as the box allows.
                    let fit = (content.width as f32 / width).min(content.height as f32 / height);
                    area.draw_picture(picture, content, fit);
                }
            }
        }
        area.into_frame()
    }

    /// The logo cover: black with the logo centred in the content rectangle, at most 60 % of
    /// its width and height and never above the picture's own size (`max-width: 60%` on an
    /// `img`).
    fn logo(&mut self, picture: &Arc<Picture>, content: Rect) -> &[u8] {
        let fresh = self
            .logo
            .as_ref()
            .is_some_and(|(drawn, rect, _)| Arc::ptr_eq(drawn, picture) && *rect == content);
        if !fresh {
            let (natural_width, natural_height) =
                (picture.natural.0.max(1) as f32, picture.natural.1.max(1) as f32);
            let shown = (content.width as f32 * 0.6 / natural_width)
                .min(content.height as f32 * 0.6 / natural_height)
                .min(1.0);
            let fit = shown * natural_width / picture.pixels.width() as f32;
            let mut area = ContentArea::new(self.geometry, content);
            area.draw_picture(picture, content, fit);
            self.logo = Some((Arc::clone(picture), content, area.into_frame()));
        }
        self.logo.as_ref().map_or(&[], |(_, _, pixels)| pixels)
    }

    fn card(&mut self, profile: &ScreenProfile, content: Rect) -> &[u8] {
        let fresh = self.card.as_ref().is_some_and(|(drawn, rect, _)| drawn == profile && *rect == content);
        if !fresh {
            let mut pixmap =
                Pixmap::new(self.geometry.width.max(1), self.geometry.height.max(1)).expect("a display size");
            pixmap.fill(Color::BLACK);
            draw_card(&mut pixmap, &self.typeface, profile, content, self.geometry.transform());
            self.card = Some((profile.clone(), content, to_frame(&pixmap)));
        }
        self.card.as_ref().map_or(&[], |(_, _, pixels)| pixels)
    }

    /// Paints a scene rectangle black: a mask over an exclusion zone.
    fn black(&self, frame: &mut [u8], rect: Rect) {
        let (left, top, right, bottom) = self.geometry.pixels(rect);
        let stride = self.geometry.width as usize * BYTES_PER_PIXEL;
        for row in top..bottom {
            frame[row * stride + left * BYTES_PER_PIXEL..row * stride + right * BYTES_PER_PIXEL].fill(0);
        }
    }
}

/// The content rectangle of a layer, rasterised on its own (transparent where nothing is drawn)
/// and then put on black.
struct ContentArea {
    geometry: Geometry,
    /// Where the area's top left corner is on the display.
    origin: (usize, usize),
    pixmap: Pixmap,
    /// From scene pixels to the area's pixels.
    transform: Transform,
}

impl ContentArea {
    fn new(geometry: Geometry, content: Rect) -> ContentArea {
        let (left, top, right, bottom) = geometry.pixels(content);
        let pixmap = Pixmap::new((right - left).max(1) as u32, (bottom - top).max(1) as u32).expect("a size");
        let transform = geometry.transform().post_translate(-(left as f32), -(top as f32));
        ContentArea { geometry, origin: (left, top), pixmap, transform }
    }

    /// `picture` at `fit` times its stored size, centred in `content` (scene pixels).
    fn draw_picture(&mut self, picture: &Picture, content: Rect, fit: f32) {
        let (width, height) = (picture.pixels.width() as f32 * fit, picture.pixels.height() as f32 * fit);
        let x = content.x as f32 + (content.width as f32 - width) / 2.0;
        let y = content.y as f32 + (content.height as f32 - height) / 2.0;
        let transform = self.transform.pre_translate(x, y).pre_scale(fit, fit);
        let paint = PixmapPaint { quality: FilterQuality::Bicubic, ..PixmapPaint::default() };
        self.pixmap.draw_pixmap(0, 0, picture.pixels.as_ref(), &paint, transform, None);
    }

    /// The whole display, black but for this area. Premultiplied colour over black is the
    /// colour itself, so the area's pixels are copied as they are.
    fn into_frame(self) -> Vec<u8> {
        let stride = self.geometry.width as usize * BYTES_PER_PIXEL;
        let mut frame = vec![0; self.geometry.frame_len()];
        let row = self.pixmap.width() as usize * BYTES_PER_PIXEL;
        let (left, top) = self.origin;
        for (index, source) in self.pixmap.data().chunks_exact(row).enumerate() {
            let start = (top + index) * stride + left * BYTES_PER_PIXEL;
            let Some(target) = frame.get_mut(start..start + row) else { break };
            for (out, pixel) in target.as_chunks_mut::<4>().0.iter_mut().zip(source.as_chunks::<4>().0) {
                *out = [pixel[2], pixel[1], pixel[0], 0xff];
            }
        }
        frame
    }
}

/// An opaque pixmap (premultiplied RGBA) as an XRGB8888 frame.
fn to_frame(pixmap: &Pixmap) -> Vec<u8> {
    let mut frame = Vec::with_capacity(pixmap.data().len());
    for pixel in pixmap.data().as_chunks::<4>().0 {
        frame.extend_from_slice(&[pixel[2], pixel[1], pixel[0], 0xff]);
    }
    frame
}

/// `opacity` (0 to 1) as a weight out of 256: a shift instead of a division keeps the mixing
/// loops simple enough for the compiler to turn into vector instructions (NEON on the Pi).
fn weight(opacity: f32) -> u16 {
    (opacity.clamp(0.0, 1.0) * 256.0).round() as u16
}

/// `under × (256 − top) + over × top`, out of 256, rounded: exactly `under` at 0 and exactly
/// `over` at 256.
fn blend(under: u8, over: u8, top: u16) -> u8 {
    ((u16::from(under) * (256 - top) + u16::from(over) * top + 128) >> 8) as u8
}

/// `frame = under × (1 − opacity) + over × opacity`, byte by byte: a crossfade of two opaque
/// layers. Exactly `under` at 0 and exactly `over` at 1.
pub fn mix(frame: &mut [u8], under: &[u8], over: &[u8], opacity: f32) {
    let top = weight(opacity);
    for ((out, under), over) in frame.iter_mut().zip(under).zip(over) {
        *out = blend(*under, *over, top);
    }
}

/// `frame = layer × opacity`: a layer fading in over black.
pub fn scale(frame: &mut [u8], layer: &[u8], opacity: f32) {
    let top = weight(opacity);
    for (out, layer) in frame.iter_mut().zip(layer) {
        *out = blend(0, *layer, top);
    }
}

/// `frame = frame × (1 − opacity)`: black over the frame.
pub fn darken(frame: &mut [u8], opacity: f32) {
    let top = weight(opacity);
    for out in frame {
        *out = blend(*out, 0, top);
    }
}

/// `frame = frame × (1 − opacity) + over × opacity`: an opaque layer over the frame.
pub fn cover(frame: &mut [u8], over: &[u8], opacity: f32) {
    let top = weight(opacity);
    for (out, over) in frame.iter_mut().zip(over) {
        *out = blend(*out, *over, top);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_hd_display_is_not_scaled() {
        let geometry = Geometry::new(1920, 1080);
        assert_eq!(geometry.transform(), Transform::identity());
        assert_eq!(geometry.pixels(Rect::new(10, 20, 30, 40)), (10, 20, 40, 60));
    }

    #[test]
    fn a_wider_display_gets_black_bars_left_and_right() {
        let geometry = Geometry::new(2000, 540);
        assert_eq!(geometry.pixels(Rect::SCENE), (520, 0, 1480, 540));
    }

    #[test]
    fn mixing_ends_exactly_on_either_layer() {
        let (under, over) = ([10_u8, 200, 255, 0], [250_u8, 0, 128, 0]);
        let mut frame = [0_u8; 4];
        mix(&mut frame, &under, &over, 0.0);
        assert_eq!(frame, under);
        mix(&mut frame, &under, &over, 1.0);
        assert_eq!(frame, over);
        mix(&mut frame, &under, &over, 0.5);
        assert_eq!(frame, [130, 100, 192, 0]);
    }
}
