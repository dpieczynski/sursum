// SPDX-License-Identifier: GPL-3.0-or-later
//! The render loop: takes the newest update, draws a frame whenever something changed or an
//! animation runs, and otherwise sleeps. One thread owns the stage, the painter and the output,
//! so the screen is changed in exactly one place.

use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use sursum_font::Typeface;

use crate::feed::Update;
use crate::health::Health;
use crate::output::Output;
use crate::paint::Painter;
use crate::stage::Stage;

/// How often the output looks after its display (a hotplug, a display that appeared).
const MAINTENANCE: Duration = Duration::from_secs(1);

/// Draws every update from `updates` on `output` until the sender is gone.
///
/// # Errors
/// An error the output could not recover from.
/// Every pass through the loop (at least one a second) beats `health`, with whether there is a
/// display to draw on.
pub fn run(
    output: &mut dyn Output,
    typeface: Typeface,
    updates: &Receiver<Update>,
    health: &Health,
) -> std::io::Result<()> {
    let mut stage = Stage::new(Instant::now());
    let mut painter: Option<Painter> = None;
    let mut typeface = Some(typeface);
    let mut frame = Vec::new();
    // Draw the first (black) frame at once.
    let mut changed = true;
    let mut was_animating = false;
    let mut maintained = Instant::now();
    // The connection waits for the first beat: give it at once, not after the first wait.
    health.beat(output.geometry().is_some());
    loop {
        let wait =
            if was_animating { Duration::ZERO } else { MAINTENANCE.saturating_sub(maintained.elapsed()) };
        match updates.recv_timeout(wait) {
            Ok(update) => {
                // Only the newest update matters.
                let update = updates.try_iter().last().unwrap_or(update);
                match update {
                    Update::Show(target) => stage.show(*target, Instant::now()),
                    Update::Blank => stage.blank(Instant::now()),
                }
                changed = true;
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return Ok(()),
        }
        if maintained.elapsed() >= MAINTENANCE {
            maintained = Instant::now();
            changed |= output.maintain();
        }

        let display = output.geometry();
        health.beat(display.is_some());
        let now = Instant::now();
        stage.tick(now);
        let animating = stage.animating(now);
        if !(changed || animating || was_animating) {
            continue;
        }
        let Some(geometry) = display else {
            was_animating = false;
            continue;
        };
        let painter =
            painter.get_or_insert_with(|| Painter::new(typeface.take().expect("one painter"), geometry));
        painter.resize(geometry);
        frame.resize(geometry.frame_len(), 0);
        painter.paint(&stage.view(now), &mut frame);
        output.present(&frame)?;
        changed = false;
        was_animating = animating;
        if !animating {
            output.settled(&stage.probe(), &frame)?;
        }
    }
}
