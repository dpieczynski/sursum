# 0029 — A thin Android launcher for the remote, published on Google Play

Status: Proposed (2026-11-29); amended 2026-12-02 (targetSdk 37 and the local network
permission, below). To be accepted, together with ADR 0028, once the tablet checklist
in `android/README.md` has passed on a real parish tablet (roadmap A1). Reverses, for Android
only, the plan's rejection of "option E" (`docs/plan-2026-11.md` §11.2).

## Context
The remote is a web page (ADR 0014) served over plain HTTP (ADR 0007). In Chrome on an Android
tablet that leaves gaps the plan could only cover with device settings (§11.2, option A): no
Screen Wake Lock without a secure context, so the tablet dims during a service unless someone
changed its timeout; an address bar and browser chrome; a bookmark or home-screen shortcut
that holds an IP address; and a pairing cookie tied to that address, so a new DHCP lease means
every tablet enters the PIN again. A device CA for HTTPS (M6) would fix the wake lock but costs
each tablet a frightening certificate install, and it fixes none of the rest.

The plan rejected a WebView wrapper "for now" because of building, signing, distributing and
maintaining an APK. The spike on branch `spike/android-shell` (roadmap A1) shows the wrapper is
small: one activity in plain Java with only platform classes, a release APK of about 20 KB,
built in a container. It ran in an emulator (2026-11-26) and on a Pixel 10 Pro with Android 17
from Google Play's internal testing track (2026-11-27).

## Decision
- **A launcher, not an app.** `android/` holds one activity that finds the device, opens
  `http://<device>/remote/` in a full-screen WebView and stays out of the way. It has no domain
  logic and draws nothing of the remote (hard rule 1): the remote stays the same Leptos page as
  in a browser, tested on the same engines. Plain Java and the platform's own classes only (no
  AndroidX, no Kotlin, no libraries), so there is nothing to update but the SDK level.
- **What it adds.** DNS-SD discovery of `_sursum._tcp` (the image announces it through Avahi),
  a typed address as a fallback, a find screen while no remote has loaded, `FLAG_KEEP_SCREEN_ON`
  instead of the web Wake Lock, immersive full screen, Back moving between the remote's views
  and never leaving the app, a WebView that survives rotation, a paired keyboard or pedal and a
  dead renderer, the system file picker for the remote's file fields, and downloads to
  Downloads with the pairing cookie. The pairing survives a new device address through ADR 0028.
- **The browser stays supported.** Chrome on Android, the desktop program and a PC browser
  keep working exactly as before; the launcher is the recommended way on parish tablets, not
  the only one. HTTP stays (ADR 0007); M6 (device CA) is no longer needed for the wake lock.
- **Distribution: Google Play** from the maintainer's full, identity-verified developer account
  (decided 2026-11-27), which also registers the package `io.github.dpieczynski.sursum` for
  Google's developer verification, so an APK installed outside Play keeps installing.
- **One signing key, ours.** Play App Signing signs with our own release key, uploaded once
  with PEPK, never with a key Google generates. The same key signs APKs outside Play (GitHub
  releases, `adb`), so a tablet can move between channels without uninstalling, which would
  delete its pairing. The key and its password stay offline and never enter the repository.
  For now the release key is also the upload key; once releases are built in CI, CI gets a
  separate upload key (Play's upload key reset) and the release key stays offline.
- **Build.** `just android` (debug APK and Android lint) and `just android-release` (signed APK
  and AAB) run Gradle in `android/build.Containerfile`, so the host needs only podman.
  compileSdk 37, targetSdk 37 (amendment below), minSdk 24 (Android 7.0). The privacy policy
  is `docs/privacy.md` (the app collects nothing).

## Consequences
- The repository gets its first code outside Rust: a few hundred lines of Java with SPDX
  headers, and Gradle with the Android Gradle plugin in a container. "Everything is Rust" now
  means everything except this launcher.
- The launcher's own texts (find screen, errors) are Polish Android string resources in
  `android/src/main/res/values/strings.xml`, outside the remote's `Msg` enum (hard rule 6
  covers the remote).
- Google Play brings obligations: its yearly target-level requirement (targetSdk 37 and the
  local network permission, done by the amendment below), policy declarations and the privacy
  policy must stay current.
- Open: which Play track the parishes use. Internal or closed testing needs a Google account on
  every tablet; production first needs the 12-tester, 14-day closed test that new personal
  accounts must run. Until then a parish tablet can take the same signed APK from a GitHub
  release.
- A tablet with the debug build must uninstall it once (losing its pairing) before the release
  build goes on.

## Amendment (2026-12-02): targetSdk 37 and the local network permission

### Context
Android 17 (API 37) protects the local network for apps that target it: without the runtime
permission `ACCESS_LOCAL_NETWORK` (group "nearby devices", dangerous) an app reaches nothing on
the local network (RFC 1918 and link-local IPv4, local IPv6, multicast, `.local` names), and a
TCP connection simply times out. The block sits deep in the network stack, so it covers every
API; WebView traffic "will inherit permission state from the host app", and `NsdManager` is
named as affected. Apps that target 36 or lower still get it implicitly with `INTERNET`
(developer.android.com/privacy-and-security/local-network-permission and
/about/versions/17/behavior-changes-17, read 2026-12-02). The launcher does nothing but
local network traffic: the remote in the WebView, DNS-SD discovery, the identity and proof
requests of ADR 0028 (`HttpURLConnection`), and downloads.

Google Play's target-level page (developer.android.com/google/play/requirements/target-sdk and
Play Console Help 11926878, read 2026-12-02) names API 36 from 31 August 2026 (extension to
1 November 2026) for new apps and updates. It does not name API 37 yet; following the yearly
pattern, and per secondary reports of Google's announcement, API 37 is expected from
**31 August 2027** (⚠ to confirm on that page once Google publishes it). No Play policy page
found lists `ACCESS_LOCAL_NETWORK` as needing a Permissions Declaration Form (⚠ Play Console
may still ask on the first upload that requests it).

Checked in an Android 17 emulator (AOSP x86_64, WebView 145, `android/README.md`): with the
permission the WebView loads the remote, pairing works and the app's own requests go through;
without it the WebView never reaches the server. `DownloadManager` downloads from the device
fail on Android 17 **whatever the app targets** (also with targetSdk 36): the download is made
by the system's download process (`android.process.media`, targetSdk 37), which holds only
`INTERNET`, so the local network is blocked for it.

### Decision
- **targetSdk 37 now**, a year ahead of Play's expected deadline, so the permission flow is
  tested on tablets before Play forces it. The lint exception `OldTargetApi` is gone.
- The manifest declares `ACCESS_LOCAL_NETWORK`. On Android 17 and later the app asks before
  doing anything (`LocalNetwork.java`): the find screen gives the reason in Polish (string
  resources), mentioning that Android asks about "nearby devices" and that the app never
  locates devices, with a **Zezwól** button for the system question. After a refusal it asks
  again; once Android stops asking (the second refusal) the button opens the app's settings,
  and the search starts as soon as the app is back with the permission. Revoking it later
  kills the app, which then starts at this screen. Older Androids skip all of it.
- No system picker (`DiscoveryRequest.FLAG_SHOW_PICKER`): it would avoid the permission for
  discovery only, while the remote in the WebView, typed addresses and the pairing move need
  the broad permission anyway, and it does not exist before Android 17.
- The plain-Java parts are tested on the JVM (`android/src/test`, JUnit 4.13.2, test-only and
  never in the APK; `just android` runs them): `DeviceAddress`, and `PairingMove`'s proof
  pinned to the server's test values in `crates/sursum-server/src/identity.rs`.

### Consequences
- Every Android 17 tablet needs one extra tap (and the system question) at first start; the
  privacy policy names the permission.
- Downloads (library export, backups) do not work on Android 17 until the launcher downloads
  inside its own process; this is independent of the target and open in roadmap A1. Raising
  the target neither causes nor fixes it.
- JUnit 4 (EPL-1.0) is the first Java dependency; it is only on the test classpath, like the
  Rust dev-dependencies, so the APK stays without libraries.
