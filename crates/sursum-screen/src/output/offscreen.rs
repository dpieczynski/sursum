// SPDX-License-Identifier: GPL-3.0-or-later
//! Frames into files instead of a display, for the end-to-end tests and for development on a
//! computer whose display belongs to its desktop: whenever the screen settles it writes what it
//! shows (`shown.json`, a [`Probe`]) and the frame itself (`frame.png`), each replaced in one
//! step, so a reader never sees half a file.

use std::path::{Path, PathBuf};
use std::time::Duration;

use tiny_skia::{IntSize, Pixmap};

use super::Output;
use crate::paint::Geometry;
use crate::stage::Probe;

/// The time a display at 60 Hz takes per frame: animations run at the device's pace.
const FRAME: Duration = Duration::from_micros(16_667);

/// An output that writes files into a folder.
pub struct Offscreen {
    folder: PathBuf,
    geometry: Geometry,
    written: Option<(Probe, Vec<u8>)>,
}

impl Offscreen {
    /// Writes into `folder` (created if missing) frames of `width`×`height` pixels.
    ///
    /// # Errors
    /// The folder cannot be created.
    pub fn new(folder: &Path, width: u32, height: u32) -> std::io::Result<Offscreen> {
        std::fs::create_dir_all(folder)?;
        Ok(Offscreen { folder: folder.to_owned(), geometry: Geometry::new(width, height), written: None })
    }

    fn replace(&self, name: &str, bytes: &[u8]) -> std::io::Result<()> {
        let path = self.folder.join(name);
        let partial = self.folder.join(format!(".{name}.partial"));
        std::fs::write(&partial, bytes)?;
        std::fs::rename(partial, path)
    }
}

impl Output for Offscreen {
    fn geometry(&mut self) -> Option<Geometry> {
        Some(self.geometry)
    }

    fn present(&mut self, _frame: &[u8]) -> std::io::Result<()> {
        std::thread::sleep(FRAME);
        Ok(())
    }

    fn settled(&mut self, probe: &Probe, frame: &[u8]) -> std::io::Result<()> {
        if self.written.as_ref().is_some_and(|(written, pixels)| written == probe && pixels == frame) {
            return Ok(());
        }
        self.replace("frame.png", &png(self.geometry, frame)?)?;
        self.replace("shown.json", &serde_json::to_vec_pretty(probe).map_err(std::io::Error::other)?)?;
        self.written = Some((probe.clone(), frame.to_vec()));
        Ok(())
    }
}

/// An XRGB8888 frame as a PNG file.
pub fn png(geometry: Geometry, frame: &[u8]) -> std::io::Result<Vec<u8>> {
    let rgba: Vec<u8> =
        frame.as_chunks::<4>().0.iter().flat_map(|pixel| [pixel[2], pixel[1], pixel[0], 0xff]).collect();
    let size = IntSize::from_wh(geometry.width, geometry.height)
        .ok_or_else(|| std::io::Error::other("no pixels"))?;
    let pixmap =
        Pixmap::from_vec(rgba, size).ok_or_else(|| std::io::Error::other("a frame of the wrong size"))?;
    pixmap.encode_png().map_err(std::io::Error::other)
}
