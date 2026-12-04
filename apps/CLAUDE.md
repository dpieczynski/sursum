# the remote and its web crates — local rules

Leptos **0.8** in CSR mode, compiled to WebAssembly with **Trunk** (not cargo-leptos: our server
is our own axum app, not a Leptos SSR server). No Node, npm or TypeScript. Applies to
`apps/remote`, `crates/sursum-slide` and `crates/sursum-client`. The audience screen is not a web
app any more: it is the native `crates/sursum-screen` (ADR 0032).

- `crates/sursum-protocol`: the shared serde types. Change them there; both the server and the
  apps pick them up. Data only (see root CLAUDE.md, rule 2).
- `crates/sursum-slide`: draws slides in the remote (`Stage`, `SlideView`, `SlidePreview`,
  `CalibrationPattern`; `SlidePreview` draws the masks). The native screen draws the same stage
  with the same rules (`sursum-screen`: layout in `text.rs`/`paint.rs`, the test card in
  `calibration.rs`); change both together, and `shown_slide` is checked against the screen's twin
  by a test. It measures nothing: the font size and, rarely, broken rows come from the server
  (`LiveSlide.fit`, ADR 0031).
- `crates/sursum-client`: WebSocket connection (reconnect with backoff, heartbeat, Hello/Welcome,
  reload on a new server build). No UI; the remote keeps its state in its own signals. The
  screen's connection (`sursum-screen/src/connection.rs`) keeps the same timing, which the
  server's screen guard relies on.
- `apps/remote`: operator UI for tablet and PC. All strings go through the `Msg` enum in
  `apps/remote/src/messages.rs` (compile-time checked; Polish for now). `leptos_i18n` is deferred
  until a second language is needed (ADR 0014 amendment). Destructive actions need hold-to-confirm
  plus undo; black is always one tap.
- `view!` macros contain markup only: build lists and closures in plain functions/variables
  before the macro, otherwise `leptosfmt` and `rustfmt` disagree (`just lint` runs both).
- No business logic in the browser: send commands, render snapshots. Browsers only draw; even the
  font size is the server's (ADR 0031).
- Components ≲150 lines; logic outside `view!`; format with `leptosfmt`; `web-sys` instead of
  hand-written `wasm_bindgen` externs; no `unsafe`.
- **WebKit API contract (ADR 0015, ADR 0021)**: the remote must also run on WebKitGTK (the Linux
  desktop window). Allowed: WebAssembly, WebSocket, Web Animations, `document.fonts`,
  `img.decode()`, WOFF2 fonts, CSS transforms/opacity/flexbox/grid, `white-space: pre`, CSS
  variables, `ResizeObserver`. Avoid `requestIdleCallback`, `scheduler.postTask`,
  `navigator.userAgentData` and Chromium-only APIs; feature-detect optional features with a
  fallback. Tests use classic WebDriver only (no CDP).
- Test hooks for WebDriver are `data-*` attributes, not globals. The e2e tests read what the
  screen shows from `sursum-screen --offscreen` (`shown.json`, `frame.png`).
- Keep `wasm-bindgen` (Cargo.lock) and `wasm-bindgen-cli` (`.github/workflows/`) at the same version.
- The text style (font, colour) is `sursum-slide/src/theme.rs`, not protocol data; the font size
  comes from the server (ADR 0031).
- SPDX header in every file (`<!-- … -->` in `.html`, `/* … */` in `.css`).
