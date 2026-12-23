// SPDX-License-Identifier: GPL-3.0-or-later
//! Large files on their way in and out, streamed to and from the disk.

use axum::http::{HeaderValue, header};
use axum::response::{IntoResponse, Response};

/// Sends a temporary file in chunks (it is removed when the response is done) as a download.
/// The length is sent too, so the browser shows progress and clients need no chunked decoding.
pub(super) fn stream_file(
    mut temporary: crate::device_backup::TemporaryFile,
    disposition: &'static str,
) -> Response {
    let length = temporary.file().metadata().map(|metadata| metadata.len()).ok();
    let chunks = futures_util::stream::try_unfold(temporary, |mut temporary| async move {
        let read = tokio::task::spawn_blocking(move || {
            let mut chunk = vec![0; 256 * 1024];
            let read = std::io::Read::read(temporary.file(), &mut chunk)?;
            chunk.truncate(read);
            Ok::<_, std::io::Error>((chunk, temporary))
        })
        .await
        .map_err(std::io::Error::other)??;
        let (chunk, temporary) = read;
        Ok::<_, std::io::Error>((!chunk.is_empty()).then(|| (axum::body::Bytes::from(chunk), temporary)))
    });
    let mut response = (
        [
            (header::CONTENT_TYPE, HeaderValue::from_static("application/zip")),
            (header::CONTENT_DISPOSITION, HeaderValue::from_static(disposition)),
        ],
        axum::body::Body::from_stream(chunks),
    )
        .into_response();
    if let Some(length) = length {
        response.headers_mut().insert(header::CONTENT_LENGTH, HeaderValue::from(length));
    }
    response
}

/// Why an upload could not be received.
#[derive(Debug)]
pub(super) enum UploadError {
    /// The client's request broke off.
    Interrupted,
    /// More bytes than the limit.
    TooLarge,
    /// Writing to the device's storage failed.
    Storage(std::io::Error),
}

/// How much of an upload is collected before it is written out.
const UPLOAD_WRITE_BYTES: usize = 1 << 20;

/// Streams a request body into `file`, at most `limit` bytes, and returns the file. The writes
/// run on the blocking pool, so a slow SD card never holds up the async workers that also serve
/// the live controls.
pub(super) async fn receive_into(
    body: axum::body::Body,
    file: std::fs::File,
    limit: u64,
) -> Result<std::fs::File, UploadError> {
    use futures_util::StreamExt as _;
    let write = |mut file: std::fs::File, pending: Vec<u8>| async move {
        blocking(move || std::io::Write::write_all(&mut file, &pending).map(|()| file))
            .await
            .map_err(UploadError::Storage)
    };
    let mut file = file;
    let mut pending = Vec::with_capacity(UPLOAD_WRITE_BYTES);
    let mut total: u64 = 0;
    let mut stream = body.into_data_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|_| UploadError::Interrupted)?;
        total += chunk.len() as u64;
        if total > limit {
            return Err(UploadError::TooLarge);
        }
        pending.extend_from_slice(&chunk);
        if pending.len() >= UPLOAD_WRITE_BYTES {
            let full = std::mem::replace(&mut pending, Vec::with_capacity(UPLOAD_WRITE_BYTES));
            file = write(file, full).await?;
        }
    }
    write(file, pending).await
}

/// Runs blocking file work on the blocking pool.
pub(super) async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> std::io::Result<T> + Send + 'static,
) -> std::io::Result<T> {
    tokio::task::spawn_blocking(work).await.map_err(std::io::Error::other)?
}
