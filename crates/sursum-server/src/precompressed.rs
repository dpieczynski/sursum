// SPDX-License-Identifier: GPL-3.0-or-later
//! Brotli and gzip copies of the embedded web apps, made once at build time (`build.rs`), and the
//! choice between them by a request's `Accept-Encoding`. A cheap tablet loads the remote on every
//! cold start; the copies cut the transfer several times, and the server never spends CPU on
//! compressing.
//!
//! Gzip is the one that matters: over plain HTTP, WebKit (the screen, the Linux program) and
//! Chromium on a LAN address (the Android WebView) do not ask for brotli; Chromium does on
//! loopback (WebView2 in the Windows program). Checked 2026-12-02 with the e2e browsers.
//!
//! A copy is named by the SHA-256 of the file it was made from, so it can only answer for exactly
//! that content (see `build.rs`).

use std::borrow::Cow;

use rust_embed::Embed;

/// The copies of the screen's and the remote's files: `<sha256 hex>.br` and `<sha256 hex>.gz`.
#[derive(Embed)]
#[folder = "$OUT_DIR/precompressed"]
pub struct AppCopies;

/// A content coding the copies come in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Encoding {
    Brotli,
    Gzip,
}

impl Encoding {
    /// Brotli first: it is the smaller of the two for every file here.
    const PREFERENCE: [Encoding; 2] = [Encoding::Brotli, Encoding::Gzip];

    /// The value of `Content-Encoding` for this coding.
    pub fn token(self) -> &'static str {
        match self {
            Encoding::Brotli => "br",
            Encoding::Gzip => "gzip",
        }
    }

    fn extension(self) -> &'static str {
        match self {
            Encoding::Brotli => "br",
            Encoding::Gzip => "gz",
        }
    }
}

/// What an `Accept-Encoding` value allows.
#[derive(Debug, PartialEq)]
pub struct Acceptable {
    /// The codings to try, best first.
    pub codings: Vec<Encoding>,
    /// Whether the file may go out as it is (RFC 9110 §12.5.3: unless `identity;q=0`, or `*;q=0`
    /// without an entry for `identity`).
    pub as_it_is: bool,
}

/// Reads an `Accept-Encoding` value. The codings come in the order to try them: by the weight
/// the client gave (`q`), brotli before gzip when the weights are equal. `q=0` refuses a coding,
/// `*` stands for those not named, and a weight that is not a number from 0 to 1 counts as a
/// refusal (RFC 9110 §12.4.2). A coding the client weighs below `identity` (the file as it is;
/// `*` when `identity` is not named) is left out, because the client prefers the file then;
/// on equal weights compression wins. An empty value (or no header) allows no coding, only the
/// file as it is. Several header lines are one list joined by commas (RFC 9110 §5.3).
pub fn acceptable(accept_encoding: &str) -> Acceptable {
    let mut named: [Option<f32>; 2] = [None; 2];
    let mut identity = None;
    let mut others = None;
    for item in accept_encoding.split(',') {
        let mut parts = item.split(';');
        let coding = parts.next().unwrap_or_default().trim().to_ascii_lowercase();
        let weight = parts
            .find_map(|parameter| {
                let (name, value) = parameter.split_once('=')?;
                name.trim().eq_ignore_ascii_case("q").then(|| qvalue(value))
            })
            .unwrap_or(1.0);
        match coding.as_str() {
            "br" => named[0] = Some(weight),
            // RFC 9110 §8.4.1.3: "x-gzip" is the same coding.
            "gzip" | "x-gzip" => named[1] = Some(weight),
            "identity" => identity = Some(weight),
            "*" => others = Some(weight),
            _ => {}
        }
    }
    let as_it_is = identity.or(others);
    let mut weighted: Vec<(Encoding, f32)> = Encoding::PREFERENCE
        .into_iter()
        .zip(named)
        .filter_map(|(encoding, weight)| {
            let weight = weight.or(others)?;
            let preferred = weight > 0.0 && as_it_is.is_none_or(|as_it_is| weight >= as_it_is);
            preferred.then_some((encoding, weight))
        })
        .collect();
    // Stable: equal weights keep the server's preference.
    weighted.sort_by(|a, b| b.1.total_cmp(&a.1));
    Acceptable {
        codings: weighted.into_iter().map(|(encoding, _)| encoding).collect(),
        as_it_is: as_it_is.is_none_or(|weight| weight > 0.0),
    }
}

/// A weight as RFC 9110 §12.4.2 allows it (0 to 1); anything else is 0, a refusal.
fn qvalue(value: &str) -> f32 {
    value.trim().parse::<f32>().ok().filter(|weight| (0.0..=1.0).contains(weight)).unwrap_or(0.0)
}

/// What to send for one embedded file.
pub struct Chosen {
    /// The file, or the copy the request accepts.
    pub body: Cow<'static, [u8]>,
    /// The coding of `body`; `None` for the file as it is.
    pub encoding: Option<Encoding>,
    /// Whether the file has copies at all, i.e. whether the answer depends on `Accept-Encoding`
    /// (and caches must keep the variants apart with `Vary`).
    pub varies: bool,
}

/// Picks for a file (`original`, whose SHA-256 is `sha256`) the copy from `C` that
/// `accept_encoding` allows, or the file itself; `None` when the request allows neither (the
/// caller answers 406 Not Acceptable, RFC 9110 §12.4.1).
pub fn choose<C: Embed>(
    sha256: &[u8; 32],
    original: Cow<'static, [u8]>,
    accept_encoding: &str,
) -> Option<Chosen> {
    let name = hex(sha256);
    let copy = |encoding: Encoding| C::get(&format!("{name}.{}", encoding.extension()));
    let varies = Encoding::PREFERENCE.into_iter().any(|encoding| copy(encoding).is_some());
    let acceptable = acceptable(accept_encoding);
    if varies {
        for encoding in acceptable.codings {
            if let Some(file) = copy(encoding) {
                return Some(Chosen { body: file.data, encoding: Some(encoding), varies });
            }
        }
    }
    acceptable.as_it_is.then_some(Chosen { body: original, encoding: None, varies })
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use Encoding::{Brotli, Gzip};

    fn codings(accept_encoding: &str) -> Vec<Encoding> {
        acceptable(accept_encoding).codings
    }

    fn as_it_is(accept_encoding: &str) -> bool {
        acceptable(accept_encoding).as_it_is
    }

    #[test]
    fn the_file_as_it_is_is_refused_only_by_identity_or_the_wildcard_at_zero() {
        for allowed in ["", "gzip", "identity", "identity;q=0.1", "*;q=0, identity", "br;q=0, gzip;q=0"] {
            assert!(as_it_is(allowed), "{allowed:?} allows the file as it is");
        }
        for refused in ["identity;q=0", "*;q=0", "gzip, identity;q=0", "identity;q=0, *;q=0", "identity;q=2"]
        {
            assert!(!as_it_is(refused), "{refused:?} refuses the file as it is");
        }
    }

    #[test]
    fn brotli_comes_first_when_both_are_accepted() {
        assert_eq!(codings("gzip, deflate, br"), [Brotli, Gzip]);
        assert_eq!(codings("br;q=1.0, gzip;q=1.0"), [Brotli, Gzip]);
    }

    #[test]
    fn what_plain_http_browsers_send_gets_gzip() {
        assert_eq!(codings("gzip, deflate"), [Gzip]);
        assert_eq!(codings("x-gzip"), [Gzip]);
        assert_eq!(codings("GZIP"), [Gzip]);
    }

    #[test]
    fn the_clients_weights_decide() {
        assert_eq!(codings("br;q=0.5, gzip;q=0.8"), [Gzip, Brotli]);
        assert_eq!(codings("br ; q = 0.9 , gzip"), [Gzip, Brotli]);
    }

    #[test]
    fn a_refused_coding_is_never_chosen() {
        assert_eq!(codings("br;q=0, gzip"), [Gzip]);
        assert_eq!(codings("gzip;q=0.000"), []);
        assert_eq!(codings("br;q=oops, gzip"), [Gzip]);
        assert_eq!(codings("*;q=0"), []);
    }

    #[test]
    fn the_wildcard_stands_for_codings_not_named() {
        assert_eq!(codings("*"), [Brotli, Gzip]);
        assert_eq!(codings("gzip;q=0, *"), [Brotli]);
        // `*` also weighs the file as it is: brotli below it is left out.
        assert_eq!(codings("br;q=0.2, *;q=0.5"), [Gzip]);
    }

    #[test]
    fn weights_outside_zero_to_one_are_refusals() {
        assert_eq!(codings("br;q=inf, gzip"), [Gzip]);
        assert_eq!(codings("br;q=2.0, gzip;q=0.5"), [Gzip]);
        assert_eq!(codings("br;q=-1, gzip"), [Gzip]);
        assert_eq!(codings("br;q=NaN, gzip"), [Gzip]);
        assert_eq!(codings("br;q=1.000, gzip;q=0.001"), [Brotli, Gzip]);
    }

    #[test]
    fn a_client_preferring_the_file_as_it_is_gets_it() {
        assert_eq!(codings("identity;q=1.0, gzip;q=0.5"), []);
        assert_eq!(codings("identity;q=0.5, br;q=0.4, gzip;q=0.8"), [Gzip]);
        // Equal weights: the server prefers compression.
        assert_eq!(codings("identity, gzip"), [Gzip]);
        // Refusing the file as it is leaves the codings as they were.
        assert_eq!(codings("identity;q=0, br;q=0.1"), [Brotli]);
    }

    #[test]
    fn no_header_or_other_codings_send_the_file_as_it_is() {
        assert_eq!(codings(""), []);
        assert_eq!(codings("identity"), []);
        assert_eq!(codings("identity, deflate"), []);
        assert_eq!(codings("deflate, zstd"), []);
        assert_eq!(codings(" , ;q=1"), []);
    }
}
