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
  - more than 65 megapixels (a phone's full-resolution photo of 48, 50 or 64 Mpx fits, a 64 Mpx
    sensor's being 9248×6936; its 108 or 200 Mpx mode does not) or a side longer than 16 384
    pixels is refused (`AssetError::TooManyPixels`, HTTP 413). The side limit matters because
    scaling costs memory by the source's width times the new height (`imageops::resize` keeps that
    as 16-byte RGBA floats), and the new height is at least a pixel: 64 million pixels in a row
    would take a gigabyte;
  - the memory decoding, converting to 8 bits and scaling would take is estimated and a picture
    that would need more than 512 MiB is refused the same way. The Pi 5 has 4 GB, of which the
    system, the server and the screen take about 400 MB. The estimate counts the decoded pixels,
    the scaler's buffer, and the decoder's own buffers:
    - a JPEG: its copy of the file, and the coefficients unless the picture is decoded a row of
      blocks at a time. That is the case for a baseline JPEG whose first scan holds every
      component, what phones and cameras write; a progressive one, or a baseline one with a scan
      per component, keeps every coefficient until its last scan, 2 bytes a sample. The header
      tells them apart (the frame's marker, SOF0/SOF1 or SOF2, and the first scan's component
      count). zune-jpeg does not expose each component's sampling factors or the first scan's
      component count, so our own reader walks the header marker by marker for them; a header it
      does not read cleanly (stray
      bytes, a second frame, a marker without a length, an APP0 segment of 4 bytes, of which
      zune-jpeg 0.5.15 reads 5) counts as the costliest picture of its size. Because a reader of
      our own can still differ from the decoder, and a crafted file could show it a cheap decoy
      frame that the decoder skips, it is trusted only where it agrees with zune-jpeg's own
      header parse (run with the options `image` uses). That parse must end exactly where our
      reader's first scan header ends: it succeeds on the file cut there and fails on the file
      cut one byte shorter. It must also report the same kind of frame, size, component count
      and largest sampling factors. Any disagreement, or any error, counts as the costliest
      picture. For that end to prove that both read the same scan header, our reader checks
      every byte of it as zune-jpeg and T.81 do (1 to 4 components, each of the frame and named
      once, Huffman tables 0 to 3, spectral selection up to 63, successive approximation up to
      13): a scan header naming fewer components can then not hide inside the first one and end
      at the same byte, since where it would start lies a length's high byte, a component count
      or a table byte, never 0xFF. Where every coefficient is kept, their count comes from what
      zune-jpeg reports alone: its component count, each component sampled at its largest
      factors (6 bytes a pixel for usual colour, halved chroma or not, 8 for CMYK). That
      overstates a progressive JPEG with halved chroma twice over, but never trusts our reader's
      own sampling factors, which zune-jpeg cannot confirm;
    - a WebP: lossy planes, sized from the frame's own header before image-webp checks that
      against the picture, so in an extended WebP up to 384 MiB, the most a frame can claim, and
      three times the file for the partitions read into memory; the lossless decoder's working
      copy where it runs (lossless data, a lossy picture's alpha, an animation); an animation's
      canvas.

    So the pixel limit is what shows for a baseline JPEG and an 8-bit PNG of every shape (a 65 Mpx
    JPEG of the stage's aspect, 25 MB, is estimated at 415 MB), and costlier pictures are refused
    below it. For a 4:3 photo, the file 25 MB unless said, the most megapixels accepted
    (a unit test checks these figures):

    | Picture | Mpx |
    |---|---|
    | JPEG, baseline (any colour) | 65 |
    | JPEG, progressive (halved or full chroma) / CMYK | 52 / 43 |
    | PNG, 8-bit / 16-bit RGB / 16-bit RGBA | 65 / 55 / 41 |
    | WebP, simple lossy | 65 |
    | WebP, lossless, opaque / transparent | 62 / 55 |
    | WebP, extended lossy (metadata), 25 MB / 4 MB file | 7 / 29 |
    | WebP, extended lossy with transparency, 4 MB file | 9 |
    | WebP, animated: lossy (4 MB file) / lossless | 5 / 29 |

  - header reading itself is bounded: the PNG decoder may allocate at most 16 MB for itself (a
    colour profile unpacking to more is dropped), and WebP metadata is read through image-webp
    directly with a memory limit of the file's own length, since `image`'s WebP decoder sets none
    and a 50-byte file could claim a 4 GB EXIF chunk. zune-jpeg 0.5.15's header parse takes time
    by the square of the segments before the first scan: once it has seen a piece of extended
    XMP, it sorts and checks every piece after each segment it reads. Pieces of 79 bytes, the
    smallest, took it 32 ms for 5 000, 130 ms for 10 000 and 0.54 s for 20 000 (1.6 MB) on the
    laptop below, so a 25 MB file of them would take over two minutes, and every header parse
    (`image` parses the header again for the colour profile and the orientation) as long. Before any JPEG header is parsed, the segments are
    counted in one pass the way zune-jpeg's header loop walks them (stray bytes, fill bytes, a
    marker being a byte other than 0x00 and 0xFF right after an 0xFF, every segment read by its
    length but an APP0 segment of length 6, of which it reads 7; a unit test checks that the walk
    ends where zune-jpeg's parse does, also for files read in its own way), and a file with more
    than 1 024 up to its first scan header is refused as not a picture (`UnsupportedType`, HTTP
    415): files from phones, cameras and editors have a few dozen, so such a file is malformed or
    crafted rather than too large, and the remote's message for 413 (make it smaller) would not
    help. That bounds the reassembling to about a million steps (1 024 pieces: about a
    millisecond).
  - **Not bounded: a lossless WebP's Huffman tables.** image-webp 0.2.5 reads a lossless
    picture's prefix codes in as many groups as its entropy image names, up to 65 536, five
    Huffman tables each, and allocates every table (2 KB for its first level once its codes reach
    10 bits, more for longer codes) before it decodes a pixel; its memory limit reaches only the
    metadata chunks. A table takes a few dozen bits of the file, so a crafted lossless WebP of a
    few megabytes can make it allocate over 600 MB (65 536 × 5 tables of 2 KB), above 1 GB with
    long codes, whatever its size in pixels. The estimate cannot see this without decoding the
    bitstream, and no cheap limit bounds it: refusing lossless WebPs by file size would refuse
    ordinary ones and still leave a smaller file allocating hundreds of megabytes. One picture is
    fitted at a time, so it happens once at a time; on the Pi 5 it most likely still fits in
    memory, and if not, the kernel's out-of-memory killer ends the largest process, most likely
    the server, which systemd restarts (`Restart=always`). The fix belongs upstream (counting the
    tables against image-webp's memory limit); until then the claim above does not hold for this
    case.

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
  a 50 Mpx baseline JPEG (8160×6120, 8 MB) 0.69 s, the same picture progressive 1.0 s, a 64 Mpx
  one (9248×6936) 0.75 s. On the Pi 5 it is not yet measured (⚠), nor is the screen's memory after
  a fitted picture. The memory estimate stays above what is used: the three were estimated at
  324, 342 and 386 MB, and the whole test process (file read, upload copy and all) peaked at 307,
  320 and 368 MB. The progressive one is now estimated at 492 MB, its coefficients counted as if
  its chroma were not halved.
- Pictures above 65 Mpx, the costlier ones above their figures, and large extended or animated
  WebPs cannot be uploaded. The remote cannot tell which limit refused a picture, so its one
  message names both: files up to 25 MB and photos up to about 64 megapixels (MP, as phones'
  camera settings name them), larger ones to be made smaller first.
- image-webp is a direct dependency (the version `image` uses), for its memory limit.
- A picture uploaded on a PC and on the Pi gets the same id only if both run the same build.
