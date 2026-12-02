# 0033 — The Windows program through the Microsoft Store as MSIX

Status: Accepted (2026-12-02). Amends ADR 0020 (its amendment "one file, unsigned" and the data
folder of decision 1). Built in CI; ⚠ not yet in the Store and not yet run on a real PC (below).

## Context
Windows Defender deletes the unsigned `sursum.exe` right after the download (roadmap D1,
2026-11-19), so a parishioner cannot get the program at all. Signing it costs money every year
for an individual in Poland: the SignPath Foundation declined (2026-11-22), and Azure Artifact
Signing verifies individuals only in the US and Canada. A technology review (2026-12-02)
proposed the Microsoft Store instead. Checked on learn.microsoft.com on 2026-12-02:

- An individual developer account has no registration fee; identity is checked with an ID and a
  selfie ("Open a developer account").
- The Store signs MSIX packages itself: "Microsoft re-signs the package after certification and
  you don't need to purchase or manage a certificate" ("Code signing options"). Installed from
  the Store, the program is trusted by SmartScreen and Defender like any Store app, and the
  Store updates it.
- A package's version is four numbers up to 65535; the first may not be 0, the fourth "is
  reserved for Store use and must be left as 0" ("App package requirements").
- A Win32 program runs in a package as a full-trust (`mediumIL`) desktop app with the restricted
  capability `runFullTrust`, which the submission justifies on its "Submission options" page.
- Windows redirects a packaged app's new files in `AppData` to a private per-package folder and
  removes them when the app is uninstalled; "apart from AppData, the app can write to any
  location where the user has write access, including other parts of %userprofile%"
  ("Flexible virtualization", "Behind the scenes of your packaged desktop application").
  Turning the redirection off (`unvirtualizedResources`) is meant for "certain types of desktop
  PC games that are published by Microsoft and our partners".
- Win32 and Desktop Bridge products must always have a privacy policy (Store Policies 10.5.1),
  and a dependency on other software must be disclosed at the beginning of the description
  (10.2.4); WebView2 is such a dependency on older Windows 10.
- WebView2 is part of Windows 11; "the vast majority of Windows 10 devices" have it, not all.

## Decision
1. **The Store is how people get the Windows program.** `sursum-desktop` is packaged as a
   full-trust MSIX (`crates/sursum-desktop/msix/AppxManifest.xml`, `uap10:TrustLevel="mediumIL"`,
   `runFullTrust`, Windows 10 version 2004 or newer, x64, Polish), with logos rendered from the
   program's icon (`just msix-assets`, committed). `scripts/msix.ps1` packs it with the Windows
   SDK's `makepri` and `makeappx` (`just msix`). The package is unsigned; the Store signs it.
2. **CI builds the package on every pull request** (job `desktop-windows`): `makeappx` validates
   the manifest and its files. A non-blocking smoke test signs a copy with a throwaway
   certificate, installs it and checks that the packaged program's remote connects to its server
   over loopback and that its library lands in the real `%USERPROFILE%\Sursum`.
3. **The release workflow builds the package from the tag** (`just msix --release`) and keeps it
   as a workflow artifact (90 days), not a release asset: an unsigned MSIX installs nowhere. The
   maintainer uploads it in Partner Center ([releasing.md](../releasing.md), "Microsoft Store").
4. **Version:** tag `vX.Y.Z` becomes package version `(X+1).Y.Z.0` (`scripts/msix-version.sh`,
   tested in `just lint`): the Store refuses a first part of 0 and we are at 0.x. The mapping is
   monotonic across 1.0 (v0.9.0 → 1.9.0.0, v1.0.0 → 2.0.0.0). Windows' app settings show the
   package version; the program's "O programie" keeps showing the tag.
5. **The plain `.exe` stays** as a release asset, unsigned, for people who build or run it
   outside the Store (GPL freedom, no Microsoft account). Both use the same data folder.
6. **The library moves to `%USERPROFILE%\Sursum`** on Windows (database, backups, pictures,
   `config.toml`, `sursum.lock`, `sursum.log`), out of `%LOCALAPPDATA%`, which the package
   redirects and deletes on uninstall. Not `Documents`: OneDrive's folder backup moves Desktop,
   Documents and Pictures, and a sync client copying or locking a SQLite database and its WAL
   mid-write risks the library; a folder of its own in the profile is neither redirected nor
   synced and is easy to find for the log. The web view's own data (storage, cache; nothing that
   cannot be lost) stays in `%LOCALAPPDATA%\sursum\webview` and goes with the package. Linux is
   unchanged.
7. **No WebView2, a message box:** if WebView2 reports that no runtime is installed
   (`HRESULT_FROM_WIN32(ERROR_FILE_NOT_FOUND)`), the program shows a Polish message box (no web
   view exists to show a page in) and offers to open Microsoft's download page
   (`developer.microsoft.com/microsoft-edge/webview2/consumer/`). It does not install anything
   itself. Other window failures are logged as before.
8. **Licence in the Store:** the listing's "Additional license terms" state GPL-3.0-or-later
   with links to the licence and the source; Microsoft's Standard Application License Terms
   would add restrictions the GPL forbids (section 10). The Store's signature does not limit
   anyone's freedom to build and run a modified program (the plain `.exe` path stays open), so
   GPLv3 section 6 is satisfied. The privacy policy is the README's "Signing and privacy".

## Existing installations
Nothing is moved. The only Windows installations are the maintainer's test PCs (no users yet,
see the roadmap). A program started from this version begins with an empty library in
`%USERPROFILE%\Sursum`; to keep the old one, close the program and copy everything from
`%LOCALAPPDATA%\sursum` except `webview\` into `%USERPROFILE%\Sursum` before the first start,
or export a `.sursum` file in the old version and load it in the new one. Moving it
automatically would need code that runs differently inside and outside the package (inside it
the old folder is only readable through the redirection) for data nobody has.

## Not verified here (⚠)
- **Loopback from a packaged full-trust app.** Microsoft's pages do not settle it: the
  interprocess communication page says "loopback connections for IPC are blocked by default for
  packaged applications" without limiting that to AppContainer apps, while every other
  isolation rule it names (pipes, file mappings) exempts full-trust processes. Our connection
  goes from the program's own WebView2 to the program's own server, not between two apps. The CI smoke test of the installed package is the evidence; a real Windows 10 and 11 PC
  must confirm it before the first submission. If loopback is blocked, the way out is the
  `privateNetworkClientServer` capability with a loopback rule for the package itself, not an
  exemption the user has to grant.
- The Store submission itself (account, name reservation, certification) needs the maintainer.
- The message box on a Windows 10 without WebView2.

## Consequences
- Partner Center's identity values (`Name`, `Publisher`, `PublisherDisplayName`) go into the
  manifest once the name is reserved; until then it carries placeholders and the Store refuses
  the package.
- Each release needs a manual submission in Partner Center (upload, wait for certification,
  usually a few days). Updates reach PCs through the Store on its own schedule, so the
  `.sursum` file format must stay readable across versions once churches use it (as for any
  device that is updated later than another).
- Two new Windows-only dependencies: `win-msgbox` (a safe `MessageBoxW`; the workspace forbids
  `unsafe`) and `webview2-com` (the error type wry reports WebView2's failures in), both on the
  `windows-sys`/`windows` versions already in the lock file.

## Rejected
- **Paid code signing** (Certum Open Source, about 200 PLN a year): signs only the `.exe`, still
  builds SmartScreen reputation slowly, renews every year; the Store costs nothing and updates.
- **Keeping the library in `%LOCALAPPDATA%`** and telling people that uninstalling deletes it:
  a parishioner who reinstalls the program would lose the songs.
- **`Documents\Sursum`**: synced by OneDrive on many PCs (above).
- **Turning AppData redirection off** (`unvirtualizedResources`): a restricted capability meant
  for games, and it would still tie the library's fate to `AppData`.
- **Installing WebView2 from the program** (bootstrapper, silent install): the Store's package
  should not run installers; a message and a link are enough for the few PCs without it.
- **A static web app (PWA) instead of the program**: rejected in the technology review's
  follow-up (browser storage is fragile, no single engine, logic would leave the server).
