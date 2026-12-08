// SPDX-License-Identifier: GPL-3.0-or-later
//! Fitting a picture a remote uploads to the stage before it is stored (ADR 0034).
//!
//! The screen decodes every picture it shows; a photo straight from a phone (12 Mpx and more)
//! takes it a hundred megabytes and a visible moment, while the stage is only 1920×1080
//! (ADR 0008). So a picture larger than the stage is decoded here, once, scaled down to fit it
//! (aspect kept, never enlarged), turned upright by its EXIF orientation (browsers honour that tag,
//! the screen does not) and encoded again. A picture that already fits and stands upright keeps its
//! bytes, and so its id.

use std::borrow::Cow;
use std::io::Cursor;
use std::sync::{Mutex, PoisonError};

use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::PngEncoder;
use image::imageops::FilterType;
use image::metadata::Orientation;
use image::{DynamicImage, ImageDecoder, ImageEncoder, ImageFormat, ImageReader, Limits, RgbaImage};
use sursum_protocol::{SCENE_HEIGHT, SCENE_WIDTH};

use super::{AssetError, Kind};

/// Most pixels an uploaded picture may have (8000×8000, a 50 Mpx camera's photo fits). Checked
/// from the header, before any pixel is decoded, so a small file claiming a huge picture (a
/// decompression bomb) is refused without taking the memory.
pub const MAX_PIXELS: u64 = 64_000_000;

/// The decoder's own allocation ceiling, a second guard behind [`MAX_PIXELS`]: 64 Mpx of 16-bit
/// RGBA is exactly this much.
const MAX_DECODE_BYTES: u64 = 512 * 1024 * 1024;

/// JPEG quality for photos that had to be scaled. 90 is visually lossless for a photo shown at
/// 1080p and about a third the size of 100; the source was lossy already, so more buys nothing.
const JPEG_QUALITY: u8 = 90;

/// Catmull-Rom: a sharp bicubic filter, good for scaling down. Unlike Lanczos its kernel is a
/// plain polynomial (no `sin` from the platform's maths library), so the same upload gives the same
/// bytes, and the same id, on the Pi and on a PC.
const FILTER: FilterType = FilterType::CatmullRom;

/// One picture is fitted at a time: a 12 Mpx photo takes about 130 MB while it is scaled (its
/// pixels and the scaler's 16 bytes per pixel of every column), and two tablets uploading at once
/// must not double that on the Pi.
static FITTING: Mutex<()> = Mutex::new(());

/// The bytes to store for an uploaded picture of this kind: its own bytes if it fits the stage and
/// stands upright, otherwise the picture fitted and turned upright, as PNG if it is a PNG or has
/// transparency, else as JPEG.
///
/// # Errors
/// [`AssetError::UnsupportedType`] if the picture cannot be read, [`AssetError::TooManyPixels`]
/// for more than [`MAX_PIXELS`].
pub(super) fn to_stage(bytes: &[u8], kind: Kind) -> Result<Cow<'_, [u8]>, AssetError> {
    let mut decoder = decoder(bytes, kind)?;
    let stored = decoder.dimensions();
    if u64::from(stored.0) * u64::from(stored.1) > MAX_PIXELS {
        return Err(AssetError::TooManyPixels);
    }
    let orientation = decoder.orientation().map_err(|_| AssetError::UnsupportedType)?;
    let upright = if swaps_axes(orientation) { (stored.1, stored.0) } else { stored };
    let fitted = fit(upright, (SCENE_WIDTH, SCENE_HEIGHT));
    if fitted == upright && orientation == Orientation::NoTransforms {
        return Ok(Cow::Borrowed(bytes));
    }
    let _one_at_a_time = FITTING.lock().unwrap_or_else(PoisonError::into_inner);
    // A broken colour profile is left out rather than refusing the picture.
    let icc_profile = decoder.icc_profile().ok().flatten();
    let picture = DynamicImage::from_decoder(decoder).map_err(|_| AssetError::UnsupportedType)?;
    let as_png = kind == Kind::Png || picture.color().has_alpha();
    let scaled_size = if swaps_axes(orientation) { (fitted.1, fitted.0) } else { fitted };
    let mut picture = scale(picture, scaled_size);
    picture.apply_orientation(orientation);
    let icc_profile = icc_profile.filter(|profile| profile_fits(profile, &picture));
    encode(&picture, as_png, icc_profile).map(Cow::Owned)
}

/// True if a colour profile describes pixels like the picture's (RGB or grey), so it can go with
/// the fitted picture and browsers show the colours they showed before. A CMYK JPEG's profile, say,
/// does not: its pixels were decoded to RGB.
fn profile_fits(profile: &[u8], picture: &DynamicImage) -> bool {
    // The ICC header's "data colour space" field, bytes 16 to 19.
    match profile.get(16..20) {
        Some(b"RGB ") => picture.color().has_color(),
        Some(b"GRAY") => !picture.color().has_color(),
        _ => false,
    }
}

/// A decoder for the picture's header and pixels, limited so it never allocates more than a
/// picture of [`MAX_PIXELS`] needs.
fn decoder(bytes: &[u8], kind: Kind) -> Result<impl ImageDecoder + '_, AssetError> {
    let format = match kind {
        Kind::Png => ImageFormat::Png,
        Kind::Jpeg => ImageFormat::Jpeg,
        Kind::Webp => ImageFormat::WebP,
    };
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    let mut limits = Limits::default();
    limits.max_alloc = Some(MAX_DECODE_BYTES);
    reader.limits(limits);
    reader.into_decoder().map_err(|_| AssetError::UnsupportedType)
}

/// True for the orientations that turn the picture by a quarter, so its width becomes its height.
fn swaps_axes(orientation: Orientation) -> bool {
    matches!(
        orientation,
        Orientation::Rotate90
            | Orientation::Rotate270
            | Orientation::Rotate90FlipH
            | Orientation::Rotate270FlipH
    )
}

/// The largest size with the picture's aspect that fits within `bounds`; the picture's own size if
/// it fits already (a picture is never enlarged). Integer arithmetic, rounded to the nearest pixel,
/// at least one pixel per side.
fn fit((width, height): (u32, u32), (max_width, max_height): (u32, u32)) -> (u32, u32) {
    if width <= max_width && height <= max_height {
        return (width, height);
    }
    let (w, h, max_w, max_h) =
        (u64::from(width), u64::from(height), u64::from(max_width), u64::from(max_height));
    // Wider than the bounds' aspect: the width is the limit, else the height.
    let (fitted_w, fitted_h) = if w * max_h >= h * max_w {
        (max_w, (h * max_w + w / 2) / w)
    } else {
        ((w * max_h + h / 2) / h, max_h)
    };
    let side = |value: u64| u32::try_from(value.max(1)).unwrap_or(u32::MAX);
    (side(fitted_w), side(fitted_h))
}

/// Scales the picture to exactly `size` (already of its aspect), 8 bits per channel. Transparent
/// pictures are scaled premultiplied, so the colour of fully transparent pixels (often black or
/// random) never bleeds into the edges around them.
fn scale(picture: DynamicImage, size: (u32, u32)) -> DynamicImage {
    if (picture.width(), picture.height()) == size {
        return picture;
    }
    let picture = match picture {
        DynamicImage::ImageLuma8(_) | DynamicImage::ImageRgb8(_) => picture,
        picture if picture.color().has_alpha() => {
            let mut rgba = picture.into_rgba8();
            premultiply(&mut rgba);
            let mut scaled = DynamicImage::ImageRgba8(rgba).resize_exact(size.0, size.1, FILTER).into_rgba8();
            unpremultiply(&mut scaled);
            return DynamicImage::ImageRgba8(scaled);
        }
        picture => DynamicImage::ImageRgb8(picture.into_rgb8()),
    };
    picture.resize_exact(size.0, size.1, FILTER)
}

fn premultiply(picture: &mut RgbaImage) {
    for pixel in picture.pixels_mut() {
        let alpha = u16::from(pixel[3]);
        for channel in &mut pixel.0[..3] {
            *channel = u8::try_from((u16::from(*channel) * alpha + 127) / 255).unwrap_or(u8::MAX);
        }
    }
}

/// Undoes [`premultiply`]. Precision is lost only where little shows: composited over black (as
/// the screen does) the result is the same within rounding.
fn unpremultiply(picture: &mut RgbaImage) {
    for pixel in picture.pixels_mut() {
        let alpha = u16::from(pixel[3]);
        for channel in &mut pixel.0[..3] {
            *channel = match alpha {
                0 => 0,
                // The filter's negative lobes can leave a channel above its alpha.
                _ => u8::try_from((u16::from(*channel) * 255 + alpha / 2) / alpha).unwrap_or(u8::MAX),
            };
        }
    }
}

/// Encodes the fitted picture; both encoders give the same bytes for the same pixels, so the same
/// upload gets the same id (with this build of the `image` crate: its exact output is not part of
/// its compatibility promise, so after an upgrade an upload may be stored once more, never lost).
fn encode(picture: &DynamicImage, as_png: bool, icc_profile: Option<Vec<u8>>) -> Result<Vec<u8>, AssetError> {
    let mut bytes = Vec::new();
    let written = if as_png {
        let mut encoder = PngEncoder::new(&mut bytes);
        if let Some(profile) = icc_profile {
            let _ = encoder.set_icc_profile(profile);
        }
        picture.write_with_encoder(encoder)
    } else {
        let mut encoder = JpegEncoder::new_with_quality(&mut bytes, JPEG_QUALITY);
        if let Some(profile) = icc_profile {
            let _ = encoder.set_icc_profile(profile);
        }
        picture.write_with_encoder(encoder)
    };
    written.map_err(|error| AssetError::Storage(format!("could not encode the fitted picture: {error}")))?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_fit_within_the_stage_with_their_aspect_and_are_never_enlarged() {
        let stage = (1920, 1080);
        assert_eq!(fit((4000, 3000), stage), (1440, 1080));
        assert_eq!(fit((3000, 4000), stage), (810, 1080));
        assert_eq!(fit((8000, 1000), stage), (1920, 240));
        assert_eq!(fit((3840, 2160), stage), (1920, 1080));
        assert_eq!(fit((1920, 1080), stage), (1920, 1080));
        assert_eq!(fit((640, 480), stage), (640, 480), "never enlarged");
        assert_eq!(fit((100_000, 1), stage), (1920, 1), "at least a pixel");
    }

    #[test]
    fn only_a_colour_profile_of_the_pictures_colour_space_is_kept() {
        let header = |space: &[u8; 4]| [[0; 16].as_slice(), space, &[0; 108]].concat();
        let rgb = DynamicImage::new_rgb8(1, 1);
        let grey = DynamicImage::new_luma8(1, 1);
        assert!(profile_fits(&header(b"RGB "), &rgb));
        assert!(!profile_fits(&header(b"RGB "), &grey));
        assert!(profile_fits(&header(b"GRAY"), &grey));
        assert!(!profile_fits(&header(b"CMYK"), &rgb), "decoded to RGB already");
        assert!(!profile_fits(b"short", &rgb));
    }

    #[test]
    fn premultiplying_and_back_keeps_opaque_and_clears_transparent() {
        let mut picture =
            RgbaImage::from_raw(3, 1, vec![200, 100, 50, 255, 200, 100, 50, 0, 200, 100, 50, 128]).unwrap();
        premultiply(&mut picture);
        unpremultiply(&mut picture);
        assert_eq!(picture.as_raw(), &vec![200, 100, 50, 255, 0, 0, 0, 0, 199, 100, 50, 128]);
    }
}
