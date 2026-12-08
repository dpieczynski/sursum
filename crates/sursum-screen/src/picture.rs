// SPDX-License-Identifier: GPL-3.0-or-later
//! Uploaded pictures and the logo, decoded before they are shown (PNG, JPEG or WebP: what the
//! server accepts).

use image::imageops::FilterType;
use sursum_protocol::{SCENE_HEIGHT, SCENE_WIDTH};
use tiny_skia::{IntSize, Pixmap};

/// A decoded picture, ready to draw.
#[derive(Clone)]
pub struct Picture {
    /// Premultiplied RGBA, at most twice the stage in each direction (a photo straight from a
    /// camera would otherwise take a hundred megabytes and more).
    pub pixels: Pixmap,
    /// The file's own size in pixels; the logo is never drawn larger than that, as in a browser.
    pub natural: (u32, u32),
}

impl std::fmt::Debug for Picture {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("Picture").field("natural", &self.natural).finish_non_exhaustive()
    }
}

/// Why a picture could not be decoded.
#[derive(Debug, thiserror::Error)]
pub enum PictureError {
    #[error("not a picture the screen can read: {0}")]
    Decode(#[from] image::ImageError),
    #[error("the picture has no pixels")]
    Empty,
}

/// The largest picture kept, in pixels per side: enough for a 4K mode. The server fits uploads to
/// the stage before storing them (ADR 0034); this catches pictures stored before that.
const MAX_SIDE: (u32, u32) = (SCENE_WIDTH * 2, SCENE_HEIGHT * 2);

impl Picture {
    /// Decodes a picture file.
    ///
    /// # Errors
    /// [`PictureError`] for a file that is not a PNG, JPEG or WebP picture, or has no pixels.
    pub fn decode(bytes: &[u8]) -> Result<Picture, PictureError> {
        let mut decoded = image::load_from_memory(bytes)?;
        let natural = (decoded.width(), decoded.height());
        if natural.0 > MAX_SIDE.0 || natural.1 > MAX_SIDE.1 {
            decoded = decoded.resize(MAX_SIDE.0, MAX_SIDE.1, FilterType::Triangle);
        }
        let rgba = decoded.into_rgba8();
        let size = IntSize::from_wh(rgba.width(), rgba.height()).ok_or(PictureError::Empty)?;
        let mut data = rgba.into_raw();
        for pixel in data.as_chunks_mut::<4>().0 {
            let alpha = u16::from(pixel[3]);
            for channel in &mut pixel[..3] {
                *channel = u8::try_from((u16::from(*channel) * alpha + 127) / 255).unwrap_or(u8::MAX);
            }
        }
        let pixels = Pixmap::from_vec(data, size).ok_or(PictureError::Empty)?;
        Ok(Picture { pixels, natural })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(width: u32, height: u32, rgba: [u8; 4]) -> Vec<u8> {
        let image = image::RgbaImage::from_pixel(width, height, image::Rgba(rgba));
        let mut bytes = std::io::Cursor::new(Vec::new());
        image.write_to(&mut bytes, image::ImageFormat::Png).expect("encode");
        bytes.into_inner()
    }

    #[test]
    fn a_picture_is_decoded_premultiplied_with_its_size() {
        let picture = Picture::decode(&png(3, 2, [200, 100, 0, 128])).expect("decode");
        assert_eq!(picture.natural, (3, 2));
        let pixel = picture.pixels.pixel(0, 0).expect("a pixel");
        assert_eq!((pixel.red(), pixel.green(), pixel.alpha()), (100, 50, 128));
    }

    #[test]
    fn a_huge_picture_is_kept_smaller_but_remembers_its_size() {
        let picture = Picture::decode(&png(8000, 100, [255; 4])).expect("decode");
        assert_eq!(picture.natural, (8000, 100));
        assert_eq!(picture.pixels.width(), 3840);
    }

    #[test]
    fn something_else_is_refused() {
        assert!(Picture::decode(b"<html>").is_err());
    }
}
