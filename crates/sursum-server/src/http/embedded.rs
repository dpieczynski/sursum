// SPDX-License-Identifier: GPL-3.0-or-later
//! The remote app embedded in the server.

use axum::extract::Path;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use rust_embed::Embed;

/// The remote app as built by Trunk (`apps/remote/dist`).
#[derive(Embed)]
#[folder = "../../apps/remote/dist"]
#[allow_missing = true]
struct RemoteAssets;

pub(super) async fn remote_index() -> Response {
    serve::<RemoteAssets>("index.html").unwrap_or_else(|| {
        (StatusCode::SERVICE_UNAVAILABLE, "The remote app is not built. Run `just build`.").into_response()
    })
}

pub(super) async fn remote_asset(Path(path): Path<String>) -> Response {
    serve::<RemoteAssets>(&path).unwrap_or_else(|| StatusCode::NOT_FOUND.into_response())
}

/// Serves an embedded file of the remote. `index.html` is never cached (it names the hashed
/// assets); the hashed assets Trunk produces are cached for a long time.
fn serve<A: Embed>(path: &str) -> Option<Response> {
    let file = A::get(path)?;
    let mime = mime_guess::from_path(path).first_or_octet_stream();
    let cache = if path == "index.html" { "no-cache" } else { "public, max-age=31536000, immutable" };
    let mut response = file.data.into_response();
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_str(mime.as_ref()).ok()?);
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
    Some(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The remote's sources stand in for its build output, which a test run may not have.
    #[derive(Embed)]
    #[folder = "../../apps/remote"]
    struct RemoteSources;

    #[test]
    fn the_page_is_never_cached_and_its_assets_are_for_long() {
        for (path, mime, cache) in [
            ("index.html", "text/html", "no-cache"),
            ("style.css", "text/css", "public, max-age=31536000, immutable"),
        ] {
            let response = serve::<RemoteSources>(path).unwrap();
            assert_eq!(response.headers()[header::CONTENT_TYPE], mime);
            assert_eq!(response.headers()[header::CACHE_CONTROL], cache);
        }
        assert!(serve::<RemoteSources>("missing.js").is_none());
    }
}
