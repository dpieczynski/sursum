// SPDX-License-Identifier: GPL-3.0-or-later
//! Precompresses the embedded web apps with brotli and gzip, so the server can send a cheap
//! tablet the smaller copy without compressing anything while it runs (`src/precompressed.rs`).
//!
//! Each copy is named by the SHA-256 of the file it was made from (`<hex>.br`, `<hex>.gz`), so a
//! copy can only ever answer for exactly that content: a debug server reads the apps from disk
//! while it runs and may meet a newer `trunk build` than the one compressed here; it then finds
//! no copy and sends the file as it is. Files both apps share (`slide.css`, the font licence)
//! are stored once.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

/// The apps' build output, as `src/http.rs` embeds it.
const APPS: [&str; 2] = ["../../apps/screen/dist", "../../apps/remote/dist"];

/// A few files for the server's own tests (`tests/web`), compressed apart from the apps so the
/// shipped program does not carry them.
const TEST_FILES: &str = "tests/web";

/// Text formats worth compressing. Pictures and WOFF2 fonts are compressed already.
const COMPRESSIBLE: [&str; 7] = ["wasm", "js", "css", "html", "svg", "json", "txt"];

/// Brotli at its best: it runs once per build, the copy is sent to every tablet.
const BROTLI_QUALITY: u32 = 11;
/// A 4 MiB window (2^22), larger than any file here; every browser decodes it.
const BROTLI_WINDOW_BITS: u32 = 22;

fn main() {
    let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("cargo sets OUT_DIR"));
    precompress(&APPS, &out.join("precompressed"));
    precompress(&[TEST_FILES], &out.join("precompressed-test"));
}

/// Writes the compressed copies of every compressible file under `sources` into `target`,
/// replacing whatever an earlier build left there. Each copy is made on its own thread: brotli
/// at its best is slow, and the remote's WebAssembly alone takes several seconds.
fn precompress(sources: &[&str], target: &Path) {
    if target.exists() {
        std::fs::remove_dir_all(target).expect("remove old compressed copies");
    }
    std::fs::create_dir_all(target).expect("create the directory for compressed copies");
    let mut files = Vec::new();
    for source in sources {
        let source = Path::new(source);
        // A missing directory (the apps not built yet) is watched through its parent, so the
        // first `trunk build` reruns this script.
        let watched = if source.exists() { source } else { source.parent().unwrap_or(source) };
        println!("cargo::rerun-if-changed={}", watched.display());
        collect_files(source, &mut files);
    }
    files.retain(|file| {
        file.extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| COMPRESSIBLE.contains(&extension))
    });
    // By content: a file both apps carry is compressed once.
    let originals: BTreeMap<String, Vec<u8>> = files
        .iter()
        .map(|file| {
            let original = std::fs::read(file).expect("read a web app file");
            (hex_sha256(&original), original)
        })
        .collect();
    std::thread::scope(|scope| {
        for (name, original) in &originals {
            for (extension, compress) in [("br", brotli as fn(&[u8]) -> Vec<u8>), ("gz", gzip)] {
                let path = target.join(format!("{name}.{extension}"));
                scope.spawn(move || {
                    let copy = compress(original);
                    // A copy that is not smaller is useless: the file goes out as it is.
                    if copy.len() < original.len() {
                        std::fs::write(path, copy).expect("write a compressed copy");
                    }
                });
            }
        }
    });
}

fn collect_files(directory: &Path, files: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(directory) else { return };
    for entry in entries {
        let path = entry.expect("list a web app directory").path();
        if path.is_dir() {
            collect_files(&path, files);
        } else {
            files.push(path);
        }
    }
}

fn hex_sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().fold(String::new(), |mut hex, byte| {
        let _ = write!(hex, "{byte:02x}");
        hex
    })
}

fn brotli(original: &[u8]) -> Vec<u8> {
    let mut writer = brotli::CompressorWriter::new(Vec::new(), 64 * 1024, BROTLI_QUALITY, BROTLI_WINDOW_BITS);
    writer.write_all(original).expect("brotli into memory");
    writer.into_inner()
}

fn gzip(original: &[u8]) -> Vec<u8> {
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
    encoder.write_all(original).expect("gzip into memory");
    encoder.finish().expect("gzip into memory")
}
