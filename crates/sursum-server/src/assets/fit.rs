// SPDX-License-Identifier: GPL-3.0-or-later
//! Fitting a picture a remote uploads to the stage before it is stored (ADR 0034).
//!
//! The screen decodes every picture it shows; a photo straight from a phone (12 Mpx and more)
//! takes it a hundred megabytes and a visible moment, while the stage is only 1920×1080
//! (ADR 0008). So a picture larger than the stage is decoded here, once, scaled down to fit it
//! (aspect kept, never enlarged), turned upright by its EXIF orientation (browsers honour that tag,
//! the screen does not) and encoded again. A picture that already fits and stands upright keeps its
//! bytes, and so its id.
//!
//! An upload is untrusted: a small file may claim a huge picture, or metadata far larger than
//! itself. So the header is read with limits, the memory decoding and scaling would take is
//! estimated from it ([`peak_bytes`]) and checked before any pixel is decoded, and one picture is
//! handled at a time.

use std::borrow::Cow;
use std::io::Cursor;
use std::sync::{Mutex, PoisonError};

use image::codecs::jpeg::{JpegDecoder, JpegEncoder};
use image::codecs::png::{PngDecoder, PngEncoder};
use image::error::{DecodingError, LimitError, LimitErrorKind};
use image::imageops::FilterType;
use image::metadata::Orientation;
use image::{
    ColorType, DynamicImage, ImageDecoder, ImageEncoder, ImageError, ImageFormat, ImageResult, Limits,
};
use sursum_protocol::{SCENE_HEIGHT, SCENE_WIDTH};

use super::{AssetError, Kind};

mod jpeg_frame;

/// Most pixels an uploaded picture may have: a phone's full-resolution photo (48, 50 or 64 Mpx;
/// a 64 Mpx sensor's is 9248×6936) fits, its 108 or 200 Mpx mode does not. Checked from the
/// header, before any pixel is decoded. [`MAX_FIT_BYTES`] allows this much for a baseline JPEG
/// (what phones and cameras write) and an 8-bit PNG of every shape (see
/// `every_baseline_jpeg_and_8_bit_png_within_the_limits_fits`); costlier pictures (a progressive
/// JPEG, a 16-bit PNG, an extended WebP) are refused below it by the estimate,
/// [`peak_bytes`] (see `the_estimate_refuses_costlier_pictures_below_the_pixel_limit`).
pub const MAX_PIXELS: u64 = 65_000_000;

/// Longest side an uploaded picture may have, so a picture of few pixels cannot be absurdly thin
/// (a PNG may claim 2³¹ pixels a side, a WebP canvas 2²⁴): scaling one costs memory by its longer
/// side, not by its pixels ([`peak_bytes`]).
pub const MAX_SIDE: u32 = 16_384;

/// Most memory fitting one picture may take at its peak, as [`peak_bytes`] estimates it, besides
/// the upload itself. The Pi 5 has 4 GB, of which the system, the server and the screen take
/// about 400 MB; one picture is fitted at a time ([`FITTING`]), so this leaves gigabytes free.
const MAX_FIT_BYTES: u64 = 512 * 1024 * 1024;

/// What the PNG decoder may allocate for itself: the chunks before the pixels (a colour profile is
/// unpacked as the header is read, so a small file could otherwise claim gigabytes) and its line
/// buffers. The decoded pixels are not counted against it.
const MAX_PNG_DECODER_BYTES: u64 = 16 * 1024 * 1024;

/// The planes a lossy WebP frame needs at most (16383×16383 pixels, 1.5 bytes each). image-webp
/// sizes them from the frame's own header and only then compares that with the picture's size;
/// in an extended WebP (with transparency, metadata or animation) the two may differ, so there
/// this is budgeted in full.
const WEBP_LOSSY_PLANES_MAX: u64 = 16_384 * 16_384 * 3 / 2;

/// Added to every phase of [`peak_bytes`] for what it does not count piece by piece: JPEG blocks'
/// padding, line buffers, colour profiles, and after scaling the fitted picture (at most
/// 1920×1080, 4 bytes a pixel, twice while it is turned) and its encoded bytes.
const MARGIN: u64 = 32 * 1024 * 1024;

/// The ICC profile header: a shorter "profile" is not one.
const ICC_HEADER_BYTES: usize = 128;

/// Largest colour profile kept. Display profiles take a few kilobytes; a larger one is most likely
/// a printer's, and the JPEG encoder refuses one above 16 MB.
const MAX_ICC_PROFILE_BYTES: usize = 1024 * 1024;

/// JPEG quality for photos that had to be scaled. 90 is visually lossless for a photo shown at
/// 1080p and about a third the size of 100; the source was lossy already, so more buys nothing.
const JPEG_QUALITY: u8 = 90;

/// Catmull-Rom: a sharp bicubic filter, good for scaling down. Unlike Lanczos its kernel is a
/// plain polynomial (no `sin` from the platform's maths library), so the same upload gives the same
/// bytes, and the same id, on the Pi and on a PC.
const FILTER: FilterType = FilterType::CatmullRom;

/// One picture at a time, from reading its header (which may unpack a colour profile) to
/// encoding it: two tablets uploading at once must not double the memory taken on the Pi.
static FITTING: Mutex<()> = Mutex::new(());

/// The bytes to store for an uploaded picture of this kind: its own bytes if it fits the stage and
/// stands upright, otherwise the picture fitted and turned upright, as PNG if it is a PNG or has
/// transparency, else as JPEG. Of an animated WebP only the first frame is kept, the one the
/// screen draws.
///
/// # Errors
/// [`AssetError::UnsupportedType`] if the picture cannot be read (or is a JPEG with more segments
/// before its first scan than [`jpeg_frame::MAX_SEGMENTS`]), [`AssetError::TooManyPixels`]
/// for more than [`MAX_PIXELS`], a side longer than [`MAX_SIDE`] or more memory than
/// [`MAX_FIT_BYTES`].
pub(super) fn to_stage(bytes: &[u8], kind: Kind) -> Result<Cow<'_, [u8]>, AssetError> {
    let _one_at_a_time = FITTING.lock().unwrap_or_else(PoisonError::into_inner);
    let mut source = Source::open(bytes, kind)?;
    let stored = source.decoder.dimensions();
    let orientation = source.decoder.orientation().map_err(|_| AssetError::UnsupportedType)?;
    let upright = if swaps_axes(orientation) { (stored.1, stored.0) } else { stored };
    let fitted = fit(upright, (SCENE_WIDTH, SCENE_HEIGHT));
    if fitted == upright && orientation == Orientation::NoTransforms && !source.animated {
        return Ok(Cow::Borrowed(bytes));
    }
    let scaled_size = if swaps_axes(orientation) { (fitted.1, fitted.0) } else { fitted };
    if peak_bytes(&source, scaled_size) > MAX_FIT_BYTES {
        return Err(AssetError::TooManyPixels);
    }
    let color = source.decoder.color_type();
    // A broken colour profile, or one that does not fit the picture, is left out rather than
    // refusing the picture.
    let icc_profile =
        source.decoder.icc_profile().ok().flatten().filter(|profile| profile_fits(profile, color));
    let picture = DynamicImage::from_decoder(source.decoder).map_err(|error| refusal(&error))?;
    let as_png = kind == Kind::Png || color.has_alpha();
    let mut picture = scale(picture, scaled_size);
    picture.apply_orientation(orientation);
    encode(&picture, as_png, icc_profile).map(Cow::Owned)
}

/// An uploaded picture with its header read, and what decoding it costs besides its pixels.
struct Source<'a> {
    decoder: Box<dyn ImageDecoder + 'a>,
    /// Bytes the decoder takes while it decodes, besides the pixels it returns.
    decoding_overhead: u64,
    /// An animated WebP, of which only the first frame is decoded.
    animated: bool,
}

impl<'a> Source<'a> {
    /// Reads the picture's header, refusing it if it is too large.
    fn open(bytes: &'a [u8], kind: Kind) -> Result<Self, AssetError> {
        let mut limits = Limits::default();
        limits.max_image_width = Some(MAX_SIDE);
        limits.max_image_height = Some(MAX_SIDE);
        limits.max_alloc = Some(MAX_PNG_DECODER_BYTES);
        let source = match kind {
            // The sides are checked as soon as the PNG header is read, before the chunks after it.
            Kind::Png => Source {
                decoder: Box::new(
                    PngDecoder::with_limits(Cursor::new(bytes), limits).map_err(|error| refusal(&error))?,
                ),
                decoding_overhead: MAX_PNG_DECODER_BYTES,
                animated: false,
            },
            Kind::Jpeg => {
                // zune-jpeg's header parse (run by `JpegDecoder::new` and again for the colour
                // profile and orientation) takes time by the square of the segments before the
                // first scan; a file with more than any real one has is not read at all.
                if jpeg_frame::segments_before_first_scan(bytes) > jpeg_frame::MAX_SEGMENTS {
                    return Err(AssetError::UnsupportedType);
                }
                let mut decoder = JpegDecoder::new(Cursor::new(bytes)).map_err(|error| refusal(&error))?;
                decoder.set_limits(limits).map_err(|error| refusal(&error))?;
                // The decoder copies the file, and unless the picture is a baseline one decoded a
                // row at a time, keeps its every coefficient until the last scan.
                let coefficients = jpeg_frame::coefficient_bytes(bytes, decoder.dimensions());
                Source {
                    decoding_overhead: file_bytes(bytes).saturating_add(coefficients),
                    decoder: Box::new(decoder),
                    animated: false,
                }
            }
            Kind::Webp => WebpDecoder::open(bytes).map_err(|error| refusal(&error))?,
        };
        let (width, height) = source.decoder.dimensions();
        if width > MAX_SIDE || height > MAX_SIDE || pixels((width, height)) > MAX_PIXELS {
            return Err(AssetError::TooManyPixels);
        }
        Ok(source)
    }
}

/// The most memory fitting the picture to `scaled` (its size before it is turned) takes at once,
/// estimated from its header: the largest of its phases, each with [`MARGIN`].
///
/// For a 65 Mpx baseline JPEG of the stage's aspect (10749×6046, the costliest shape to scale) as
/// large as an upload may be: decoding takes 195 MB of pixels and 26 MB of file, scaling the
/// 195 MB and 186 MB of buffer (10749 × 1080 × 16 bytes); with the 34 MB margin, 415 MB of the
/// 537 MB (512 MiB) allowed.
fn peak_bytes(source: &Source<'_>, scaled: (u32, u32)) -> u64 {
    let (width, height) = source.decoder.dimensions();
    let channels = u64::from(source.decoder.color_type().channel_count());
    let decoded = source.decoder.total_bytes();
    let decoding = decoded.saturating_add(source.decoding_overhead);
    // Making a 16-bit PNG 8 bits per channel holds both copies.
    let eight_bit = pixels((width, height)).saturating_mul(channels);
    let converting = if eight_bit == decoded { 0 } else { decoded.saturating_add(eight_bit) };
    // `imageops::resize` first scales every column to the new height, into a buffer of 16 bytes a
    // pixel (RGBA, f32) the source's width wide; then every row. The new height is at least one
    // pixel, so a thin picture costs by its width ([`MAX_SIDE`]): 16384×1 takes 256 KB here.
    let column_buffer = (16 * u64::from(width)).saturating_mul(u64::from(scaled.1));
    let scaling = eight_bit.saturating_add(column_buffer);
    decoding.max(converting).max(scaling).saturating_add(MARGIN)
}

fn pixels((width, height): (u32, u32)) -> u64 {
    u64::from(width) * u64::from(height)
}

fn file_bytes(bytes: &[u8]) -> u64 {
    u64::try_from(bytes.len()).unwrap_or(u64::MAX)
}

/// A WebP decoder that reads no metadata chunk longer than the file. `image`'s own WebP decoder
/// sets no limit, and image-webp allocates a chunk's claimed length before reading it: a 50-byte
/// file claiming a 4 GB EXIF chunk would take 4 GB just to find its orientation.
struct WebpDecoder<'a>(image_webp::WebPDecoder<Cursor<&'a [u8]>>);

impl<'a> WebpDecoder<'a> {
    fn open(bytes: &'a [u8]) -> ImageResult<Source<'a>> {
        let mut decoder = image_webp::WebPDecoder::new(Cursor::new(bytes)).map_err(webp_error)?;
        decoder.set_memory_limit(bytes.len());
        let layout = WebpLayout {
            lossy: decoder.is_lossy(),
            // An extended WebP (`VP8X`, which image-webp reads first like this): transparency,
            // metadata or animation.
            extended: bytes.get(12..16) == Some(b"VP8X".as_slice()),
            alpha: decoder.has_alpha(),
            animated: decoder.is_animated(),
        };
        Ok(Source {
            decoding_overhead: layout.decoding_overhead(pixels(decoder.dimensions()), file_bytes(bytes)),
            decoder: Box::new(WebpDecoder(decoder)),
            animated: layout.animated,
        })
    }
}

/// What a WebP's header says about how image-webp 0.2 decodes it, and so about the memory it takes.
#[derive(Debug, Clone, Copy)]
struct WebpLayout {
    /// Lossy (VP8) data; for an animation, in any frame (the first frame may be either).
    lossy: bool,
    /// The extended format (`VP8X`), whose canvas size need not be its frame's.
    extended: bool,
    /// Transparency; in lossy data an alpha plane, which the lossless decoder decodes if compressed.
    alpha: bool,
    /// An animation, of which only the first frame is decoded.
    animated: bool,
}

impl WebpLayout {
    /// Bytes image-webp takes while it decodes a picture of `pixels` from a file of `file` bytes,
    /// besides the pixels it returns.
    fn decoding_overhead(self, pixels: u64, file: u64) -> u64 {
        // Lossy data decodes into planes (1.5 bytes a pixel, padded to 16-pixel macroblocks: 2 at
        // most but for a thin picture's padding, within the margin), sized from the frame's own
        // header before image-webp compares that with the picture's: in an extended WebP, which may
        // carry a frame claiming more, up to the most a frame can claim. Its partitions are read
        // into memory and copied once more: three times the file at most (a vector grown while
        // reading may hold up to twice what it read; a partition claiming more than the file holds
        // is allocated zeroed and never touched, the read failing first).
        let lossy = match (self.lossy, self.extended) {
            (false, _) => 0,
            (true, false) => pixels.saturating_mul(2).saturating_add(file.saturating_mul(3)),
            (true, true) => WEBP_LOSSY_PLANES_MAX.saturating_add(file.saturating_mul(3)),
        };
        // The lossless decoder runs for lossless data and for a lossy picture's alpha (and for an
        // animation, whose first frame may be either): a working copy of 4 bytes a pixel, plus its
        // transforms and the alpha plane. Its Huffman tables are not bounded by the picture's size
        // (ADR 0034).
        let lossless = if !self.lossy || self.alpha || self.animated { pixels.saturating_mul(5) } else { 0 };
        // An animation composes its first frame (4 bytes a pixel) on a canvas (4 more).
        let animation = if self.animated { pixels.saturating_mul(8) } else { 0 };
        lossy.saturating_add(lossless).saturating_add(animation)
    }
}

impl ImageDecoder for WebpDecoder<'_> {
    fn dimensions(&self) -> (u32, u32) {
        self.0.dimensions()
    }

    fn color_type(&self) -> ColorType {
        if self.0.has_alpha() { ColorType::Rgba8 } else { ColorType::Rgb8 }
    }

    fn icc_profile(&mut self) -> ImageResult<Option<Vec<u8>>> {
        self.0.icc_profile().map_err(webp_error)
    }

    fn exif_metadata(&mut self) -> ImageResult<Option<Vec<u8>>> {
        self.0.exif_metadata().map_err(webp_error)
    }

    /// The picture, or an animation's first frame.
    fn read_image(mut self, buf: &mut [u8]) -> ImageResult<()> {
        self.0.read_image(buf).map_err(webp_error)
    }

    fn read_image_boxed(self: Box<Self>, buf: &mut [u8]) -> ImageResult<()> {
        (*self).read_image(buf)
    }
}

/// image-webp's errors as `image`'s, limits as limits.
fn webp_error(error: image_webp::DecodingError) -> ImageError {
    match error {
        image_webp::DecodingError::ImageTooLarge | image_webp::DecodingError::MemoryLimitExceeded => {
            ImageError::Limits(LimitError::from_kind(LimitErrorKind::InsufficientMemory))
        }
        error => ImageError::Decoding(DecodingError::new(ImageFormat::WebP.into(), error)),
    }
}

/// Why a picture is refused: too large to decode (by its size or a limit), or not readable.
fn refusal(error: &ImageError) -> AssetError {
    match error {
        ImageError::Limits(_) => AssetError::TooManyPixels,
        _ => AssetError::UnsupportedType,
    }
}

/// True if a colour profile can go with the fitted picture, so browsers show the colours they
/// showed before: an ICC profile (at least its header) of at most [`MAX_ICC_PROFILE_BYTES`], for
/// pixels like the picture's (RGB or grey). A CMYK JPEG's profile, say, does not fit: its pixels
/// were decoded to RGB.
fn profile_fits(profile: &[u8], color: ColorType) -> bool {
    if !(ICC_HEADER_BYTES..=MAX_ICC_PROFILE_BYTES).contains(&profile.len()) {
        return false;
    }
    // The ICC header's "data colour space" field, bytes 16 to 19.
    match &profile[16..20] {
        b"RGB " => color.has_color(),
        b"GRAY" => !color.has_color(),
        _ => false,
    }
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
    let mut picture = eight_bit(picture);
    if (picture.width(), picture.height()) == size {
        return picture;
    }
    let premultiplied = premultiply(&mut picture);
    let mut scaled = picture.resize_exact(size.0, size.1, FILTER);
    if premultiplied {
        unpremultiply(&mut scaled);
    }
    scaled
}

/// The picture with 8 bits per channel and the same channels, so a grey picture stays grey (and
/// keeps its grey colour profile) and transparency stays.
fn eight_bit(picture: DynamicImage) -> DynamicImage {
    match picture {
        DynamicImage::ImageLuma8(_)
        | DynamicImage::ImageLumaA8(_)
        | DynamicImage::ImageRgb8(_)
        | DynamicImage::ImageRgba8(_) => picture,
        DynamicImage::ImageLuma16(_) => DynamicImage::ImageLuma8(picture.into_luma8()),
        DynamicImage::ImageLumaA16(_) => DynamicImage::ImageLumaA8(picture.into_luma_alpha8()),
        picture if picture.color().has_alpha() => DynamicImage::ImageRgba8(picture.into_rgba8()),
        picture => DynamicImage::ImageRgb8(picture.into_rgb8()),
    }
}

/// The samples of an 8-bit picture with transparency (alpha last) and how many a pixel has.
fn samples_with_alpha(picture: &mut DynamicImage) -> Option<(&mut [u8], usize)> {
    match picture {
        DynamicImage::ImageLumaA8(buffer) => Some((&mut **buffer, 2)),
        DynamicImage::ImageRgba8(buffer) => Some((&mut **buffer, 4)),
        _ => None,
    }
}

/// Multiplies the colour by the alpha of every pixel; false (and nothing done) for a picture
/// without transparency.
fn premultiply(picture: &mut DynamicImage) -> bool {
    let Some((samples, channels)) = samples_with_alpha(picture) else { return false };
    for pixel in samples.chunks_exact_mut(channels) {
        let (colour, alpha) = pixel.split_at_mut(channels - 1);
        let alpha = u16::from(alpha[0]);
        for channel in colour {
            *channel = u8::try_from((u16::from(*channel) * alpha + 127) / 255).unwrap_or(u8::MAX);
        }
    }
    true
}

/// Undoes [`premultiply`]. Precision is lost only where little shows: composited over black (as
/// the screen does) the result is the same within rounding.
fn unpremultiply(picture: &mut DynamicImage) {
    let Some((samples, channels)) = samples_with_alpha(picture) else { return };
    for pixel in samples.chunks_exact_mut(channels) {
        let (colour, alpha) = pixel.split_at_mut(channels - 1);
        let alpha = u16::from(alpha[0]);
        for channel in colour {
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
    fn only_a_colour_profile_of_the_pictures_colour_space_and_a_sane_size_is_kept() {
        let profile = |space: &[u8; 4], len: usize| {
            let mut profile = vec![0; len];
            profile[16..20].copy_from_slice(space);
            profile
        };
        assert!(profile_fits(&profile(b"RGB ", 128), ColorType::Rgb8));
        assert!(profile_fits(&profile(b"RGB ", 3000), ColorType::Rgba8));
        assert!(!profile_fits(&profile(b"RGB ", 128), ColorType::L8));
        assert!(profile_fits(&profile(b"GRAY", 128), ColorType::L8));
        assert!(profile_fits(&profile(b"GRAY", 128), ColorType::La8));
        assert!(!profile_fits(&profile(b"CMYK", 128), ColorType::Rgb8), "decoded to RGB already");
        assert!(!profile_fits(b"short", ColorType::Rgb8));
        assert!(!profile_fits(&profile(b"RGB ", 127), ColorType::Rgb8), "shorter than its header");
        assert!(profile_fits(&profile(b"RGB ", MAX_ICC_PROFILE_BYTES), ColorType::Rgb8));
        assert!(!profile_fits(&profile(b"RGB ", MAX_ICC_PROFILE_BYTES + 1), ColorType::Rgb8));
    }

    #[test]
    fn premultiplying_and_back_keeps_opaque_and_clears_transparent() {
        let rgba =
            image::RgbaImage::from_raw(3, 1, vec![200, 100, 50, 255, 200, 100, 50, 0, 200, 100, 50, 128]);
        let mut picture = DynamicImage::ImageRgba8(rgba.unwrap());
        assert!(premultiply(&mut picture));
        unpremultiply(&mut picture);
        assert_eq!(picture.as_bytes(), [200, 100, 50, 255, 0, 0, 0, 0, 199, 100, 50, 128]);

        let grey = image::GrayAlphaImage::from_raw(2, 1, vec![200, 128, 200, 0]);
        let mut picture = DynamicImage::ImageLumaA8(grey.unwrap());
        assert!(premultiply(&mut picture));
        assert_eq!(picture.as_bytes(), [100, 128, 0, 0]);
        unpremultiply(&mut picture);
        assert_eq!(picture.as_bytes(), [199, 128, 0, 0]);

        let mut opaque = DynamicImage::new_rgb8(1, 1);
        assert!(!premultiply(&mut opaque), "nothing to do without alpha");
    }

    /// 16-bit and float pictures become 8-bit with the same channels: grey stays grey (its grey
    /// profile still fits), transparency stays.
    #[test]
    fn every_colour_type_is_scaled_to_eight_bits_with_its_channels() {
        let cases = [
            (DynamicImage::new_luma16(40, 20), ColorType::L8),
            (DynamicImage::new_luma_a16(40, 20), ColorType::La8),
            (DynamicImage::new_luma_a8(40, 20), ColorType::La8),
            (DynamicImage::new_rgb16(40, 20), ColorType::Rgb8),
            (DynamicImage::new_rgba16(40, 20), ColorType::Rgba8),
            (DynamicImage::new_rgb32f(40, 20), ColorType::Rgb8),
            (DynamicImage::new_rgba32f(40, 20), ColorType::Rgba8),
        ];
        for (picture, expected) in cases {
            let from = picture.color();
            let scaled = scale(picture, (20, 10));
            assert_eq!(
                (scaled.color(), (scaled.width(), scaled.height())),
                (expected, (20, 10)),
                "from {from:?}"
            );
        }
        assert_eq!(scale(DynamicImage::new_luma16(4, 2), (4, 2)).color(), ColorType::L8, "only turned");
    }

    /// The arithmetic behind [`MAX_PIXELS`] and [`MAX_SIDE`]: a baseline JPEG as large as an
    /// upload may be and an 8-bit RGBA PNG of every shape within them stay within
    /// [`MAX_FIT_BYTES`], so for them the pixel limit is the one that shows.
    #[test]
    fn every_baseline_jpeg_and_8_bit_png_within_the_limits_fits() {
        let side = |pixels: u64, other: u32| u32::try_from(pixels / u64::from(other)).unwrap();
        let mut shapes = vec![(MAX_SIDE, 1), (1, MAX_SIDE), (8062, 8062), (10_749, 6046), (6046, 10_749)];
        shapes.extend([MAX_SIDE, 12_000, 9000].map(|width| (width, side(MAX_PIXELS, width))));
        shapes.extend([MAX_SIDE, 12_000, 9000].map(|height| (side(MAX_PIXELS, height), height)));
        for (width, height) in shapes {
            assert!(pixels((width, height)) <= MAX_PIXELS && width.max(height) <= MAX_SIDE);
            let stage = (SCENE_WIDTH, SCENE_HEIGHT);
            // As stored, and as stored turned by a quarter (scaled in its stored axes).
            let sideways = fit((height, width), stage);
            for scaled in [fit((width, height), stage), (sideways.1, sideways.0)] {
                let jpeg = budget(width, height, ColorType::Rgb8, UPLOAD_LIMIT, scaled);
                let png = budget(width, height, ColorType::Rgba8, MAX_PNG_DECODER_BYTES, scaled);
                assert!(jpeg <= MAX_FIT_BYTES, "JPEG {width}×{height}: {jpeg}");
                assert!(png <= MAX_FIT_BYTES, "PNG {width}×{height}: {png}");
            }
        }
    }

    /// The largest file an upload may be.
    const UPLOAD_LIMIT: u64 = super::super::MAX_ASSET_BYTES as u64;

    /// What the estimate allows of costlier pictures, in whole megapixels of a 4:3 picture (a
    /// phone's photo), the file as large as an upload may be unless said: the figures in ADR 0034.
    #[test]
    fn the_estimate_refuses_costlier_pictures_below_the_pixel_limit() {
        let jpeg = |code, sampling: &'static [u8], first_scan| {
            most_megapixels(ColorType::Rgb8, move |size| {
                let sides = (u16::try_from(size.0).unwrap(), u16::try_from(size.1).unwrap());
                let header = jpeg_frame::tests::header(code, sides, sampling, first_scan);
                UPLOAD_LIMIT + jpeg_frame::coefficient_bytes(&header, size)
            })
        };
        let halved = &[0x22, 0x11, 0x11];
        assert_eq!(jpeg(0xc0, halved, 3), 65, "baseline");
        assert_eq!(jpeg(0xc0, &[0x11; 4], 4), 65, "baseline CMYK");
        assert_eq!(jpeg(0xc2, halved, 1), 52, "progressive");
        assert_eq!(jpeg(0xc2, &[0x11; 3], 1), 52, "progressive, full chroma");
        assert_eq!(jpeg(0xc2, &[0x11; 4], 1), 43, "progressive CMYK");

        let png = |color| most_megapixels(color, |_| MAX_PNG_DECODER_BYTES);
        assert_eq!(png(ColorType::Rgba8), 65);
        assert_eq!(png(ColorType::Rgb16), 55);
        assert_eq!(png(ColorType::Rgba16), 41);

        let webp = |layout: WebpLayout, file| {
            let color = if layout.alpha { ColorType::Rgba8 } else { ColorType::Rgb8 };
            most_megapixels(color, move |size| layout.decoding_overhead(pixels(size), file))
        };
        let layout = |lossy, extended, alpha, animated| WebpLayout { lossy, extended, alpha, animated };
        let small = 4 * 1024 * 1024;
        assert_eq!(webp(layout(true, false, false, false), UPLOAD_LIMIT), 65, "lossy");
        assert_eq!(webp(layout(false, false, false, false), UPLOAD_LIMIT), 62, "lossless");
        assert_eq!(webp(layout(false, false, true, false), UPLOAD_LIMIT), 55, "lossless, transparent");
        assert_eq!(webp(layout(true, true, false, false), UPLOAD_LIMIT), 7, "lossy extended");
        assert_eq!(webp(layout(true, true, false, false), small), 29, "lossy extended, 4 MB");
        assert_eq!(webp(layout(true, true, true, false), small), 9, "lossy transparent, 4 MB");
        assert_eq!(webp(layout(true, true, true, true), small), 5, "lossy animation, 4 MB");
        assert_eq!(webp(layout(false, true, true, true), UPLOAD_LIMIT), 29, "lossless animation");
    }

    /// The most whole megapixels, up to the pixel limit, of a 4:3 picture of this colour that the
    /// estimate lets be fitted, its decoder taking `overhead` for a picture of a size.
    fn most_megapixels(color: ColorType, overhead: impl Fn((u32, u32)) -> u64) -> u64 {
        (1..=MAX_PIXELS / 1_000_000)
            .take_while(|megapixels| {
                let pixels = megapixels * 1_000_000;
                let width = (pixels * 4 / 3).isqrt();
                let size = (u32::try_from(width).unwrap(), u32::try_from(pixels / width).unwrap());
                let scaled = fit(size, (SCENE_WIDTH, SCENE_HEIGHT));
                budget(size.0, size.1, color, overhead(size), scaled) <= MAX_FIT_BYTES
            })
            .last()
            .unwrap_or(0)
    }

    /// A phone's full-resolution photo passes the estimate as a baseline JPEG, and its pixels are
    /// decoded (here they are missing); as a progressive CMYK JPEG it is refused by its header.
    #[test]
    fn a_50_mpx_baseline_jpeg_passes_the_estimate_and_a_costlier_one_does_not() {
        let baseline = jpeg_frame::tests::header(0xc0, (8160, 6120), &[0x22, 0x11, 0x11], 3);
        assert_eq!(to_stage(&baseline, Kind::Jpeg), Err(AssetError::UnsupportedType));
        let progressive = jpeg_frame::tests::header(0xc2, (8160, 6120), &[0x11; 4], 1);
        assert_eq!(to_stage(&progressive, Kind::Jpeg), Err(AssetError::TooManyPixels));
    }

    /// A file whose header this crate's reader and the decoder read differently (a decoy
    /// baseline frame in front of a 50 Mpx progressive CMYK one, see
    /// `jpeg_frame::tests::decoy_behind_app0`) is estimated as the costliest picture, and refused.
    #[test]
    fn a_decoy_jpeg_frame_does_not_let_a_costly_picture_through() {
        let decoy = jpeg_frame::tests::decoy_behind_app0();
        assert_eq!(JpegDecoder::new(Cursor::new(&decoy)).unwrap().dimensions(), (8160, 6120));
        assert_eq!(to_stage(&decoy, Kind::Jpeg), Err(AssetError::TooManyPixels));
    }

    /// zune-jpeg's header parse takes time by the square of the segments before the first scan:
    /// a file with more than [`jpeg_frame::MAX_SEGMENTS`] of them is refused before any parse.
    #[test]
    fn a_jpeg_with_thousands_of_segments_before_its_scan_is_refused_at_once() {
        let comments = |count| {
            let mut bytes = vec![0xff, 0xd8];
            for _ in 0..count {
                bytes.extend_from_slice(&[0xff, 0xfe, 0, 2]);
            }
            let halved = &[0x22, 0x11, 0x11];
            bytes.extend_from_slice(&jpeg_frame::tests::frame_and_scan(0xc0, (4000, 3000), halved, 3));
            bytes
        };
        let fewer = comments(1000);
        assert_eq!(jpeg_frame::segments_before_first_scan(&fewer), 1002);
        assert!(Source::open(&fewer, Kind::Jpeg).is_ok());
        let many = comments(2000);
        let started = std::time::Instant::now();
        assert!(matches!(Source::open(&many, Kind::Jpeg), Err(AssetError::UnsupportedType)));
        let taken = started.elapsed();
        assert!(taken < std::time::Duration::from_millis(100), "{taken:?}");
        assert_eq!(to_stage(&many, Kind::Jpeg), Err(AssetError::UnsupportedType));
    }

    /// [`peak_bytes`] of a picture of this size, colour and overhead.
    fn budget(width: u32, height: u32, color: ColorType, decoding_overhead: u64, scaled: (u32, u32)) -> u64 {
        let source = Source {
            decoder: Box::new(Header { size: (width, height), color }),
            decoding_overhead,
            animated: false,
        };
        peak_bytes(&source, scaled)
    }

    /// A decoder that has only a header.
    struct Header {
        size: (u32, u32),
        color: ColorType,
    }

    impl ImageDecoder for Header {
        fn dimensions(&self) -> (u32, u32) {
            self.size
        }
        fn color_type(&self) -> ColorType {
            self.color
        }
        fn read_image(self, _: &mut [u8]) -> ImageResult<()> {
            unreachable!("only the header is read")
        }
        fn read_image_boxed(self: Box<Self>, _: &mut [u8]) -> ImageResult<()> {
            unreachable!("only the header is read")
        }
    }

    #[test]
    fn a_thin_picture_costs_by_its_width_when_scaled() {
        let thin = budget(MAX_SIDE, 1, ColorType::Rgb8, 0, (1920, 1));
        assert!(thin < MARGIN + 1024 * 1024, "{thin}");
        // Without the side limit, 64 million pixels in a row would take a gigabyte to scale.
        let row = budget(64_000_000, 1, ColorType::Rgb8, 0, (1920, 1));
        assert!(row > MAX_FIT_BYTES, "{row}");
    }

    /// A colour profile is unpacked as a PNG's header is read, for every upload: no further than
    /// the decoder's own limit, beyond which it is dropped (as a broken one would be).
    #[test]
    fn a_png_colour_profile_is_unpacked_no_further_than_the_decoders_limit() {
        let png = |profile_len: usize| {
            let mut bytes = Vec::new();
            let mut encoder = PngEncoder::new(&mut bytes);
            let mut profile = vec![0; profile_len];
            profile[16..20].copy_from_slice(b"RGB ");
            encoder.set_icc_profile(profile).unwrap();
            DynamicImage::new_rgb8(1, 1).write_with_encoder(encoder).unwrap();
            bytes
        };
        let small = png(1024 * 1024);
        let mut source = Source::open(&small, Kind::Png).unwrap();
        assert_eq!(source.decoder.icc_profile().unwrap().map(|profile| profile.len()), Some(1024 * 1024));
        // 32 MB from a few kilobytes.
        let bomb = png(32 * 1024 * 1024);
        assert!(bomb.len() < 100 * 1024, "{}", bomb.len());
        let mut source = Source::open(&bomb, Kind::Png).unwrap();
        assert_eq!(source.decoder.icc_profile().unwrap(), None);
    }

    /// A tiny extended WebP of 4000×3000 that claims a metadata chunk of almost 4 GiB right after
    /// a lossless frame's header: the decoder must refuse to read it, not allocate it first.
    fn webp_claiming(chunk: &[u8; 4], flag: u8) -> Vec<u8> {
        let (width, height) = (4000_u32 - 1, 3000_u32 - 1);
        let mut body = b"WEBPVP8X\x0a\0\0\0".to_vec();
        body.extend_from_slice(&[flag, 0, 0, 0]);
        body.extend_from_slice(&width.to_le_bytes()[..3]);
        body.extend_from_slice(&height.to_le_bytes()[..3]);
        let lossless = 0x2f | (u64::from(width) << 8) | (u64::from(height) << 22);
        body.extend_from_slice(b"VP8L\x05\0\0\0");
        body.extend_from_slice(&lossless.to_le_bytes()[..5]);
        body.push(0);
        body.extend_from_slice(chunk);
        body.extend_from_slice(&0xffff_fff0_u32.to_le_bytes());
        body.extend_from_slice(b"tiny");
        let mut file = b"RIFF".to_vec();
        file.extend_from_slice(&u32::try_from(body.len()).unwrap().to_le_bytes());
        file.extend_from_slice(&body);
        file
    }

    #[test]
    fn a_webp_claiming_more_metadata_than_it_holds_is_not_read() {
        for (chunk, flag) in [(b"EXIF", 0x08), (b"ICCP", 0x20)] {
            let file = webp_claiming(chunk, flag);
            assert!(file.len() < 64, "{}", file.len());
            let mut source = WebpDecoder::open(&file).unwrap();
            assert_eq!(source.decoder.dimensions(), (4000, 3000));
            let read =
                if chunk == b"EXIF" { source.decoder.exif_metadata() } else { source.decoder.icc_profile() };
            assert!(matches!(read, Err(ImageError::Limits(_))), "refused before allocating: {read:?}");
        }
        // Its orientation cannot be read, so it is not a picture this can fit.
        assert_eq!(to_stage(&webp_claiming(b"EXIF", 0x08), Kind::Webp), Err(AssetError::UnsupportedType));
        // A broken profile is left out, then the (fake) pixels cannot be decoded.
        assert_eq!(to_stage(&webp_claiming(b"ICCP", 0x20), Kind::Webp), Err(AssetError::UnsupportedType));
    }
}
