// SPDX-License-Identifier: GPL-3.0-or-later
//! Fitting a picture a remote uploads to the stage before it is stored (ADR 0034).
//!
//! The screen decodes every picture it shows, and the stage is only 1920×1080 (ADR 0008), so a
//! phone's photo is scaled down here, once. It is also turned upright by its EXIF orientation:
//! browsers honour that tag, the screen does not.

use std::borrow::Cow;
use std::io::Cursor;
use std::sync::{Mutex, PoisonError};

use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::PngEncoder;
use image::imageops::FilterType;
use image::metadata::Orientation;
use image::{
    DynamicImage, ImageDecoder, ImageEncoder, ImageError, ImageReader, ImageResult, Rgba, RgbaImage,
};
use sursum_protocol::{SCENE_HEIGHT, SCENE_WIDTH};

use super::{AssetError, Kind};

/// Most pixels an uploaded picture may have, by its header: a 64 Mpx phone photo (9248×6936) fits.
pub const MAX_PIXELS: u64 = 65_000_000;

/// Longest side an uploaded picture may have: scaling takes memory by the width too, so without
/// this a row of 64 million pixels would cost a gigabyte.
pub const MAX_SIDE: u32 = 16_384;

/// Visually lossless for a photo shown at 1080p, and about a third the size of quality 100.
const JPEG_QUALITY: u8 = 90;

/// Sharp when scaling down, and plain arithmetic (Lanczos needs the platform's `sin`), so the same
/// upload gets the same id on the Pi and on a PC.
const FILTER: FilterType = FilterType::CatmullRom;

/// One picture at a time: two tablets uploading at once must not double the memory taken.
static FITTING: Mutex<()> = Mutex::new(());

/// The bytes to store for an uploaded picture: its own if it fits the stage and stands upright,
/// otherwise the picture turned and scaled, as PNG if it was one or has transparency, else as JPEG.
///
/// # Errors
/// [`AssetError::TooManyPixels`] beyond [`MAX_PIXELS`] or [`MAX_SIDE`],
/// [`AssetError::UnsupportedType`] if the picture cannot be read.
pub(super) fn to_stage(bytes: &[u8], kind: Kind) -> Result<Cow<'_, [u8]>, AssetError> {
    let _one_at_a_time = FITTING.lock().unwrap_or_else(PoisonError::into_inner);
    let format = image::guess_format(bytes)?;
    let mut decoder = ImageReader::with_format(Cursor::new(bytes), format).into_decoder()?;
    let (width, height) = decoder.dimensions();
    if width.max(height) > MAX_SIDE || u64::from(width) * u64::from(height) > MAX_PIXELS {
        return Err(AssetError::TooManyPixels);
    }
    let orientation = decoder.orientation()?;
    if orientation == Orientation::NoTransforms && width <= SCENE_WIDTH && height <= SCENE_HEIGHT {
        return Ok(Cow::Borrowed(bytes));
    }

    let colour_profile = decoder.icc_profile().ok().flatten().filter(|profile| !is_cmyk(profile));
    let mut picture = DynamicImage::from_decoder(decoder)?;
    picture.apply_orientation(orientation);
    if picture.width() > SCENE_WIDTH || picture.height() > SCENE_HEIGHT {
        picture = scale_to_stage(picture);
    }

    let mut fitted = Vec::new();
    let encoded = if kind == Kind::Png || picture.color().has_alpha() {
        encode(&picture, PngEncoder::new(&mut fitted), colour_profile)
    } else {
        encode(&picture, JpegEncoder::new_with_quality(&mut fitted, JPEG_QUALITY), colour_profile)
    };
    encoded.map_err(|error| AssetError::Storage(format!("could not encode the fitted picture: {error}")))?;
    Ok(Cow::Owned(fitted))
}

/// Why a picture is refused: beyond a limit of its decoder, or not readable.
impl From<ImageError> for AssetError {
    fn from(error: ImageError) -> Self {
        match error {
            ImageError::Limits(_) => AssetError::TooManyPixels,
            _ => AssetError::UnsupportedType,
        }
    }
}

/// True for the profile of a CMYK picture (by the colour space in its header), which does not
/// describe the RGB pixels it is decoded to.
fn is_cmyk(profile: &[u8]) -> bool {
    profile.get(16..20) == Some(b"CMYK")
}

/// Scales the picture down to fit the stage, its aspect kept. Its colours are multiplied by their
/// alpha meanwhile, as the filter expects: the colour of invisible pixels (often white) would
/// otherwise show as a halo around a logo.
fn scale_to_stage(mut picture: DynamicImage) -> DynamicImage {
    if let Some(pixels) = picture.as_mut_rgba8() {
        change_colours(pixels, |colour, alpha| (colour * alpha + 127) / 255);
    }
    let mut scaled = picture.resize(SCENE_WIDTH, SCENE_HEIGHT, FILTER);
    if let Some(pixels) = scaled.as_mut_rgba8() {
        change_colours(pixels, |colour, alpha| (colour * 255 + alpha / 2) / alpha.max(1));
    }
    scaled
}

/// Replaces every colour value by what `change` makes of it and its pixel's alpha, at most 255.
fn change_colours(pixels: &mut RgbaImage, change: impl Fn(u16, u16) -> u16) {
    for Rgba([red, green, blue, alpha]) in pixels.pixels_mut() {
        for colour in [red, green, blue] {
            *colour = u8::try_from(change(u16::from(*colour), u16::from(*alpha))).unwrap_or(u8::MAX);
        }
    }
}

fn encode(
    picture: &DynamicImage,
    mut encoder: impl ImageEncoder,
    colour_profile: Option<Vec<u8>>,
) -> ImageResult<()> {
    if let Some(profile) = colour_profile {
        // Fails only for a format without profiles; PNG and JPEG have them.
        let _ = encoder.set_icc_profile(profile);
    }
    picture.write_with_encoder(encoder)
}

#[cfg(test)]
mod tests {
    use image::codecs::webp::WebPEncoder;
    use image::{GenericImageView as _, Rgb, RgbImage};

    use super::*;

    fn png(picture: impl Into<DynamicImage>) -> Vec<u8> {
        let mut bytes = Vec::new();
        encode(&picture.into(), PngEncoder::new(&mut bytes), None).unwrap();
        bytes
    }

    fn webp(picture: impl Into<DynamicImage>) -> Vec<u8> {
        let mut bytes = Vec::new();
        encode(&picture.into(), WebPEncoder::new_lossless(&mut bytes), None).unwrap();
        bytes
    }

    /// A JPEG with an EXIF orientation (1–8): a big-endian TIFF header and one entry, 0x0112.
    fn jpeg(picture: impl Into<DynamicImage>, orientation: u8) -> Vec<u8> {
        let mut bytes = Vec::new();
        let mut encoder = JpegEncoder::new_with_quality(&mut bytes, 95);
        let mut exif = b"MM\0\x2a\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0".to_vec();
        exif.extend([orientation, 0, 0, 0, 0, 0, 0]);
        encoder.set_exif_metadata(exif).unwrap();
        encode(&picture.into(), encoder, None).unwrap();
        bytes
    }

    /// A small JPEG whose header claims this size; the pixels it lacks are decoded as grey.
    fn jpeg_claiming(width: u16, height: u16) -> Vec<u8> {
        let mut bytes = jpeg(RgbImage::new(16, 16), 1);
        let frame = bytes.windows(2).position(|marker| marker == [0xff, 0xc0]).unwrap();
        bytes[frame + 5..frame + 7].copy_from_slice(&height.to_be_bytes());
        bytes[frame + 7..frame + 9].copy_from_slice(&width.to_be_bytes());
        bytes
    }

    /// The stored picture and its kind.
    fn fitted(upload: &[u8]) -> (DynamicImage, Kind) {
        let stored = to_stage(upload, Kind::sniff(upload).unwrap()).unwrap();
        assert!(matches!(stored, Cow::Owned(_)), "encoded again");
        (image::load_from_memory(&stored).unwrap(), Kind::sniff(&stored).unwrap())
    }

    #[test]
    fn a_picture_larger_than_the_stage_is_fitted_with_its_aspect() {
        let (rgb, rgba) = (RgbImage::new, RgbaImage::new);
        for (upload, size, kind) in [
            (jpeg(rgb(1000, 2000), 1), (540, 1080), Kind::Jpeg),
            (jpeg_claiming(9248, 6936), (1440, 1080), Kind::Jpeg),
            (png(rgb(3000, 1000)), (1920, 640), Kind::Png),
            (png(DynamicImage::new_luma16(3840, 2160)), (1920, 1080), Kind::Png),
            (png(rgb(MAX_SIDE, 2)), (1920, 1), Kind::Png),
            (webp(rgb(2400, 1350)), (1920, 1080), Kind::Jpeg),
            (webp(rgba(2400, 600)), (1920, 480), Kind::Png),
        ] {
            let (picture, stored_as) = fitted(&upload);
            assert_eq!((picture.dimensions(), stored_as), (size, kind));
        }
    }

    #[test]
    fn a_picture_that_fits_and_stands_upright_keeps_its_bytes() {
        for upload in
            [jpeg(RgbImage::new(1920, 1080), 1), png(RgbaImage::new(64, 48)), webp(RgbImage::new(30, 20))]
        {
            assert_eq!(to_stage(&upload, Kind::sniff(&upload).unwrap()), Ok(Cow::Borrowed(&*upload)));
        }
    }

    #[test]
    fn a_picture_is_turned_upright_by_its_exif_orientation() {
        // Orientation 6, to be turned a quarter clockwise: red on the left goes to the top.
        let sideways =
            RgbImage::from_fn(64, 32, |x, _| if x < 32 { Rgb([255, 0, 0]) } else { Rgb([0, 0, 255]) });
        let upload = jpeg(sideways, 6);
        let (upright, _) = fitted(&upload);
        assert_eq!(upright.dimensions(), (32, 64), "turned, not enlarged");
        assert!(upright.get_pixel(16, 8).0[0] > 200, "red on top: {:?}", upright.get_pixel(16, 8));
        assert!(upright.get_pixel(16, 56).0[2] > 200, "blue below: {:?}", upright.get_pixel(16, 56));
        // The tag is gone, so a viewer that honours it does not turn the picture again.
        let stored = to_stage(&upload, Kind::Jpeg).unwrap();
        assert_eq!(to_stage(&stored, Kind::Jpeg), Ok(Cow::Borrowed(&*stored)));

        let (photo, _) = fitted(&jpeg(RgbImage::new(4000, 3000), 6));
        assert_eq!(photo.dimensions(), (810, 1080), "fitted as it stands upright");
    }

    #[test]
    fn the_colour_of_invisible_pixels_leaves_no_halo() {
        let logo = RgbaImage::from_fn(3001, 100, |x, _| {
            if x < 1500 { Rgba([255, 255, 255, 0]) } else { Rgba([200, 0, 0, 255]) }
        });
        let (picture, _) = fitted(&png(logo));
        for Rgba([red, green, blue, alpha]) in picture.into_rgba8().pixels() {
            assert!((*green, *blue) == (0, 0), "{red} {green} {blue} {alpha}");
        }
    }

    #[test]
    fn a_colour_profile_is_kept_unless_it_is_for_cmyk() {
        for (space, kept) in [(b"RGB ", true), (b"CMYK", false)] {
            let profile = [[0; 16].as_slice(), space, &[0; 108]].concat();
            let mut upload = Vec::new();
            let encoder = JpegEncoder::new(&mut upload);
            encode(&DynamicImage::new_rgb8(2000, 100), encoder, Some(profile.clone())).unwrap();
            let stored = to_stage(&upload, Kind::Jpeg).unwrap();
            let mut decoder = image::codecs::jpeg::JpegDecoder::new(Cursor::new(&*stored)).unwrap();
            assert_eq!(decoder.icc_profile().unwrap(), kept.then_some(profile));
        }
    }

    #[test]
    fn a_picture_too_large_or_unreadable_is_refused() {
        for (width, height) in [(30_000, 30_000), (16_385, 1), (1, 16_385), (16_384, 3968)] {
            let upload = jpeg_claiming(width, height);
            assert_eq!(to_stage(&upload, Kind::Jpeg), Err(AssetError::TooManyPixels), "{width}×{height}");
        }
        assert_eq!(to_stage(b"\x89PNG\r\n\x1a\nno picture", Kind::Png), Err(AssetError::UnsupportedType));
    }
}
