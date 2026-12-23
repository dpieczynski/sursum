# WebSocket protocol

The types live in the shared crate `crates/sursum-protocol`, compiled by the server (native) and by
both Leptos apps (wasm32). There is no code generation: both sides use the same Rust types, so
they cannot drift apart within one build.

## Endpoints

- `GET /ws/screen`: read-only, no authentication, loopback and LAN only.
- `GET /ws/remote`: requires the device cookie set during PIN pairing; `Origin` and `Host` are
  validated on upgrade (protection against cross-site WebSocket hijacking and DNS rebinding).
- REST under `/api/…` for large or on-demand data: search, song drafts and preview, the
  versions to review, import, library export/merge, pictures, backups, pairing, the device list
  and system updates.

### Rights (ADRs 0016, 0024)

| Who | May |
|---|---|
| anyone on the LAN | `/ws/screen`, `/assets/{id}`, `/api/session`, `/api/pair`, `/api/setup` (only while no PIN is set), `/api/identity`, `/api/identity/proof`, `/healthz`, `/healthz/trial` (503 unless the state actor answers within 2 s and the screen is connected; the system update's trial checks it), `/licenses` |
| paired remote | everything else: `/ws/remote` and all its commands, `/api/songs*`, `/api/sets/{id}/versions`, `/api/assets`, `/api/assets/cleanup`, `/api/library/export`, `/api/library/merge`, `/api/import/opensong`, `/api/backup`, `/api/backup/restore`, `/api/update/status`, `/api/system/update`, `/api/devices`, `/api/devices/{id}/revoke` |

There is one level of rights (ADR 0024): a paired remote may do everything. Without a PIN nobody
may control the screen: `/api/session` says `setup_needed`, and `POST /api/setup { pin, name, church }`
sets the PIN once (`invalid_pin` or `church_missing` → 400, `already_set` → 409), names the
device's church (ADR 0025) and pairs that browser. Only a server on a loopback address runs
without a PIN (the *local* access mode, below). Refusals: HTTP 401 (not paired); WebSocket commands answer
`Rejected { code: forbidden }`, after which the remote reloads into the pairing form. Revoking a
device closes its WebSocket and refuses its reconnects with 401, so an idle remote gets no
`forbidden`: after every lost or refused connection it asks `/api/session` and reloads into the
pairing form when that says `paired: false` (a network error leaves it waiting to reconnect).

The Android launcher keeps its pairing when the device gets a new IP address (ADR 0028). Each
server has a random identity, created at its first start and kept in its database like the PIN
(a device backup does not carry it; restoring keeps the device's own). `GET /api/identity`
answers `ServerIdentity { server_id }`. `POST /api/identity/proof` with
`PairingProofRequest { key, nonce }` answers `PairingProof { server_id, address, proof }`, or 404
when no paired remote has that key (400 for a malformed key or nonce):

- `token_hash` = lowercase hex SHA-256 of the cookie's value (what the server stores);
- `key` = lowercase hex SHA-256 of `"sursum-pairing-key\n" + token_hash`;
- `nonce` = 32 to 128 lowercase hex characters, fresh for every question;
- `address` = the server's address and port that the request reached, IPv4-mapped addresses
  written as IPv4 (`192.168.1.20:80`, `[fd00::5]:80`);
- `proof` = lowercase hex HMAC-SHA256 with the key `token_hash` (its 64 ASCII characters) over
  `"sursum-pairing-proof\n" + server_id + "\n" + address + "\n" + nonce`.

The launcher moves its cookie only if `server_id` is the one it remembered and `address` is the
address it connected to. Example (pinned in `crates/sursum-server/src/identity.rs`): cookie value
`tablet-token` → `token_hash` `6fe728b3…8fa9cc9e`, `key` `7c7f2294…74275918`; with `server_id`
`server-1`, `address` `192.168.1.20:80` and `nonce` `00112233445566778899aabbccddeeff`, `proof` is
`41b3ff232498bf28c6322eb82cbe888c1e35be462fc404e866c1b18817aeeec8`.

The desktop program (ADR 0020) runs the server in the *local* access mode: it listens on loopback
only (the server refuses to start otherwise), there is no PIN and no pairing, and every request is
allowed. `/api/session` then says `"installation": "library"` (a device says `"screen"`; older
servers send nothing, which reads as `"screen"`), and the remote offers songs, the editor, sets
for any church (a church chosen with `UseChurch` decides which sets are listed and whose new sets
are; before one is chosen every set is listed), the library file and the backup download
(restoring needs a service manager). The same mode is reachable as `sursum-server --library` for the
browser tests. The development flag `--open-without-pin` (used by `just dev` and the tests) uses
the local access mode on a device installation (`"installation": "screen"`).

Whole-device backups (ADR 0018): `GET /api/backup` streams a `.sursum-backup` file (ZIP:
`manifest.json`, `sursum.db` without the PIN, the paired devices and the server's identity,
`assets/<id>`).
`POST /api/backup/restore` (`X-Sursum-Upload`) answers `RestoreOutcome`:
`restored { summary: BackupSummary { created_unix, build, songs, sets, pictures } }`, after which
the server restarts and the next start puts the backup in place, or `refused { reason }` with
`not_supervised`, `not_a_backup`, `newer_version`, `older_version` (made before ADR 0025;
not converted), `too_large`, `failed` (nothing changed) or `busy` (a system update is installing
or on trial, or another restore is about to restart the server; asked at once, never queued).
Updates (ADR 0019; the only kind since ADR 0022): `POST /api/system/update` (`X-Sursum-Upload`)
takes a `.sursum-system` file and answers `InstallOutcome`: `installed { version }`, after which
the device copies the database, writes the other slot and restarts into it on trial, or
`refused { reason }` with `no_key`, `not_supervised` (not a device built from the image),
`bad_bundle` (not a valid, signed update), `already_current`, `busy` (another update is installed
or on trial) or `failed` (nothing changed). `GET /api/update/status` answers
`UpdateStatus { build, system }`: `system` is `SystemStatus { version, on_trial, installing,
target, last, can_install }` on devices running the image, absent elsewhere; `last` is
`committed { version }` or `rolled_back { failed, database_restored }`. `build` differs from
`system.version` only while a developer's build runs (`just try`).
`POST /api/assets` takes the picture's bytes (PNG, JPEG or WebP, at most 25 MB, 65 Mpx and 16 384 pixels a side) and
answers its id as a JSON string; the id is that of the stored picture, which is fitted to the stage
and turned upright first when needed (ADR 0034). Refusals: 415 (not a picture it can read), 413
(too many bytes or pixels, or more memory to fit than the server allows), 507 (the pictures' quota
is full).
`POST /api/assets/cleanup` takes `PictureCleanupRequest { dry_run }` and answers
`PictureCleanup { pictures, bytes }`: what is (or would be) removed. Pictures in any version of
any set in the database stay (other churches' sets and sets in review too).

JSON text frames (`serde_json` on both sides, readable in browser dev tools); serde enums tagged
with `"t"`; default Rust (snake_case) field names, since no JavaScript consumes them.

## Client → server

```text
Hello   { protocol, role: "screen"|"remote", client_id, build_id }
Cmd     { seq, base_rev, cmd: Command }
Ping    { }

Command = Next | Prev | NextItem | PrevItem                // relative: subject to `Stale`
        | GoTo { item_id, slide_index } | GoToItemNumber { number } | GoToSlide { slide_index }
        | SetOverlay { overlay: "none"|"black"|"logo" } | ToggleBlack
        | ShowNow { song_id }           // go to its next occurrence in the set, or insert it after
                                        // the live item; goes live
        | AddSong { song_id } | AddText { title, text }
        | RemoveItem { item_id } | MoveItem { item_id, to_index } | UndoRemove
        | NewSet { name, date? } | ActivateSet { set_id } | RenameSet { set_id, name }
        | DateSet { set_id, date? }     // date: YYYY-MM-DD or YYYY-MM-DDTHH:MM (ADR 0025)
        | CopySet { set_id, name, date?, church? }   // "Nowy zestaw z tego": a new set, active
        | DeleteSet { set_id }          // refused with `set_on_screen` while one of its items is live
        | UndoDeleteSet                 // brings back the set deleted last, in its place
        | SetEndOfItem { mode: "gap"|"continue" }   // what Next does after an item's last slide
        | AddImage { title, asset_id } | AddBlank { title }      // pictures (POST /api/assets) and pauses
        | DisplayPower { action: "on"|"standby" }              // ADR 0012, runs outside the actor
        | SetScreenProfile { profile } | Calibrate { on }      // ADR 0008
        | SetLogo { asset_id? }         // without asset_id: removes the logo; a logo cover
                                        // turns black (`overlay` is "logo" only with a logo)
        | UndoRemoveLogo                // brings back the logo removed last; the cover stays
        | DeleteSong { song_id }
        | NameChurch { name } | UseChurch { church_id }        // ADR 0025
        | KeepSetVersion { set_id, version, add }             // the set review's "Zostaw tę"
```

## Server → client

```text
Welcome   { protocol, build_id }
Screen    { state: ScreenState { rev, live?: LiveSlide, overlay, transition_ms,
            layout: ScreenLayout, calibration?: ScreenProfile, logo? } }
Remote    { state: RemoteState { rev, program: ScreenState, next?, active_set?: SetView, sets,
            can_undo, display_power, screen_profile, screen_connected,
            next_step: "slide"|"gap"|"item"|"start"|"end",
            steps: { prev, prev_item, next_item }, end_of_item: "gap"|"continue",
            songs_to_review, church?, churches } }
CmdResult { seq, outcome: Applied{rev} | Stale{rev} | Rejected{code} }
Pong      { }

LiveSlide { deck, slide_index, gap, fit: TextFit }
TextFit   { font_px, wrapped?: [[row]] }    // one size per deck; rows per slide only when even
                                            // 36 px is too wide (ADR 0031)
Deck      { deck_id, item_id, title, slides: [Slide { key, part, body }] }
part      = section { section: { kind, number?, suffix?, label? }, piece }  // kind: verse, chorus,
          | page { number } | picture | pause           // bridge, pre_chorus, ending, intro, other
body      = lyrics { lines } | text { title?, lines } | image { asset_id }
```

`next_step` says what "next" does from here (`end`: nothing, so the button is off; `start`
only when some item of the active set has something to show). `steps` says whether "previous",
"previous item" and "next item" would change the screen; the server works both out by trying the
command on a copy of the program, so the remote enables its buttons without knowing the set's
order (hard rule 1), also at a removed live item and over items with nothing to show.

`Slide.part` says which part of its item a slide shows, so the remote names tiles and the live
position ("Zwrotka 2 (2)", "Slajd 3", "Obraz") without reading the slide key, which is an
opaque identity (the screen compares it to decide whether to redraw). `piece` counts the slides
of one section from 0 (a long verse is split). A section with a name of its own (`[Alleluja]`)
carries it as `label`.

`Rejected.code` is one of `not_found`, `no_active_set`, `forbidden`, `unsupported`,
`invalid_profile`, `display_unreachable`, `display_busy`, `display_auth_failed`, `set_on_screen`,
`invalid_date`, `storage_failed` (the change could not be stored, so nothing changed);
the remote words them in Polish. There is no `Notice` message and no server or client time in
the handshake. How text looks (font, colour) is not on the wire: it is one fixed style in
`sursum-slide` (`theme.rs`). How big it is, is: the server measures each deck with the bundled
font and sends `fit` with every `LiveSlide` (and with the editor's `DraftPreview`, which also
carries the `layout` it was fitted for), for the screen's content rectangle; previews draw the
same stage scaled and use it unchanged. Renderers never measure text (ADR 0031). The line height (`LINE_HEIGHT_PERMILLE`) is a shared constant in
`sursum-protocol`.

**Changing the snapshot types** (removing a field, or adding one without `#[serde(default)]`)
raises `PROTOCOL_VERSION`: a client from the previous build cannot read the new snapshots, and
the other version in `Welcome` tells it so (see Reconnect). Without the raise it would keep its
last state and never notice. The screen and the server come in one system image (ADR 0022), so on
a device they always speak the same version. Pages from before `PROTOCOL_VERSION` 2 waited for a
moment with no text on screen even then, so a device whose screen page is older needs one kiosk
restart after the update (a system update or a reboot does it). Removed on
2026-11-19: `ScreenState.theme`, `RemoteState.sections`, `ClientMsg::Log`; on 2026-11-20:
`Deck.background` and the image `fit` (pictures are always whole, on black); on 2026-11-25:
`Slide.label` (a section code the remote had to parse) became `Slide.part`, with
`PROTOCOL_VERSION` 2; on 2026-12-02: `ScreenState.upcoming` and `Deck.fit_group` (browsers no
longer fit text), and `LiveSlide.fit` added, with `PROTOCOL_VERSION` 3.

## Snapshots, not patches

Each domain is small (a deck is a few KB, a set < 10 KB), so the server sends whole snapshots.
There is no event log and no patch ordering. Within one connection messages arrive in order, and
after a reconnect the snapshot that follows `Welcome` replaces the client state; server revisions
restart after a server restart, so clients apply every snapshot instead of comparing `rev`.

## Conflict rules

- **Relative navigation** (`Next`, `Prev`, `NextItem`, `PrevItem`) carries `base_rev`. Applied if
  `base_rev` is at least the revision of the last program change, or that change came from the
  same client (fast repeated presses work); otherwise `Stale`. Two operators pressing "next" at once advance once.
- **Absolute commands** (`GoTo…`, `SetOverlay`, `ShowNow`) always apply; last writer wins.
  `GoTo`, `GoToItemNumber`, `GoToSlide` and `ShowNow` also lift black or the logo (ADR 0004);
  relative steps keep them, so a slide can be prepared under black.
- **The gap**: with `end_of_item = gap` (the default), `Next` on an item's last slide shows an empty
  slide (`live.gap = true`, same item) before the next item; `Prev` leaves it. Not after a pause
  item; `NextItem`/`PrevItem` and absolute commands never stop in it.
- **Set operations** address items by stable IDs; a missing ID returns `Rejected(NotFound)`.
- **Song edits** go through REST (the editor). A draft carries `base_version`, the version the
  editor loaded (ADR 0025); saving builds a new version on it and answers
  `Saved { song_id, version }`, or `Conflict` if that version was replaced meanwhile (another
  remote saved). A version that lost a merge can still be saved on; the song then keeps both
  versions until review.
- **Library files** (`GET /api/library/export`, `POST /api/library/merge[?dry_run=true]`):
  `.sursum` format 2, a ZIP with `manifest.json` (format and counts), `songs.jsonl`,
  `churches.jsonl` and `sets.jsonl`, one document per line with its heads
  (`{ id, heads: [{ body, ancestors }] }`, `body` null for a deletion), and `assets/<id>`, the
  pictures the sets use. Version ids are computed by the reader, never read; a picture is
  stored only if its bytes give its id. Every set travels, also other churches' (kept and passed
  on, not shown). The export is written to a temporary file and streamed with its length; the
  upload is streamed to a temporary file too (up to the picture store's limit plus 256 MB), so
  neither is held in memory. `MergeReport { added, updated, unchanged, kept_local, deleted,
  conflicts, sets_added, sets_updated, sets_to_review, other_church_sets, pictures_added }`:
  `conflicts` and `sets_to_review` are the titles and names of documents changed in two places
  (one shown, the other kept for review); a dry run counts the pictures it would add. Format 1
  files are refused.
- **OpenSong import** (`POST /api/import/opensong`) answers `ImportReport { inserted, updated,
  unchanged, failed, sets, to_review, problems }`; `to_review` names songs whose file text met a
  correction made in sursum since the last import (both versions stay, ADR 0025). Each problem
  is `ImportProblem { file, line?, code }`: the file in the OpenSong folder (empty for the whole
  import), the lyrics line, and an `ImportProblemCode` with its data (e.g.
  `duplicate_section { section }`, `song_not_found { song }`, `invalid_xml { detail }`,
  `storage_failed`), which the remote words in Polish. Only `detail` is untranslated (a parser
  or system message). The command line `sursum-server import-opensong` prints them as JSON.
- **Churches** (ADR 0025): `RemoteState.church` is the church this device serves (named at
  setup; in the desktop program the church whose sets it lists, `None` until one is chosen),
  `RemoteState.churches` every church it knows; commands `NameChurch { name }` (create or
  rename) and `UseChurch { church_id }` (join a church learned from a file; in the desktop
  program, choose whose sets to prepare). Library files carry them in `churches.jsonl`.
- **Review** of songs changed in two places: `RemoteState.songs_to_review` counts them and
  `SongSummary.review` marks them in search results; `GET /api/songs/review` lists them,
  `GET /api/songs/{id}/versions` answers `SongVersions` (every live version in the editor's text
  form with its title, songbook number and order, best first by the rule that picks the shown
  version: the shown one first, then the others in the same order on every device), and `POST /api/songs/{id}/keep { version }` keeps one version,
  replacing the others (`SaveOutcome`; `Conflict` if that version is gone).
- **Review** of sets changed in two places: `SetSummary.review` and `SetView.review` mark them;
  `GET /api/sets/{id}/versions` answers `SetVersions` (every live version with its name, date and
  items, best first like the songs'; `SetVersionItem.missing_elsewhere` marks items another version
  lacks), and the command `KeepSetVersion { set_id, version, add }` keeps one version with the
  items `add` from the others, each after the item it follows there (or at the end); `NotFound`
  if that version is gone. Like any set edit it never changes the program (ADR 0005).
- **Display power** commands are executed asynchronously; failures return
  `Rejected(DisplayUnreachable | DisplayBusy | DisplayAuthFailed)` and never block navigation. A
  second one sent before the first is answered gets `DisplayBusy`.

## Reconnect

`Hello` → `Welcome` + full snapshot. The screen compares `deck.deck_id` and the slide key with what
it shows; if equal, it redraws nothing (no transition). Backoff 250 ms → 5 s with jitter; ping
every 5 s; no pong for 15 s → reconnect. With another `protocol` the server closes the socket
right after `Welcome` and sends no snapshot: the remote reloads at once, and the screen
(`sursum-screen`, a native program that cannot reload itself, ADR 0032) turns black (its logo and test card too) and keeps
trying with a growing backoff, since a slide it can no longer follow must not stay up. Another `build_id` with the same
`protocol` makes the remote reload; the screen only logs it.

## Type notes

- In `sursum-protocol`: messages, commands, snapshots, `Deck`/`Slide`/`SlidePart`, `Overlay`,
  `ScreenLayout`, `ScreenProfile`, `Rect`, `DisplayPowerState`, REST DTOs, error codes.
  Not in it (server only): DB rows, parser AST, the internal `Program`, any logic.
- The crate depends only on `serde` so it compiles for `wasm32-unknown-unknown` without tokio or
  `getrandom`; CI builds it for both targets.
- `insta` JSON snapshots of every message, every `Command` and `CmdOutcome` variant, both
  snapshots, the REST DTOs and every value of the codes the remote words guard the wire format
  (`crates/sursum-protocol/tests/wire.rs`; a new `Command` variant fails a test there until it
  has a sample): after an update, a remote may still run old code until it reloads, so field
  renames must be deliberate.
- The pseudo-code above is abridged; the Rust structs are authoritative.
