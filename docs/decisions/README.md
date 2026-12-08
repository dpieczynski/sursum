# Architecture Decision Records

Short records of decisions that are expensive to revisit. Format: Context, Decision,
Consequences. Status is `Accepted` unless superseded; to change a decision, add a new ADR that
supersedes the old one instead of editing it.

| ADR | Decision |
|---|---|
| [0001](0001-pi-next-to-screen.md) | Raspberry Pi 5 next to the screen, Ethernet, optional PoE |
| [0002](0002-no-midi.md) | No MIDI support |
| [0003](0003-restart-policy.md) | Logo after OS reboot, full restore after process restart |
| [0004](0004-tap-goes-live.md) | Tapping a slide in the remote goes live immediately |
| [0005](0005-snapshots-and-frozen-program.md) | Snapshot protocol, frozen program, `Stale` rule |
| [0006](0006-in-memory-search.md) | In-memory search with explicit Polish folding, not FTS5 |
| [0007](0007-http-first.md) | Plain HTTP in the MVP; optional device CA later |
| [0008](0008-exclusion-zones.md) | Screen profile with exclusion zones (pillar in Tulce) |
| [0009](0009-display-engine-chromium.md) | *Superseded by ADR 0027.* Chromium under cage as the display engine for now (amended: policies; cog and WebKitGTK under cage rejected; a WPE-on-DRM spike with a rebuilt 2.54 package and WebKit's own MiniBrowser decides the switch) |
| [0010](0010-license-gpl3.md) | GPL-3.0-or-later and dependency license policy |
| [0011](0011-github-and-dco.md) | GitHub hosting, DCO for contributions; public repository (amended 2026-11-19) |
| [0012](0012-display-power-cec-pjlink.md) | Display power control via HDMI-CEC, PJLink fallback (both built) |
| [0013](0013-immutable-ab-image.md) | Immutable A/B device image (rpi-image-gen), the image stands; its signed app bundles are superseded by ADR 0022, its cage and Chromium kiosk by ADR 0027 |
| [0014](0014-rust-frontend-leptos.md) | Rust frontend: Leptos 0.8 CSR, Trunk, shared protocol/slide crates, WebDriver tests; no Dioxus |
| [0015](0015-screen-engine-portability.md) | Screen portability to WPE WebKit: API contract and blocking WPE tests (since 2026-11-25 on 2.54 with headless MiniBrowser from Debian forky; cog removed); the cog image variant was withdrawn; its cross-engine fit test is replaced by ADR 0031 |
| [0016](0016-operator-and-admin-mode.md) | Rights by pairing with the PIN, revocation, hardening (its admin mode is superseded by ADR 0024) |
| [0017](0017-remote-three-views.md) | The remote: three views (Msza, Zestaw, Ustawienia) around a fixed live area |
| [0018](0018-whole-device-backup.md) | Whole-device backup (`.sursum-backup`) and restore from the remote, credentials stay on the device |
| [0019](0019-offline-system-updates.md) | Offline system updates: signed `.sursum-system` from the remote, written to the other A/B slot, trial through the firmware's tryboot; the only update path since ADR 0022 |
| [0020](0020-desktop-program.md) | Desktop program `sursum`: the same server on loopback in a window of its own (WebView2 on Windows, WebKitGTK 6.0 on Linux); the window has no features; Windows supported, Linux best effort |
| [0021](0021-remote-on-webkit.md) | The remote on WebKit: ADR 0015's API contract extended to the remote, blocking remote tests on WebKitGTK (the iPad parts are superseded by ADR 0023) |
| [0022](0022-one-update-path.md) | One update path: the server ships inside the system image, `.sursum-system` is the only update file, application bundles are removed (built 2026-11-20) |
| [0023](0023-platform-scope.md) | Platform scope: no iPad, no macOS program, no Windows parish PC; remote in Blink browsers, desktop program on Windows and Linux, screen on the Pi image only |
| [0024](0024-one-level-of-rights.md) | One level of rights: a paired remote may do everything; no admin mode, pairing stays |
| [0025](0025-versioned-songs-and-sets.md) | Songs and sets keep their identity and get versions; more changes win, the other version waits for review; sets per church with a date; one `.sursum` file with sets and pictures; no migration (built 2026-11-20, roadmap Y1) |
| [0026](0026-public-release-images.md) | Public release images: no administrator SSH key (owners add one on the persistent partition), a package list and a GPL sources offer with every release, pinned release actions |
| [0027](0027-wpe-replaces-chromium.md) | *Superseded by ADR 0032.* WPE WebKit's MiniBrowser on DRM replaces Chromium under cage: no compositor, our trixie rebuild of 2.54, the kiosk starts once the server answers (supersedes ADR 0009's engine choice) |
| [0028](0028-pairing-survives-a-new-address.md) | Proposed: a tablet's pairing survives a new device address: a random server identity kept like the PIN, `GET /api/identity`, and a proof bound to the address before the Android launcher moves its cookie |
| [0029](0029-android-launcher.md) | Proposed: a thin Android launcher (WebView, no domain logic) opens the remote; the browser stays supported; Google Play from the verified account with our own signing key, which also signs APKs outside Play (reverses plan §11.2's "option E") |
| [0030](0030-no-wall-clock-decisions.md) | Nothing depends on the wall clock being right: ordering and expiry use counters, row order or the monotonic clock; backups are numbered, not dated |
| [0031](0031-text-fitting-on-the-server.md) | Text fitting on the server: font size and, in the fallback, line breaks from the bundled font's glyph metrics (harfrust), sent with every deck; browsers only draw (amends ADR 0015's cross-engine test and `FitReport`) |
| [0032](0032-native-screen-renderer.md) | A native screen (`sursum-screen`, software rasteriser on KMS/DRM dumb buffers, the server's own shaping) replaces WPE WebKit and the web screen; supersedes ADR 0027 and the screen half of ADR 0015 (accepted 2026-12-04 after the hardware check on the pilot Pi) |
| [0033](0033-microsoft-store-msix.md) | The Windows program through the Microsoft Store as a full-trust MSIX package (the Store signs it; the plain `.exe` stays unsigned); the library in `%USERPROFILE%\Sursum`; a message box when WebView2 is missing |
| [0034](0034-uploaded-pictures-fitted-to-the-stage.md) | Uploaded pictures are fitted to the stage before they are stored: larger than 1920×1080 or turned by EXIF → upright, scaled (Catmull-Rom), PNG or JPEG 90; at most 65 Mpx, 16 384 px a side and an estimated 512 MiB to fit (a progressive JPEG or 16-bit PNG less; a crafted lossless WebP's Huffman tables unbounded upstream); pictures filed under an id stay byte-exact |
