# 0031 — Text fitting on the server

Status: Accepted (2026-12-02). Amends ADR 0015: its cross-engine fit test and the `FitReport`
fallback are replaced (point 2), its screen API contract stays.

## Context
Until now each browser chose the font size of a deck itself (`sursum-slide/src/fit.rs`): it built
hidden copies of every text slide in the DOM, binary-searched the largest size at which no line
wrapped, cached the result per deck and content rectangle, and fitted the next item in advance
(`ScreenState.upcoming`). The screen (WPE WebKit, ADR 0027) and every remote preview (Blink on
Android and Windows, WebKitGTK in the Linux desktop window, ADR 0021) did this separately, so the
preview could differ from the screen; a cross-engine end-to-end test kept them within 1 px, and
ADR 0015 kept `FitReport` (remotes adopt the screen's size) in reserve for the day it failed.

That was the one piece of logic left in the browsers (hard rule 1 said "browsers only draw and
pick font sizes"), and the most fragile one: measuring needs a laid-out element, so a preview
hidden by the layout or unmounted while the fonts loaded had to be guarded against caching the
wrong size; the screen had to wait for the measurement before it could fade. The technology review
of 2026-12-02 also proposes a native screen renderer (its item B), which could not reuse
DOM measuring at all.

## Decision
The server chooses the font size, and in the rare fallback the line breaks, and sends them; every
renderer only draws.

- `sursum_core::fit::fit_deck(deck, content, typeface)` is a pure function: the same rule as
  before (one size per deck; the largest size from 36 to 120 px at which every line of every slide
  fits on one row and every slide's rows fit in the height with line height 1.25; lines from the
  compiler are not re-flowed), measured with real glyph metrics. Only when even 36 px is too wide
  does it break long lines into rows, at spaces, and inside a word only when the word alone is too
  wide (the browsers' `pre-wrap` used to overflow on such a word).
- Metrics come from the very files the browsers draw with: the bundled Lato Bold WOFF2 subsets
  (`assets/fonts/`), unpacked at startup with `wuff` (pure Rust, MIT) and shaped with `harfrust`
  (HarfBuzz's own Rust port, MIT; kerning and ligatures as in the browsers, which shape with
  HarfBuzz too). Each character is measured with the subset a browser takes it from (its
  `@font-face` `unicode-range`; the two files' character maps overlap only in the space, the
  no-break space, NUL and CR, which the latin file's range covers, so the server tries the latin
  file first), without kerning across subsets, as in a browser; a
  character neither subset has counts one em. Considered and not taken: `rustybuzz` (harfrust
  replaced it upstream), `cosmic-text` and `swash` (a whole layout engine where only advances are
  needed), `allsorts` (larger, and its shaping is not HarfBuzz's), converting the fonts to TTF
  for the server (two copies of one font to keep equal).
- 1 % of the content width stays free as a safety margin (`WIDTH_MARGIN_PERMILLE`). Measured on
  2026-12-02 with the new end-to-end test, Chromium, WPE WebKit 2.54 and WebKitGTK draw every row
  within 0.005 % of the server's width, so the margin only guards against an engine or font
  setting we have not measured, such as the device's DRM platform (below). It costs at most about
  one pixel of font size.
- The protocol carries the result (`TextFit { font_px, wrapped }`) in every `LiveSlide` (the
  program and "next") and in the editor's `DraftPreview`, fitted to the screen's content
  rectangle. `DraftPreview` also carries the `ScreenLayout` it was fitted for: the editor draws its
  preview in that layout and asks again when the screen is recalibrated, so a preview never shows
  one rectangle's size in another; previews draw the same 1920×1080 stage scaled, so they use it unchanged. A
  recalibration refits the frozen live deck (its content does not change, ADR 0005).
  `ScreenState.upcoming` and `Deck.fit_group` existed only for browser fitting and are removed;
  `PROTOCOL_VERSION` is 3.
- `sursum-slide` loses `fit_deck`, its DOM measurer and cache, and the `wrap` style; the screen
  still waits for the font before showing text, so text never appears in a fallback font. A
  preview draws at once: until Lato has loaded the browser lays the text out in a fallback font
  but keeps it invisible (`font-display: block`), then swaps.
- Hard rule 1 becomes: browsers only draw; they never measure text.
- The cross-engine test and `FitReport` are replaced by one end-to-end test
  (`text_drawn_at_the_servers_size_fits_on_the_screen_and_in_the_preview`): for every slide of a
  width-bound song and of a song whose line must be broken, the screen and the remote's live
  preview draw exactly the server's rows at its size, nothing overflows its box, and every row is
  within 0.5 % of the width the server measured. `just e2e` runs it with the screen on Chromium
  and on WPE WebKit, and with the remote on Chromium and on WebKitGTK.

## Consequences
- Every renderer draws the same size by construction; a preview hidden by the layout, an editor
  preview unmounted mid-way or a screen that just loaded can no longer get a wrong size.
- The server measures about 0.3 ms per 60-line deck (x86, release build), each different line
  once. The state actor keeps the fits it chose by deck and content rectangle (up to 64 decks), so
  the live and the next deck are measured once and not at every snapshot: a 2,000-line
  announcement on screen otherwise slowed every snapshot enough to fail a protocol test in a debug
  build.
- The server must keep using exactly the font the pages load: changing `assets/fonts/` or the
  `@font-face` rules in `slide.css` changes both, and the end-to-end test catches a mismatch.
- Not verified on the device: WPE on the DRM platform of the Pi 5 (the tests run its headless
  platform). The 1 % margin is there for that difference. (Seen on the pilot Pi on 2026-12-03 through
  the native screen of ADR 0032, which replaced WPE: Polish letters and long lines broken at the
  minimum size, nothing cut, as in the remote's preview.)
- **Open: one rendering engine for the screen and all previews.** Today the screen draws with WPE
  WebKit and the remotes with Blink or WebKitGTK; server-side fitting makes the size the same, but
  glyph rendering and anti-aliasing still differ. A native screen renderer (item B of the review)
  would widen that gap. Options for later: one engine everywhere, or previews rendered by the
  server (as images). Recorded in the roadmap's "Later"; not decided here.
