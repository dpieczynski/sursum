# Architecture

## Overview

```text
 Android tablet (Chrome)  ─┐  Wi-Fi / LAN               Raspberry Pi 5 (next to the projector)
 Linux PC (Chromium)      ─┤
 Windows PC (Chrome/Edge) ─┼──────── router ── Ethernet (+PoE) ──┐
 (iPad, Firefox: no guarantee)                                    │
                                        ┌─────────────────────────▼─────────────────┐
                                        │ sursum-server (one binary, systemd)       │
                                        │  axum: HTTP API + WebSocket + embedded UI │
                                        │  StateActor: sole owner of state          │
                                        │  SQLite (WAL) in /var/lib/sursum          │
                                        │  (immutable A/B image, /persistent)       │
                                        └─────────▲─────────────────────────────────┘
                                                  │ ws://localhost (read-only)
                                        sursum-screen on KMS/DRM → HDMI-A-1 (1080p60)
                                        (ADR 0032)
```

**All logic lives on the server**: parsing, slide splitting, order, navigation, program and
preview, search, editor validation, the screen layout (exclusion zones), font sizes and line
breaks (ADR 0031). The remote's browsers and the screen only draw.

The same server also runs at home inside the **desktop program** `sursum` (ADR 0020): on
loopback, as a library without a screen, with the remote in a window of its own (WebView2 on
Windows, WebKitGTK 6.0 on Linux). Songs travel to the church as a `.sursum` file.

## Crates and apps (ADR 0014)

Everything is Rust except the Android launcher (below). The remote is Leptos 0.8 CSR compiled to
WebAssembly with Trunk; the screen is a native program (ADR 0032).

| Crate | Role | Targets |
|---|---|---|
| `sursum-protocol` | shared serde types (data only) | native + wasm32 |
| `sursum-core` | domain logic | native (server) |
| `sursum-formats` | OpenSong import (songs, sets); OpenLyrics export is not built | native |
| `sursum-server` | axum, WebSocket, SQLite, the embedded remote (binary and library) | native |
| `sursum-desktop` | the desktop program `sursum`: the server library plus a window, no logic | native (Windows, Linux) |
| `sursum-font` | the bundled Lato Bold and its shaping, for the server's fitting and the screen's drawing | native |
| `sursum-screen` | the screen: follows `/ws/screen`, draws on KMS/DRM in software (tiny-skia) | native (Linux; offscreen anywhere) |
| `sursum-slide` | slide rendering for the remote's previews and calibration panel | wasm32 |
| `sursum-client` | the remote's WebSocket client (reconnect, heartbeat, status signal) | wasm32 |
| `apps/remote` | Leptos CSR app | wasm32 (Trunk) |

Shared crates share data, drawing and the font, never domain logic.

The server embeds the remote's `dist` with rust-embed (the screen is native and loads nothing
over HTTP but pictures). The files are embedded uncompressed: brotli and gzip copies were built and
removed on 2026-12-23, because the code cost more than a faster first load after an update (0.59
instead of 1.68 MB over the LAN); afterwards the browser has them cached.

## Server state

- One **StateActor** (a thread; rusqlite is synchronous) owns `AppState` and the only writing
  SQLite connection. Commands arrive over `mpsc` with a `oneshot` reply, so every change has one
  global order.
- Fan-out uses `tokio::sync::watch` with whole snapshots (`ScreenState`, `RemoteState`): slow
  clients skip intermediate states and never overflow.
- A global `rev: u32` increases on every client-visible change; songs, sets and churches are
  versioned documents with content-addressed version ids (ADR 0025).

## Program vs. set (ADR 0005)

Going live compiles a `Deck` and stores a **frozen copy** in `Program`. Set edits and song edits
never touch it. Navigation inside the item uses the frozen deck; if the song changed meanwhile,
the deck is rebuilt on the next navigation and the position is found by `SlideKey`. If the live
item was removed, a *ghost position* remembers its former neighbours (by id, so later set edits
cannot shift it), so next/previous still work. Steps skip items with nothing to show (a song
deleted from the library), so one broken item never stops "next". A rejected command leaves the
program exactly as it was.

## Restart policy (ADR 0003)

`runtime_state` stores the program together with the OS `boot_id`. Same `boot_id` (only the
process restarted) → full restore. Different `boot_id` (power cut, reboot) → restore the position
with the logo overlay (black on a device without a logo); one tap shows the slide again. No
dependency on the clock. The record names the set holding the live item, which need not be the
active set (switching sets leaves the program alone, ADR 0005).

## Rendering

- Fixed 1920×1080 stage scaled to the display (the screen) or with `transform: scale()` (the
  remote's previews); safe-area margins per device.
- Two content layers (A/B) with **opaque** backgrounds (`sursum-screen/src/stage.rs`): the next
  slide is drawn once its pictures are fetched and decoded, then faded in over the old one. A new
  snapshot finishes a running crossfade; only the newest state is drawn. With nothing live (a
  server that could not restore the position) the screen is black.
- Black/logo overlay above everything; masks for exclusion zones below the overlay.
- One text style for every screen (centred white Lato Bold: `sursum-slide/src/theme.rs` for the
  previews, `sursum-screen/src/text.rs` for the screen); it is drawing, not data, so it is not in
  the snapshot.
- One font size per deck, chosen **on the server** (`sursum_core::fit`, ADR 0031) with the glyph
  metrics of the same Lato files the pages load (shaped with harfrust through `sursum-font`, which
  the screen draws with too): binary search over integer
  px from 36 to 120, **no line wrapping** (lines come from the slide compiler); only if 36 px is
  too wide does the server break long lines into rows. The result travels as `LiveSlide.fit`;
  the screen and the browsers only draw it and never measure text.
- The remote preview draws the same stage, fonts and `fit` with `sursum-slide`. The remotes do not
  share one engine with the screen: the screen draws with tiny-skia (ADR 0032), the remotes with
  Blink on Android and Windows, WebKit in the Linux desktop window (ADRs 0020, 0021). An
  end-to-end test checks that text drawn at the server's size fits in the preview in those
  engines; the screen's pixel tests check its rows. Whether to draw everything with one engine is
  open (ADR 0031, roadmap "Later").

## The remote (ADR 0017)

Three views as tabs: **Msza** (`apps/remote/src/live/`), **Zestaw** (`sets/`, `editor/`) and
**Ustawienia** (`settings/`), inside a shell (`shell.rs`) whose regions the stylesheets
(`apps/remote/style/`) arrange for phone, upright tablet and wide screens. The live area (what is
on screen, slides, controls) never moves; narrow screens show a live strip in the other views.
Everything shown is derived from `RemoteState` (`live/info.rs` only puts it into words); shared
parts (sheet, toast, banner, hold button, PIN field) are in `ui/`.

## The Android launcher (ADRs 0028, 0029; a spike)

`android/` is a small app in plain Java without libraries. It finds the device by DNS-SD
(`_sursum._tcp`, announced by the image through Avahi) or takes a typed address, opens
`http://<device>/remote/` in a full-screen WebView and keeps the tablet's screen on. When the device
gets a new address, it moves the pairing cookie there after the device has proved that it
holds this pairing (ADR 0028). It has no domain logic, and the remote works in a browser without it. `just android`
builds it in a container; CI does not. Both ADRs are proposed until the checklist in
[android/README.md](../android/README.md) has passed on a parish tablet; downloads do not work on
Android 17 yet.

## The screen (ADR 0032)

The screen is `sursum-screen`, a native program in the kiosk unit, run by its own user with a
localhost-only network (`deploy/kiosk/`). It draws in software into two KMS/DRM dumb buffers and
page-flips them, with no compositor, no browser and no GPU; the display mode is the kernel's
forced 1080p60. It is black from its first moment, waits for the server by itself and keeps the
last frame while the server is away; systemd restarts it within a fraction of a second. It
replaced WPE WebKit's MiniBrowser on DRM (ADR 0027, itself the successor of Chromium under cage)
after the hardware check on the pilot Pi (`docs/native-screen-hardware-check.md`).

## Exclusion zones (ADR 0008)

A per-device `ScreenProfile`, set only from the remote's calibration panel and stored in the
database, lists rectangles of the 1920×1080 frame that are unusable (the dark pillar in Tulce). `sursum-core::layout::content_region` picks the largest free rectangle inside the
safe area; the screen fits text into it and paints black masks over the zones.

## Display power (ADR 0012)

The remote can turn the display on or put it to standby, because infrared remotes do not reach
the operator. A background task in `sursum-server::display_power` owns the display connection
(HDMI-CEC through `/dev/cec0`, the image's default, or PJLink over TCP 4352), runs `DisplayPower` commands
sent straight from the WebSocket session, polls the state and reports only changes to the state
actor, so navigation never waits for a display. The PJLink codec is pure
(`sursum-core::display_power`) and checked against the specification's example; tests talk to a
fake projector over TCP. The CEC backend (`display_power/cec.rs`, Linux only) was checked on a TV
with the pilot Pi; both churches' displays are still to be checked on site. The backend is chosen
in `config.toml` (`[display_power]`).

## Pictures and the logo

Uploaded pictures (posters, the parish logo) are stored once per content hash in
`<data>/assets/<sha256>.<ext>` (PNG, JPEG, WebP by magic bytes; atomic writes; 2 GB quota) and
served at `/assets/<id>` as immutable. An upload larger than the stage, or turned by its EXIF
orientation, is stored upright and fitted to 1920×1080 (ADR 0034), so the screen never decodes a
camera-sized photo; pictures from `.sursum` files and backups are stored as they came. Image slides and the logo are drawn inside the content
rectangle and decoded before they are shown.

## Rights (ADRs 0016, 0024)

Anyone on the LAN may open the screen. Pairing with the PIN lets a remote do everything; there is
no second level. Pairing is checked on every request and WebSocket command; revoking a device
closes its session. The server answers only to its own host names (DNS
rebinding) and file uploads need a custom header (no simple cross-site POSTs).

## Persistence

SQLite in WAL mode with `synchronous=FULL`, `foreign_keys=ON`; schema migrations are plain SQL
scripts applied in order and tracked with `PRAGMA user_version` (`sursum-server/src/db.rs`; no
migration crate, because `rusqlite_migration` 2.7 required another `rusqlite` version than ours;
numbering starts above 100, and databases of earlier builds are refused, never converted:
ADR 0025); backups at every start and before imports, merges and restores with `VACUUM INTO`
into `backups/` (14 kept, numbered rather than dated: ADR 0030), and a separate copy taken when a
system update is staged (`system-update/`, outside that rotation, ADR 0022); `quick_check` at
startup with automatic restore of the last good backup.

Songs are versioned documents (ADR 0025, `sursum-core::versions`, `db/songs.rs`): one
`versions` table holds every saved version, the heads with all their ancestors (replaced
versions drop theirs, so it grows linearly: ADR 0025 amendment), and the heads decide what is
shown (a live version before a deletion, then more changes). Merging a `.sursum` file adds the
versions this device did not know, so files can travel in any direction and be loaded any
number of times without duplicating a song.

## Device image and updates (ADR 0013)

The Pi runs our own immutable image built with rpi-image-gen (`trixie-minbase-ab`, `image-rota`
layout): read-only A/B system slots, all writable state on `/persistent`. `/var/lib/sursum` is
slot-shared and holds the database, backups, assets and configuration. The server is part of the
read-only system (`/usr/lib/sursum/sursum-server`, ADR 0022), so a device has one version, and
reports readiness and liveness to systemd (`Type=notify`, watchdog pinged only while the state
actor answers).

There is one update path (ADR 0019, ADR 0022): a signed `.sursum-system` file (Ed25519) with the
raw boot and system images is uploaded from the remote; the server copies the database and notes
its schema, a root unit running the read-only system's server writes the other A/B slot, and the
firmware's tryboot starts it once. It is kept only if the server and the kiosk come up healthy;
otherwise the old slot starts again, and before the old server starts, `sursum-system-check` puts
the database copy back if the new server had raised the schema. Developers run another server
build until the next reboot with `just try` (binary in `/run`, runtime drop-in).

See also: [protocol.md](protocol.md), [roadmap.md](roadmap.md), [decisions/](decisions/).
