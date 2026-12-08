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

pub use fit::MAX_PIXELS;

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
    #[error("the picture has more than {} megapixels", MAX_PIXELS / 1_000_000)]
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

        // A large sideways photo: fitted to the stage as it stands upright.
        let photo = fixtures::jpeg(4000, 3000, [200, 200, 200], Some(6));
        let id = receive(dir.path(), &photo, &uploads).unwrap();
        assert_eq!(stored(dir.path(), &id).into_rgb8().dimensions(), (810, 1080));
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
    use image::ImageEncoder as _;

    pub fn encode_png(picture: &image::RgbaImage) -> Vec<u8> {
        let mut bytes = Vec::new();
        image::codecs::png::PngEncoder::new(&mut bytes)
            .write_image(picture.as_raw(), picture.width(), picture.height(), image::ExtendedColorType::Rgba8)
            .unwrap();
        bytes
    }

    pub fn png(width: u32, height: u32, rgba: [u8; 4]) -> Vec<u8> {
        encode_png(&image::RgbaImage::from_pixel(width, height, image::Rgba(rgba)))
    }

    /// A JPEG, with an EXIF orientation tag (1–8) if given.
    pub fn encode_jpeg(picture: &image::RgbImage, orientation: Option<u16>) -> Vec<u8> {
        let mut bytes = Vec::new();
        let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 95);
        if let Some(orientation) = orientation {
            // A big-endian TIFF header and one IFD entry: 0x0112 (Orientation), SHORT, 1 value.
            let mut exif = b"MM\0\x2a\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01".to_vec();
            exif.extend_from_slice(&orientation.to_be_bytes());
            exif.extend_from_slice(&[0, 0, 0, 0, 0, 0]);
            encoder.set_exif_metadata(exif).unwrap();
        }
        encoder
            .write_image(picture.as_raw(), picture.width(), picture.height(), image::ExtendedColorType::Rgb8)
            .unwrap();
        bytes
    }

    pub fn jpeg(width: u32, height: u32, rgb: [u8; 3], orientation: Option<u16>) -> Vec<u8> {
        encode_jpeg(&image::RgbImage::from_pixel(width, height, image::Rgb(rgb)), orientation)
    }

    /// A lossless WebP (the only kind the `image` crate writes), with an alpha channel only if
    /// the picture has one.
    pub fn webp(picture: impl Into<image::DynamicImage>) -> Vec<u8> {
        let mut bytes = Vec::new();
        picture
            .into()
            .write_with_encoder(image::codecs::webp::WebPEncoder::new_lossless(&mut bytes))
            .unwrap();
        bytes
    }
}
