# Releasing and updating devices

A device has one version: the image build's `git describe`. The server is part of the read-only
system (`/usr/lib/sursum/sursum-server`), and a signed `.sursum-system` file is the only way to
update a device (ADR 0019, ADR 0022).

## Cutting a release

1. Make sure `main` is green in CI and the roadmap is up to date.
2. Tag the commit on `main` and push the tag:
   `git tag -s v0.2.0 -m "sursum 0.2.0" && git push origin v0.2.0`.
3. The `Release` workflow (`.github/workflows/release.yml`) runs in the `release` environment
   (only `main` and `v*` tags may use it). It:
   - builds the device's card image and its signed system update natively on an arm64 runner
     (`just image`, below), with the public key from the repository variable `SURSUM_BUNDLE_KEY`
     compiled in and the secret `SURSUM_BUNDLE_SIGNING_KEY` (written to a file readable only by
     the runner user, deleted at the end of the step); without an SSH key (ADR 0026);
   - checks the update against the compiled-in key, so a secret that does not match the variable
     fails the release instead of producing updates every device refuses;
   - builds the desktop program for Windows (`sursum-<version>-windows-x86_64.exe`, ADR 0020) on
     a Windows runner with MSVC (one file, the WebView2 loader linked in; unsigned, see the
     operator guide on SmartScreen), and the same program as the Microsoft Store's MSIX package
     (ADR 0033; the workflow artifact `msix-store-<tag>`, see [Microsoft Store](#microsoft-store));
   - attaches `sursum-<version>.img.zst` (flash it), `sursum-system-<version>.sursum-system`
     (upload it in the remote), `sursum-<version>.packages.txt` and
     `sursum-<version>.spdx.json.zst` (what is in the image, for the sources offer in
     [sources.md](sources.md)) and the Windows program to a GitHub release with generated notes.

Pull requests that change `image/`, `deploy/`, the justfile or the system updater also build the
image (`.github/workflows/image.yml`), signed with a throwaway key made for that run, so a broken
layer shows up before a release.

## Microsoft Store

The Windows program reaches people through the Microsoft Store (ADR 0033): the Store signs the
package, so Defender and SmartScreen trust it, and updates it on every PC. Nobody has submitted
it yet; the first time needs the steps marked *once*.

### Once: the account and the name

1. Open a free individual developer account, starting at
   <https://storedeveloper.microsoft.com> (identity check with an ID and a selfie).
2. Partner Center → **Apps and games** → **New product** → **MSIX or PWA app**; reserve the name
   **Sursum** (if it is taken: "Sursum – pieśni na mszę").
3. **Product management → Product identity** shows `Package/Identity/Name`,
   `Package/Identity/Publisher` and `Package/Properties/PublisherDisplayName`. Put them, exactly
   (case matters), into `crates/sursum-desktop/msix/AppxManifest.xml` in place of the
   placeholders (`Sursum.Unreserved`, `CN=Sursum Unreserved`, `Sursum Unreserved`) in a pull
   request; the next tag builds a package the Store accepts. They are not secret. If a name
   other than **Sursum** was reserved, put it, exactly, into `<DisplayName>` and
   `uap:VisualElements/@DisplayName` too. Microsoft's identity page requires only the three
   values above, but a package named differently from its Store listing shows another name in
   Start than in the Store, and Partner Center may refuse it.
4. Before the first submission, install a CI build of the package on a real Windows 10 and 11 PC
   (below) and check that the remote connects and the library is in `%USERPROFILE%\Sursum`
   (ADR 0033, "Not verified here").

### Every release

1. Cut the release as above. The `Release` run builds `sursum.msix` from the tag; its version is
   the tag's plus one in the first number (`v0.4.0` → `1.4.0.0`, `scripts/msix-version.sh`),
   because the Store refuses a first number of 0.
2. Download the artifact `msix-store-<tag>` from the run (kept 90 days) and unzip it.
3. Partner Center → Sursum → **Start your submission** (or update the last one) and fill in, the
   first time, all of:
   - **Pricing and availability**: free; markets: all (or at least Poland); visible in the Store.
   - **Properties**: category *Productivity*; privacy policy URL
     `https://github.com/dpieczynski/sursum#signing-and-privacy` (required for every Win32 app,
     Store Policies 10.5.1); website `https://github.com/dpieczynski/sursum`; support contact
     `https://github.com/dpieczynski/sursum/issues`. Answer "No" to "accesses, collects or
     transmits personal information".
   - **Age ratings**: the IARC questionnaire; the program has no violence, no purchases, no
     sharing between users and no internet access (expected rating: everyone).
   - **Packages**: upload `sursum.msix`; device family: Desktop.
   - **Store listing** (Polish, the package's only language): the text below, at least one
     screenshot of the program on Windows (PNG, 1366 × 768 or larger; four are recommended), and
     the 300 × 300 logo `crates/sursum-desktop/msix/Assets/Square150x150Logo.scale-200.png`.
   - **Submission options → Restricted capabilities**: the `runFullTrust` justification below.
4. Submit. Certification usually takes a few working days; the Store then signs the package and
   updates installed copies by itself. Later releases only need a new package (step 2) and,
   if something changed, the listing's "Co nowego".

To install a CI build on a test PC without the Store (the `desktop-windows` job's artifact
`sursum-windows-<commit>` contains `msix/sursum.msix`): the package is unsigned, and Windows
installs an unsigned `.msix` only if its publisher carries Microsoft's special "unsigned" OID
(Windows 11, `Add-AppxPackage -AllowUnsigned`), which a Store package cannot carry. Developer
Mode alone does not help. Two ways instead:

- **From the unpacked files** (no certificate, no SDK; ⚠ not yet tried with this package):
  with Developer Mode on (Settings → For developers), in Windows PowerShell:

  ```powershell
  Copy-Item sursum.msix sursum.zip
  Expand-Archive sursum.zip sursum-test
  Add-AppxPackage -Register .\sursum-test\AppxManifest.xml
  ```

  Sursum is then in Start, running as a packaged program from that folder (keep the folder
  until it is removed again).
- **Signed with a throwaway certificate**, as `scripts/msix-smoke.ps1` does in CI: a
  self-signed code-signing certificate whose subject equals the manifest's `Publisher`, the
  package signed with the SDK's `signtool`, and the certificate imported into **Local
  Machine → Trusted People** (an elevated PowerShell), then `Add-AppxPackage sursum.msix`. The
  script itself also changes the user's environment; it is meant for throwaway CI runners, so
  follow its steps by hand rather than running it on your own PC.

Remove the test copy before installing from the Store:
`Get-AppxPackage Sursum.Unreserved | Remove-AppxPackage` (or the reserved name), and delete
the certificate from Trusted People if you used one.

### The listing (Polish)

**Nazwa:** Sursum

**Krótki opis:** Przygotuj w domu pieśni i zestawy na mszę dla urządzenia Sursum w kościele.

**Opis** (the first paragraph discloses the dependency, Store Policies 10.2.4):

> Wymaga składnika Microsoft Edge WebView2 Runtime, który jest częścią Windows 11 i większości
> instalacji Windows 10. Jeśli go brakuje, program powie, skąd go bezpłatnie pobrać.
>
> Sursum wyświetla teksty pieśni na ekranie w kościele: małe urządzenie obok projektora
> pokazuje slajdy, a obsługuje się je z tabletu. Ten program służy do przygotowania pieśni i
> zestawów na mszę w domu, bez internetu i bez urządzenia z kościoła.
>
> Piszesz pieśń zwykłym tekstem i od razu widzisz jej slajdy dokładnie tak, jak pojawią się na
> ekranie. Układasz zestaw na mszę dla wybranego kościoła. Na koniec zapisujesz wszystko w
> jednym pliku i wczytujesz go na urządzeniu w kościele; najpierw widać, co się zmieni.
>
> Program działa tylko na tym komputerze: niczego nie wysyła do internetu i nie zbiera danych.
> Pieśni leżą w folderze Sursum w folderze użytkownika i zostają tam także po odinstalowaniu
> programu.
>
> Sursum jest wolnym oprogramowaniem na licencji GNU GPL w wersji 3 lub późniejszej. Kod
> źródłowy: https://github.com/dpieczynski/sursum

**Funkcje:**
- Edytor pieśni z podglądem slajdów takim jak na ekranie w kościele
- Zestawy na mszę dla każdego kościoła parafii
- Jeden plik do przeniesienia pieśni i zestawów do kościoła i z powrotem
- Import pieśni z OpenSong
- Działa bez internetu; dane zostają na tym komputerze

**Słowa kluczowe** (at most seven): pieśni, kościół, msza, slajdy, projektor, teksty, OpenSong

**Dodatkowe warunki licencji** (in place of Microsoft's Standard Application License Terms,
which add restrictions the GPL forbids):

> Sursum jest wolnym oprogramowaniem: możesz je rozpowszechniać i zmieniać na warunkach
> Powszechnej Licencji Publicznej GNU (GNU General Public License) w wersji 3 albo, według
> uznania, dowolnej późniejszej (GPL-3.0-or-later). Program jest rozpowszechniany bez
> jakiejkolwiek gwarancji. Pełny tekst licencji: https://www.gnu.org/licenses/gpl-3.0.html.
> Kod źródłowy każdej wersji jest w repozytorium https://github.com/dpieczynski/sursum pod
> tagiem tej wersji (np. v0.4.0 dla pakietu 1.4.0.0). Licencje użytych bibliotek są w programie:
> Ustawienia → O programie.

**Uzasadnienie `runFullTrust`** (Submission options; in English for the certification team):

> Sursum is a classic Win32 desktop program written in Rust (tao/wry, WebView2), packaged with
> the Desktop Bridge; it is not a UWP app, so it runs as a full-trust (mediumIL) process. The
> process starts its own HTTP/WebSocket server on 127.0.0.1 (loopback only, never on the
> network) and shows its user interface in a WebView2 window loaded from that server. Songs
> are stored in a SQLite database in the user's profile (%USERPROFILE%\Sursum). It installs no
> services or drivers, does not elevate, does not start other programs except the default
> browser for external links, and does not access the internet. Source code (GPL-3.0-or-later):
> https://github.com/dpieczynski/sursum

## Building the image and the update

```sh
set -a; . ~/.config/sursum/bundle-key.pub; set +a
export SURSUM_BUNDLE_SIGNING_KEY=~/.config/sursum/bundle-signing.key
just wpe-debs   # once: the rebuilt WPE WebKit packages (ADR 0027), checked against image/wpewebkit.sha256
just image
```

This builds the server for the Pi with the public key compiled in, the card image
`target/image/work/image-sursum/sursum.img` and the update
`target/sursum-system-<version>.sursum-system`, and checks the update against the key, so a
secret that does not match the public key fails the build instead of producing an update every
device refuses. Details of the image: [image/README.md](../image/README.md).

## Updating a device

Never during a service. In the remote: Ustawienia → O programie → **Zainstaluj aktualizację**,
choose the `.sursum-system` file. Then:

1. The server checks the signature, copies the database (`system-update/before-<version>.db`,
   outside the rotating backups, removed after the update) and notes its schema, and asks the
   root unit to install.
2. The root unit writes the update to the other A/B slot with the running system's server and
   restarts into it once (tryboot). The remote shows the steps and reconnects by itself.
3. The new system is on trial: if the server answers `/healthz/trial` (its state works and the
   kiosk's screen page is connected) and the kiosk unit runs, for 30 s within three minutes, it
   becomes the default. Otherwise the device restarts and the firmware starts the old
   slot again.
4. Back in the old slot, before the old server starts, `sursum-system-check` puts the database
   copy back if the new server had already raised the schema (the old one could not open it);
   the migrated database is kept in `rolled-back/`, and the remote says that changes made during
   the trial are gone.

There is no USB stick path (ADR 0013, amendment of 2026-11-17) and no smaller "application only"
update any more (ADR 0022): an update is under 500 MB and takes a few minutes.

## Trying a server build on a device (developers)

```sh
just try admin@sursum.local
```

builds the server for the Pi, copies it to `/run` on the device (RAM) and points `sursum.service`
at it with a runtime drop-in. The remote shows "Działa wersja testowa …". Any reboot brings back
the system's own server. A build that raises the database schema leaves a database the system's
server refuses after that reboot: put back a copy from before the try (`backups/`) or install a
system update with the new server. Never leave a test build running before a service.

## Keys

`sursum-server system keygen <file>` makes a key pair: the secret goes to the file (mode 0600),
the public key is printed. The secret lives only in the `release` environment's CI secret
`SURSUM_BUNDLE_SIGNING_KEY` and in the maintainer's `~/.config/sursum/`; it never goes into the
repository. The public key is the repository variable `SURSUM_BUNDLE_KEY`. (The names come from
the application bundles this key first signed, ADR 0013; the key stayed when they were removed.)
Devices trust the key their running server was built with, so changing keys needs one update
signed with the old key that carries a server with the new public key.

Locally, `~/.config/sursum/bundle-key.pub` holds the line `SURSUM_BUNDLE_KEY=<hex>`: load it
with `set -a; . ~/.config/sursum/bundle-key.pub; set +a` rather than exporting the file's
contents.

A locally built image carries the administrator's SSH public key (login `admin`, key only):
`SURSUM_SSH_PUBKEY` (default `~/.ssh/id_ed25519.pub`; `none` for no key). Release images carry
none (ADR 0026). The key lands in `/home` on the persistent partition, so system updates keep it;
on a device flashed from a release image, add it to `/home/admin/.ssh/authorized_keys` on the
card's `persistent` partition (owner `admin`, mode 0600) from a Linux computer.
