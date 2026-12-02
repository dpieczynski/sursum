# Testing

All tests are Rust; no Node or Python is needed.

| Command | Runs |
|---|---|
| `just test` | unit + integration tests (native), incl. text fitting with the bundled font (`sursum_core::fit`) and pure frontend logic (backoff, labels) |
| `just test-wasm` | `wasm-bindgen-test` in Chromium (via the chromedriver container): a preview or screen unmounted mid-work does not panic, and a snapshot during the screen's frame wait wins |
| `just e2e` | builds the web apps and an `e2e-hooks` server, then WebDriver tests: all on Chromium, then the suites whose screen follows `SURSUM_E2E_BROWSER` (`screen`, `remote`) on WPE WebKit, then the remote suites with the remotes on WebKitGTK (ADR 0021) |
| `just lint` | rustfmt, leptosfmt, clippy `-D warnings` (native, `wasm32-unknown-unknown`, and the desktop program's Windows window), SPDX check, cargo-deny |
| `just desktop-smoke` | starts the desktop program with an empty data folder until the remote in its window connects (needs a display; CI uses `dbus-run-session -- xvfb-run -a`) |
| `just screenshots [dir]` | PNG screenshots of the screen and the remote (needs `just browsers`) |
| `just remote-sizes [dir]` | PNG screenshots of the remote at 360×800, 800×1280, 1280×800 and 4:3 tablet sizes (768×1024, 1024×768, 820×1180), paired, in every tab (needs `just browsers`) |

## WebDriver servers

The browsers run in podman images with host networking, bound to localhost:

```sh
just browsers-image   # once: sursum-browsers (trixie: Chromium + chromedriver, WebKitGTK + its WebDriver,
                      # Xvfb, Mesa) and sursum-wpe (forky: WPE WebKit 2.54 + MiniBrowser + WPEWebDriver)
just browsers         # chromedriver on :9515, WPEWebDriver on :9516, WebKitGTK's WebDriver on :9517
                      # (run it again after a rebuild: it replaces the running containers)
just e2e
just browsers-stop
```

Environment for `cargo test -p sursum-e2e -- --ignored`: `SURSUM_E2E_BROWSER=chromium|wpe` (the
screen's engine), `SURSUM_E2E_REMOTE_BROWSER=chromium|webkitgtk` (the remotes' engine),
`SURSUM_SERVER_BIN` (default `target/debug/sursum-server`), `SURSUM_WEBDRIVER_URL`. Each test
starts its own server with a temporary data directory, on a random free port below the kernel's
range for outgoing connections (so a server that restarts gets its port back even while other
tests run), and counts it as started once its own output says it listens; that output is kept in
the data directory and printed if it fails to start. Tests
always close their session (`with_browser`). The Chromium pass of `just e2e` runs three tests at a
time (`SURSUM_E2E_THREADS`), except that the screen tests take turns (`on_screen` in `screen.rs`:
they judge timing and screenshots); the WPE pass runs with `--test-threads=1`, since WPEWebDriver allows
one session at a time, and so does the WebKitGTK pass, whose driver loses clicks under load.

**Build ids must match.** `just` exports `SURSUM_BUILD_ID` (`git describe --dirty`) for the web
apps; a server built with plain `cargo build` has a different id, and the pages then reload in a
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
- **WASM tests** (`just test-wasm`: `wasm-bindgen-test` with `chromium-driver`, Chromium only): late
  work of unmounted components (`crates/sursum-slide/tests/unmount.rs`: `SlidePreview` and
  `LayeredStage` do not panic on their disposed signals, a snapshot arriving while the screen
  waits for a frame skips the stale slide). Nothing in the browser measures text any more (ADR
  0031). The pure parts of
  `sursum-client` (backoff) are native unit tests; fonts/images before a crossfade and reconnecting
  are covered by the WebDriver tests, not here.
- **WebDriver end-to-end** (`e2e/`, crate `sursum-e2e`, thirtyfour 0.38, classic WebDriver only): the
  harness starts the real server binary (built with the test-only `e2e-hooks` feature) and opens
  separate browser sessions for the screen and each remote. Engines: Chromium, WPE WebKit (screen),
  WebKitGTK (remote); Firefox and Safari are not in the harness. Key tests:
  black first frame (server delays the WASM); editing the set never changes the screen (`data-deck-id`, `data-slide-key`, `data-transitions`); last slide stays when the harness stops the server
  and reconnect has no transition; one font size per
  song; text drawn at the server's size fits on the screen and in the preview, every row as wide as
  the server measured it (ADR 0031); black in one tap; hold-to-delete + undo; pedal keys via WebDriver
  key actions; a scripted second remote changing the screen during a hold; two browser remotes
  pressing "next" at once (the second, frozen while the first presses, gets the Stale toast and
  the screen advances once); text never enters an exclusion zone; display power with the
  fake backend; the files chosen in Ustawienia (`remote_files`: a `.sursum` dry run then merge, an
  OpenSong ZIP import, a refused and a real `.sursum-backup` restore). The browsers run in
  containers that cannot see the test's files, so `choose_file` hands the bytes to the file
  input in a script; for the restore the harness plays systemd (`Server::start_supervised` sets
  `NOTIFY_SOCKET`, waits for the server to exit and starts it again).
- **The screen's engine (ADR 0015, ADR 0027)**: the suites whose screen follows
  `SURSUM_E2E_BROWSER` (`screen`, and `remote` for the preview and the text-fit checks) also
  run **blocking** on WPE WebKit 2.54 with WebKit's own MiniBrowser, the device's browser:
  `WPEWebDriver` starts `MiniBrowser --automation --headless --bg-color=black --size=1920x1080`
  (black first frame, crossfade/no crossfade on reconnect, last slide kept, one font size per
  song, exclusion zones, set edits not affecting the screen), using classic WebDriver only (no
  CDP). MiniBrowser takes its size only from `--size`; WebDriver cannot resize it. The
  `wasm-bindgen-test` suite of `sursum-slide` runs on Chromium only. The text-fit test checks that
  WPE draws the server's rows at its size without overflow (it replaced the cross-engine test of
  ADR 0015, ADR 0031). The engine is
  Debian forky's amd64 build of the same source package the device rebuilds for trixie
  (`e2e/wpe.Containerfile`, its own image: forky's packages need forky's libc); forky follows sid,
  so these tests can run a newer WPE than the device until the device is rebuilt.
- **The remote on WebKit (ADR 0021)**: the remote suites (`remote`, `remote_live`,
  `remote_sets`, `remote_library`, `remote_files`) run **blocking** with `SURSUM_E2E_REMOTE_BROWSER=webkitgtk`:
  WebKitGTK's `WebKitWebDriver` and MiniBrowser under Xvfb (port 9517), the screen on Chromium.
  WebKit's driver returns "" as the
  text of anything with `overflow: hidden` and types nothing for "\n": read text with
  `shown_text` and type lines with `typed`. The reason is the desktop program's Linux window,
  which is WebKitGTK; the iPad is out of scope (ADR 0023).
- **Fallback**: if WebDriver + CDP/BiDi cannot cover a case (e.g. inspecting WebSocket frames),
  Playwright for Python may be added for that case only (ADR 0014).
- **On-device (M4)**: 100 power-cut cycles, late projector power-on and HDMI replug, 8-hour soak,
  HDMI capture of boot and failures, system update with deliberate failure and rollback.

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
