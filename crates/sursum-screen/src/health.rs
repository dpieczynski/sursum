// SPDX-License-Identifier: GPL-3.0-or-later
//! Whether the screen really draws. The server learns that the screen works only from its
//! WebSocket (the screen guard, `/healthz/trial`), and the connection runs on its own thread: it
//! would keep answering pings while the display cannot be opened or the render loop hangs. So the
//! connection is held open only while the render loop keeps beating with a display (ADR 0032): a
//! screen that cannot draw counts as gone, the guard restarts it, and a system update whose
//! screen cannot draw fails its trial and is rolled back.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// How long the render loop may go without a beat before the screen counts as hung. The loop
/// beats at least once a second (its maintenance), and a frame is never held longer than a
/// failed page flip (250 ms).
pub const STALE: Duration = Duration::from_secs(5);

/// Shared between the render loop (which beats) and the connection (which asks).
#[derive(Clone)]
pub struct Health {
    inner: Arc<Inner>,
}

struct Inner {
    start: Instant,
    /// Milliseconds after `start` of the last beat; 0 before the first.
    beat_ms: AtomicU64,
    display: AtomicBool,
}

impl Default for Health {
    fn default() -> Self {
        Health {
            inner: Arc::new(Inner {
                start: Instant::now(),
                beat_ms: AtomicU64::new(0),
                display: AtomicBool::new(false),
            }),
        }
    }
}

impl Health {
    /// The render loop is alive; `display` says whether it has a display to draw on.
    pub fn beat(&self, display: bool) {
        let elapsed = u64::try_from(self.inner.start.elapsed().as_millis()).unwrap_or(u64::MAX).max(1);
        self.inner.beat_ms.store(elapsed, Ordering::Release);
        self.inner.display.store(display, Ordering::Release);
    }

    /// Whether the screen draws: a display, and a beat within [`STALE`].
    pub fn drawing(&self) -> bool {
        let beat = self.inner.beat_ms.load(Ordering::Acquire);
        if beat == 0 || !self.inner.display.load(Ordering::Acquire) {
            return false;
        }
        let now = u64::try_from(self.inner.start.elapsed().as_millis()).unwrap_or(u64::MAX);
        now.saturating_sub(beat) <= u64::try_from(STALE.as_millis()).unwrap_or(u64::MAX)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_beating_loop_with_a_display_draws() {
        let health = Health::default();
        assert!(!health.drawing(), "nothing drawn before the first beat");
        health.beat(false);
        assert!(!health.drawing(), "no display");
        health.beat(true);
        assert!(health.drawing());
    }

    #[test]
    fn a_loop_that_stopped_beating_is_hung() {
        let health = Health::default();
        health.beat(true);
        // A beat long ago: as if the loop had stopped.
        health.inner.beat_ms.store(1, Ordering::Release);
        let late = Health {
            inner: Arc::new(Inner {
                start: Instant::now() - STALE - Duration::from_secs(1),
                beat_ms: AtomicU64::new(1),
                display: AtomicBool::new(true),
            }),
        };
        assert!(!late.drawing());
    }
}
