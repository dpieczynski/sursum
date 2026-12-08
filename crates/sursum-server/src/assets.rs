// SPDX-License-Identifier: GPL-3.0-or-later
//! Uploaded pictures (announcement posters), stored by content hash in `<data>/assets/`.
//!
//! The id is `<sha256>.<ext>`: the same picture uploaded twice is stored once, an id can never
//! point at different bytes, and the screen may cache it forever. Only PNG, JPEG and WebP are
//! accepted, recognised by their first bytes (not by the file name), so the screen never gets a
//! file it cannot draw.
//!
//! A picture a remote uploads is fitted to the stage first ([`fit`], ADR 0034), so what is stored
//! may differ from the uploaded file; pictures that arrive under an id ([`receive_as`]) are stored
//! exactly as they came.

mod fit;

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};
use sursum_protocol::AssetId;

pub use fit::{MAX_PIXELS, MAX_SIDE};

/// Largest accepted picture. Posters are photos or exported slides; this is plenty for 1080p.
pub const MAX_ASSET_BYTES: usize = 25 * 1024 * 1024;
/// Most space all pictures together may take, so uploads can never fill the data partition (a
/// full disk would stop the database from saving the program position).
pub const MAX_TOTAL_BYTES: u64 = 2 * 1024 * 1024 * 1024;

const FOLDER: &str = "assets";

/// Why an upload was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AssetError {
    #[error("not a PNG, JPEG or WebP picture")]
    UnsupportedType,
    #[error("the picture is larger than {} MB", MAX_ASSET_BYTES / 1024 / 1024)]
    TooLarge,
    #[error(
        "the picture is too large to fit to the stage (at most {} megapixels and {MAX_SIDE} pixels a side)",
        MAX_PIXELS / 1_000_000
    )]
    TooManyPixels,
    #[error("no room for more pictures ({} GB in use)", MAX_TOTAL_BYTES / 1024 / 1024 / 1024)]
    Full,
    #[error("the picture's bytes do not give its id")]
    WrongId,
    #[error("could not store the picture: {0}")]
    Storage(String),
}

/// A picture type the screen can draw.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Png,
    Jpeg,
    Webp,
}

impl Kind {
    fn sniff(bytes: &[u8]) -> Option<Kind> {
        if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            Some(Kind::Png)
        } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
            Some(Kind::Jpeg)
        } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
            Some(Kind::Webp)
        } else {
            None
        }
    }

    fn extension(self) -> &'static str {
        match self {
            Kind::Png => "png",
            Kind::Jpeg => "jpg",
            Kind::Webp => "webp",
        }
    }

    fn from_extension(extension: &str) -> Option<Kind> {
        match extension {
            "png" => Some(Kind::Png),
            "jpg" => Some(Kind::Jpeg),
            "webp" => Some(Kind::Webp),
            _ => None,
        }
    }

    /// The `Content-Type` to serve.
    fn mime(self) -> &'static str {
        match self {
            Kind::Png => "image/png",
            Kind::Jpeg => "image/jpeg",
            Kind::Webp => "image/webp",
        }
    }
}

/// Stores a picture exactly as given (unlike [`receive`]) and returns its id. It is written to a
/// temporary file of its own (two uploads of the same picture at once must not truncate each
/// other's file), synced, renamed, and the folder is synced, so a power cut never leaves half a
/// file under a valid id.
pub fn store(data_dir: &Path, bytes: &[u8]) -> Result<AssetId, AssetError> {
    let id = id_of(bytes)?;
    write_within(data_dir, &id, bytes, MAX_TOTAL_BYTES)?;
    Ok(id)
}

/// Stores a picture a remote sent, fitted to the stage and turned upright first ([`fit`]), and
/// counts it as a fresh upload before its file appears, so a clean-up running at the same moment
/// never takes it (also when it was stored already: it is on its way into a set again). The id is
/// that of the stored bytes; a picture that fits and stands upright is stored as it came.
pub fn receive(data_dir: &Path, bytes: &[u8], uploads: &RecentUploads) -> Result<AssetId, AssetError> {
    let kind = checked_kind(bytes)?;
    let stored = fit::to_stage(bytes, kind)?;
    let id = id_of(&stored)?;
    uploads.record(id.clone(), Instant::now());
    write_within(data_dir, &id, &stored, MAX_TOTAL_BYTES)?;
    Ok(id)
}

/// Stores a picture that arrived filed under `id` (in a `.sursum` file or a device backup) only if
/// its bytes give that id, and counts it as a fresh upload before its file appears (the file's
/// sets may use it, ADR 0030). A mismatch is refused before anything is written or recorded, so a
/// file can neither plant a picture under another one's id nor leave stray pictures or "fresh"
/// names behind.
pub fn receive_as(
    data_dir: &Path,
    id: &AssetId,
    bytes: &[u8],
    uploads: &RecentUploads,
) -> Result<(), AssetError> {
    if id_of(bytes)? != *id {
        return Err(AssetError::WrongId);
    }
    uploads.record(id.clone(), Instant::now());
    write_within(data_dir, id, bytes, MAX_TOTAL_BYTES)
}

/// The id the store gives these bytes, if they are a picture it accepts.
pub fn id_of(bytes: &[u8]) -> Result<AssetId, AssetError> {
    let kind = checked_kind(bytes)?;
    let hash: String = Sha256::digest(bytes).iter().map(|byte| format!("{byte:02x}")).collect();
    Ok(AssetId(format!("{hash}.{}", kind.extension())))
}

/// The kind of an accepted picture, by its size and first bytes.
fn checked_kind(bytes: &[u8]) -> Result<Kind, AssetError> {
    if bytes.len() > MAX_ASSET_BYTES {
        return Err(AssetError::TooLarge);
    }
    Kind::sniff(bytes).ok_or(AssetError::UnsupportedType)
}

/// Writes checked bytes under their id, unless that file is there already.
fn write_within(data_dir: &Path, id: &AssetId, bytes: &[u8], quota: u64) -> Result<(), AssetError> {
    let folder = data_dir.join(FOLDER);
    let path = folder.join(id.as_str());
    if path.exists() {
        return Ok(());
    }
    let storage = |error: std::io::Error| AssetError::Storage(error.to_string());
    std::fs::create_dir_all(&folder).map_err(storage)?;
    if used_bytes(&folder).map_err(storage)? + bytes.len() as u64 > quota {
        return Err(AssetError::Full);
    }
    let temporary = folder.join(format!(".{}.{}.part", id.as_str(), uuid::Uuid::new_v4()));
    let written = (|| {
        let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(&temporary)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        std::fs::rename(&temporary, &path)?;
        crate::durable::sync_dir(&folder)
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    written.map_err(storage)
}

/// Bytes taken by stored pictures and uploads in progress.
fn used_bytes(folder: &Path) -> std::io::Result<u64> {
    let mut total = 0;
    for entry in std::fs::read_dir(folder)? {
        total += entry?.metadata()?.len();
    }
    Ok(total)
}

/// Removes the temporary files of uploads interrupted by a crash or a power cut, so they never eat
/// the quota. Called when the server starts, before it stores anything: a picture is written in
/// one go, so a temporary file at that moment belongs to a process that is gone. The age of the
/// file decides nothing: the clock may be behind (ADR 0030).
pub fn remove_leftovers(data_dir: &Path) {
    let Ok(entries) = std::fs::read_dir(data_dir.join(FOLDER)) else { return };
    for entry in entries.flatten() {
        if entry.file_name().to_string_lossy().ends_with(".part") {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// The file and content type of a stored picture; `None` for ids that are not well-formed (so a
/// request can never escape the folder) or not stored.
pub fn locate(data_dir: &Path, id: &str) -> Option<(PathBuf, &'static str)> {
    let (hash, extension) = id.split_once('.')?;
    let well_formed = hash.len() == 64 && hash.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'));
    let kind = Kind::from_extension(extension).filter(|_| well_formed)?;
    let path = data_dir.join(FOLDER).join(id);
    path.is_file().then_some((path, kind.mime()))
}

/// Every stored picture as (id, file), sorted by id; unfinished uploads are left out.
pub fn list(data_dir: &Path) -> std::io::Result<Vec<(String, PathBuf)>> {
    let entries = match std::fs::read_dir(data_dir.join(FOLDER)) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut pictures = Vec::new();
    for entry in entries {
        let name = entry?.file_name().to_string_lossy().into_owned();
        if let Some((path, _)) = locate(data_dir, &name) {
            pictures.push((name, path));
        }
    }
    pictures.sort();
    Ok(pictures)
}

/// Uploads younger than this are never removed as unused: the remote adds a picture to the set
/// right after uploading it, and a clean-up in between must not take it away.
pub const FRESH_UPLOAD: Duration = Duration::from_secs(10 * 60);

/// The pictures this server received lately, by the monotonic clock: the file's date cannot tell
/// (the device has no reliable clock, ADR 0030; a clock that went back would keep every older
/// picture "fresh" until it caught up). A restart forgets them, and nothing is on its way into a
/// set across a restart.
#[derive(Debug, Clone)]
pub struct RecentUploads {
    fresh_for: Duration,
    received: Arc<Mutex<Vec<(AssetId, Instant)>>>,
}

impl RecentUploads {
    /// Uploads count as fresh for `fresh_for` ([`FRESH_UPLOAD`] outside tests).
    pub fn new(fresh_for: Duration) -> Self {
        RecentUploads { fresh_for, received: Arc::default() }
    }

    /// Notes a picture received at `now`. Called before its file appears in the folder.
    pub fn record(&self, id: AssetId, now: Instant) {
        let mut received = self.received.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        received.retain(|(_, at)| now.saturating_duration_since(*at) < self.fresh_for);
        received.push((id, now));
    }

    /// True if the picture was received less than `fresh_for` before `now`.
    pub fn is_fresh(&self, id: &AssetId, now: Instant) -> bool {
        let received = self.received.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        received.iter().any(|(fresh, at)| fresh == id && now.saturating_duration_since(*at) < self.fresh_for)
    }
}

/// Removes stored pictures `keep` does not want kept (or, with `dry_run`, only counts them).
/// Pictures are only ever removed on request (ADR 0018). `keep` is asked after the folder was
/// listed, so an upload recorded as fresh before its file appeared is never missed.
pub fn remove_unused(
    data_dir: &Path,
    keep: impl Fn(&AssetId) -> bool,
    dry_run: bool,
) -> std::io::Result<sursum_protocol::PictureCleanup> {
    let mut cleanup = sursum_protocol::PictureCleanup { pictures: 0, bytes: 0 };
    for (id, path) in list(data_dir)? {
        if keep(&AssetId::from(id.as_str())) {
            continue;
        }
        let metadata = std::fs::metadata(&path)?;
        if !dry_run {
            std::fs::remove_file(&path)?;
        }
        cleanup.pictures += 1;
        cleanup.bytes += metadata.len();
    }
    Ok(cleanup)
}

/// True if a picture with this id is stored.
pub fn exists(data_dir: &Path, id: &AssetId) -> bool {
    locate(data_dir, id.as_str()).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::ImageDecoder as _;

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\nnot really a picture";

    #[test]
    fn pictures_are_stored_once_by_content_and_found_again() {
        let dir = tempfile::tempdir().unwrap();
        let id = store(dir.path(), PNG).unwrap();
        assert!(id.as_str().ends_with(".png") && id.as_str().len() == 64 + 4);
        assert_eq!(store(dir.path(), PNG).unwrap(), id, "same bytes, same id");
        let (path, mime) = locate(dir.path(), id.as_str()).unwrap();
        assert_eq!((std::fs::read(path).unwrap().as_slice(), mime), (PNG, "image/png"));
        assert!(exists(dir.path(), &id));
    }

    #[test]
    fn only_pictures_are_accepted_and_ids_cannot_escape() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(store(dir.path(), b"<svg/>"), Err(AssetError::UnsupportedType));
        assert_eq!(store(dir.path(), &vec![0xff; MAX_ASSET_BYTES + 1]), Err(AssetError::TooLarge));
        assert!(locate(dir.path(), "../sursum.db").is_none());
        assert!(locate(dir.path(), &format!("{}.png", "a".repeat(64))).is_none(), "not stored");
        assert!(locate(dir.path(), &format!("{}.exe", "a".repeat(64))).is_none());
        let another = b"\x89PNG\r\n\x1a\nanother";
        assert_eq!(write_within(dir.path(), &id_of(another).unwrap(), another, 10), Err(AssetError::Full));
        let webp = b"RIFF\x10\x00\x00\x00WEBPVP8 ";
        assert!(store(dir.path(), webp).unwrap().as_str().ends_with(".webp"));
        assert!(store(dir.path(), &[0xff, 0xd8, 0xff, 0xe0]).unwrap().as_str().ends_with(".jpg"));
    }

    #[test]
    fn a_picture_filed_under_another_id_is_neither_written_nor_recorded() {
        let dir = tempfile::tempdir().unwrap();
        let uploads = RecentUploads::new(FRESH_UPLOAD);
        let other = id_of(b"\x89PNG\r\n\x1a\nsomething else").unwrap();
        assert_eq!(receive_as(dir.path(), &other, PNG, &uploads), Err(AssetError::WrongId));
        assert!(!dir.path().join(FOLDER).exists(), "nothing written, not even the folder");
        assert!(!uploads.is_fresh(&other, Instant::now()), "a refused name is not fresh");
        let id = id_of(PNG).unwrap();
        receive_as(dir.path(), &id, PNG, &uploads).unwrap();
        assert_eq!(list(dir.path()).unwrap().len(), 1);
        assert!(exists(dir.path(), &id));
        assert!(uploads.is_fresh(&id, Instant::now()));
    }

    #[test]
    fn only_unused_pictures_are_removed() {
        let dir = tempfile::tempdir().unwrap();
        let used = store(dir.path(), PNG).unwrap();
        let unused = store(dir.path(), b"\x89PNG\r\n\x1a\nleft behind").unwrap();
        let keep = |id: &AssetId| *id == used;
        let counted = remove_unused(dir.path(), keep, true).unwrap();
        assert_eq!(counted, sursum_protocol::PictureCleanup { pictures: 1, bytes: 19 });
        assert!(exists(dir.path(), &unused), "a dry run removes nothing");
        let removed = remove_unused(dir.path(), keep, false).unwrap();
        assert_eq!(removed, counted);
        assert!(!exists(dir.path(), &unused));
        assert!(exists(dir.path(), &used));
    }

    /// Freshness is measured by the monotonic clock from the moment of the upload, whatever the
    /// file's date says (ADR 0030).
    #[test]
    fn uploads_are_fresh_for_a_while_by_the_monotonic_clock() {
        let uploads = RecentUploads::new(FRESH_UPLOAD);
        let start = Instant::now();
        let dir = tempfile::tempdir().unwrap();
        let id = receive(dir.path(), &fixtures::png(2, 2, [0, 0, 0, 255]), &uploads).unwrap();
        assert!(uploads.is_fresh(&id, Instant::now()));
        assert!(uploads.is_fresh(&id, start + FRESH_UPLOAD - Duration::from_secs(1)));
        assert!(!uploads.is_fresh(&id, Instant::now() + FRESH_UPLOAD));
        // Uploaded again later: fresh again.
        uploads.record(id.clone(), start + FRESH_UPLOAD * 2);
        assert!(uploads.is_fresh(&id, start + FRESH_UPLOAD * 2));
        assert_eq!(uploads.received.lock().unwrap().len(), 1, "the old record is dropped");
    }

    #[test]
    fn leftovers_of_interrupted_uploads_go_whatever_their_date() {
        let dir = tempfile::tempdir().unwrap();
        let kept = store(dir.path(), PNG).unwrap();
        let leftover = dir.path().join(FOLDER).join(".interrupted.part");
        std::fs::write(&leftover, b"half a picture").unwrap();
        let later = std::time::SystemTime::now() + Duration::from_secs(86_400);
        std::fs::File::options().write(true).open(&leftover).unwrap().set_modified(later).unwrap();
        remove_leftovers(dir.path());
        assert!(!leftover.exists());
        assert!(exists(dir.path(), &kept));
    }

    /// The stored picture of an upload, decoded.
    fn stored(dir: &Path, id: &AssetId) -> image::DynamicImage {
        let (path, _) = locate(dir, id.as_str()).unwrap();
        image::load_from_memory(&std::fs::read(path).unwrap()).unwrap()
    }

    /// A decoder of the stored picture of an upload, to read its metadata.
    fn stored_decoder(dir: &Path, id: &AssetId) -> impl image::ImageDecoder {
        let (path, _) = locate(dir, id.as_str()).unwrap();
        let reader = image::ImageReader::new(std::io::Cursor::new(std::fs::read(path).unwrap()));
        reader.with_guessed_format().unwrap().into_decoder().unwrap()
    }

    #[test]
    fn a_picture_larger_than_the_stage_is_fitted_with_its_aspect() {
        let dir = tempfile::tempdir().unwrap();
        let uploads = RecentUploads::new(FRESH_UPLOAD);
        // Transparent on the left, opaque red on the right: stays PNG, transparency kept.
        let mut poster = image::RgbaImage::from_pixel(3000, 1000, image::Rgba([255, 0, 0, 255]));
        for (x, _, pixel) in poster.enumerate_pixels_mut() {
            if x < 1500 {
                *pixel = image::Rgba([0, 0, 0, 0]);
            }
        }
        let id = receive(dir.path(), &fixtures::encode_png(&poster), &uploads).unwrap();
        assert!(id.as_str().ends_with(".png"));
        let png = stored(dir.path(), &id).into_rgba8();
        assert_eq!(png.dimensions(), (1920, 640));
        assert_eq!(png.get_pixel(10, 320).0[3], 0, "transparent stays transparent");
        assert_eq!(png.get_pixel(1900, 320).0, [255, 0, 0, 255]);
        assert_eq!(png.get_pixel(962, 320).0, [255, 0, 0, 255], "no dark fringe at the edge");
        assert!(uploads.is_fresh(&id, Instant::now()), "the stored picture's id is the fresh one");

        let photo = fixtures::jpeg(1000, 2000, [30, 120, 200], None);
        let id = receive(dir.path(), &photo, &uploads).unwrap();
        assert!(id.as_str().ends_with(".jpg"));
        assert_eq!(stored(dir.path(), &id).into_rgb8().dimensions(), (540, 1080));

        let opaque = fixtures::webp(image::RgbImage::from_pixel(2400, 1350, image::Rgb([0, 200, 0])));
        let id = receive(dir.path(), &opaque, &uploads).unwrap();
        assert!(id.as_str().ends_with(".jpg"), "an opaque WebP becomes a JPEG: {id}");
        assert_eq!(stored(dir.path(), &id).into_rgb8().dimensions(), (1920, 1080));

        let clear = fixtures::webp(image::RgbaImage::from_pixel(2400, 600, image::Rgba([0, 200, 0, 100])));
        let id = receive(dir.path(), &clear, &uploads).unwrap();
        assert!(id.as_str().ends_with(".png"), "a WebP with transparency becomes a PNG: {id}");
        let png = stored(dir.path(), &id).into_rgba8();
        assert_eq!(png.dimensions(), (1920, 480));
        let [red, green, blue, alpha] = png.get_pixel(960, 240).0;
        assert_eq!((red, blue, alpha), (0, 0, 100));
        assert!(green.abs_diff(200) <= 1, "premultiplied and back, within rounding: {green}");
    }

    #[test]
    fn a_picture_that_fits_and_stands_upright_keeps_its_bytes_and_id() {
        let dir = tempfile::tempdir().unwrap();
        let uploads = RecentUploads::new(FRESH_UPLOAD);
        for picture in [
            fixtures::jpeg(1920, 1080, [10, 20, 30], None),
            fixtures::png(640, 480, [1, 2, 3, 128]),
            fixtures::webp(image::RgbaImage::from_pixel(300, 200, image::Rgba([9, 9, 9, 255]))),
            fixtures::jpeg(800, 600, [10, 20, 30], Some(1)),
        ] {
            let id = receive(dir.path(), &picture, &uploads).unwrap();
            assert_eq!(id, id_of(&picture).unwrap());
            let (path, _) = locate(dir.path(), id.as_str()).unwrap();
            assert_eq!(std::fs::read(path).unwrap(), picture);
        }
    }

    /// Phones store photos sideways with an EXIF orientation; browsers turn them, the screen does
    /// not, so the server stores them upright. Also a small one.
    #[test]
    fn a_picture_is_turned_upright_by_its_exif_orientation() {
        let dir = tempfile::tempdir().unwrap();
        let uploads = RecentUploads::new(FRESH_UPLOAD);
        // Red on the left, blue on the right, to be turned a quarter clockwise (orientation 6):
        // upright it is red on top and blue below.
        let sideways = image::RgbImage::from_fn(64, 32, |x, _| {
            if x < 32 { image::Rgb([255, 0, 0]) } else { image::Rgb([0, 0, 255]) }
        });
        let small = fixtures::encode_jpeg(&sideways, Some(6));
        let id = receive(dir.path(), &small, &uploads).unwrap();
        assert_ne!(id, id_of(&small).unwrap(), "re-encoded");
        let upright = stored(dir.path(), &id).into_rgb8();
        assert_eq!(upright.dimensions(), (32, 64));
        let [red, _, blue] = upright.get_pixel(16, 8).0;
        assert!(red > 200 && blue < 50, "red on top: {:?}", upright.get_pixel(16, 8));
        let [red, _, blue] = upright.get_pixel(16, 56).0;
        assert!(red < 50 && blue > 200, "blue below: {:?}", upright.get_pixel(16, 56));

        // The pixels are turned, so the tag is gone: a viewer that honours it must not turn
        // them again.
        let mut decoder = stored_decoder(dir.path(), &id);
        assert_eq!(decoder.exif_metadata().unwrap(), None);
        assert_eq!(decoder.orientation().unwrap(), image::metadata::Orientation::NoTransforms);

        // A WebP's orientation too (its metadata is read within the file's own length).
        let small = fixtures::encode(sideways, image::ImageFormat::WebP, None, Some(6));
        let id = receive(dir.path(), &small, &uploads).unwrap();
        let upright = stored(dir.path(), &id).into_rgb8();
        assert_eq!(upright.dimensions(), (32, 64));
        assert!(upright.get_pixel(16, 8).0[0] > 200, "red on top: {:?}", upright.get_pixel(16, 8));
        let mut decoder = stored_decoder(dir.path(), &id);
        assert_eq!(decoder.exif_metadata().unwrap(), None);
        assert_eq!(decoder.orientation().unwrap(), image::metadata::Orientation::NoTransforms);

        // A large sideways photo: fitted to the stage as it stands upright.
        let photo = fixtures::jpeg(4000, 3000, [200, 200, 200], Some(6));
        let id = receive(dir.path(), &photo, &uploads).unwrap();
        assert_eq!(stored(dir.path(), &id).into_rgb8().dimensions(), (810, 1080));
    }

    /// A colour profile goes with the fitted picture when it describes its pixels and is of a sane
    /// size; otherwise it is left out, and the picture is still stored.
    #[test]
    fn a_colour_profile_travels_with_the_fitted_picture_if_it_fits() {
        use image::ImageFormat::{Jpeg, Png, WebP};
        let dir = tempfile::tempdir().unwrap();
        let uploads = RecentUploads::new(FRESH_UPLOAD);
        let photo = || image::RgbImage::from_pixel(2500, 1500, image::Rgb([90, 60, 30]));
        let rgb = fixtures::icc_profile(b"RGB ", 3000);
        let grey = fixtures::icc_profile(b"GRAY", 600);
        let cases = [
            (fixtures::encode(photo(), Jpeg, Some(rgb.clone()), None), Some(&rgb)),
            (fixtures::encode(photo(), WebP, Some(rgb.clone()), None), Some(&rgb)),
            // A 16-bit grey PNG stays grey (8-bit), so its grey profile still fits.
            (
                fixtures::encode(image::DynamicImage::new_luma16(3000, 1000), Png, Some(grey.clone()), None),
                Some(&grey),
            ),
            (fixtures::encode(photo(), Jpeg, Some(grey.clone()), None), None),
            (fixtures::encode(photo(), Jpeg, Some(fixtures::icc_profile(b"RGB ", 100)), None), None),
            (
                fixtures::encode(photo(), Jpeg, Some(fixtures::icc_profile(b"RGB ", 1024 * 1024 + 1)), None),
                None,
            ),
        ];
        for (number, (upload, kept)) in cases.into_iter().enumerate() {
            let id =
                receive(dir.path(), &upload, &uploads).unwrap_or_else(|error| panic!("{number}: {error}"));
            let mut decoder = stored_decoder(dir.path(), &id);
            assert!(decoder.dimensions().0 <= 1920 && decoder.dimensions().1 <= 1080, "{number}: fitted");
            assert_eq!(decoder.icc_profile().unwrap().as_ref(), kept, "case {number}");
        }
    }

    /// The header alone refuses these, before a pixel is decoded or a buffer allocated: too many
    /// pixels, a side too long, or more memory than fitting may take.
    #[test]
    fn a_picture_too_large_by_its_header_is_refused_before_it_is_decoded() {
        let dir = tempfile::tempdir().unwrap();
        let uploads = RecentUploads::new(FRESH_UPLOAD);
        // 64 million pixels in a row would take a gigabyte to scale, a few in a column too.
        for (width, height) in [(64_000_000, 1), (MAX_SIDE + 1, 1), (1, MAX_SIDE + 1), (MAX_SIDE, 3968)] {
            let claim = fixtures::png_claiming(width, height);
            assert_eq!(
                receive(dir.path(), &claim, &uploads),
                Err(AssetError::TooManyPixels),
                "{width}×{height}"
            );
        }
        // Within the limits the header passes; its (missing) pixels then do not.
        let claim = fixtures::png_claiming(MAX_SIDE, 3967);
        assert_eq!(receive(dir.path(), &claim, &uploads), Err(AssetError::UnsupportedType));

        // An animated WebP of 36 Mpx: within the pixel limit, but its canvas and frame buffers
        // would take more memory than fitting may.
        let frame = image::RgbaImage::from_pixel(64, 32, image::Rgba([0, 0, 255, 255]));
        let animation = fixtures::animated_webp(&frame, (6000, 6000));
        assert_eq!(receive(dir.path(), &animation, &uploads), Err(AssetError::TooManyPixels));
        assert!(list(dir.path()).unwrap().is_empty());
    }

    #[test]
    fn a_picture_as_thin_as_allowed_is_fitted_to_a_line() {
        let dir = tempfile::tempdir().unwrap();
        let uploads = RecentUploads::new(FRESH_UPLOAD);
        let line = fixtures::png(MAX_SIDE, 2, [10, 200, 30, 255]);
        let id = receive(dir.path(), &line, &uploads).unwrap();
        assert_eq!(stored(dir.path(), &id).into_rgba8().dimensions(), (1920, 1));
    }

    /// The screen draws an animation's first frame; the remote's preview shows the stored picture,
    /// so it is stored as that frame, however small.
    #[test]
    fn of_an_animated_webp_the_first_frame_is_stored() {
        let dir = tempfile::tempdir().unwrap();
        let uploads = RecentUploads::new(FRESH_UPLOAD);
        let frame =
            image::RgbaImage::from_fn(64, 32, |x, _| image::Rgba([u8::try_from(x * 4).unwrap(), 0, 0, 255]));
        let animation = fixtures::animated_webp(&frame, (64, 32));
        let id = receive(dir.path(), &animation, &uploads).unwrap();
        assert!(id.as_str().ends_with(".png"), "{id}");
        assert_eq!(stored(dir.path(), &id).into_rgba8(), frame);
    }

    #[test]
    fn the_same_upload_twice_gets_the_same_id() {
        let photo = fixtures::jpeg(2500, 1500, [120, 60, 30], Some(3));
        let (first, second) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let uploads = RecentUploads::new(FRESH_UPLOAD);
        let id = receive(first.path(), &photo, &uploads).unwrap();
        assert_eq!(receive(second.path(), &photo, &uploads).unwrap(), id);
        assert_eq!(receive(first.path(), &photo, &uploads).unwrap(), id);
        assert_eq!(list(first.path()).unwrap().len(), 1);
    }

    /// Pictures from a `.sursum` file or a backup are filed under the id of their bytes: stored as
    /// they are, however large.
    #[test]
    fn a_picture_filed_under_its_id_is_stored_byte_for_byte() {
        let dir = tempfile::tempdir().unwrap();
        let uploads = RecentUploads::new(FRESH_UPLOAD);
        let photo = fixtures::jpeg(3000, 2000, [1, 2, 3], Some(6));
        let id = id_of(&photo).unwrap();
        receive_as(dir.path(), &id, &photo, &uploads).unwrap();
        let (path, _) = locate(dir.path(), id.as_str()).unwrap();
        assert_eq!(std::fs::read(path).unwrap(), photo);
    }

    #[test]
    fn a_picture_with_too_many_pixels_or_no_picture_at_all_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let uploads = RecentUploads::new(FRESH_UPLOAD);
        // A few hundred bytes whose header claims 30000×30000 pixels (2.7 GB decoded).
        let mut bomb = fixtures::jpeg(16, 16, [0, 0, 0], None);
        let sof = bomb.windows(2).position(|marker| marker == [0xff, 0xc0]).unwrap();
        bomb[sof + 5..sof + 9].copy_from_slice(&[0x75, 0x30, 0x75, 0x30]);
        assert_eq!(receive(dir.path(), &bomb, &uploads), Err(AssetError::TooManyPixels));
        assert_eq!(receive(dir.path(), PNG, &uploads), Err(AssetError::UnsupportedType));
        assert!(list(dir.path()).unwrap().is_empty());
        assert!(uploads.received.lock().unwrap().is_empty(), "nothing recorded as fresh");
    }
}

/// Synthetic pictures for the tests (fixtures rule: generated, nothing real).
#[cfg(test)]
mod fixtures {
    use image::{DynamicImage, ImageEncoder, ImageFormat};

    /// The picture in this format (WebP: lossless, the only kind the `image` crate writes), with
    /// a colour profile and an EXIF orientation (1–8) if given.
    pub fn encode(
        picture: impl Into<DynamicImage>,
        format: ImageFormat,
        icc_profile: Option<Vec<u8>>,
        orientation: Option<u16>,
    ) -> Vec<u8> {
        fn write(
            picture: &DynamicImage,
            mut encoder: impl ImageEncoder,
            icc: Option<Vec<u8>>,
            exif: Option<Vec<u8>>,
        ) {
            if let Some(icc) = icc {
                encoder.set_icc_profile(icc).unwrap();
            }
            if let Some(exif) = exif {
                encoder.set_exif_metadata(exif).unwrap();
            }
            picture.write_with_encoder(encoder).unwrap();
        }
        let picture = picture.into();
        let exif = orientation.map(exif);
        let mut bytes = Vec::new();
        match format {
            ImageFormat::Png => {
                write(&picture, image::codecs::png::PngEncoder::new(&mut bytes), icc_profile, exif);
            }
            ImageFormat::Jpeg => {
                let encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 95);
                write(&picture, encoder, icc_profile, exif);
            }
            ImageFormat::WebP => {
                let encoder = image::codecs::webp::WebPEncoder::new_lossless(&mut bytes);
                write(&picture, encoder, icc_profile, exif);
            }
            format => unreachable!("{format:?}"),
        }
        bytes
    }

    /// EXIF holding only an orientation: a big-endian TIFF header and one IFD entry, 0x0112
    /// (Orientation), SHORT, 1 value.
    fn exif(orientation: u16) -> Vec<u8> {
        let mut exif = b"MM\0\x2a\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01".to_vec();
        exif.extend_from_slice(&orientation.to_be_bytes());
        exif.extend_from_slice(&[0, 0, 0, 0, 0, 0]);
        exif
    }

    /// A synthetic colour profile of `len` bytes for this colour space ("RGB ", "GRAY"): only its
    /// header's colour space field is filled in, which is all the server reads.
    pub fn icc_profile(space: &[u8; 4], len: usize) -> Vec<u8> {
        let mut profile: Vec<u8> = (0..len).map(|at| (at % 251) as u8).collect();
        profile[16..20].copy_from_slice(space);
        profile
    }

    pub fn encode_png(picture: &image::RgbaImage) -> Vec<u8> {
        encode(picture.clone(), ImageFormat::Png, None, None)
    }

    pub fn png(width: u32, height: u32, rgba: [u8; 4]) -> Vec<u8> {
        encode_png(&image::RgbaImage::from_pixel(width, height, image::Rgba(rgba)))
    }

    /// A JPEG, with an EXIF orientation tag (1–8) if given.
    pub fn encode_jpeg(picture: &image::RgbImage, orientation: Option<u16>) -> Vec<u8> {
        encode(picture.clone(), ImageFormat::Jpeg, None, orientation)
    }

    pub fn jpeg(width: u32, height: u32, rgb: [u8; 3], orientation: Option<u16>) -> Vec<u8> {
        encode_jpeg(&image::RgbImage::from_pixel(width, height, image::Rgb(rgb)), orientation)
    }

    /// A lossless WebP, with an alpha channel only if the picture has one.
    pub fn webp(picture: impl Into<DynamicImage>) -> Vec<u8> {
        encode(picture, ImageFormat::WebP, None, None)
    }

    /// A PNG chunk with its length and checksum.
    fn png_chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let mut crc = flate2::Crc::new();
        crc.update(kind);
        crc.update(data);
        let len = u32::try_from(data.len()).unwrap().to_be_bytes();
        [len.as_slice(), kind, data, &crc.sum().to_be_bytes()].concat()
    }

    /// A PNG whose header claims this size (8-bit RGB), with a few bytes of pixel data.
    pub fn png_claiming(width: u32, height: u32) -> Vec<u8> {
        let header = [width.to_be_bytes().as_slice(), &height.to_be_bytes(), &[8, 2, 0, 0, 0]].concat();
        let pixels = [0x78, 0x9c, 0x03, 0x00, 0x00, 0x00, 0x00, 0x01];
        let chunks = [png_chunk(b"IHDR", &header), png_chunk(b"IDAT", &pixels), png_chunk(b"IEND", &[])];
        [b"\x89PNG\r\n\x1a\n".as_slice(), &chunks.concat()].concat()
    }

    /// A RIFF chunk, padded to an even length.
    fn riff_chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let len = u32::try_from(data.len()).unwrap().to_le_bytes();
        let padding: &[u8] = if data.len() % 2 == 1 { &[0] } else { &[] };
        [kind.as_slice(), &len, data, padding].concat()
    }

    /// An animated WebP of one lossless frame, at the top left of a transparent canvas of `canvas`.
    pub fn animated_webp(frame: &image::RgbaImage, canvas: (u32, u32)) -> Vec<u8> {
        let still = webp(frame.clone());
        assert_eq!(&still[12..16], b"VP8L", "a simple lossless WebP");
        let three = |value: u32| value.to_le_bytes()[..3].to_vec();
        // Position, size, 100 ms, no blending, then the frame's own bitstream chunk.
        let position = [three(0), three(0), three(frame.width() - 1), three(frame.height() - 1)];
        let anmf = [position.concat(), three(100), vec![0b10], still[12..].to_vec()].concat();
        // Alpha and animation; the canvas size.
        let vp8x = [vec![0x10 | 0x02, 0, 0, 0], three(canvas.0 - 1), three(canvas.1 - 1)].concat();
        let chunks = [riff_chunk(b"VP8X", &vp8x), riff_chunk(b"ANIM", &[0; 6]), riff_chunk(b"ANMF", &anmf)];
        let body = [b"WEBP".as_slice(), &chunks.concat()].concat();
        [b"RIFF".as_slice(), &u32::try_from(body.len()).unwrap().to_le_bytes(), &body].concat()
    }
}
