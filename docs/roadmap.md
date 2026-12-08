# Roadmap

Update the checkboxes as work lands. Acceptance criteria are the definition of done for each
milestone. ⚠ = assumption to verify in a spike before relying on it.

## S1 — Simplification (decided 2026-11-19)

An audit looked for decisions that cost more code than they return. Six were changed; the work
below comes before new features. Order: CI image build, one update path, engine spike.

- [x] Platform scope (ADR 0023): no iPad, no macOS program, no Windows parish PC. Removed: the
  iPad Simulator workflow, the `safari-ipad` engine in the e2e harness,
  `deploy/windows/start-pilot.ps1`, `just cross-win`, `sursum-server.exe` in CI and releases
- [x] Public repository (ADR 0011 amendment): history checked for secrets and song texts
  (2026-11-19, nothing found); visibility switched by the maintainer the same day
- [x] Applied for free signing of the Windows program (SignPath Foundation); declined
  (2026-11-22). The program stays unsigned (ADR 0020); Defender deleting the download is in D1
- [x] One level of rights (ADR 0024, 2026-11-19): admin mode removed (second PIN entry,
  `/api/admin`, `SessionInfo.admin`/`admin_remaining_s`, the countdown, the locks in Ustawienia,
  the per-device lockout); pairing, the PIN and revocation stay. Server and e2e tests rewritten;
  `just test`, `just test-wasm` and `just e2e` (Chromium, WPE, WebKitGTK) pass; the guide's
  Ustawienia screenshot retaken
- [x] Screen profile only from the calibration panel (ADR 0008 amendment, 2026-11-19):
  `[screen_profile]` in `config.toml` is ignored with a warning; e2e tests set zones with
  `SetScreenProfile`
- [x] Dead code removed (2026-11-19): `RemoteState.sections` and `Program::sections`,
  `ClientMsg::Log` and `sursum_client::report`, `ScreenState.theme` with `Theme` and `TextAlign`
  (the fixed style is `sursum-slide/src/theme.rs`), `.devcontainer/`. A screen page of an older
  build cannot read the new snapshots: the pilot Pi's kiosk needs one restart after updating
  (`docs/protocol.md`)
- [x] Image and `.sursum-system` built by CI on an arm64 runner (the M4 and M7 items below):
  `release.yml` builds, signs and attaches them for a `v*` tag; `image.yml` builds an unsigned
  trial (throwaway key) in pull requests that change `image/`, `deploy/`, the justfile or the
  system updater, and by hand (ADR 0022 amendment). First trial 2026-11-20: 11 minutes natively
  on `ubuntu-24.04-arm`, image 3.8 GB, update 561 MB. First release v0.2.0 (2026-11-20):
  `sursum-v0.2.0.img.zst` 1.07 GB, `.sursum-system` 588 MB, signed and checked in CI
- [x] One update path (ADR 0022, built 2026-11-20): `sursum.service` runs the system's
  `/usr/lib/sursum/sursum-server`; the server copies the database when it stages an update and
  `sursum-system-check.service` (before the server, as its user) puts it back after a failed
  trial if the schema rose (closes the M7 item about shared state); removed `.sursum-app`,
  `bundle …`, `releases/`, `POST /api/update`, the program half of the remote's update views,
  `just app-bundle`, `just deploy`, `deploy/pi-manual/`; developers use `just try <host>` (binary
  in `/run`, runtime drop-in, ADR 0022 amendment); `docs/releasing.md` and the guide rewritten.
  ⚠ Not yet on hardware: `just try`. The image with the server in the system and a rollback
  that restores the database ran on the pilot Pi on 2026-11-24 (R1, "System update safety")
- [ ] Reflash the pilot Pi with the new image and start clean (PIN, church, OpenSong import,
  calibration, logo; ADR 0022 amendment)
- [x] WPE-on-DRM spike (ADR 0009 amendment of 2026-11-19): rebuild sid's `wpewebkit` 2.54 for
  trixie arm64 in CI; spike image with `WPE_PLATFORM=drm MiniBrowser --fullscreen
  --bg-color=black` and no cage, sent to the pilot Pi as a system update; check start without a
  compositor, forced 1080p60 after a late TV and a replug, no cursor, web process death, boot to
  first frame, RAM after 8 h, crossfade, system size. Then an ADR: switch (and delete cage,
  seatd, `wlr-randr`, `kiosk-session`, the cursor theme, the policies; move the WPE tests to
  2.54 with MiniBrowser) or stay on Chromium for good (and delete the WPE tests and cog)
  Built so far (2026-11-20): `wpewebkit.yml` rebuilds sid's source package for trixie arm64
  (artifact `wpewebkit-debs`); `just image n wpe` swaps the kiosk layer for
  `sursum-kiosk-wpe` (MiniBrowser, `WPE_PLATFORM=drm`, no cage, version suffix `+wpe`);
  `spike-wpe.yml` (by hand on main) builds it signed as a system update for the pilot Pi.
  On the pilot Pi (2026-11-25, a local `just image n wpe` of v0.3.0, against the v0.3.0 release
  with Chromium): the package does not declare what MiniBrowser and the web process need at run
  time (`libwpebackend-fdo-1.0-1`, `bubblewrap`, `xdg-dbus-proxy`, `libgles2`; two trials rolled
  back by themselves before the layer named them and checks them at build time). Then WPE on DRM
  ran without cage, seatd or a cursor theme and passed the trial. Measured: system image 429 MB
  (Chromium 549 MB), kiosk 241 MB PSS (Chromium 524 MB), screen connected ≈ 10.5 s after the
  kernel started (Chromium ≈ 13 s), boot black → logo without Chromium's gray frame, 1080p60 kept
  from the kernel (cage first switched to the TV's 4K30), smooth crossfades, logo, no cursor,
  display off/on and HDMI replug fine. A killed web process is not restarted by MiniBrowser: the
  screen showed the logo or black until the screen guard restarted the kiosk (15.5 s). WebKit
  does not let a local `file://` page ask the server, so Chromium's `start.html` cannot keep the
  screen black here; the WPE unit instead starts the browser only once `/healthz` answers
  (`wait-for-server`) and opens `/screen/` directly: with the server crash-looping the screen
  stayed black and came back 0.5 s after the server did. Memory over time: a burst of slide
  changes instead of 8 idle hours (below)
- [x] Switch to WPE (ADR 0027, 2026-11-25): MiniBrowser on DRM is the screen; cage, seatd,
  `wlr-randr`, `kiosk-session`, the cursor theme, Chromium's policies and kiosk unit and
  `start.html` removed; `just image` always builds it (`just wpe-debs`, image.yml and
  release.yml fetch the packages); `spike-wpe.yml` removed. The wait for the server runs
  inside the kiosk's `ExecStart` and the trial is ordered after the server only (in
  `ExecStartPre` a server that never answered held the trial and its rollback forever); checked
  on the Pi 2026-11-25: a release whose server never starts stayed black and rolled back after
  3 min, a kiosk restart with the server down returns at once and stays black
- [x] Kiosk memory over time (pilot Pi, 2026-11-25; never measured for Chromium): an idle screen
  does not grow, so instead of 8 idle hours a driver paired like a tablet sent 2,000 slide
  changes over 7 items (one per 0.7 s, crossfade 0.25 s) with 27 black and logo rounds, more
  than a month of services. Kiosk PSS: 228 MB before; +20 MB in the first 30 s; then about
  +1 MB per 100 changes in the web process (158 → 184 MB); 269 MB from 30 s after the burst,
  flat for 53 min. The browser and network processes stayed flat. Whether the kept ~40 MB is
  cache or a leak is open (a second burst would tell: a plateau near 270–280 MB is cache);
  even as a leak it is ~3 MB per service against 3.6 GB free, and the kiosk restarts at every
  reboot and system update
- [x] After the switch: ~~the WebDriver screen tests on WPE 2.54 with MiniBrowser instead of 2.48
  through cog~~ (done 2026-11-25: headless MiniBrowser from Debian forky's 2.54.3-1, the same
  source as the device's rebuild, in its own image `e2e/wpe.Containerfile`; cog removed; the
  screen tests now run at 1920×1080; ADR 0015 amendment); keeping the rebuilt packages durably
  is built (2026-12-02, ADR 0027 amendment): `wpewebkit.yml` publishes each build on main as a
  pre-release `wpewebkit-<version>`, and `image/wpewebkit.sha256` pins its tag and SHA-256 sums,
  which `just wpe-debs` (image.yml, release.yml) checked; the pinned build was published once
  on 2026-12-02, before #54 was merged (`run_id` 45705951325, the one-time step in the ADR 0027
  amendment); ~~still open: rebuild when sid has a new
  version~~ (moot: WPE left the device with ADR 0032 on 2026-12-04, and the pre-release was
  deleted the same day); ~~consider a shorter screen guard grace, since MiniBrowser does not restart a
  dead web process (15.5 s of black or logo on the Pi)~~ (done 2026-11-29: 11 s by default, the
  smallest whole second above a screen's longest reconnect)
- [x] Smaller findings of the audit (2026-11-20): `ImageFit` and `Deck.background` removed
  (pictures always whole, layers black in `slide.css`); the Windows build is `just desktop-windows`
  in both workflows (one build id from the justfile); `OpenForDevelopment` and `LocalOwner` are
  one mode, `AccessMode::Local` (loopback only, never a PIN; ADR 0020 amendment); the demo set
  was fixed in Y1.6a. Kept on purpose: `.sursum` and `.sursum-backup` (sharing between places
  by merging versus restoring one device exactly, with its calibration and settings)

## R1 — Fixes from the external review (2026-11-22)

An external review of main was checked claim by claim; what held up is fixed in these steps.
- [x] Sunday safety: black never shows the logo; a rejected command leaves the program as it
  was; steps skip a song deleted from the library; the ghost position is kept by neighbour ids;
  calibration ends when its remote disconnects (ADR 0008 amendment); Space/Enter press a
  focused button, Ctrl/Alt/Meta shortcuts are left to the browser, Esc cancels learn mode and
  closing the key settings ends it; a WebSocket client counts as gone after 30 s of its own
  silence (snapshots no longer keep it alive) and messages are size-limited; the screen drops a
  transition overtaken by a newer snapshot; the screen guard stops at shutdown
- [x] Remote reactivity and live UX (memos and keyed lists, editor double save, left-hand phone
  strip, WebSocket client reconnect on silence)
- [x] Editor and import data integrity (editor round trip keeps leading-space lines, blank
  lines with spaces, zero-area zones and a zone cap, tolerant OpenSong parsing)
- [x] Server robustness and Windows (directory sync on Windows, Windows tests in CI, picture
  cleanup across all sets, storage errors reported, uploads off the async workers, atomic
  backups)
- [x] System update safety (pre-update database copy outside the backup rotation, cleanup of a
  failed stage, a trial health check that needs the screen); run on the pilot Pi on 2026-11-24:
  a normal update was committed, a release that raised the schema and exited rolled back with the
  database restored, and no copy was left behind either time
- [x] Release and licence (actions pinned by SHA, no SSH key in public images, package manifest
  and written offer for GPL sources)
- [x] Protocol cleanup (slide part info, version views with number and order, import problem
  codes) and docs/CI hygiene: `Slide.part` (section kind, number and piece, page, picture,
  pause) replaces the label code the remote parsed together with the slide key; song versions
  in the review carry the songbook number and the order, and versions come best first;
  `ImportReport.problems` are `ImportProblem` codes worded by the remote; `docs/protocol.md`
  corrected (snake_case names, missing commands and fields, the stale check)
- [x] The screen showed Chromium's "This site can't be reached" page whenever the kiosk started
  while the server did not answer (seen during the failed trial on the pilot Pi; also after a
  server crash or a slow boot), against hard rule 3. The kiosk now opens a black page on the
  system (`deploy/kiosk/start.html`) that opens `/screen/` once `/healthz` answers, and the screen
  app reloads only when the server answers. Checked on the pilot Pi (2026-11-24) with a
  crash-looping server: the screen connected 0.5 s after the server came back. ~~Not yet tried in
  the WPE spike image.~~ (Cannot work on WebKit, which keeps a `file://` page from asking the
  server; see S1.) The same test showed the live slide for a moment when the screen page
  loaded under black (the first overlay faded in like any later one); the first snapshot's
  overlay now appears at once. (Since ADR 0027 the WPE kiosk waits for the server instead of
  `start.html`.)
- [x] A rollback left empty `-shm`/`-wal` files next to the database moved to `rolled-back/`;
  now only the database and a WAL with pending changes are moved
- [x] The damaged-database restore failed on Windows (os error 5): the restored file was flushed
  through a read-only handle, which Windows refuses; files written by others are now synced
  through a writable handle and the tests run on Windows again

## R2 — Fixes from the code review (2026-11-29)

Four reviewers (one per area) read all of main; what held up when checked against the code is
below, and the docs they found wrong were corrected the same day. Decided with the review: the
church devices have no reliable clock (no RTC battery, no time server), and a dead WPE web
process should be back in about 10 s instead of 15.5 s.

- [x] A. The program position survives a restart after the active set was switched while a
  slide of the old set was live (`save_program` stored the active set); the screen shows black,
  not the old slide, when a snapshot has nothing live (#39)
- [x] B. The remote never panics when a view closes during a debounce or a request (disposed
  `StoredValue`s in `spawn_local`); `Stage` no longer leaks its resize-observer callback; a transition
  overtaken during its first frame gives up; the client's timers use `performance.now()`; a
  preview unmounted while fonts load caches no font size (#40)
- [x] C. Set changes are written before they are applied, and a failed write is refused as
  `storage_failed` instead of reported as done; a device whose last set was deleted starts again
  (it could not before) (#35)
- [x] D. Nothing orders or expires by the wall clock: backups rotate by sequence number, not by
  their timestamp (after a clock step back, pruning deleted the newest); fresh uploads are kept
  from the clean-up by the monotonic clock; ADR 0030 records that the device has no reliable
  clock (#37)
- [x] E. A WebSocket send that cannot complete ends the session (so the screen guard acts); the
  server stops gracefully on SIGTERM; a backup restore is refused while an update installs or is
  on trial, and the maintenance lock is held until the work and the restart are done; an
  interrupted system-update upload leaves nothing behind; the screen guard's grace is 11 s (a
  working screen may take 10.25 s to reconnect) (#38)
- [x] F. Editor and OpenSong edge cases: no warning for a `||` line, `---` in plain text is an
  optional break, an empty first `<title>`/`<lyrics>` does not hide the second, empty sections,
  decoding warnings for set files, real calendar dates in `is_set_date`
- [x] G. Program edge cases: `next_step` with only unplayable items, `is_pause` from the frozen
  deck (ADR 0005), the remote's previous/next item from the server rather than worked out in the
  browser (hard rule 1)
- [x] H. Pictures from `.sursum` files and device backups are checked before they are written; a
  non-ASCII `Host` or `Origin` header is refused (#42)
- [x] I. Polish texts outside `Msg` moved into it; the desktop program logs a failed window; the
  update sheet cannot stay locked when the status names no version
- [x] J. Tests: snapshots of every `Command` and the editor/device DTOs; e2e with two browser
  remotes and the upload flows; the WPE pass of `just e2e` runs only the screen suites; search
  measured on the Pi without the per-song allocations (built 2026-11-30: measured on the laptop,
  see M2; the Pi measurement stays open there)
- Also fixed on the way: `curve25519-dalek` 5.1.0 for RUSTSEC-2026-0620 (#41; our builds never
  used the affected AVX-512 backend), and two flaky tests (the OpenSong ZIP import test raced a
  display-power snapshot; the look-ahead test on WebKitGTK raced the first scroll to the live row)
- [ ] Follow-up: CI's WebKitGTK pass failed
  `a_pedal_key_can_be_learned_and_page_keys_work_even_while_typing` ("learn mode") twice on one
  head of #44, not reproduced locally (one local run failed it differently, on a stale element);
  if it comes back, make the click on "Naucz" wait until the key panel has stopped
  scrolling

### Before the first Sunday

What still stands between the code and the first service, gathered from the sections below:
display power (CEC or PJLink) and the screen's real resolution in both churches (M1); the Tulce
pillar zone and the last pew (M4); a full service with the pedal on the parish tablet,
including the on-screen keyboard (M5) and the Android launcher's checklist on a real Android 17
tablet, with downloads inside the app (A1); power cuts (M4); late display and HDMI replug on the
churches' real displays (M4; both passed on the pilot's TV with the native screen, T1); the
diagnostic boot and `just try` run once; the Windows first run and the Microsoft Store submission
(D1, ADR 0033); and the setup itself: two devices and a spare card, router
reservations, a clean start (PIN, church, OpenSong import, calibration, logo) and one `.sursum`
round trip between both devices and the Windows program.

## Y1 — Synchronizing songs and sets (ADR 0025)

A song or a set keeps its identity and gets versions; when it was changed in two places the
version with more changes is current on every device and the other waits on a review list. Sets
belong to a church, have a date and travel with their pictures in the same `.sursum` file;
conflict copies ("kopia ze scalenia") go away. No migration of existing data. Plan and work
packages: [plan-sync.md](plan-sync.md).

- [x] Y1.0 ADR 0025 and the plan (2026-11-19)
- [x] Y1.1 (with the song part of Y1.2): versions in `sursum-core` with property tests
  (`versions.rs`); schema numbering restarted above 100, databases and device backups of earlier
  builds refused (`older_version`); songs saved, loaded and deleted through versions
  (`db/songs.rs`, bodies as JSON with sorted keys, whatever `serde_json` features the build
  has); the editor sends `base_version` and gets `Conflict` if it was replaced; `.sursum`
  format 2 for songs with merge and report; the two-church scenario, the text typed back, a
  deletion against a change and stale files as tests; conflict copies removed (2026-11-19).
  Not yet run on the pilot Pi (its data folder must be emptied first)
- [x] Y1.3 Review of songs changed in two places (2026-11-20): `songs_to_review` in the
  remote's state, a mark in search results, the "Pieśni do przejrzenia" line in the Zestaw and
  Pieśni views, the comparison of versions with "Zostaw tę" (`/api/songs/review`,
  `/api/songs/{id}/versions`, `/api/songs/{id}/keep`); server and e2e tests (Chromium,
  WebKitGTK). Editing a version that lost before keeping one is not offered: keep one, then edit
- [x] Y1.4 OpenSong import under the same rules (2026-11-20): an import builds on what the
  previous import of the song made on this device, or on a first version shared by every
  device; importing an old folder again never undoes a correction nor brings back a deleted
  song; a new text next to a correction made in sursum waits for review
  (`ImportReport.to_review`)
- [x] Y1.5 Churches (2026-11-20): a church is a versioned document (`db/churches.rs`) whose
  id comes from its first name (`sursum-core::churches::church_id`, folded like the search);
  the first-start form asks for the church's name (`PairRequest.church`, `church_missing`);
  `RemoteState.church` and `churches`; commands `NameChurch` (create or rename) and `UseChurch`;
  Ustawienia → Kościół; churches travel in `.sursum` files (`churches.jsonl`). Sets are not yet
  tied to churches (Y1.6)
- [x] Y1.6a Sets as versions (2026-11-20): every set change saves a version (`db/sets.rs`, the
  old set tables dropped); sets carry an optional date (`NewSet.date`, `DateSet`,
  `is_set_date`) and their church; the list shows drafts first, then by date, latest on top;
  "Nowy zestaw z tego" (`CopySet`: a new set, new item ids, becomes active); a device shows its
  church's sets (and those made before the church was named, which naming adopts); the demo set
  is made once, on the first start, with an id of its own; imported OpenSong sets are per church
- [x] Y1.6b Sets and their pictures in the `.sursum` file (2026-11-20): `sets.jsonl` with
  every church's sets, `assets/<id>` checked against their contents; the export and the merge
  upload go through temporary files (also Y1.2's rest); report lines for sets and pictures in
  the remote; tests for sets moving, a set changed in two places and pictures (dry run
  included)
- [x] Y1.6c Set review (2026-11-20): sets changed in two places are marked in the list and
  above the Zestaw view's items; the comparison lists each version's items and keeps one
  ("Zostaw tę") with the items marked "Dodaj" from the other (`KeepSetVersion`,
  `GET /api/sets/{id}/versions`, `sursum-core::set_review`); server and e2e tests
- [x] Y1.7 Zestaw view in the desktop program (2026-11-20): the tab Zestaw next to Pieśni;
  "Zestawy kościoła" chooses the church (`UseChurch` there only changes which sets are listed and
  whose new sets are); "Pokaż teraz" and "Przywróć z kopii" are not offered; server and e2e
  tests (a set prepared at home reaches its church and stays hidden in the other)
- [x] Y1.8 Operator guide (2026-11-20): the section Synchronizacja (one file, any direction;
  what travels; more changes win; review; deletions; dates), preparing sets at home, the
  Kościół setting; Ustawienia → Baza pieśni renamed Synchronizacja with "Zapisz plik" and
  "Wczytaj plik" (the plan's section 8); new remote screenshots
- [x] Y1.9 Compacting the ancestors of versions (2026-12-02, ADR 0025 amendment): schema 104
  keeps ancestor lists on heads only, so a document's rows grow linearly with its saves, not
  with their square; rules, version ids and `.sursum` files unchanged (a head still lists every
  version it replaces, which heads-only files need); property tests against the rules computed
  in memory and a size test (`db/versions.rs`)

## M0 — Skeleton

- [x] Git repository, `.gitignore`, `.gitattributes`, `.editorconfig`
- [x] License (GPL-3.0-or-later), README, CONTRIBUTING (DCO), `fixtures/LICENSES.md`
- [x] Guidance files (`CLAUDE.md` ×4), docs, ADRs
- [x] ~~Devcontainer definition~~ (removed 2026-11-19: never built) (Debian trixie: rustup + `wasm32-unknown-unknown`, trunk 0.22, wasm-bindgen-cli 0.2.130, binaryen, leptosfmt, chromium + chromium-driver, cog + wpewebkit-webdriver; no Node/Python). Not yet built/tried in VS Code; zig + cargo-zigbuild still to add
- [x] Browsers image for e2e (`e2e/browsers.Containerfile`, podman, host network): Chromium 156 + chromedriver, cog 0.18.4 + WPEWebDriver (WPE WebKit 2.48.3) + Mesa; since P2 also WebKitGTK 6.0 with its WebDriver under Xvfb
- [x] Cargo workspace: `sursum-protocol`, `sursum-core`, `sursum-formats`, `sursum-server`, `sursum-slide`, `sursum-client`, `apps/screen`, `apps/remote`, `e2e`; `default-members` = native crates; `rust-toolchain.toml`, `deny.toml`
- [x] Leptos 0.8 CSR apps with Trunk (`index.html`, `Trunk.toml` with `/ws` proxy; WebSocket upgrade through `trunk serve` verified)
- [x] rust-embed serving both `apps/*/dist`; `allow_missing` verified (server compiles without a frontend build; `/screen/` then serves a black page)
- [x] Bundled OFL fonts in `assets/fonts/` with `LICENSES.md` (Lato 400/700, latin + latin-ext)
- [x] `justfile`, SPDX check script, `deny.toml` (licenses, bans, sources, advisories pass)
- [x] Third-party license page (`cargo about` + fonts) at `/licenses`, linked from the remote
- [x] First WebDriver tests (thirtyfour 0.38 + chromedriver in the container)
- [x] Same tests on WPE WebKit: capability `wpe:browserOptions { binary: "cog", args: ["--automation", "--platform=headless", "--bg-color=black"] }` verified; WPE needs Mesa (`libgles2`, `libegl1`, `libgl1-mesa-dri`) or its renderer crashes
- [x] Cross-compilation verified locally with zig 0.17.1 + cargo-zigbuild 0.24.1: `aarch64-unknown-linux-gnu.2.36` and `x86_64-pc-windows-gnu` (both 11 MB with the apps embedded)
- [x] GitHub Actions CI, running on GitHub since 2026-11-16 (`just test-wasm` added 2026-11-16) (fmt, leptosfmt, clippy native + wasm32, `cargo test`, wasm-bindgen-test, trunk build + WASM size report, WebDriver e2e (Chromium; screen subset also on WPE, blocking), cargo-deny, cross builds)

**Done when:** `just dev` gives auto-reload for both apps with a working WS echo using
`sursum-protocol` types; `just build` produces one binary serving both apps; the first WebDriver
test passes in Chromium and WPE; CI is green.

## M1 — Screen, remote and one song on a laptop

- [x] `sursum-protocol`: messages and snapshots with `insta` JSON snapshots
- [x] core: song model, slide compiler, program state machine (next/prev/goto/overlay, Stale rule, frozen deck), PD + synthetic demo songs
- [x] Public-domain starter library: 215 Polish and Latin hymn texts from Mioduszewski's *Śpiewnik kościelny* (1838–1849) and *Pastorałki i kolędy* (1843) in `library/public-domain/` (OpenSong, license in `<copyright>` and hidden `;` comments, `LICENSES.md`, `REJECTED.md`), `just library-zip` for the remote import; doubtful readings listed for a human check
- [x] core: `content_region` (exclusion zones) and `ScreenLayout` in the snapshot; profile from `config.toml`
- [x] server: state actor, `watch` fan-out, `/ws/screen`, `/ws/remote`, Origin check, local-network guard, `runtime_state` with `boot_id` (migrations hand-rolled with `PRAGMA user_version`: `rusqlite_migration` 2.7 requires rusqlite 0.41)
- [x] `sursum-slide`: `Stage`, `LayeredStage` (A/B + overlay + masks), `fit_deck` (pure algorithm + DOM measuring), local fonts
- [x] `sursum-client`: WebSocket with reconnect (backoff + jitter), heartbeat, Hello/Welcome, build-id reload. No stale-`rev` dropping: messages arrive in order per connection and server revisions restart after a server restart, so clients apply every snapshot
- [x] remote: current/next preview, next/prev, item prev/next, section chips (now slide tiles, ADR 0017), set list, BLACK/LOGO, pedal keys (PgDn/PgUp/arrows/space/B). UI texts via a compile-time message enum (`apps/remote/src/messages.rs`); `leptos_i18n` deferred until a second language is needed
- [ ] On-site display power spike: `cec-ctl` on both displays (on / standby / power status), projector LAN (PJLink) and RS-232 check in Tulce; record result in ADR 0012
- [ ] Hardware spike on a Pi 5: cage + Chromium (replaced by WPE on DRM, ADR 0027) ran on the pilot Pi 5 (2026-11-17, see M4: flags and policies ✓, cursor ✓ transparent theme, forced 1080p60 ✓; first boot showed black, then the logo). Still open: white flash ⚠, a brief gray frame at boot before the logo under Chromium (gone with WPE, which boots black → logo; seen 2026-11-24 after the firmware and kernel's black; also with the kiosk opening `/screen/` directly, but not on kiosk restarts, which do the same 4K30 → 1080p60 mode change) and crossfade smoothness, checked with an HDMI capture, and a first look at the Tulce pillar. ~~The WPE comparison waits for a WPEPlatform launcher (cog is legacy, ADR 0009 amendment)~~ (done 2026-11-25 with WebKit's MiniBrowser on DRM, S1; WPE replaced Chromium, ADR 0027)
- [x] Screen WebDriver tests pass on WPE locally; cross-engine fit test (WPE screen vs Chromium remote) passes. Blocking in CI once CI runs

**Done when:** WebDriver tests pass (black first frame; last slide stays on disconnect; reconnect
without a transition; one font size per song; preview matches screen font size and line count;
text never enters an exclusion zone); manual run on a Linux laptop + Android tablet.

Status 2026-11-16: all listed WebDriver tests pass on Chromium and (screen) WPE WebKit; the
manual run on a laptop + tablet and both hardware spikes are still open.

## M2 — OpenSong import, library, search, editor

- [x] `sursum-formats`: OpenSong songs, import report, idempotent re-import; CLI `sursum-server import-opensong <Songs dir>` (875 real songs, 0 failures)
- [x] ZIP upload of an OpenSong folder from the browser (`POST /api/import/opensong`, backup first, library reloaded, one-line report in the remote)
- [x] Extended OpenSong conventions checked against a real Polish library (see [opensong-format.md](opensong-format.md)); numbered lines still ⚠
- [x] SQLite schema (migration 2: `songs` with revisions, `song_history`; replaced by the `versions` table, ADR 0025)
- [x] Backups (`VACUUM INTO`, 14 kept, at startup and before imports), `quick_check` at startup + automatic restore of the newest backup (damaged file kept in `corrupt/`)
- [x] Whole-device backup (ADR 0018): `.sursum-backup` with the database (without PIN and paired devices) and all pictures, download from any remote, restore in admin mode staged and applied at the next start (device keeps its own credentials, replaced database kept in `backups/`); unused pictures removed only on request (admin, count first, hold to confirm)
- [x] In-memory search with Polish folding (ł!) and ranking; remote search panel with Show now / Add / Edit.
  Speed over 5000 synthetic songs of 40 lines, six queries covering every rank path including the
  all-words fallback that a query matching nothing runs for every song (`search_speed_with_5000_songs`,
  release build, laptop with an Intel Core Ultra 7 258V, 2026-11-30, busy with other builds, so
  rough): mean ≈ 5 ms, p95 ≈ 9 ms per query; before the fallback stopped allocating per song,
  p95 ≈ 13 ms (the earlier "~1.2 ms" timed a single query). Ties are ordered by song id last.
  Not yet measured on the Pi
- [x] Keyboard-friendly song editor (OpenSong markup, `---` optional break) with server-compiled preview drawn by `sursum-slide`; revision history and optimistic locking (conflict detection)

**Done when:** every convention has a synthetic fixture test; the real parish library imports
locally without critical errors; search by number/title/fragment works regardless of diacritics;
p95 < 30 ms for 5000 synthetic songs (laptop) and measured on the Pi; a new song can be entered
without a mouse.

## M3 — Sets, live editing, pairing, shared library

- [x] Persistent sets (create, activate), live editing (move, hold-to-remove, undo), frozen program with ghost position, "Show now", announcements (text items), the parish logo for the LOGO button (admin upload, drawn inside the content area, pre-decoded), pictures (content-addressed uploads in `<data>/assets/`, PNG/JPEG/WebP, decoded before the fade) and pauses (blank items); pictures travel in whole-device backups (ADR 0018), not in `.sursum` files
- [x] Remote: two-column landscape layout (previews left, library/set right, controls bottom)
- [x] Remote: "#" keypad to jump to item N of the set (plan §7), no system keyboard needed
- [x] OpenSong set import (folder and ZIP): songs by path/file name/title, `presentation` override, custom and scripture groups as text items, image groups reported; re-import replaces the set
- [x] Multi-remote `Stale` rule (M1)
- [x] PIN pairing: `sursum-server set-pin`, salted hash, rate-limited `/api/pair` with doubling lockout, `HttpOnly; SameSite=Strict` device cookie (only its hash stored), protected `/ws/remote` and `/api/*`, pairing screen in the remote; screen stays open; a device without a PIN is closed and its first remote sets the PIN (`/api/setup`, ADR 0016 amendment), `--open-without-pin` for development only
- [x] Roles (admin mode removed 2026-11-19, ADR 0024): paired remote = operator; admin mode by entering the PIN again (15 min, memory only) for import, merge, calibration and the device list; revocation closes the remote's session at once (ADR 0016)
- [x] Deleting songs (admin, hold in the editor): soft delete with history kept; tombstones travel in `.sursum` files and delete only the same or an older version on the other device; histories from merged files are remembered, so stale files never resurrect or duplicate songs; merge and import run as one transaction
- [x] `.sursum` library file (merge rules superseded by ADR 0025, roadmap Y1): export (`GET /api/library/export`, ZIP with `manifest.json` + `songs.jsonl` incl. revision history), merge with mandatory dry run in the remote; fast-forward by ancestor hashes, newer-local kept, conflicts stored as a copy, backup before merging (sets, the logo and pictures are not carried yet; songs and their deletions are)
- [x] Screen calibration panel: hold to open, test card on the screen and the tablet, drag a zone or type exact numbers, safe area margins; stored in settings, validated on the server (ADR 0008 amendment)

**Done when:** WebDriver tests prove set edits never change the screen; simultaneous "next" from two
remotes advances once; merging two libraries with a planted conflict yields a correct report and
no data loss; the pillar zone can be set from the remote in < 2 minutes.

## P1 — Windows pilot (dropped, ADR 0023)

Closed on 2026-11-19 without a run: the device image works on the pilot Pi 5, so the first
services run on the Pi with the OpenSong PC as plan B. `deploy/windows/start-pilot.ps1` (written,
never run on Windows) is removed.

- [x] Operator guide in Polish: `docs/operator-guide-pl.md`

## M4 — Raspberry Pi deployment

- [ ] Device image with rpi-image-gen (ADR 0013): `trixie-minbase-ab` + `image-rota`, layers `sursum-kiosk` and `sursum-device`, slot-shared `/var/lib/sursum`, pinned tool version. Written (`image/`, `just image`, rpi-image-gen v2.9.0 in a podman container; ADR 0013 amendment of 2026-11-17: SSH key only, Ethernet only, preferred resolution, black boot) first build (about 12 min through QEMU) and first boot on a Pi 5 checked (2026-11-17): black screen then logo, all services up, release 0.1.2 committed after its trial, read-only root, kiosk localhost only, firewall, 64M journal, device backup restored. `sursum.local` works (Chromium on Linux, Android without a VPN); it fails in a Flatpak Firefox (no mDNS in the sandbox) and with Tailscale's DNS on, noted in the operator guide. Open: image is Pi 5 only (a Pi 4 blinks 7 times: no kernel), diagnostic boot switch (`just image y`: firmware rainbow, kernel and systemd messages instead of black) ⚠ not yet built or booted. The data partition now grows to fill the card before its first mount (`sursum-grow-persistent`; checked on the Pi 5: 512M image partition grew to 26 GB on a 32 GB card, the second boot was a no-op; image 4 GB instead of 7.8)
- [x] Server side of the screen guard (plan §11.3): `[screen_guard] restart_command = [...]`, `grace_s` (default 15 s; 60 s after startup) in `config.toml`; only a screen on this machine (loopback: the kiosk) counts; remotes warn while none is connected
- [x] Screen guard on the device: `/etc/sursum/config.toml` sets `restart_command = ["touch", "/run/sursum/restart-kiosk"]`; `sursum-kiosk-restart.path` restarts the kiosk as root (no polkit or sudo in the image; the server stays unprivileged). The server reads the image's `/etc/sursum/config.toml` (`SURSUM_SYSTEM_CONFIG`) before the data directory's `config.toml` checked on the Pi (2026-11-17): renderer killed, the guard asked 15 s later and the kiosk restarted
- [x] Server side of the systemd watchdog: `Type=notify` readiness and `WATCHDOG=1` pings only while the state actor answers (checked under systemd on a desktop); `deploy/systemd/sursum.service` is the unit the image installs
- [x] In the image (first item above, booted on the Pi 5): systemd units, silent black boot (no splash image, decided 2026-11-17), forced HDMI mode (instead of a fallback EDID file), nftables, Avahi, the screen guard as the kiosk watchdog, hardware and systemd watchdogs
- [x] Screen resolution, decided 2026-11-17 (ADR 0013 amendment): HDMI0 forced to 1080p60 (`video=HDMI-A-1:1920x1080@60D` in the kernel command line keeps the connector on; cage ignores it for its mode, so `deploy/kiosk/kiosk-session` sets and keeps `SURSUM_SCREEN_MODE=1920x1080@60` with `wlr-randr`; checked on the Pi with an LG 4K TV: runtime switch from 3840×2160@30 to 1920×1080@60 works). Image v0.1.0-36: cage sets the TV's 4K30 at start and kiosk-session switches to 1080p60 before Chromium starts (the page only ever shows in 1080p) checked on the Pi with the LG TV (2026-11-17): 1920×1080@60 stays after the TV is switched off and on and after an HDMI replug (cage kept the mode; kiosk-session is the safety net), CEC comes back too. (Since ADR 0027 cage, `kiosk-session`, `wlr-randr` and `SURSUM_SCREEN_MODE` are gone: WPE on DRM keeps the kernel's mode)
- [x] Release workflow for `v*` tags (`.github/workflows/release.yml`, [releasing.md](releasing.md)): card image and signed system update built on arm64, Windows binary, GitHub release (v0.1.0 with a bundle; v0.2.0 with the image, ADR 0022)
- [x] Image build in CI on arm64 (`ubuntu-24.04-arm`, `sudo podman` privileged, 11 minutes); artifacts `.img.zst` and `.sursum-system` (ADR 0019; rpi-image-gen's `.update.tar.zst` is not used)
- [x] ~~Signed application bundles~~ (removed 2026-11-20, ADR 0022), core (ADR 0013 amendment): `.sursum-app` ZIP with Ed25519-signed manifest, `bundle keygen/create/install/rollback`, DB backup before switching, atomic `current`/`previous` symlinks, `just app-bundle`
- [x] ~~Bundles on the device~~ (removed 2026-11-20, ADR 0022), server side (ADR 0013 second amendment): trial with a start-counting guard run from the previous release (`ExecStartPre`), automatic rollback incl. the database copy when the schema changed, self-commit after 30 s healthy, upload from the remote (admin, "O programie") with restart into the new release, outcome shown in the remote, `just deploy <host> <version>`; checked with a systemd user unit (crash and hang both roll back)
- [x] ~~Interim hand install~~ (removed 2026-11-20, ADR 0022) for a pilot Pi 5 on Raspberry Pi OS Lite (`deploy/pi-manual/`): script, kiosk unit after the rpi-image-gen `webkiosk` example; run on the pilot Pi 5 (2026-11-17). Kiosk unit, policies and cursor generator are shared with the image in `deploy/kiosk/`
- [x] Kiosk cursor: cage (0.3.1 on Raspberry Pi OS) draws its cursor in the middle of the screen even without a mouse and has no option to hide it; and Chromium sets its own cursor after every page reload (from the default/Adwaita theme, e.g. `progress`); the pilot gives the kiosk a private `XCURSOR_PATH` whose `sursum-blank`, `default` and `Adwaita` themes hold one transparent pixel under every cursor name; confirmed on the pilot Pi 5 (no cursor after kiosk start and after two page reloads, 2026-11-17). The `sursum-kiosk` image layer runs the same generator (`deploy/kiosk/blank-cursors.sh`). The black overlay is composited from page load (`will-change: opacity`); the one-frame flash of full-brightness text at the first black did not recur on the Pi afterwards. (Since ADR 0027 there is no cage and no Chromium; WPE on DRM draws no cursor, and the cursor themes and `blank-cursors.sh` are removed)
- [x] `sursum-kiosk` layer (`image/layer/sursum-kiosk.yaml`): Chromium managed policies, short command line, transparent cursor theme, localhost-only network for the kiosk unit (as in `deploy/pi-manual/`; all confirmed on the pilot Pi 5, 2026-11-17: no push-messaging requests after the block, screen and remote work, no cursor or browser UI). Since ADR 0027 the layer installs WPE's MiniBrowser on DRM instead; Chromium, its policies and the cursor theme are removed
- Moved to S1 (ADR 0009 amendment of 2026-11-19): the WPE-on-DRM spike with a rebuilt 2.54 package and WebKit's own MiniBrowser, without waiting for Debian 14; a Rust launcher only if MiniBrowser is unsuitable (done: MiniBrowser on DRM is the screen, ADR 0027)
- [ ] PoE evaluation
- [x] Display power, PJLink part (ADR 0012 amendment): codec checked against the JBMIA 1.04 example, background task with polling, state indicator, "on" tap and 1.5 s standby hold in the remote, tested against a fake projector (integration + e2e)
- [x] Display power, CEC part (ADR 0012 amendment of 2026-11-17; both churches' own displays are the open M1 item): `CecDisplay` on `cec_linux` (Image View On + Active Source, Standby, Give Device Power Status), `backend = "cec"` on by default in the image's `/etc/sursum/config.toml`, `/dev/cec0` through `SupplementaryGroups=video` checked on an LG 4K TV (2026-11-17): power state read, on from standby with input switch, standby

**Done when:** a device flashed from the CI image needs no manual steps beyond configuration (PIN,
address, screen profile) and `apt install` on it fails (read-only root); updates via the browser
work, a deliberately broken update rolls back by itself with the matching database, and an
update with a bad signature is rejected; power-on shows only black/logo then content (HDMI
capture); 100 power cuts without DB damage, logo + position after each boot; late projector power-on and HDMI replug pass; killed
server and kiosk recover in < 5 s, a dead web process in about 11 s (the screen guard's grace); Tulce pillar zone calibrated on site and text readable from the
last pew; in both churches the display turns on and to standby from the operator position and the
reported state matches reality in 20 consecutive tries (or a documented "unavailable" reason with
a hardware plan).

Status 2026-11-25: a release that raised the schema rolled back by itself with the database
restored on the pilot Pi (2026-11-24, R1). A killed WPE web process is not restarted by
MiniBrowser; the screen guard restarts the kiosk after 15.5 s (S1).

## M5 — Pedal and keyboard shortcuts

- [x] Default mapping, ignore key repeat, learn mode, per-device mapping (kept in the browser's `localStorage` — it belongs to the tablet the pedal is paired with and works without pairing; the plan's `devices.prefs_json` is not needed so far); in text fields only PageUp/PageDown act
- [ ] Android: on-screen keyboard with a hardware keyboard paired ⚠ (docs)

**Done when:** mapping tests pass; the organist runs a full service with a pedal only.

## UX — remote redesign (2026-11-17)

Three views (Msza · Zestaw · Ustawienia) with fixed regions, a live strip that keeps black one tap
away everywhere, and plain-text song entry (ADR 0017).

- [x] Layout screenshots at three sizes, operator and admin (`just remote-sizes`)
- [x] Server: gap after an item's last slide (device setting), showing lifts black/logo, `ShowNow` without duplicates, `next_step`, set rename/delete, song ids and numbers in the set view (ADR 0004 amendment)
- [x] Shared UI parts: tokens, one button class, sheet, toast, banner, hold button, PIN field with "show"; notices became toasts, dialogs became sheets, removal toasts offer undo
- [x] Shell and the Msza view: tabs, three layouts, now/slides/set/controls, problem banners, search sheet, live strip, button side, controls disabled without a connection; "#" keypad removed (e2e: `remote_live.rs`)
- [x] Zestaw view: set picker (newest first), new/rename/delete (hold), items always editable (tap opens the song card, never the screen), search that stays open with an "in the set" mark, "new song: <query>" when nothing is found, song card (e2e: `remote_sets.rs`)
- [x] Ustawienia view: screen (power, logo, calibration behind a confirmation), display (gap after an item), this device (button side, vibration, full screen, pedal keys), song library (export; merge and import with reports in a sheet), devices, about; admin items always visible with a lock that asks for the PIN in place
- [x] Editor: plain text (verses by empty lines, "Ref." refrains and repeats), buttons inserting a verse, refrain, bridge or slide break at the cursor, "how to write" help, order under "Zaawansowane", "Zapisz" as the main action, warnings as codes worded in Polish, unsaved-changes guard
- [x] Deleting a set can be undone from the toast (`UndoDeleteSet`)
- [x] ~~Admin mode counts down in the remote~~ (removed with admin mode, ADR 0024)
- [x] Docs: ADR 0017, operator guide rewritten with screenshots (`docs/images/remote/`, from `just remote-sizes`)
- [x] Review of the running remote (2026-11-18, ADR 0017 amendment): sheets leave the controls tappable and focus their field, the live strip fits one row on phones, the next-slide preview fits again after the tablet turns, green only for what is on screen, "Brak logo" without a logo, back gesture between views, editor actions always in view, local pairing dates and device-type names, equal admin rows, contrast of filled green and blue (e2e: `remote_live.rs`)
- [x] Removing the logo in Ustawienia → Ekran: **Usuń logo** (hold, then undo in the toast)
  sends `SetLogo` without a picture; "Brak logo" again and the logo button disabled. The logo
  cover needs a logo (`Program::settle_cover`): removing the logo while it is up, LOGO pressed
  without one and a reboot without one all give black, so a later upload never appears by itself
  (ADR 0003 amendment). Undo is the server's `UndoRemoveLogo`: it brings back the logo removed
  last, never over a newer one, and leaves the screen black; the clean-up of unused pictures keeps
  that picture while undo can bring it back (e2e: `remote_live.rs`, `screen.rs`)
- [ ] Compressed web apps (2026-12-02): `sursum-server/build.rs` stores brotli and gzip copies of
  the apps' text files, the server picks one by `Accept-Encoding` (with `Vary`, caching
  unchanged). The remote goes from 1.69 MB to 593 kB with gzip (429 kB brotli), the screen from
  645 kB to 211 kB (161 kB). WebKit and Chromium on a LAN address ask for gzip only. ⚠ Not yet
  measured on a real tablet or the pilot Pi

## M7 — Offline system updates

Since ADR 0022 (built 2026-11-20) this is the only update path: the server, the kiosk unit, the
browser (WPE WebKit's MiniBrowser since ADR 0027) and the kernel are all part of the read-only
system and change together with one `.sursum-system` file.

- [x] Mechanism decided and built (ADR 0019): own updater on the firmware's tryboot and rpi-image-gen's by-slot links; `.sursum-system` (signed ZIP of the raw boot and system images, `just image` writes it), upload from the remote (O programie, admin), root units with the read-only system's verifier write the other slot and reboot with `0 tryboot`, `finish-trial` commits after 30 s of healthy server and kiosk or reboots into the old slot; `panic=10`; unit and integration tests with fake slots; run on the Pi 5 (v0.1.0-36 → v0.1.0-37 committed; the tryboot restart needed `--reboot-argument`, fixed); the remote follows program and system updates in one locked sheet over every view; on the Pi 2026-11-18 a fully automatic update (v39 → v40) committed and a deliberately broken system (kiosk `/bin/false`) rolled back to v40 by itself
- [x] State shared by both slots (`/var/lib/sursum`) stays readable by the older slot after a
  rollback (rpi-image-gen warns about this): the database copy taken when the update was staged
  goes back if the failed system raised the schema (ADR 0022 amendment; unit test with fake
  slots; on the pilot Pi 2026-11-24 a release that raised the schema and exited rolled back with
  the database restored, R1)
- [x] `just image` also writes the matching `.sursum-system` (and verifies it)
- [x] The release workflow attaches it (first for v0.2.0)

**Done when:** a changed kiosk unit reaches an imaged Pi from the remote without reflashing, data
and pairing survive, and a deliberately broken system update boots back into the old slot by
itself. (All three met on the pilot Pi 5, 2026-11-18; CI has built the images since v0.2.0.)

## D1 — Desktop program (ADR 0020)

One program, `sursum`, with the server inside and the remote in its own window: for preparing
songs at home ("Zapisz plik", then "Wczytaj plik" in the church) and later for the parish PC.
Work packages and the spike's findings: [plan-desktop-and-ipad.md](plan-desktop-and-ipad.md).

- [x] Spike (branch `spike/desktop-shell`, 2026-11-18; merged into `main` as pull request #1 on 2026-11-19): crate `sursum-desktop`; Linux window on GTK 4 + WebKitGTK 6.0 built and run on Fedora 45 (the remote connects and stays connected); Windows window on `tao` + `wry` cross-compiles with `cargo zigbuild` (9.9 MB, GUI subsystem); clippy clean for both targets; `cargo deny` passes with one exception
- [ ] ⚠ Windows Defender flags the downloaded CI artifact (the ZIP with the unsigned `sursum.exe`) as a virus and deletes it right after the download (2026-11-19). Signing through SignPath was declined (2026-11-22). Way out (ADR 0033, 2026-12-02): the Microsoft Store, which signs MSIX packages itself and updates them. Built: a full-trust MSIX of the same build (`just msix`, manifest and logos in `crates/sursum-desktop/msix/`, version `vX.Y.Z` → `(X+1).Y.Z.0`), packed in the `desktop-windows` CI job with a non-blocking smoke test of the installed test-signed package, and from the tag in the release workflow (artifact `msix-store-<tag>`); the library moved to `%USERPROFILE%\Sursum` (AppData is deleted with the package); a Polish message box when WebView2 is missing; the Partner Center steps, the Polish listing, the GPL licence terms and the `runFullTrust` justification in [releasing.md](releasing.md#microsoft-store). Open, for the maintainer: the developer account, reserving the name and putting its identity into the manifest, a check of the package on a real Windows 10 and 11 PC (loopback from the packaged program is not settled by Microsoft's documentation), the first submission; then the guide's download step points to the Store. The plain `.exe` stays a release asset, unsigned
- [ ] ⚠ First run on Windows (the program starts, 2026-11-19; the rest not yet reported): the window opens, "Zapisz plik" saves a file, "Wczytaj plik" opens the file picker, closing the window ends the process; WebView2 present on the parish PC's Windows 10
- [ ] ⚠ Linux by hand: the "save as" dialog of the export, the file picker of the merge, a second start only raises the first window
- [x] The window behaves like a program: the web view's data in `webview/` beside the database, `sursum.log` (previous run kept as `sursum.previous.log`), a Polish message page instead of a silent exit (server failed, another copy running), one copy at a time through `sursum.lock` (Linux also hands a second start to the first window over D-Bus), links outside the server open in the system browser; checked on Fedora 45 (first start, second start, lock held by another process)
- [x] MSVC target on a Windows runner, one `sursum.exe` (ADR 0020 amendment; the WebView2 SDK is BSD-3-Clause, its license is on `/licenses`, which also lists the desktop program's crates and links back to the remote): CI job `desktop-windows` with a non-blocking smoke test (the remote connects, read from `sursum.log`), artifact per commit (4.8 MB zipped), attached to releases; first run on GitHub 2026-11-18 (PR #1): built with MSVC on `windows-2025`, and the smoke test passed there, the remote in the WebView2 window connected to the server; first try on a real Windows (2026-11-19): "VCRUNTIME140_1.dll not found", because MSVC links the C runtime dynamically and the runner has the Visual C++ Redistributable; now linked statically (`.cargo/config.toml`, `+crt-static`) and CI fails if `sursum.exe` imports `vcruntime`/`msvcp`/`WebView2Loader` DLLs; with that it starts on a real Windows without errors (2026-11-19)
- [x] Devcontainer (removed 2026-11-19) (`libgtk-4-dev libwebkitgtk-6.0-dev`, checked on trixie: GTK 4.18.6, WebKitGTK 2.54.0) and CI (Ubuntu 24.04: GTK 4.14.5, WebKitGTK 2.52.6) carry the development packages; `just lint` also runs clippy for the Windows window (`cargo-zigbuild clippy`); `just desktop`, `just desktop-smoke`; all CI jobs green on PR #1 (2026-11-18)
- [x] Library-only view of the remote for a computer without a screen: `SessionInfo.installation` (`screen` | `library`), Pieśni · Ustawienia tabs (search, new song, editor without "Zapisz i pokaż"; export, merge, OpenSong import, backup, about without updates), no screen status or banners (e2e: `remote_library.rs`)
- [x] Local owner access mode (`AccessMode::LocalOwner` replaces the `open_without_pin` flag; since S1 it is `AccessMode::Local`, and admin mode is gone, ADR 0024): no PIN, refused unless the server listens on loopback; `sursum-server --library` (hidden) for the browser tests
- [x] Program icon (`crates/sursum-desktop/assets/sursum.svg`: a lyrics slide in the remote's colours): window icon on Windows, `.exe` icon and name through `winresource` with MSVC (built in CI; how it looks not yet seen), Linux menu entry and icon by the application id (`just desktop-install`)
- [x] Smoke test for the Linux window (`scripts/desktop-smoke.sh`: empty data folder, waits for the remote's connection in `sursum.log`); passes on the Fedora 45 desktop and headless under `dbus-run-session -- xvfb-run -a` (checked in a Fedora container); runs in CI after the build (the runner needs `kernel.apparmor_restrict_unprivileged_userns=0`: WebKitGTK's bubblewrap sandbox aborts the program where unprivileged user namespaces are forbidden ⚠ check on an Ubuntu desktop)
- [x] Operator guide: "Pieśni przygotowane w domu" (download, the SmartScreen warning, write, export, merge in the church, bringing the church's songs home first) — screenshots once the program has run on Windows
- Not planned (ADR 0023): the same program on a parish PC with the screen on the projector, and a macOS build

**Done when:** a parishioner downloads one thing on Windows, starts it without a console or a
browser, writes a song with the preview, exports the library, and the church device merges it.

## P2 — The remote on WebKit (ADR 0021; the iPad itself dropped, ADR 0023)

The remote is tested on WebKit because the desktop program's Linux window is WebKitGTK. The iPad
was prepared without hardware on 2026-11-18 and taken out of scope a day later: nobody has one.

- [x] Remote tests on WebKit, blocking in `just e2e`: WebKitGTK's WebDriver and MiniBrowser under Xvfb in the browsers image (port 9517), `SURSUM_E2E_REMOTE_BROWSER=webkitgtk`; all 30 remote tests pass. Headless WPE was tried first and cannot (view fixed at 800×600; page zoom breaks clicks). Driver differences handled in the harness (`shown_text`, `typed`)
- [x] Audit fixes, kept: safe areas on every side and width (the tablet layouts had dropped the bottom inset), fields at 16px or more, full screen offered only where it exists, buttons clip with `overflow: clip`; found on the way (also in Chromium): the live preview overflowed its row on a 768×1024 tablet upright, and a sheet jumped beside the controls a frame after opening (a tap could close it); `just remote-sizes` covers 4:3 tablet sizes
- [x] ADR 0021: the remote joins the WebKit API contract of ADR 0015
- Removed with ADR 0023: the minimum iPadOS version, the iPad Simulator workflow (written, never run), the real-device checklist and the guide section

## A1 — Android launcher (spike, 2026-11-25)

A small Android app (`android/`, plain Java, no libraries) that finds the device by DNS-SD and
opens the remote full screen. ADR 0029 (proposed 2026-11-29) reverses plan §11.2's rejection of
"option E" and records Google Play with our own signing key; it is accepted once the tablet
checklist in `android/README.md` has passed.

- [x] Launcher: DNS-SD discovery (`_sursum._tcp`, Avahi file in the image), typed address as a
  fallback, find screen, immersive, screen kept on, Back between the remote's views, file
  pickers and downloads; `just android`, `just android-install`, release key and Google Play
  internal testing (`just android-key`, `just android-release`); privacy policy
  (`docs/privacy.md`). Checked in an emulator (2026-11-26) and on a Pixel 10 Pro, Android 17
  (2026-11-27): `.local` names do not resolve in its WebView
- [x] The pairing survives a new device address (ADR 0028, proposed): server identity kept like
  the PIN, `GET /api/identity`, `POST /api/identity/proof` bound to the reached address; the
  launcher moves its cookie only after the proof. Server tests pass; ⚠ not yet checked on a phone
  (simulator steps with several IP addresses in `android/README.md`)
- [x] The launcher ADR (0029, proposed 2026-11-29): a thin WebView launcher without domain logic,
  the browser still supported, Google Play from the verified account, Play App Signing with our
  own release key, which also signs APKs outside Play
- [ ] The tablet checklist on a real parish tablet, then ADR 0028 and ADR 0029 accepted
- [ ] The Play track for the parishes (internal or closed testing needs a Google account per
  tablet; production needs the 12-tester, 14-day closed test first), or the signed APK from a
  GitHub release until then
- [ ] Android 17: targetSdk 37 (maintainer's decision, 2026-12-02), the system's device picker
  first, `ACCESS_LOCAL_NETWORK` only for typed addresses (ADR 0029 amendment). Built and
  checked in two Android 17 emulators (AOSP, WebView 145). ⚠ The shipped picker path (pick,
  the app's 3 s probe, then the remote) is not shown end to end: networking between the
  emulators failed in the last round. ⚠ Not yet on a real Android 17 tablet with the Pi
  (checklist item 15). ⚠ Google Play: the Local Network Permission policy
  (effective 25 August 2027) needs a Play Console declaration for the typed-address use; the
  API 37 target deadline (expected 31 August 2027) is not yet on Google's page
- [x] JVM unit tests for `DeviceAddress` and `PairingMove`'s proof (plain JUnit 4, test-only),
  pinned to the server's HMAC test values, run by `just android`
- [ ] Downloads on Android 17: `DownloadManager` cannot reach the device there, whatever the
  app targets (the system's download process lacks `ACCESS_LOCAL_NETWORK`; seen in the
  emulator); library exports and backups need a download inside the app

## T1 — From the technology review (2026-12-02)

- [x] Text fitting on the server (ADR 0031): `sursum_core::fit` chooses each deck's font size (and,
  below 36 px, its line breaks) from the bundled Lato's glyph metrics (harfrust, wuff); `LiveSlide`
  and `DraftPreview` carry `TextFit`; `sursum-slide` measures nothing; `upcoming` and `fit_group`
  removed, `PROTOCOL_VERSION` 3. The new end-to-end test passes with the screen on Chromium and
  WPE 2.54 and the remote on Chromium and WebKitGTK (every row within 0.005 % of the server's
  width). Seen on the pilot Pi on 2026-12-03 through the native screen, which draws the server's
  sizes and rows (hardware check items 12 and 12a: Polish letters, long lines broken at the
  minimum size, nothing cut, as in the remote's preview); WPE on DRM is gone (ADR 0032)
- [x] A native screen replaces WPE WebKit (ADR 0032, accepted 2026-12-04):
  `sursum-screen` draws on KMS/DRM dumb buffers with a software rasteriser (tiny-skia) and the
  server's own shaping (`sursum-font`, moved out of `sursum-core`), same WebSocket, same
  crossfade/overlay rules; pixel tests in `cargo test` replace the WPE WebDriver screen suite; the
  e2e remote tests watch it offscreen. Removed: `apps/screen`, `/screen/`, `LayeredStage`,
  `wait-for-server`, the WPE packages, `wpewebkit.yml`, its pin `image/wpewebkit.sha256` and
  `just wpe-debs` (the published release was deleted on 2026-12-04, after the hardware check),
  `e2e/wpe.Containerfile`, the screen suite's turn-taking lock (the parallel Chromium pass stays).
  aarch64 build 4.5 MB. [Hardware check](native-screen-hardware-check.md) on the pilot Pi
  (2026-12-03), all passed: screen drawing 9.9–10.2 s after the kernel started (WPE ≈ 10.5–14 s),
  the kernel's 1080p60 kept, smooth crossfades at 7 % of a core, a killed screen back after
  0.37 s (WPE 15.5 s), a hung one restarted by the guard after 39 s, a late TV, HDMI replug and
  CEC fine, PSS 78 MB after boot and 125 MB after a 12 Mpx photo, flat over 2,000 changes (WPE
  239 → 269 MB) and over 8 h 44 min idle (51.2 MB before and after, 53 °C without the fan, never
  throttled), root fs 249 MB (WPE 410 MB), a broken screen rolls its update back. Fixed on the
  way: the old slide showing through as black or the logo lifted over a new item; a screen that
  cannot start now backs off (it restarted 687 times in a 3-minute trial). Merged on 2026-12-04;
  the published WPE packages (`wpewebkit-2.54.3-1-deb13sursum1`) were deleted the same day
- [x] Uploaded pictures fitted to the stage (ADR 0034, 2026-12-08), after the hardware check's
  12 Mpx photo (screen PSS 78 → 125 MB, a large JPEG slower to appear): `POST /api/assets`
  stores a picture larger than 1920×1080 or turned by its EXIF orientation upright and scaled to
  fit (Catmull-Rom; PNG for PNGs and transparency, else JPEG 90; an RGB or grey ICC profile kept,
  EXIF dropped), at most 65 Mpx (a phone's 50 or 64 Mpx photo fits), 16 384 pixels a side and an
  estimated 512 MiB to fit (a progressive JPEG pays for its coefficients, a 16-bit PNG or an
  extended WebP is refused earlier; `TooManyPixels`, 413; header reading bounded too, WebP metadata
  within the file's length, a JPEG with more than 1 024 segments before its first scan refused, 415;
  a crafted lossless WebP's Huffman tables are not bounded, upstream), one
  at a time; an animated WebP becomes its first frame; smaller upright pictures keep their bytes and id;
  `.sursum` and backup pictures stay byte-exact; the screen's own scaling stays as a safety net.
  A 12 Mpx JPEG takes ≈ 0.17 s on a laptop, a 64 Mpx one ≈ 0.75 s. ⚠ Not yet measured on the Pi 5: the time to fit a
  12 Mpx photo and the screen's PSS after showing the fitted picture

## Later

- Decide whether the screen and every preview should draw with one consistent rendering engine
  (ADR 0031): today the screen draws natively with tiny-skia (ADR 0032) and the remotes with Blink
  or WebKitGTK, which widened that gap (sizes and rows are the server's; anti-aliasing differs). Options: one engine everywhere,
  or previews rendered by the server.

M6 optional HTTPS (device CA) + PWA + wake lock · an x86_64 mini-PC image (`mkosi` +
`systemd-sysupdate`) ·
M8 liturgical calendar/readings (licensing!) · M9 video backgrounds (HEVC on Pi 5) · M10 multiple
screens · M11 internet sync. **MIDI: dropped** (ADR 0002).
