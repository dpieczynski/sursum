# 0032 — A native screen renderer on KMS/DRM replaces WPE WebKit

Status: Accepted (2026-12-04; proposed 2026-12-02). Supersedes ADR 0027 and the screen half of
ADR 0015 (its WebKit API contract stays for the remote, ADR 0021). Accepted after every item of
the hardware check in [docs/native-screen-hardware-check.md](../native-screen-hardware-check.md)
passed on the pilot Pi 5 (2026-12-03 and, for the 8-hour idle memory reading, 2026-12-04; see
"Hardware check").

## Context
The screen draws very little: black; centred white Lato Bold lines whose size and rows the server
chooses (ADR 0031); now and then an uploaded picture or the parish logo (PNG, JPEG, WebP);
black masks over exclusion zones (ADR 0008); a 250 ms opacity crossfade; the black/logo overlay;
and, while someone calibrates, a test card. For that the device carries WPE WebKit's MiniBrowser
on DRM (ADR 0027): Debian sid's 2.54 rebuilt for trixie (2.5–3.5 h per build, a workflow artifact
that expires after 90 days, runtime dependencies the package forgets), a forky-based e2e image that
breaks when sid moves on, a bash `wait-for-server` so the browser never shows its error page,
~240 MB of kiosk memory, and 11 s (15.5 s measured) of black or logo when the web process dies,
because MiniBrowser does not restart it and only the screen guard notices. The technology review of
2026-12-02 (item B) proposed a native renderer. ADR 0031 has already moved text fitting to the
server, so the screen no longer measures anything.

Two native candidates were compared (versions and licences checked on crates.io and in the
sources on 2026-12-02):

| | Slint 1.19.1, LinuxKMS backend | Purpose-built: `drm` 0.15 + `tiny-skia` 0.12 + `harfrust` 0.16 |
|---|---|---|
| Licence | `GPL-3.0-only OR` two Slint licences; the royalty-free one excludes embedded use, so for us GPL-3.0-*only*, which would pin the device binary to GPLv3 | MIT / BSD-3-Clause / MIT (passes `cargo deny` as is) |
| MSRV | 1.95 (workspace: 1.89) | ≤ 1.85 |
| Rendering on the Pi 5 | FemtoVG or Skia over GBM/EGL (v3d), or its software renderer on dumb buffers; backend called experimental in its docs | software rasteriser into two DRM dumb buffers, page flips; no GPU, no Mesa |
| Mode | the connector's *preferred* mode first, the CRTC's current mode only as a fallback (`select_default_mode`, as Weston): a 4K TV would get 4K30 over the kernel's forced 1080p60, as cage did; `SLINT_DRM_MODE=1920x1080@60` can name a mode, but it still does not follow the kernel's command line | the CRTC's current mode (the kernel's `video=…@60D`), then the command line's `USERDEF` mode, then preferred |
| Hotplug | display chosen once at start; no hotplug handling found in its LinuxKMS sources | checks every second that the CRTC still shows our buffer in our mode, the connector's `link-status` and whether the display came back, and sets the mode again if needed; keeps looking (probing the connectors) while no display is connected |
| System libraries | fontconfig always; libseat/libinput/libudev/xkbcommon unless features are trimmed | none beyond glibc (DRM through ioctls, no libdrm) |
| Text | its own text stack and font loading | the server's own shaping (`sursum-font`, the same `harfrust` and font files as ADR 0031): rows are exactly as wide as the server measured |
| Tests | needs its testing backend or a custom platform | `Stage` (pure, time passed in) + `Painter` (frame into memory): deterministic pixel tests in `cargo test` |
| What it brings we do not need | a UI language, input, accessibility, widgets | — |

## Decision
The screen is a native Rust program, `sursum-screen` (`crates/sursum-screen`), a purpose-built
renderer rather than Slint, running as its own unprivileged unit (`sursum-kiosk.service`, user
`sursum-kiosk`, groups `video render`, localhost only, `Restart=always` with no start limit,
`RestartSec=200ms` backing off to 5 s for a screen that keeps failing). It holds no logic (hard rule 1): it follows the same `/ws/screen` WebSocket as the web
screen did (`Hello`, `Ping` every 5 s, reconnect after 15 s of silence, backoff 250 ms → 5 s plus
jitter, so the screen guard's timing still holds) and draws each `ScreenState`.

- **Display**: the first DRM card with a connected connector; two XRGB8888 dumb buffers, black at
  once (black from the process's first moment, at boot and after every restart); a page flip per
  frame, so every frame appears whole at a vertical blank. The mode is the kernel's (ADR 0013's
  `video=HDMI-A-1:1920x1080@60D`); another mode means another kernel command line, as before. If
  the display is lost (a hotplug reset the CRTC, the link went bad, the display was plugged back
  in, another program drew, DRM master went away) the screen sets its mode again or reopens the
  card, checking once a second. A page flip that does not answer within 250 ms is followed by mode
  sets until one succeeds, so its late event is never taken for the next flip's. The buffers stay
  mapped while the display is in use. When the process ends the kernel removes its buffers: black.
- **Drawing**: in software with `tiny-skia` (anti-aliased paths, bicubic picture scaling), the
  1920×1080 stage scaled to the mode and centred. Text is shaped by `sursum-font` (the server's
  `Typeface`, moved out of `sursum-core` into a crate both use) and its glyph outlines are filled;
  layout mirrors the web slide (`pre` rows, line height 1.25, flex-centred, clipped to the content
  rectangle). Pictures are `object-fit: contain` in the content rectangle; the logo is centred there
  at most 60 % of it and never larger than itself; the test card matches `sursum-slide`'s. A
  character the bundled font lacks (e.g. ℟, ℣, a Cyrillic letter) takes the one em the server
  measured for it and is drawn as a hollow box there, logged once, never left out as if it were a
  space; the remote's preview draws it in a browser's fallback font.
- **Semantics** (`stage.rs`), those of the web screen's `LayeredStage`: two opaque content layers;
  only the newest snapshot matters (a new one finishes a running crossfade and starts from there);
  the same slide again after a reconnect changes nothing; nothing live is black at once; the first
  snapshot after start shows its overlay without a fade (its slide fades in from black, also after
  a restart of the screen: kept so after the check on the pilot Pi); content that changes while
  black or the logo covers everything goes in without a crossfade, so a snapshot that lifts the
  cover and changes the slide at once (an item tapped under the logo) fades the cover out over the
  new content only, never over the old slide crossfading into it (seen on the pilot Pi, fixed);
  black stays plain black, the logo stays while its overlay fades out; masks above content, the overlay above masks, the test card above
  everything; a picture or logo is fetched (`GET /assets/{id}`) and decoded before the snapshot that
  needs it is shown, and a newer snapshot meanwhile replaces it unseen (and cancels the fetch);
  only what a snapshot shows at once is waited for, so black, the logo or the test card never
  wait for a picture they cover. A picture that could not be loaded leaves its slide black until
  a later snapshot brings it, which then redraws the slide. A server of another protocol version
  (it sends no snapshots) turns everything black, slide, logo and test card alike; the screen
  then retries with the growing backoff and says so once in its log.
- **Health**: the server learns that the screen works only from its WebSocket (the screen guard,
  `/healthz/trial`), which runs on its own thread. So the connection is held only while the
  render loop beats (at least once a second) with a display (`health.rs`): a screen that cannot
  open the display or whose render loop hangs leaves the server within about a second, the guard
  restarts the unit, and a system update whose screen cannot draw fails its trial and is rolled
  back. On the device the kernel forces the connector on, so a TV that is off still counts as a
  display.
- **Cost per frame**: each layer is rasterised once when it appears (≈ 25 ms for a text slide on an
  x86 laptop); a crossfade frame only mixes two prepared layers, ≈ 1 ms on the same laptop. A Pi 5
  core is several times slower; the hardware check measures it. Should it not keep 60 Hz, the
  fallback is two KMS planes with the plane alpha property, which costs no CPU (not built).
- **Removed** with WPE: `apps/screen` (the web screen; nothing else needs it: the desktop program
  has no screen, ADR 0020, and development uses `sursum-screen --offscreen`), `/screen/` on the
  server and its WebAssembly delay hook, `LayeredStage` and its browser helpers in `sursum-slide`
  (the remote keeps `Stage`, `SlidePreview` and the calibration card), `deploy/kiosk/wait-for-server`
  (the screen waits for the server by itself and is black meanwhile), the WPE packages in the
  image layer, `.github/workflows/wpewebkit.yml`, the pin of its published packages
  (`image/wpewebkit.sha256`, ADR 0027 amendment of 2026-12-02), `just wpe-debs` and its steps in
  `image.yml` and `release.yml`, `e2e/wpe.Containerfile`, the WPE engine in the e2e harness and the
  WebDriver screen suite (`e2e/tests/screen.rs`, with its lock that made the screen tests take
  turns in the parallel Chromium pass), whose checks moved to pixel tests in `cargo test`. The
  parallel Chromium pass itself stays: each test now starts its own offscreen screen.
- **Tests**: `crates/sursum-screen/tests/pixels.rs` (black first frame, text at the server's size
  and centred, crossfade start and end states and a superseded crossfade, reconnect without a
  transition, nothing live, the gap, masks, black over a slide and moving on under it, the logo and
  its fade-out, a large logo, pictures, a missing picture, a character outside the font, the
  calibration card, a smaller mode) and `tests/server.rs` against a stand-in server (black before
  any server, the last slide kept while the server is down and no transition on reconnect, black
  after a server comes back with nothing live or with another protocol, also over the logo and the
  test card, a picture shown only once decoded, a picture that loads on a later snapshot, black not
  waiting for a hidden picture, a screen without a display never saying hello). The e2e remote tests watch the
  real screen offscreen (`shown.json`, `frame.png`) instead of a browser page.

## Consequences
- The device no longer carries a browser engine: no self-built packages, no pinned release of
  them, no forky image, no WebKit security fixes to chase; the screen is one 4.5 MB binary
  (aarch64 release) built with the server by `just cross-pi`.
- The published WPE packages (the GitHub pre-release `wpewebkit-2.54.3-1-deb13sursum1`) are
  installed by `main` until this change is merged; after that nothing uses them and the release
  can be deleted (deleted on 2026-12-04, with its tag). The sources of what earlier releases shipped remain Debian's
  (`docs/sources.md`).
- A crash is back in well under a second (0.37 s measured) with black in between and the slide
  fading in from black, instead of 11–15 s of black or logo. systemd backs off a screen that keeps
  failing (0.2 s, 0.45 s, 1 s, 2.2 s, then every 5 s; `RestartSteps=4`, `RestartMaxDelaySec=5s`,
  systemd ≥ 254, trixie has 257): the failed trial of the check restarted it 687 times in 3 minutes
  with a fixed 200 ms. systemd counts the restarts until the unit is started anew (at boot, and by
  the screen guard's `systemctl restart`), not until a good run, so a second crash in one boot
  comes back after 0.45 s and a third after 1 s. The screen guard stays, for a screen that hangs;
  its 11 s default is unchanged (it could be shorter now).
- Every renderer still draws the server's size; the screen now also shapes with the server's own
  code, so its rows are exactly as wide as measured. ADR 0031's open question of one rendering
  engine for the screen and every preview: this choice widens the gap it describes — the remote's
  previews stay HTML (Blink, WebKitGTK) while the screen draws with tiny-skia, so anti-aliasing and
  hinting differ (sizes and rows do not). If one engine everywhere is ever wanted, the natural route
  is now previews rendered by the server with this same painter (it runs anywhere, offscreen), not
  a browser on the device.
- `sursum-slide` serves the remote only; the screen's drawing rules exist twice (the web stage for
  previews, `sursum-screen` for the screen). The rule for which slide a live position shows is
  checked against `sursum-slide`'s by a test, the rest by the pixel tests and the remote's e2e
  tests.
- Developers no longer see the screen in a browser: `just dev` runs it offscreen into
  `target/screen/frame.png`, and the remote's live preview shows the same stage.
- No video (M9) without more work: HEVC backgrounds would need V4L2 stateless decoding onto a KMS
  plane, which WPE on Debian did not give for free either.
- A large photo comes up noticeably later than text (a 4000×3000 JPEG is decoded on the Pi before
  it is shown, as designed), and its decoded copy leaves the screen's memory higher after it is
  gone (78 → 125 MB PSS). Decoding or scaling pictures to the screen's size (on upload on the
  server, or when decoding) would help both; not done here.

## Hardware check (pilot Pi 5, 2026-12-03 and 2026-12-04)
System v0.3.0-103-g3964ca7 installed as a system update over v0.3.0 with WPE (the trial committed
30 s after start), later v0.3.0-104-gb65a51e with the cover fix. Full notes: the checklist.

| | WPE WebKit (same Pi) | Native screen |
|---|---|---|
| Screen drawing after the kernel started | kiosk unit at 14.2 s (≈ 10.5 s connected, ADR 0027) | 9.9–10.2 s (server 10.07 s, connected 10.20 s) |
| Mode | the kernel's 1080p60 | the kernel's 1080p60 (`crtc-2` 1920×1080@60, 148.5 MHz, our framebuffer); no repeated mode sets |
| Crossfades, black, logo | smooth | smooth, no tearing, no bright flash, no dimming; render thread 7.2 % of a core on average, 25.5 % at most over 60 s of changes |
| A killed screen | 15.5 s of black or logo until the guard acted | 0.37 s (SIGKILL), 0.38 s (SIGSEGV), then the slide fades in from black |
| A hung screen (SIGSTOP) | — | the guard restarted it after 38.9 s (the server's 30 s idle timeout, then 11 s); drawing 0.17 s later |
| Memory (PSS) | 239 MB; 228 → 269 MB over 2,000 changes | 78 MB after boot; 125 MB after a 12 Mpx photo; flat over 2,000 changes; 8 h 44 min idle (logo only): 51.2 MB before and after (51,187 → 51,185 kB, same process, no restarts) |
| System | root fs 410 MB, `system.erofs` 429 MB | root fs 249 MB, `system.erofs` 261 MB, `.sursum-system` 287 MB |

Also passed: a late TV (`/healthz/trial` 200 while it was off; one mode set when the LG, which
reports itself unplugged while off, came on), a 10 s HDMI pull, TV off/on and CEC standby/on with
the screen holding the display, the server stopped for 30 s (slide kept, reconnect after 4.3 s
without a transition), pictures, logo, calibration and exclusion zones, Polish text and rows broken
at the smallest size, ℟ and ℣ drawn as boxes and logged once, a screen without the display never
counting as connected, and a system update whose screen cannot start rolling back after 3 minutes.
Found and fixed during the check: an item tapped under the logo or black let the old slide show
through as the cover lifted (now content under a full cover changes at once). Decided by the
maintainer: a restarted screen fades its slide in from black (kept). Over the 8-hour idle reading
the Pi stayed at 53 °C without its fan (55 °C at most), never throttled (`throttled=0x0`), with no
warnings in the screen's log.
