# SPDX-License-Identifier: GPL-3.0-or-later
# Developer commands. Run `just` to list them.

export SURSUM_BUILD_ID := `git describe --always --dirty 2>/dev/null || echo dev`

# Chromium end-to-end tests at a time (`just e2e`).
e2e_threads := env("SURSUM_E2E_THREADS", "3")

# List recipes.
default:
    @just --list

# Build the remote (WebAssembly) with Trunk.
build-web:
    cd apps/remote && trunk build --release

# Build the release server with the remote embedded, and the screen (ADR 0032).
build: build-web
    cargo build --release -p sursum-server -p sursum-screen

# Build the desktop program `sursum` (ADR 0020) for this computer (Linux needs the GTK 4 and
# WebKitGTK 6.0 development packages; Windows builds it with MSVC, see the CI).
desktop: build-web
    cargo build --release -p sursum-desktop

# The desktop program for Windows as one file (ADR 0020): MSVC links the WebView2 loader in, so
# it is built on Windows (CI and releases). The remote and the program share the build id above.
desktop-windows: build-web
    cargo build --release -p sursum-desktop --target x86_64-pc-windows-msvc

# After `desktop-windows`, on Windows with the Windows SDK; unsigned (the Store signs it).
# `just msix --release` refuses a build that is not exactly a `vX.Y.Z` tag.
# The desktop program as an MSIX package for the Microsoft Store (ADR 0033): target/msix/sursum.msix.
msix *flags:
    pwsh -NoProfile -File scripts/msix.ps1 -Exe target/x86_64-pc-windows-msvc/release/sursum.exe \
        -Version "$(scripts/msix-version.sh {{flags}} "$SURSUM_BUILD_ID")" -Out target/msix/sursum.msix

# Commit the result; needs ImageMagick with librsvg.
# Render the MSIX package's logos from the program's icon.
msix-assets:
    scripts/msix-assets.sh

# The server's tests on Windows, where the desktop program runs it (after `desktop-windows`,
# which builds the embedded apps). Catches what only Windows does, e.g. with directories.
test-windows:
    cargo test -p sursum-core -p sursum-formats -p sursum-server --target x86_64-pc-windows-msvc

# Install the desktop program for this Linux user: the binary in ~/.local/bin, the menu entry and
# its icon (GTK finds the window's icon by the application id).
desktop-install: desktop
    install -Dm755 target/release/sursum ~/.local/bin/sursum
    install -Dm644 crates/sursum-desktop/assets/io.github.dpieczynski.Sursum.desktop ~/.local/share/applications/io.github.dpieczynski.Sursum.desktop
    install -Dm644 crates/sursum-desktop/assets/sursum.svg ~/.local/share/icons/hicolor/scalable/apps/io.github.dpieczynski.Sursum.svg

# Start the desktop program with an empty data folder until the remote in its window connects
# (needs a display; CI runs it under `dbus-run-session -- xvfb-run -a`).
desktop-smoke: desktop
    scripts/desktop-smoke.sh target/release/sursum

# Run the server, the remote with auto-reload (server :8080, remote :8081) and the screen
# offscreen: it writes what it shows to target/screen/frame.png (a laptop's display belongs to
# its desktop; the screen draws on KMS/DRM only on the device, ADR 0032).
dev:
    #!/usr/bin/env bash
    set -euo pipefail
    trap 'kill 0' EXIT
    cargo build -p sursum-server -p sursum-screen
    target/debug/sursum-server --data-dir sursum-data --listen 127.0.0.1:8080 --open-without-pin \
        --allow-origin http://127.0.0.1:8081 --allow-origin http://localhost:8081 &
    target/debug/sursum-screen --server 127.0.0.1:8080 --offscreen target/screen &
    (cd apps/remote && trunk serve) &
    wait

# Unit and integration tests (native).
test:
    cargo test --workspace
    cargo test -p sursum-slide -p sursum-client -p sursum-remote

# Build the image with browsers and WebDriver servers for the end-to-end tests: Chromium and
# WebKitGTK on trixie (the remote's engines; the screen is native, ADR 0032).
browsers-image:
    podman build -t localhost/sursum-browsers -f e2e/browsers.Containerfile e2e

# Start chromedriver (:9515) and WebKitGTK's WebDriver (:9517) in the background, on localhost
# only.
# `--init` reaps finished browser processes; without it they pile up as zombies until new
# sessions fail ("Timed out receiving message from renderer").
browsers:
    podman run -d --rm --init --replace --name sursum-chromedriver --network host localhost/sursum-browsers chromedriver --port=9515
    podman run -d --rm --init --replace --name sursum-webkitgtkdriver --network host localhost/sursum-browsers webkitgtk-webdriver 9517

# Stop the WebDriver containers.
browsers-stop:
    -podman stop sursum-chromedriver sursum-webkitgtkdriver

# Browser tests of the shared drawing crate: late work after unmounting (needs `just browsers`).
# Font sizes come from the server (ADR 0031); `just e2e` checks them in every engine.
test-wasm:
    CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUNNER=wasm-bindgen-test-runner CHROMEDRIVER_REMOTE=http://127.0.0.1:9515 \
        cargo test -p sursum-slide --target wasm32-unknown-unknown --test unmount

# End-to-end tests: everything with the remote on Chromium, then the remote suites on WebKitGTK
# (ADR 0021: the Linux window is WebKit). The screen is the real `sursum-screen`, offscreen
# (ADR 0032); its drawing is checked by its own pixel tests in `just test`.
# The Chromium pass runs `SURSUM_E2E_THREADS` tests at a time (default 3, for the CI runner's 4
# cores: each test drives a server, a screen and one or two browsers); chromedriver takes many
# sessions and each test has its own server, screen and data. The WebKitGTK pass stays serial (its
# driver allows one session and loses clicks under load; `click_until_shown`).
e2e: build-web
    cargo build -p sursum-server --features e2e-hooks
    cargo build -p sursum-screen
    SURSUM_E2E_BROWSER=chromium cargo test -p sursum-e2e -- --ignored --test-threads={{e2e_threads}}
    SURSUM_E2E_BROWSER=chromium SURSUM_E2E_REMOTE_BROWSER=webkitgtk cargo test -p sursum-e2e \
        --test remote --test remote_live --test remote_sets --test remote_library --test remote_files \
        -- --ignored --test-threads=1

# Screenshots of the screen and the remote, for a quick visual check.
screenshots dir="screenshots": build-web
    cargo build -p sursum-server -p sursum-screen
    cargo run -p sursum-e2e --example screenshots -- {{dir}}

# Screenshots of the remote on a phone and on Android and 4:3 tablets upright and lying, every tab.
remote-sizes dir="remote-sizes": build-web
    cargo build -p sursum-server -p sursum-screen
    cargo run -p sursum-e2e --example remote_sizes -- {{dir}}

# Regenerate the third-party license notices served at /licenses (commit the result).
licenses:
    cargo about generate --fail -m crates/sursum-desktop/Cargo.toml -o crates/sursum-server/assets/licenses-server.html about.hbs
    cargo about generate --fail -m apps/remote/Cargo.toml -o crates/sursum-server/assets/licenses-web.html about.hbs
    cargo about generate --fail -m crates/sursum-screen/Cargo.toml -o crates/sursum-server/assets/licenses-screen.html about.hbs
    sed -i 's/\r$//' crates/sursum-server/assets/licenses-*.html

# Fail if the committed license notices are out of date.
licenses-check: licenses
    git diff --exit-code -- crates/sursum-server/assets

# Formatting, lints (native and wasm32), SPDX headers and dependency policy.
lint:
    cargo fmt --all --check
    leptosfmt --check crates/sursum-slide apps
    cargo clippy --workspace --all-targets -- -D warnings
    cargo clippy -p sursum-slide -p sursum-client -p sursum-remote --target wasm32-unknown-unknown -- -D warnings
    cargo-zigbuild clippy -p sursum-desktop --target x86_64-pc-windows-gnu --all-targets -- -D warnings
    scripts/check-spdx.sh
    scripts/msix-version-test.sh
    cargo deny check

# Cross-compile the server and the screen for the Raspberry Pi (needs zig and cargo-zigbuild).
cross-pi: build-web
    cargo zigbuild --release -p sursum-server -p sursum-screen --target aarch64-unknown-linux-gnu.2.36

# ZIP of the public-domain hymn library (library/public-domain) for Ustawienia → Import z OpenSong.
library-zip:
    rm -f target/biblioteka-domena-publiczna.zip
    mkdir -p target
    cd library/public-domain && zip -qr -X ../../target/biblioteka-domena-publiczna.zip Songs
    @echo "target/biblioteka-domena-publiczna.zip"

# The update key must be there before the Pi build: its public half is compiled into the server
# (a device accepts only updates signed with it), the secret signs the system update.
update-keys:
    @test -n "${SURSUM_BUNDLE_KEY:-}" || { echo "set SURSUM_BUNDLE_KEY (public update key, see docs/releasing.md)" >&2; exit 1; }
    @test -f "${SURSUM_BUNDLE_SIGNING_KEY:-}" || { echo "set SURSUM_BUNDLE_SIGNING_KEY (path of the secret key file)" >&2; exit 1; }

# Device image for a Raspberry Pi 5 (ADR 0013, image/) with this checkout's server and screen
# (ADR 0032) in its read-only system (ADR 0022); `just image y` makes a diagnostic image (boot
# messages instead of black).
# Also writes the matching system update target/sursum-system-<version>.sursum-system,
# the only way devices are updated. The version is `git describe`. Needs the update keys (see
# update-keys) and the administrator's SSH public key (SURSUM_SSH_PUBKEY: a file, default
# ~/.ssh/id_ed25519.pub, or the key itself as in CI; never kept in the repository). Builds with
# the pinned rpi-image-gen in a privileged podman container (SURSUM_PODMAN="sudo podman" where
# rootless podman cannot, as in CI); natively on arm64, on x86_64 through QEMU (slow).
image diagnostic="n": update-keys cross-pi
    #!/usr/bin/env bash
    set -euo pipefail
    # The administrator's key goes to /home on the persistent partition (kept by system
    # updates); `none` builds an image nobody can log in to (public releases, ADR 0026).
    key="${SURSUM_SSH_PUBKEY:-$HOME/.ssh/id_ed25519.pub}"
    mkdir -p target/image/work
    case "$key" in
        none) : > target/image/admin.pub ;;
        ssh-*) printf '%s\n' "$key" > target/image/admin.pub ;;
        *) test -f "$key" || { echo "no SSH public key at $key (set SURSUM_SSH_PUBKEY, or none)" >&2; exit 1; }
           cp "$key" target/image/admin.pub ;;
    esac
    system_version="$(git describe --always --dirty)"
    podman="${SURSUM_PODMAN:-podman}"
    # The build host runs natively (rpi-image-gen emulates only the arm64 root file system), so
    # pin it to this machine's architecture: an arm64 base image pulled earlier must not win.
    $podman build -q -t localhost/sursum-image-builder --platform "linux/$($podman info --format '{{{{.Host.Arch}}')" \
        --build-arg RIG_COMMIT="$(cut -d' ' -f2 image/rpi-image-gen.ref)" -f image/build.Containerfile image
    $podman run --rm --privileged -v "$PWD:/src" localhost/sursum-image-builder \
        /opt/rpi-image-gen/rpi-image-gen build -S /src/image -c sursum.yaml -B /src/target/image/work -- \
        IGconf_sursum_server=/src/target/aarch64-unknown-linux-gnu/release/sursum-server \
        IGconf_sursum_screen=/src/target/aarch64-unknown-linux-gnu/release/sursum-screen \
        IGconf_ssh_pubkey_user1=/src/target/image/admin.pub \
        IGconf_sursum_diagnostic_boot={{diagnostic}} \
        IGconf_sursum_system_version="$system_version"
    out=target/image/work/image-sursum
    cargo run -q -p sursum-server -- system create --key "$SURSUM_BUNDLE_SIGNING_KEY" \
        --version "$system_version" --boot "$out/boot.vfat" --system "$out/system.erofs" \
        "target/sursum-system-$system_version.sursum-system"
    cargo run -q -p sursum-server -- system verify "target/sursum-system-$system_version.sursum-system"
    ls -lh "$out/sursum.img" "target/sursum-system-$system_version.sursum-system"

# Run this checkout's server on a device until it restarts (developers only, never before a
# service; ADR 0022): copies the Pi build to /run (RAM) and points sursum.service at it with a
# runtime drop-in. Any reboot brings back the system's own server. Careful: a build that raises
# the database schema leaves a database the system's server refuses after that reboot; put back
# a copy from before the try (backups/) or install a system update with the new server.
try host: cross-pi
    #!/usr/bin/env bash
    set -euo pipefail
    scp target/aarch64-unknown-linux-gnu/release/sursum-server {{host}}:/tmp/sursum-server-try
    ssh {{host}} 'set -eu
        sudo install -D -m 0755 /tmp/sursum-server-try /run/sursum-try/sursum-server
        rm /tmp/sursum-server-try
        sudo mkdir -p /run/systemd/system/sursum.service.d
        printf "[Service]\nExecStart=\nExecStart=/run/sursum-try/sursum-server --data-dir /var/lib/sursum --listen 0.0.0.0:80\n" \
            | sudo tee /run/systemd/system/sursum.service.d/try.conf >/dev/null
        sudo systemctl daemon-reload
        sudo systemctl restart sursum'
    echo "{{host}} runs this checkout's server ($SURSUM_BUILD_ID) until it restarts"

# Debug APK of the Android launcher for tablets (android/, spike): built in a container with a
# JDK, the Android SDK and Gradle (android/build.Containerfile), so nothing Android is installed
# here. Gradle's cache and the debug signing key live in ~/.cache/sursum-android, outside the
# checkout, so `cargo clean` does not change the key (a tablet refuses an update signed with
# another one). Also runs Android lint and the JVM unit tests (android/src/test). Writes
# target/android/sursum-debug.apk.
android:
    #!/usr/bin/env bash
    set -euo pipefail
    podman build -q -t localhost/sursum-android-builder -f android/build.Containerfile android >/dev/null
    home="${XDG_CACHE_HOME:-$HOME/.cache}/sursum-android"
    mkdir -p "$home" target/android
    podman run --rm --userns=keep-id --security-opt label=disable -v "$PWD:/src" -v "$home:/home/builder" \
        -e HOME=/home/builder -e GRADLE_USER_HOME=/home/builder/gradle \
        -e ANDROID_USER_HOME=/home/builder/.android localhost/sursum-android-builder \
        gradle --no-daemon --quiet --project-cache-dir /src/target/android/gradle assembleDebug lintDebug \
        testDebugUnitTest
    cp target/android/build/outputs/apk/debug/*-debug.apk target/android/sursum-debug.apk
    ls -lh target/android/sursum-debug.apk

# Install the debug APK on a tablet connected over USB or `adb connect` (keeps its data and the
# pairing cookie).
android-install: android
    adb install -r target/android/sursum-debug.apk

# Create the Android release key (PKCS#12, alias `sursum`, valid 100 years) at `path`, asking
# for its password. Do it once: Google Play signs the app with this key (Play App Signing) and
# it is registered for developer verification; losing it means no updates for any tablet. Keep an
# offline copy of the file and its password; never put either in the repository. Prints the
# SHA-256 fingerprint to register.
android-key path:
    #!/usr/bin/env bash
    set -euo pipefail
    key="$(realpath -m "{{path}}")"
    test ! -e "$key" || { echo "$key exists; it is not overwritten" >&2; exit 1; }
    read -rsp "Password for the new key (at least 6 characters): " password; echo
    read -rsp "The same password again: " again; echo
    test "$password" = "$again" || { echo "the passwords differ" >&2; exit 1; }
    mkdir -p "$(dirname "$key")"
    podman build -q -t localhost/sursum-android-builder -f android/build.Containerfile android >/dev/null
    SURSUM_ANDROID_KEYSTORE_PASSWORD="$password" podman run --rm --userns=keep-id \
        --security-opt label=disable -v "$(dirname "$key"):/keys" -e SURSUM_ANDROID_KEYSTORE_PASSWORD \
        localhost/sursum-android-builder keytool -genkeypair -keystore "/keys/$(basename "$key")" \
        -storetype PKCS12 -alias sursum -keyalg RSA -keysize 4096 -validity 36500 -dname "CN=sursum" \
        -storepass:env SURSUM_ANDROID_KEYSTORE_PASSWORD -keypass:env SURSUM_ANDROID_KEYSTORE_PASSWORD
    chmod 600 "$key"
    echo "Created $key. Back it up offline now, with its password."
    SURSUM_ANDROID_KEYSTORE_PASSWORD="$password" just android-fingerprint "$key"

# Print the SHA-256 certificate fingerprint of the release key at `path`, the value Google's
# console asks for (uses SURSUM_ANDROID_KEYSTORE_PASSWORD, or asks for the password).
android-fingerprint path:
    #!/usr/bin/env bash
    set -euo pipefail
    key="$(realpath "{{path}}")"
    if [ -z "${SURSUM_ANDROID_KEYSTORE_PASSWORD:-}" ]; then
        read -rsp "Password of $key: " SURSUM_ANDROID_KEYSTORE_PASSWORD; echo
        export SURSUM_ANDROID_KEYSTORE_PASSWORD
    fi
    podman run --rm --userns=keep-id --security-opt label=disable -v "$key:/keys/release.p12:ro" \
        -e SURSUM_ANDROID_KEYSTORE_PASSWORD localhost/sursum-android-builder keytool -list -v \
        -keystore /keys/release.p12 -storetype PKCS12 -alias sursum \
        -storepass:env SURSUM_ANDROID_KEYSTORE_PASSWORD | grep "SHA256:"

# Release builds signed with the release key, for parish tablets: target/android/sursum.apk
# (the Pi's page, GitHub releases, adb) and target/android/sursum.aab (the App Bundle uploaded
# to Google Play). Needs SURSUM_ANDROID_KEYSTORE (path of the key from
# `just android-key`) and SURSUM_ANDROID_KEYSTORE_PASSWORD. Prints the signer's fingerprint,
# which must be the registered one.
android-release:
    #!/usr/bin/env bash
    set -euo pipefail
    test -f "${SURSUM_ANDROID_KEYSTORE:-}" || { echo "set SURSUM_ANDROID_KEYSTORE (path of the release key)" >&2; exit 1; }
    test -n "${SURSUM_ANDROID_KEYSTORE_PASSWORD:-}" || { echo "set SURSUM_ANDROID_KEYSTORE_PASSWORD" >&2; exit 1; }
    podman build -q -t localhost/sursum-android-builder -f android/build.Containerfile android >/dev/null
    home="${XDG_CACHE_HOME:-$HOME/.cache}/sursum-android"
    mkdir -p "$home" target/android
    podman run --rm --userns=keep-id --security-opt label=disable -v "$PWD:/src" -v "$home:/home/builder" \
        -v "$(realpath "$SURSUM_ANDROID_KEYSTORE"):/keys/release.p12:ro" \
        -e HOME=/home/builder -e GRADLE_USER_HOME=/home/builder/gradle \
        -e ANDROID_USER_HOME=/home/builder/.android -e SURSUM_ANDROID_KEYSTORE=/keys/release.p12 \
        -e SURSUM_ANDROID_KEYSTORE_PASSWORD localhost/sursum-android-builder \
        gradle --no-daemon --quiet --project-cache-dir /src/target/android/gradle assembleRelease \
        bundleRelease
    cp target/android/build/outputs/apk/release/*-release.apk target/android/sursum.apk
    cp target/android/build/outputs/bundle/release/*-release.aab target/android/sursum.aab
    podman run --rm --security-opt label=disable -v "$PWD/target/android:/apk:ro" localhost/sursum-android-builder \
        /opt/android-sdk/build-tools/36.0.0/apksigner verify --print-certs /apk/sursum.apk | grep "SHA-256"
    ls -lh target/android/sursum.apk target/android/sursum.aab
