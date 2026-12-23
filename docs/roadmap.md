# Roadmap

Where we are, what is open, what comes next. Only open work has a checkbox; ⚠ marks a claim nobody
has verified yet. When an item is done, remove it, put facts worth keeping into the matching ADR or
document, and add at most a line under [Finished milestones](#finished-milestones). The last commit
with the long version, every finished step included, is `6d5cf60`:
`git show 6d5cf60:docs/roadmap.md`.

## Where we are (2026-12-23)

The code for a first service is built, but sursum has not been used in one, and nobody uses it yet.
So formats and the database may still change without migrations (ADR 0025).

- **Device**: a pilot Raspberry Pi 5 runs our image. Signed system updates and automatic rollback
  work on it (ADR 0019, 0022), and the native screen passed its
  [hardware check](native-screen-hardware-check.md) there (ADR 0032). Neither church's own display
  has been tried.
- **Remote, sets, songs, synchronization**: built and covered by end-to-end tests on Chromium and
  WebKitGTK.
- **Desktop program**: runs on Linux; on Windows it starts, the rest is unchecked.
- **Android launcher**: a spike. It ran on one phone and in emulators; its ADRs are still proposed.
- **Releases**: the latest is v0.3.0 (2026-11-25). The native screen, text fitting on the server and
  everything later are only on `main`.

Decided on 2026-12-23: uploaded pictures are fitted in a simple way (ADR 0034); the embedded web
files are not precompressed; old migrations and compatibility code are gone; the server's largest
files are split (PR #65). Song synchronization with its review, the Android launcher and system
updates stay.

## Before the first service

### Setting up the devices (S1, Y1)

- [ ] Two devices and a spare card, with an address reservation in each church's router.
- [ ] A clean start on each device, the pilot Pi included: flash the image, then PIN, church,
  OpenSong import, calibration, logo (ADR 0022 amendment). Read the import report of the real parish
  library; [opensong-format.md](opensong-format.md) lists what is still ⚠ (numbered lines, `_` and
  `-`, set files, old encodings).
- [ ] One `.sursum` round trip between both devices and the Windows program.
- [ ] A trial run on the pilot Pi after its clean start: a whole pretend service from the tablet, with
  a set prepared on a laptop. Write down everything that surprises the operator. Kill the server once
  with a slide shown and time its return (the goal is under "On the pilot Pi" below).

### In both churches (M1, M4)

- [ ] Display power: run `cec-ctl` on both displays (on, standby, power status); in Tulce also check
  the projector's LAN port (PJLink) and RS-232. ⚠ Unknown: waking from deep standby, the state while
  the display is off, whether polling every 30 s is acceptable. Record the chosen backend in ADR
  0012. Goal: on and standby work from the operator's place and the reported state is right 20 times
  in a row, or the reason it cannot work is written down with a hardware plan.
- [ ] The real displays: which resolution they show with our forced 1080p60, a display switched on
  after the Pi, an HDMI replug. All passed on the pilot's TV.
- [ ] Tulce: mark the pillar as an exclusion zone from the remote (goal: under 2 minutes) and read the
  text from the last pew.

### On the pilot Pi (M2, M4, T1)

- [ ] 100 power cuts: no database damage, and the logo with the right position after each boot.
- [ ] An HDMI capture of power-on: only black, then the logo. By eye it passed on 2026-12-03.
- [ ] A killed server is back in under 5 s. The screen is: 0.37 s (ADR 0032).
- [ ] ⚠ `just image y`, the diagnostic boot that shows firmware, kernel and systemd messages: never
  built or booted ([image/README.md](../image/README.md)).
- [ ] ⚠ `just try <host>`: never run on hardware (ADR 0022).
- [ ] ⚠ Pictures (ADR 0034): the time and memory to fit a 12 Mpx photo, and the screen's memory after
  showing it.
- [ ] Search speed: `search_speed_with_5000_songs`, goal p95 < 30 ms (ADR 0006 has the laptop's
  numbers).

### Pedal and tablet (M5)

- [ ] The organist runs a full service with the pedal only, on the parish tablet.
- [ ] ⚠ Android may hide the on-screen keyboard while a pedal is paired. Check the setting that the
  operator guide names and correct the guide.

### Android launcher (A1)

`android/` finds the device and opens the remote full screen (ADR 0029, ADR 0028, both proposed).
Steps, results and the release key are in [android/README.md](../android/README.md).

- [ ] The tablet checklist on a real parish tablet; then accept ADR 0028 and ADR 0029.
- [ ] ⚠ The pairing that moves to a new device address (ADR 0028): not yet checked on a phone or
  tablet; the README has steps for a laptop simulator.
- [ ] Android 17 (targetSdk 37, the maintainer's decision). Built: the system's device picker first,
  `ACCESS_LOCAL_NETWORK` only for typed addresses. ⚠ Not shown end to end: pick, the app's 3 s
  probe, then the remote. ⚠ Not yet on a real Android 17 tablet with the Pi (checklist item 15).
- [ ] Downloads inside the app: on Android 17 `DownloadManager` cannot reach the device, so library
  exports and backups fail there.
- [ ] Choose how parishes get it: internal or closed testing needs a Google account on every tablet,
  production needs a closed test with 12 testers for 14 days first. Until then, the signed APK from a
  GitHub release.
- [ ] Google Play: from 25 August 2027 the local network permission needs a declaration in Play
  Console. ⚠ The deadline for targeting API 37, expected 31 August 2027, is not published yet.

### Desktop program (D1)

- [ ] Microsoft Store (ADR 0033), because Windows Defender deletes the unsigned `sursum.exe` after the
  download. The MSIX package is built in CI and from release tags. Left for the maintainer, with the
  steps in [releasing.md](releasing.md#microsoft-store): the developer account, reserving the name and
  putting its identity into the manifest, a check of the package on a real Windows 10 and 11 PC
  (⚠ loopback inside a packaged program), the first submission. Then the operator guide's download
  step points to the Store. The plain `.exe` stays a release asset, unsigned.
- [ ] ⚠ First run on Windows (it starts, 2026-11-19): "Zapisz plik" saves a file, "Wczytaj plik" opens
  the file picker, closing the window ends the process, the `.exe` icon looks right, WebView2 is
  present on the parish PC's Windows 10. Then add screenshots to "Przygotowanie w domu" in the
  operator guide.
- [ ] ⚠ Linux by hand: the export's "save as" dialog, the merge's file picker, a second start raises
  the first window. Also start it on an Ubuntu desktop: WebKitGTK's sandbox aborts the program where
  unprivileged user namespaces are forbidden (CI has to allow them).

## Not blocking the first service

- [ ] The end-to-end test `a_pedal_key_can_be_learned_and_page_keys_work_even_while_typing` sometimes
  fails on WebKitGTK in CI: the click on "Naucz" can miss while the key panel scrolls into view. PR
  #65 makes the test click again; close this when it is merged and CI stays green (R2).
- [ ] PoE: try a HAT and check stability under full load (`vcgencmd get_throttled`, ADR 0001) (M4).
- [ ] A person checks the doubtful readings in the public-domain hymns; each file's hidden
  `;Zmiany:` comment says what was changed or kept as printed (M1).

## Later

Ideas, not decided:

- One rendering engine for the screen and every preview, or previews drawn by the server. Today sizes
  and rows are the same everywhere, but anti-aliasing differs (ADR 0031, ADR 0032).
- M6: optional HTTPS with a device CA, PWA, wake lock (the Android launcher no longer needs it).
- An x86_64 mini-PC image (`mkosi` and `systemd-sysupdate`).
- M8: liturgical calendar and readings (the texts are under copyright and need a licence).
- M9: video backgrounds (HEVC on the Pi 5).
- M10: several screens.
- M11: synchronization over the internet.

Dropped, not to be planned again without a new ADR: MIDI (ADR 0002); the iPad, a macOS program and a
Windows PC at the projector (ADR 0023); application bundles (ADR 0022).

## Finished milestones

The names are used in ADRs, plans and comments. Items still open are above.

| Name | What was done | Where it is described |
|---|---|---|
| M0 | Workspace, CI, licences, first browser tests | ADR 0010, 0014 |
| M1 | Slides, program, remote, starter library of 215 hymns | [architecture.md](architecture.md), [protocol.md](protocol.md) |
| M2 | OpenSong import, search, editor, backups | [opensong-format.md](opensong-format.md), ADR 0006, 0018 |
| M3 | Sets, pairing, `.sursum` files, calibration | ADR 0005, 0008, 0016 |
| M4 | Device image, screen guard, display power; image and release built in CI | [image/README.md](../image/README.md), ADR 0012, 0013 |
| M5 | Pedal and keyboard control with learn mode | `apps/remote/src/keys.rs` |
| M7 | Offline system updates with rollback, checked on the pilot Pi | ADR 0019, 0022 |
| UX | The remote's three views (2026-11-17) | ADR 0017 |
| P1 | Windows pilot: dropped without a run | ADR 0023 |
| P2 | The remote tested on WebKitGTK; the iPad dropped | ADR 0021, 0023 |
| D1 | Desktop program `sursum` for Windows and Linux, MSIX package | ADR 0020, 0033 |
| S1 | Simplification of 2026-11-19: public repository, image builds in CI, one update path, one level of rights, narrower platform scope | ADR 0008, 0011, 0022–0024 |
| Y1 | Songs, sets and churches as versions; one `.sursum` file; review of double changes | ADR 0025, [plan-sync.md](plan-sync.md) |
| R1 | Fixes from the external review of 2026-11-22 | git history |
| R2 | Fixes from the code review of 2026-11-29 | ADR 0030, git history |
| T1 | Technology review of 2026-12-02: text fitting on the server, the native screen, picture fitting | ADR 0031, 0032, 0034 |
| A1 | Android launcher built as a spike | [android/README.md](../android/README.md), ADR 0028, 0029 |
