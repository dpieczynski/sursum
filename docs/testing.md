# Testing

All tests are Rust, except the Android launcher's JVM unit tests, which `just android` runs in its
container; no Node or Python is needed.

| Command | Runs |
|---|---|
| `just test` | unit + integration tests (native), incl. text fitting with the bundled font (`sursum_core::fit`), the screen's pixel tests (`sursum-screen`) and pure frontend logic (backoff, labels) |
| `just test-wasm` | `wasm-bindgen-test` in Chromium (via the chromedriver container): a preview unmounted mid-work does not panic |
| `just e2e` | builds the remote, the server and the screen, then end-to-end tests with the real screen offscreen: the remote on Chromium, then the remote suites on WebKitGTK (ADR 0021) |
| `just lint` | rustfmt, leptosfmt, clippy `-D warnings` (native, `wasm32-unknown-unknown`, and the desktop program's Windows window), SPDX check, cargo-deny |
| `just desktop-smoke` | starts the desktop program with an empty data folder until the remote in its window connects (needs a display; CI uses `dbus-run-session -- xvfb-run -a`) |
| `just screenshots [dir]` | PNG screenshots of the screen (its offscreen frame) and the remote (needs `just browsers`) |
| `just remote-sizes [dir]` | PNG screenshots of the remote at 360×800, 800×1280, 1280×800 and 4:3 tablet sizes (768×1024, 1024×768, 820×1180), paired, in every tab (needs `just browsers`) |

## WebDriver servers

The browsers run in podman images with host networking, bound to localhost:

```sh
just browsers-image   # once: sursum-browsers (trixie: Chromium + chromedriver, WebKitGTK + its WebDriver,
                      # Xvfb, Mesa)
just browsers         # chromedriver on :9515, WebKitGTK's WebDriver on :9517
                      # (run it again after a rebuild: it replaces the running containers)
just e2e
just browsers-stop
```

Environment for `cargo test -p sursum-e2e -- --ignored`:
`SURSUM_E2E_REMOTE_BROWSER=chromium|webkitgtk` (the remotes' engine), `SURSUM_SERVER_BIN`
(default `target/debug/sursum-server`), `SURSUM_SCREEN_BIN` (default `target/debug/sursum-screen`),
`SURSUM_WEBDRIVER_URL`. Each test starts its own server with a temporary data directory, on a
random free port below the kernel's range for outgoing connections (so a server that restarts gets
its port back even while other tests run), and counts it as started once its own output says it
listens; that output is kept in the data directory and printed if it fails to start. Tests that
watch the screen start their own `sursum-screen --offscreen` against their server (`Screen`,
`with_screen`), which writes `shown.json` and `frame.png` whenever it settles. Tests always close
their session (`with_engine`). The Chromium pass of `just e2e` runs three tests at a time
(`SURSUM_E2E_THREADS`); the WebKitGTK pass runs with `--test-threads=1`, since its driver allows
one session at a time and loses clicks under load.

**Build ids must match.** `just` exports `SURSUM_BUILD_ID` (`git describe --dirty`) for the
remote; a server built with plain `cargo build` has a different id, and the pages then reload in a
loop (by design: a client never talks to a server of another build). Build both through `just`,
or export the same `SURSUM_BUILD_ID` yourself. The containers run with `--init`: without an init
process the finished browser processes stay as zombies and after a few hundred sessions chromedriver
answers "Timed out receiving message from renderer" (`just browsers-stop && just browsers` if you
started them another way).

## Layers

- **Rust unit tests** (`sursum-protocol`, `sursum-core`, `sursum-formats`): OpenSong parser edge
  cases, slide compiler, program state machine (bounds, ghost position, live edits, overlay,
  `Stale` rule), Polish normalization and ranking, `content_region`, text fitting (`fit_deck` with the bundled Lato: the chosen size fits and is the
  largest, longer lines and narrower areas shrink, one size per deck, kerning and Polish letters
  measured, long lines broken into rows below 36 px), library merge, CEC/PJLink
  encoding. `proptest` for invariants (set operations, navigation bounds, layout never intersects
  a zone, `fit_font_size` monotonicity). `insta` JSON snapshots of protocol messages.
- **Protocol integration tests** (`sursum-server/tests`, tokio-tungstenite): server on port 0 with
  a `tempfile` data dir; hello/snapshot, commands, two remotes, rejected `Origin`, missing cookie,
  PIN rate limit, restart with the same/different `boot_id` (injected `Platform`), abort during a
  write, system update signature, trial and rollback with the database copy.
- **The screen's pixel tests** (`crates/sursum-screen/tests/pixels.rs`, ADR 0032): the stage
  driven with explicit times and painted offscreen at 1920×1080, pixels checked: black first frame,
  text at the server's size centred and as wide as measured, crossfade start, middle and exact end
  state, a crossfade cut short by a newer snapshot, reconnect without a transition, nothing live,
  the gap, masks, black over a slide and moving on under it, an item tapped under the logo or
  black (only the new content shows as the cover lifts), the logo (size, place, a large one,
  fade-out), pictures, a missing picture, a character outside the font (a box), the calibration
  card, a smaller mode. `tests/server.rs` runs the
  whole screen against a stand-in server: black before any server, the last slide kept while the
  server is down and no transition on reconnect, black when it comes back with nothing live or
  another protocol (also over the logo and the test card), a picture shown only once fetched and
  decoded or once a later snapshot brings it, black not waiting for a hidden picture, and a screen
  without a display never connecting. `cargo test --release -p sursum-screen --
  --ignored --nocapture` prints how long drawing a slide and one crossfade frame take.
- **WASM tests** (`just test-wasm`: `wasm-bindgen-test` with `chromium-driver`, Chromium only): late
  work of unmounted components (`crates/sursum-slide/tests/unmount.rs`: `SlidePreview` does not
  panic on its disposed signals). Nothing in the browser measures text any more (ADR 0031). The
  pure parts of `sursum-client` (backoff) are native unit tests.
- **End-to-end** (`e2e/`, crate `sursum-e2e`, thirtyfour 0.38, classic WebDriver only): the
  harness starts the real server binary and the real screen offscreen, and opens browser sessions for each remote. Engines: Chromium and
  WebKitGTK (remote); Firefox and Safari are not in the harness. Key tests: editing the set never
  changes the screen (its deck, slide and transition count); text drawn at the server's size fits
  in the preview, every row as wide as the server measured it (ADR 0031), with the screen showing
  each slide at that size; black in one tap; hold-to-delete + undo; pedal keys via WebDriver
  key actions; a scripted second remote changing the screen during a hold; two browser remotes
  pressing "next" at once (the second, frozen while the first presses, gets the Stale toast and
  the screen advances once); a zone drawn on the calibration card is black on the screen; display power with the
  fake backend; the files chosen in Ustawienia (`remote_files`: a `.sursum` dry run then merge, an
  OpenSong ZIP import, a refused and a real `.sursum-backup` restore). The browsers run in
  containers that cannot see the test's files, so `choose_file` hands the bytes to the file
  input in a script; for the restore the harness plays systemd (`Server::start_supervised` sets
  `NOTIFY_SOCKET`, waits for the server to exit and starts it again).
- **On the device**: nothing of KMS/DRM runs in CI (the tests use the offscreen output); the
  hardware check of ADR 0032 (`docs/native-screen-hardware-check.md`) covers the display itself.
- **The remote on WebKit (ADR 0021)**: the remote suites (`remote`, `remote_live`,
  `remote_sets`, `remote_library`, `remote_files`) run **blocking** with `SURSUM_E2E_REMOTE_BROWSER=webkitgtk`:
  WebKitGTK's `WebKitWebDriver` and MiniBrowser under Xvfb (port 9517).
  WebKit's driver returns "" as the
  text of anything with `overflow: hidden` and types nothing for "\n": read text with
  `shown_text` and type lines with `typed`. The reason is the desktop program's Linux window,
  which is WebKitGTK; the iPad is out of scope (ADR 0023).
- **Fallback**: if WebDriver + CDP/BiDi cannot cover a case (e.g. inspecting WebSocket frames),
  Playwright for Python may be added for that case only (ADR 0014).
- **On-device (M4)**: 100 power-cut cycles, late projector power-on and HDMI replug, 8-hour soak,
  HDMI capture of boot and failures, system update with deliberate failure and rollback. What is
  still to be done is in the [roadmap](roadmap.md).

## Fixtures

Only public-domain or synthetic texts. Add every new fixture to
[fixtures/LICENSES.md](../fixtures/LICENSES.md). OpenSong fixtures keep their exact bytes
(`.gitattributes` disables EOL conversion for them).

## Testing with a real parish library

Put a copy of the OpenSong folder under `/local/` (git-ignored, never committed), then:

```sh
SURSUM_REAL_LIBRARY=local/OpenSong cargo test -p sursum-formats -- --ignored
```

These tests assert statistics and absence of errors only; they never print or snapshot song text.
