// SPDX-License-Identifier: GPL-3.0-or-later
//! Where frames go: the display through KMS/DRM on the device, or files for tests and
//! development.

#[cfg(target_os = "linux")]
pub mod kms;
pub mod offscreen;

use crate::paint::Geometry;
use crate::stage::Probe;

/// A place frames are shown.
pub trait Output {
    /// The display's size, or `None` while there is no display to draw on (nothing is
    /// connected, or another program holds it): frames wait until there is.
    fn geometry(&mut self) -> Option<Geometry>;

    /// Shows a frame of [`Geometry::frame_len`] bytes (XRGB8888) and returns once it is shown,
    /// which paces an animation to the display's refresh rate.
    ///
    /// # Errors
    /// An I/O error the output could not recover from; the screen process then exits and
    /// systemd starts it again.
    fn present(&mut self, frame: &[u8]) -> std::io::Result<()>;

    /// Called about once a second: notices a display that appeared, changed its mode or lost
    /// our picture. True if the last frame must be drawn again.
    fn maintain(&mut self) -> bool {
        false
    }

    /// The screen has settled on `probe` (no animation running) after presenting `frame`.
    ///
    /// # Errors
    /// An I/O error reporting it.
    fn settled(&mut self, _probe: &Probe, _frame: &[u8]) -> std::io::Result<()> {
        Ok(())
    }
}
