// SPDX-License-Identifier: GPL-3.0-or-later
//! Rebuilds the server when the remote it embeds (`src/http/embedded.rs`) is built for the first time:
//! a folder that was missing at the last build is nothing rustc tracks.

use std::path::Path;

fn main() {
    let dist = Path::new("../../apps/remote/dist");
    // Cargo reruns this at every build while a watched path is missing; the parent is there.
    let watched = if dist.exists() { dist } else { Path::new("../../apps/remote") };
    println!("cargo::rerun-if-changed={}", watched.display());
}
