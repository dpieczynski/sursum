# 0034 — Uploaded pictures are fitted to the stage before they are stored

Status: Accepted (2026-12-08)

## Context
A picture a remote uploads (a poster or the parish logo, `POST /api/assets`) has been stored
exactly as it came, under the hash of its bytes. The native screen (ADR 0032) decodes every picture
it shows in full and only then scales it down to at most twice the stage. On the pilot Pi 5
(2026-12-03, [hardware check](../native-screen-hardware-check.md) item 13) the screen's PSS rose
from 78 MB to 125 MB after a 12 Mpx photo and was not given back, and a large JPEG visibly took
longer to appear than a small one. The stage is a fixed 1920×1080 (ADR 0008), so nothing beyond
that is ever seen. Phone photos also often lie sideways with an EXIF orientation tag: browsers (the
remote's preview) turn them upright, the screen does not, so the two could disagree.

## Decision
The server fits a picture a remote uploads to the stage before it stores it
(`sursum_server::assets::fit`), so the stored picture is not always the uploaded file.

- **When.** A picture larger than 1920×1080 in either direction (once upright), one whose EXIF
  orientation is not "upright", or an animated WebP is decoded, turned upright, scaled to fit within
  1920×1080 with its aspect kept (never enlarged) and encoded again. Any other picture keeps its
  bytes, and so the id it always had. Of an animated WebP only the first frame is kept: it is what
  the screen draws, and the remote's preview, which shows the stored picture, then agrees.
- **Scaling.** Catmull-Rom (a sharp bicubic filter, good for scaling down). Its kernel is a plain
  polynomial, unlike Lanczos's `sin`, so the result does not depend on the platform's maths
  library: the same upload gives the same bytes, and the same id, on the Pi and on a PC.
  Transparent pictures are scaled premultiplied, so transparent pixels' colours do not bleed into
  the edges. The result has 8 bits per channel and the source's channels (a 16-bit grey PNG becomes
  8-bit grey, not RGB).
- **Format.** A PNG, or any picture with an alpha channel, becomes a PNG (lossless: exported
  slides keep sharp text, transparency is kept). Other pictures become JPEG at quality 90:
  visually lossless at 1080p and about a third the size of quality 100, for sources that were
  lossy already. A WebP becomes PNG or JPEG by the same rule, because the `image` crate only writes
  lossless WebP (several megabytes for a photo) and the screen and every browser read both. An RGB
  or grey colour profile (ICC) of 128 bytes (its header) to 1 MB is kept, so browsers show the
  colours they showed before (a CMYK JPEG's is not: its pixels are RGB once decoded; a larger one is
  most likely a printer's, and the JPEG encoder refuses one above 16 MB); EXIF is not kept (the orientation is applied,
  and a phone's location does not travel on).
- **Limits.** An upload is untrusted: a small file may claim a huge picture or metadata far larger
  than itself. Before any pixel is decoded, from the header:
  - more than 40 megapixels (a 24 Mpx camera's photo fits, a phone's full-resolution 48 or 50 Mpx
    mode does not) or a side longer than 16 384 pixels is refused (`AssetError::TooManyPixels`,
    HTTP 413). The side limit matters because scaling costs memory by the source's width times
    the new height (`imageops::resize` keeps that as 16-byte RGBA floats), and the new height is at
    least a pixel: 64 million pixels in a row would take a gigabyte;
  - the memory decoding, converting to 8 bits and scaling would take is estimated (the decoded
    pixels; the decoder's own buffers: a JPEG's copy of the file and, progressive or not, 2 bytes a
    coefficient of up to 4 full-resolution components; a WebP's working copies, an animation's
    canvas, and in an extended WebP up to 384 MB of planes that image-webp sizes from a lossy
    frame's own header before it checks that against the picture; the scaler's buffer) and a
    picture that would need more than 512 MB is refused the same way. The Pi 5 has 4 GB, of which
    the system, the server and the screen take about 400 MB. Every JPEG and PNG within the pixel and
    side limits fits (a unit test checks the shapes at the limits); a WebP may be refused below
    them: an extended lossy one (with transparency or metadata) from about 11 Mpx, an animated
    one from about 6 Mpx (lossy) or 29 Mpx (lossless);
  - header reading itself is bounded: the PNG decoder may allocate at most 16 MB for itself (a
    colour profile unpacking to more is dropped), and WebP metadata is read through image-webp
    directly with a memory limit of the file's own length, since `image`'s WebP decoder sets none
    and a 50-byte file could claim a 4 GB EXIF chunk.

  One picture is handled at a time, from reading its header to encoding it, so two tablets
  uploading at once do not double the memory taken. An upload whose header cannot be read is
  refused as not a picture (HTTP 415), as an unknown file type already was; one whose header
  exceeds a decoder's limits counts as too large (413).
- **Only uploads.** A picture filed under an id (`receive_as`: a `.sursum` file, a device backup)
  must give that id and is stored byte for byte, as before. `assets::store` stays byte-exact too.
- **The screen keeps its own scaling** (`sursum-screen/src/picture.rs`, at most twice the stage)
  as a safety net for pictures stored before this change, which are not converted (no users yet).

## Consequences
- The screen decodes at most 2 Mpx per picture; posters appear sooner and take less memory.
- The remote's preview and the screen agree on the orientation.
- The id of an upload depends on the encoder: a later version of the `image` crate may encode the
  same upload differently (its exact output is not part of its compatibility promise), so an
  upload repeated after an upgrade may be stored a second time; nothing is lost, the clean-up of
  unused pictures (ADR 0018) removes the copy nobody uses.
- Fitting a 12 Mpx JPEG takes about 0.17 s on a laptop (Intel Core Ultra 7 258V, release build);
  on the Pi 5 it is not yet measured (⚠), nor is the screen's memory after a fitted picture. The
  memory estimate is an upper bound: a 40 Mpx baseline JPEG, estimated at 480 MB, raised the
  laptop test's peak RSS by 150 MB.
- Pictures above 40 Mpx, and large extended or animated WebPs, cannot be uploaded; the remote
  says only that the upload failed.
- image-webp is a direct dependency (the version `image` uses), for its memory limit.
- A picture uploaded on a PC and on the Pi gets the same id only if both run the same build.
