// SPDX-License-Identifier: GPL-3.0-or-later
//! What the screen shows at any moment, as plain data and time: two content layers that
//! crossfade, black masks over exclusion zones, the black/logo overlay on top and the
//! calibration test card above everything (ADR 0008). The same rules as the web screen's
//! `LayeredStage` had (ADR 0032):
//!
//! - only the newest snapshot matters: a new one finishes a running crossfade at once and starts
//!   from there, so the screen never lags behind the operator;
//! - layers are opaque, so a crossfade never dims the screen or shows two texts at once;
//! - a snapshot showing the slide already shown (a reconnect) changes nothing;
//! - the first snapshot after start shows its overlay at once: fading it in would let the live
//!   slide under black or the logo show for a moment;
//! - content that changes while black or the logo hides everything goes in without a crossfade,
//!   so lifting the cover in the same snapshot reveals only the new content;
//! - with nothing live the screen is black, at once.
//!
//! Pictures arrive decoded with the [`Target`] (the feed waits for them), so nothing is shown
//! half-loaded. Time comes in as a parameter: tests drive it frame by frame.

use std::sync::Arc;
use std::time::{Duration, Instant};

use sursum_protocol::{DeckId, Overlay, Rect, ScreenLayout, ScreenProfile, ScreenState, Slide, SlideBody};

use crate::picture::Picture;
use crate::shown::shown_slide;

/// A snapshot with the pictures it needs, decoded.
#[derive(Debug, Clone)]
pub struct Target {
    pub state: ScreenState,
    /// The live slide's picture, if it shows one (`None` if it could not be loaded: black).
    pub picture: Option<Arc<Picture>>,
    /// The parish logo for [`Overlay::Logo`] (`None`: the logo overlay is plain black).
    pub logo: Option<Arc<Picture>>,
}

/// Identifies what one content layer shows, so its drawing can be kept while it is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LayerId(pub u64);

/// What one content layer shows.
#[derive(Debug, Clone)]
pub struct Shown {
    pub id: LayerId,
    pub deck_id: DeckId,
    pub slide: Slide,
    pub layout: ScreenLayout,
    pub font_px: u32,
    pub picture: Option<Arc<Picture>>,
}

impl Shown {
    /// Whether this layer already shows what `incoming` would: the same slide in the same layout
    /// at the same size, with its picture if it has one. A picture that could not be loaded
    /// before and arrived now is a change, so the slide is drawn again with it.
    fn same_as(&self, incoming: &Shown) -> bool {
        self.deck_id == incoming.deck_id
            && self.slide == incoming.slide
            && self.layout == incoming.layout
            && self.font_px == incoming.font_px
            && self.picture.is_some() == incoming.picture.is_some()
    }
}

/// What the overlay shows when it is up.
#[derive(Debug, Clone, Copy)]
pub enum Cover<'a> {
    Black,
    /// The logo centred in the content rectangle (so it also avoids exclusion zones).
    Logo {
        picture: &'a Arc<Picture>,
        content: Rect,
    },
}

/// One frame to draw, from bottom to top.
#[derive(Debug, Clone, Copy)]
pub struct View<'a> {
    /// The settled content layer (`None`: black).
    pub front: Option<&'a Shown>,
    /// The layer fading in over it, with its opacity (0 to 1).
    pub incoming: Option<(&'a Shown, f32)>,
    /// Black rectangles over the exclusion zones, above content.
    pub masks: &'a [Rect],
    pub cover: Cover<'a>,
    /// The overlay's opacity (0: hidden, 1: only the cover is seen).
    pub overlay_opacity: f32,
    /// The test card and the text rectangle, over everything, while someone calibrates.
    pub calibration: Option<(&'a ScreenProfile, Rect)>,
}

/// What is shown, for tests and the offscreen output (`shown.json`): the same facts the web
/// screen gave the WebDriver suite as attributes.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Probe {
    /// The deck of the settled layer, empty when nothing is shown.
    pub deck_id: String,
    pub slide_key: String,
    pub font_px: Option<u32>,
    /// How many content changes have completed (crossfades, cuts, clearing).
    pub transitions: u32,
    /// The overlay the server asked for.
    pub overlay: Overlay,
    pub calibration: bool,
}

/// A linear change of the overlay's opacity.
#[derive(Debug, Clone, Copy)]
struct OverlayFade {
    from: f32,
    to: f32,
    start: Instant,
    duration: Duration,
}

impl OverlayFade {
    fn settled(opacity: f32, now: Instant) -> Self {
        OverlayFade { from: opacity, to: opacity, start: now, duration: Duration::ZERO }
    }

    fn opacity(&self, now: Instant) -> f32 {
        progress(self.start, self.duration, now).map_or(self.to, |t| self.from + (self.to - self.from) * t)
    }

    fn running(&self, now: Instant) -> bool {
        progress(self.start, self.duration, now).is_some()
    }
}

/// A content layer fading in.
#[derive(Debug, Clone)]
struct Crossfade {
    incoming: Shown,
    start: Instant,
    duration: Duration,
}

/// How far a change that started at `start` and lasts `duration` has come at `now` (0 to 1), or
/// `None` once it is over.
fn progress(start: Instant, duration: Duration, now: Instant) -> Option<f32> {
    let elapsed = now.saturating_duration_since(start);
    (elapsed < duration).then(|| elapsed.as_secs_f32() / duration.as_secs_f32())
}

/// The screen's state over time. Feed it every [`Target`]; ask it for a [`View`] per frame.
#[derive(Debug)]
pub struct Stage {
    front: Option<Shown>,
    crossfade: Option<Crossfade>,
    transitions: u32,
    next_layer: u64,
    overlay: Overlay,
    overlay_fade: OverlayFade,
    /// The cover last raised: the logo stays while the overlay fades out after "logo", but black
    /// stays plain black even with a logo configured.
    cover: Overlay,
    logo: Option<Arc<Picture>>,
    layout: ScreenLayout,
    calibration: Option<ScreenProfile>,
    seen_a_snapshot: bool,
}

impl Stage {
    /// A black screen: nothing shown, no overlay.
    pub fn new(now: Instant) -> Self {
        Stage {
            front: None,
            crossfade: None,
            transitions: 0,
            next_layer: 0,
            overlay: Overlay::None,
            overlay_fade: OverlayFade::settled(0.0, now),
            cover: Overlay::Black,
            logo: None,
            layout: ScreenLayout { content: Rect::SCENE, masks: Vec::new() },
            calibration: None,
            seen_a_snapshot: false,
        }
    }

    /// Moves the screen towards `target`, starting at `now`.
    pub fn show(&mut self, target: Target, now: Instant) {
        // Only the newest snapshot matters: a crossfade still running ends now.
        self.finish_crossfade();
        let Target { state, picture, logo } = target;
        // Whether black or the logo hides the content completely right now, before this snapshot
        // starts lifting it.
        let covered = self.overlay_fade.opacity(now) >= 1.0;
        self.set_overlay(state.overlay, state.transition_ms, now);
        self.logo = logo;
        self.layout = state.layout.clone();
        self.calibration = state.calibration.clone();

        let Some(live) = state.live else {
            self.clear();
            return;
        };
        let Some(slide) = shown_slide(&live) else { return };
        let picture = matches!(slide.body, SlideBody::Image { .. }).then_some(picture).flatten();
        let incoming = Shown {
            id: LayerId(self.next_layer + 1),
            deck_id: live.deck.deck_id,
            slide,
            layout: state.layout,
            font_px: live.fit.font_px,
            picture,
        };
        if self.front.as_ref().is_some_and(|front| front.same_as(&incoming)) {
            return;
        }
        self.next_layer += 1;
        // New content under a cover that hides everything goes in at once: a snapshot that also
        // lifts the cover (a picture tapped under the logo) would otherwise fade the cover out
        // over the old slide crossfading into the new one, so the old slide would show again.
        if state.transition_ms == 0 || covered {
            self.front = Some(incoming);
            self.transitions += 1;
        } else {
            let duration = Duration::from_millis(u64::from(state.transition_ms));
            self.crossfade = Some(Crossfade { incoming, start: now, duration });
        }
    }

    /// Nothing is live (e.g. the server restarted and could not restore the position): black,
    /// at once (hard rule 3), instead of a slide left over from before. Nothing changes if
    /// nothing is shown, so a reconnect with nothing live causes no transition either.
    pub fn clear(&mut self) {
        self.finish_crossfade();
        if self.front.take().is_some() {
            self.transitions += 1;
        }
    }

    /// Black and nothing else, at once: the server cannot be followed (another protocol), so
    /// neither its slide nor its logo or calibration card may stay up (hard rule 3). The next
    /// snapshot starts as after a start: its overlay shows without a fade.
    pub fn blank(&mut self, now: Instant) {
        self.clear();
        self.overlay = Overlay::None;
        self.overlay_fade = OverlayFade::settled(0.0, now);
        self.cover = Overlay::Black;
        self.logo = None;
        self.calibration = None;
        self.seen_a_snapshot = false;
    }

    /// Ends what has run its time. Call before drawing each frame.
    pub fn tick(&mut self, now: Instant) {
        if self.crossfade.as_ref().is_some_and(|fade| progress(fade.start, fade.duration, now).is_none()) {
            self.finish_crossfade();
        }
    }

    /// Whether frames still change (a crossfade or an overlay fade is running).
    pub fn animating(&self, now: Instant) -> bool {
        self.crossfade.is_some() || self.overlay_fade.running(now)
    }

    /// The frame at `now`.
    pub fn view(&self, now: Instant) -> View<'_> {
        let incoming = self
            .crossfade
            .as_ref()
            .map(|fade| (&fade.incoming, progress(fade.start, fade.duration, now).unwrap_or(1.0)));
        let cover = match (self.cover, &self.logo) {
            (Overlay::Logo, Some(picture)) => Cover::Logo { picture, content: self.layout.content },
            _ => Cover::Black,
        };
        View {
            front: self.front.as_ref(),
            incoming,
            masks: &self.layout.masks,
            cover,
            overlay_opacity: self.overlay_fade.opacity(now),
            calibration: self.calibration.as_ref().map(|profile| (profile, self.layout.content)),
        }
    }

    /// What is shown, for tests and the offscreen output.
    pub fn probe(&self) -> Probe {
        let front = self.front.as_ref();
        Probe {
            deck_id: front.map(|shown| shown.deck_id.0.clone()).unwrap_or_default(),
            slide_key: front.map(|shown| shown.slide.key.0.clone()).unwrap_or_default(),
            font_px: front.map(|shown| shown.font_px),
            transitions: self.transitions,
            overlay: self.overlay,
            calibration: self.calibration.is_some(),
        }
    }

    fn finish_crossfade(&mut self) {
        if let Some(fade) = self.crossfade.take() {
            self.front = Some(fade.incoming);
            self.transitions += 1;
        }
    }

    fn set_overlay(&mut self, overlay: Overlay, transition_ms: u32, now: Instant) {
        if overlay != Overlay::None {
            self.cover = overlay;
        }
        let to = if overlay == Overlay::None { 0.0 } else { 1.0 };
        let first = !self.seen_a_snapshot;
        self.seen_a_snapshot = true;
        self.overlay = overlay;
        if first {
            self.overlay_fade = OverlayFade::settled(to, now);
            return;
        }
        let from = self.overlay_fade.opacity(now);
        if (to - from).abs() < f32::EPSILON || self.overlay_fade.to == to && self.overlay_fade.running(now) {
            return;
        }
        // From wherever a fade was, at the same speed as a whole one (a fade turned back halfway
        // takes half the time, as a CSS transition does).
        let duration = Duration::from_millis(u64::from(transition_ms)).mul_f32((to - from).abs());
        self.overlay_fade = OverlayFade { from, to, start: now, duration };
    }
}
