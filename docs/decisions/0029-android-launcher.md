# 0029 — A thin Android launcher for the remote, published on Google Play

Status: Proposed (2026-11-29); amended 2026-12-02 (targetSdk 37, the device picker and the
local network permission, below). To be accepted, together with ADR 0028, once the tablet checklist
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
- Google Play brings obligations: its yearly target-level requirement, the declaration for the
  local network permission (amendment below) and the privacy policy must stay current.
- Open: which Play track the parishes use. Internal or closed testing needs a Google account on
  every tablet; production first needs the 12-tester, 14-day closed test that new personal
  accounts must run. Until then a parish tablet can take the same signed APK from a GitHub
  release.
- A tablet with the debug build must uninstall it once (losing its pairing) before the release
  build goes on.

## Amendment (2026-12-02): targetSdk 37, the system's device picker, and the local network permission

### Context
Android 17 (API 37) protects the local network for apps that target it: without the runtime
permission `ACCESS_LOCAL_NETWORK` (group "nearby devices", dangerous) an app reaches nothing on
the local network (RFC 1918 and link-local IPv4, local IPv6, multicast, `.local` names), and a
TCP connection simply times out. The block sits in the network stack and covers every API;
WebView traffic "will inherit permission state from the host app". Apps that target 36 or lower
keep an implicit grant through `INTERNET` and must not declare or request the permission
(developer.android.com/privacy-and-security/local-network-permission, read 2026-12-02).

The same page and the `NsdManager` reference describe a narrower way: discovery with
`DiscoveryRequest.FLAG_SHOW_PICKER` (API 37) shows a system picker and needs no permission.
"Once the user selects a service, the app is granted permission to communicate with that
specific device through `NsdServiceInfo.getHostAddresses()`… This grant persists across
reboots"; `FLAG_USER_APPROVED_ONLY` finds the chosen devices again without the picker, also at a
new address.

Google Play: its target-level page (developer.android.com/google/play/requirements/target-sdk,
Play Console Help 11926878, read 2026-12-02) names API 36 from 31 August 2026 and does not name
API 37 yet; API 37 is expected from 31 August 2027 (⚠ to confirm once published). Play's Local
Network Permission policy was announced on 29 October 2026 (Play Console Help announcement
13412212) and is effective **25 August 2027** (policy preview, Play Console Help 16909972,
section "Local Network Permission"): apps targeting API 37+ "may only request the
`ACCESS_LOCAL_NETWORK` permission if it is necessary for their core functionality and if device
pickers (like NsdManager) are not sufficient", and must submit a Play Console declaration that
explains why the pickers are not sufficient. (The first version of this amendment said no such
policy was found; that was wrong.)

Checked in Android 17 emulators (AOSP x86_64, WebView 145; two instances on one emulated Wi-Fi
network, one announcing `_sursum._tcp` and serving HTTP; `android/README.md`):
- Without the permission and without a pick, the WebView never reaches the other host.
- After choosing it in the picker, still without the permission (before the app's probe below
  existed), the WebView loads its pages, the app's own requests (`HttpURLConnection`, ADR 0028)
  reach it, the next start loads it at once, and `FLAG_USER_APPROVED_ONLY` finds it again by
  itself.
- `DownloadManager` cannot reach the device on Android 17 in any case (picker grant, permission,
  or targetSdk 36): the system's download process (`android.process.media`, targetSdk 37) holds
  only `INTERNET`.
- With the permission (asked when an address is typed), a typed address loads the remote.

### Decision
- **targetSdk 37, decided by the maintainer (2026-12-02):** the app targets the newest Android
  because new tablets are assumed. There is no plan to go back to 36. minSdk stays 24.
- **Picker first on Android 17 and later.** At the first start the system's picker opens by
  itself; the find screen keeps a **Wybierz urządzenie** button for it. A chosen device is
  reachable without `ACCESS_LOCAL_NETWORK`, and later starts find it again silently
  (`FLAG_USER_APPROVED_ONLY`), so a new DHCP address is followed and ADR 0028's pairing move
  works without the permission. Without the permission the app does not try the `.local` name
  (it cannot resolve), only the device's IP, and it tries an address on its own TCP connection
  (3 s) before the WebView loads it: a blocked address stays silent and the WebView waits
  minutes before giving up (seen in the emulator), so the find screen would hang on "Łączę".
  The probe fails in 3 s and the find screen retries. ⚠ Whether the WebView also reuses a
  stalled connection after a pick (one emulator run suggested it, while networking between the
  emulators was unreliable; an earlier run saw a hanging load finish about 20 s after a pick) is
  unconfirmed.
- **The permission only for typed addresses.** The manifest declares `ACCESS_LOCAL_NETWORK`;
  the app asks for it only when the operator types an address (a network that blocks
  multicast, so the picker finds nothing), with a Polish reason on the find screen. After the
  final refusal the find screen offers the app's settings instead; the app remembers a refusal
  it received until the permission is allowed (`DeviceMemory`), so after a restart it tells a
  final refusal from a fresh install, an interrupted question or a revoked grant (Android's own
  "may ask again" can be false for each of them). The typed address waits through a refusal, so
  allowing the permission in the settings connects there at once. A device chosen in the picker
  is connected to at once, even while the address field has focus or a probe of the same
  address is running. A grant made while the question is open, or in the settings, is picked up
  when the app returns.
- **Older Androids (below 17) are unchanged:** no picker, no question, discovery and typed
  addresses as before.
- The plain-Java parts are tested on the JVM (`android/src/test`, JUnit 4.13.2, test-only and
  never in the APK; `just android` runs them): `DeviceAddress`, and `PairingMove`'s proof
  pinned to the server's test values in `crates/sursum-server/src/identity.rs`.

### Consequences
- As long as the manifest declares `ACCESS_LOCAL_NETWORK`, a Play upload needs the declaration
  of Play's policy (from 25 August 2027, ⚠ possibly earlier in Play Console). The
  justification: the device announces itself by DNS-SD, which the picker covers, but parish
  networks that filter multicast (guest Wi-Fi, client isolation, routed segments) leave only a
  typed address, which no picker can vouch for. If Play rejects that, dropping the typed path
  on Android 17 (and the manifest entry) leaves the picker alone.
- Android 17 tablets see the system's picker once instead of a permission question; the
  privacy policy describes both.
- Downloads (library export, backups) do not work on Android 17 until the launcher downloads
  inside its own process (open in roadmap A1).
- JUnit 4 (EPL-1.0) is the first Java dependency; it is only on the test classpath, like the
  Rust dev-dependencies, so the APK stays without libraries.
- ⚠ The picker path as built (pick, the app's 3 s probe, then the remote) is not shown end to
  end. The emulator results above (after a pick the WebView and `HttpURLConnection` reach the
  device) predate the probe; in the round after it, TCP between the two emulator instances
  failed even with the permission granted, so no successful probe after a pick was observed.
- ⚠ Not yet on a real Android 17 tablet: the picker with the Pi's Avahi announcement, a pick
  surviving a reboot and a DHCP change, and the typed path.
