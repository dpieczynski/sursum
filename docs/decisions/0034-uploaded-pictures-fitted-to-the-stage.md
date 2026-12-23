# 0034 — Uploaded pictures are fitted to the stage before they are stored

Status: Accepted (2026-12-08), amended 2026-12-23 (a fixed size limit instead of a memory estimate)

## Context
The native screen (ADR 0032) decodes every picture it shows in full and only then scales it down.
On the pilot Pi 5 (2026-12-03, [hardware check](../native-screen-hardware-check.md) item 13) its
PSS rose from 78 MB to 125 MB after a 12 Mpx photo and was not given back, and a large JPEG took
visibly longer to appear. The stage is a fixed 1920×1080 (ADR 0008), so nothing beyond that is ever
seen. Phone photos also often lie sideways with an EXIF orientation tag: browsers (the remote's
preview) turn them upright, the screen does not.

## Decision
The server fits a picture a remote uploads (`POST /api/assets`) to the stage before it stores it
(`sursum_server::assets::fit`), so the stored picture is not always the uploaded file.

- **When.** A picture larger than 1920×1080 in either direction, or turned by its EXIF orientation,
  is decoded, turned upright, scaled to fit within 1920×1080 with its aspect kept (never enlarged)
  and encoded again. Any other picture keeps its bytes and so its id.
- **Scaling.** Catmull-Rom: sharp, and without the platform's `sin` (Lanczos), so one build gives
  the same bytes and id on the Pi and on a PC. Transparent 8-bit colour pictures are scaled premultiplied,
  so the colour of invisible pixels leaves no halo around a logo.
- **Format.** PNG for a PNG or a picture with an alpha channel, else JPEG at quality 90. The colour
  profile is kept, except a CMYK picture's (its pixels are RGB once decoded). EXIF is dropped, so a
  phone's location does not travel on.
- **Limits.** At most 65 megapixels (a 64 Mpx phone photo, 9248×6936, fits; a 108 Mpx one does not)
  and 16 384 pixels a side (scaling takes memory by the width too), read from the header before
  any pixel is decoded; beyond them HTTP 413. A picture that cannot be read gives 415. One picture
  is fitted at a time.
- **Only uploads.** A picture filed under an id (a `.sursum` file, a device backup) must give that
  id and is stored byte for byte.
- **The screen keeps its own scaling** as a safety net for pictures stored without fitting.

## Amendment 2026-12-23: no memory estimate
The first version estimated the memory each picture would take from its header and refused what
would need more than 512 MiB. That took about 1 000 lines mirroring the decoders' internals, and
broke with their patch releases. It is gone, by the owner's decision: uploads come only from paired
devices, one at a time, so files built to exhaust memory are out of scope.

**What it costs.** Peak memory of a whole process fitting one picture (release build, x86-64
laptop, `/usr/bin/time -v`; the Pi 5 is not measured, ⚠):

| Picture | Peak |
|---|---|
| 12 Mpx baseline JPEG (4000×3000) | 115 MB |
| 64 Mpx baseline JPEG (9248×6936) / the same turned by EXIF | 368 MB / 396 MB |
| 64 Mpx progressive JPEG, halved / full chroma | 404 MB / 600 MB |
| 64 Mpx progressive CMYK JPEG | 749 MB |
| 64 Mpx 16-bit transparent PNG | 689 MB |

**The worst case.** An ordinary picture within the limits takes up to about 0.75 GB, once at a time,
on a device with 4 GB of which about 400 MB is in use. A file crafted for it has no bound: a small
WebP can claim gigabytes of metadata or Huffman tables, a small PNG hundreds of megabytes of
colour profile, a JPEG of very many segments can take minutes. If memory runs out, the kernel most
likely ends the server, and systemd restarts it (`Restart=always`); the screen is a process of its
own.

**What else changed.** Costlier pictures (progressive, 16-bit, lossless or extended WebP) are now
accepted up to the same 65 Mpx. A fitted 16-bit PNG stays 16-bit, and a 16-bit or grey one with
transparency is scaled as `image` does it, without premultiplying. A small animated WebP keeps its
bytes: the screen draws its first frame, while the remote's preview plays it.

## Consequences
- The screen decodes at most 2 Mpx per picture; posters appear sooner and take less memory.
- The remote's preview and the screen agree on the orientation.
- A later version of the `image` crate may encode the same upload differently, so an upload repeated
  after an upgrade may be stored a second time; the clean-up of unused pictures (ADR 0018) removes
  the copy nobody uses.
