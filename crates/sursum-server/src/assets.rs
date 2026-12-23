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

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\nnot really a picture";

    /// A black picture that can be decoded.
    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::GrayImage::new(width, height).write_to(&mut bytes, image::ImageFormat::Png).unwrap();
        bytes.into_inner()
    }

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
        let id = receive(dir.path(), &png(2, 2), &uploads).unwrap();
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

    /// The stored picture of a large upload is another one than the upload, under its own id.
    #[test]
    fn a_large_upload_is_stored_fitted_under_the_id_of_the_stored_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let uploads = RecentUploads::new(FRESH_UPLOAD);
        let photo = png(3000, 2000);
        let id = receive(dir.path(), &photo, &uploads).unwrap();
        let (path, _) = locate(dir.path(), id.as_str()).unwrap();
        let stored = std::fs::read(path).unwrap();
        assert_eq!(image::load_from_memory(&stored).unwrap().width(), 1620);
        assert_eq!(id_of(&stored).unwrap(), id);
        assert!(uploads.is_fresh(&id, Instant::now()), "the stored picture's id is the fresh one");
        assert_eq!(receive(dir.path(), &photo, &uploads).unwrap(), id, "same upload, same id");
    }

    /// Pictures from a `.sursum` file or a backup are filed under the id of their bytes: stored as
    /// they are, however large.
    #[test]
    fn a_picture_filed_under_its_id_is_stored_byte_for_byte() {
        let dir = tempfile::tempdir().unwrap();
        let uploads = RecentUploads::new(FRESH_UPLOAD);
        let photo = png(3000, 2000);
        let id = id_of(&photo).unwrap();
        receive_as(dir.path(), &id, &photo, &uploads).unwrap();
        let (path, _) = locate(dir.path(), id.as_str()).unwrap();
        assert_eq!(std::fs::read(path).unwrap(), photo);
    }

    #[test]
    fn a_refused_upload_leaves_nothing_behind() {
        let dir = tempfile::tempdir().unwrap();
        let uploads = RecentUploads::new(FRESH_UPLOAD);
        assert_eq!(receive(dir.path(), PNG, &uploads), Err(AssetError::UnsupportedType));
        assert!(list(dir.path()).unwrap().is_empty());
        assert!(uploads.received.lock().unwrap().is_empty(), "nothing recorded as fresh");
    }
}
