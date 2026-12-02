// SPDX-License-Identifier: GPL-3.0-or-later
//! The font slide text is drawn with, read from the very files the browsers get (ADR 0031), so
//! the server's text fitting measures what the screen and the previews draw.

use sursum_core::fit::{Typeface, TypefaceError};

/// Lato Bold's latin subset (`assets/fonts/`, `unicode-range` U+0000-00FF and a few more in
/// `sursum-slide`'s `slide.css`).
const LATIN: &[u8] = include_bytes!("../../../assets/fonts/lato-latin-700-normal.woff2");
/// Lato Bold's latin-ext subset with the Polish letters.
const LATIN_EXT: &[u8] = include_bytes!("../../../assets/fonts/lato-latin-ext-700-normal.woff2");

/// Why the bundled font could not be read.
#[derive(Debug, thiserror::Error)]
pub enum FontError {
    #[error("the bundled WOFF2 file could not be unpacked: {0}")]
    Woff2(wuff::WuffErr),
    #[error(transparent)]
    Typeface(#[from] TypefaceError),
}

/// Reads the bundled slide font, once at startup (the state actor keeps it). The files are part
/// of the binary, so this fails only for a build with broken font files, which a unit test
/// catches.
pub fn load() -> Result<Typeface, FontError> {
    let unpack = |bytes: &[u8]| wuff::decompress_woff2(bytes).map_err(FontError::Woff2);
    // The latin-ext file also has a space, a no-break space, NUL and CR, outside its
    // `unicode-range`: a browser takes those from the latin file, so it is listed first.
    Ok(Typeface::new([unpack(LATIN)?, unpack(LATIN_EXT)?])?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bundled_font_reads_and_covers_polish() {
        let typeface = load().expect("the bundled font");
        // Every Polish letter comes from the font: none is counted as a missing glyph (one em).
        for letter in "ąćęłńóśźżĄĆĘŁŃÓŚŹŻ".chars() {
            let width = typeface.width_em(&letter.to_string());
            assert!(width > 0.2 && width < 0.9, "{letter}: {width}");
        }
    }
}
