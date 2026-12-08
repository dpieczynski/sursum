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

- **When.** A picture larger than 1920×1080 in either direction (once upright), or one whose EXIF
  orientation is not "upright", is decoded, turned upright, scaled to fit within 1920×1080 with its
  aspect kept (never enlarged) and encoded again. Any other picture keeps its bytes, and so the id
  it always had.
- **Scaling.** Catmull-Rom (a sharp bicubic filter, good for scaling down). Its kernel is a plain
  polynomial, unlike Lanczos's `sin`, so the result does not depend on the platform's maths
  library: the same upload gives the same bytes, and the same id, on the Pi and on a PC.
  Transparent pictures are scaled premultiplied, so transparent pixels' colours do not bleed into
  the edges.
- **Format.** A PNG, or any picture with an alpha channel, becomes a PNG (lossless: exported
  slides keep sharp text, transparency is kept). Other pictures become JPEG at quality 90:
  visually lossless at 1080p and about a third the size of quality 100, for sources that were
  lossy already. A WebP becomes PNG or JPEG by the same rule, because the `image` crate only writes
  lossless WebP (several megabytes for a photo) and the screen and every browser read both. An RGB
  or grey colour profile (ICC) is kept, so browsers show the colours they showed before (a CMYK
  JPEG's is not: its pixels are RGB once decoded); EXIF is not kept (the orientation is applied,
  and a phone's location does not travel on).
- **Limits.** A picture whose header claims more than 64 megapixels (8000×8000; a 50 Mpx camera's
  photo fits) is refused before any pixel is decoded (`AssetError::TooManyPixels`, HTTP 413), and
  the decoder may allocate at most 512 MB. One picture is fitted at a time, so two tablets
  uploading at once do not double the memory taken (about 130 MB while a 12 Mpx photo is scaled).
  An upload whose header cannot be read is refused as not a picture (HTTP 415), as an unknown
  file type already was.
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
- Fitting a 12 Mpx JPEG takes about 0.2 s on a laptop (Intel Core Ultra 7 258V, release build);
  on the Pi 5 it is not yet measured (⚠), nor is the screen's memory after a fitted picture.
- A picture uploaded on a PC and on the Pi gets the same id only if both run the same build.
