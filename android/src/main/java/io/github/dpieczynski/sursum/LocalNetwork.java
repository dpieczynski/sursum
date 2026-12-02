// SPDX-License-Identifier: GPL-3.0-or-later
package io.github.dpieczynski.sursum;

import android.Manifest;
import android.app.Activity;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.net.Uri;
import android.os.Build;
import android.provider.Settings;
import java.io.IOException;
import java.net.InetSocketAddress;
import java.net.Socket;
import java.net.URL;

/**
 * Android 17's local network permission (ADR 0029). An app that targets API 37 reaches nothing
 * on the local network without {@code ACCESS_LOCAL_NETWORK}, a runtime permission in the
 * "nearby devices" group, unless the operator chose the device in the system's picker
 * ({@link DeviceFinder#pick}): that choice alone lets the app, its WebView included, talk to that
 * one device. So the launcher asks for the permission only when it is needed: for an address
 * typed by hand, which the picker cannot vouch for (a network that blocks multicast, so the
 * picker finds nothing). Older Androids have no such permission: there the INTERNET permission
 * covers the local network (developer.android.com/privacy-and-security/local-network-permission).
 */
final class LocalNetwork {
    /** The request code of {@link #ask}, for onRequestPermissionsResult. */
    static final int REQUEST = 2;
    /** The first Android with the permission (Android 17). */
    private static final int SINCE = 37;
    /** A blocked address does not refuse, it stays silent: give up after this. */
    private static final int REACH_TIMEOUT_MS = 3_000;

    private LocalNetwork() {}

    /** Whether the app may reach the device: always below Android 17. */
    static boolean allowed(Context context) {
        return Build.VERSION.SDK_INT < SINCE
                || context.checkSelfPermission(Manifest.permission.ACCESS_LOCAL_NETWORK)
                        == PackageManager.PERMISSION_GRANTED;
    }

    /**
     * Shows the system's question; the answer arrives in onRequestPermissionsResult. Never
     * called below Android 17, where {@link #allowed} is always true.
     */
    static void ask(Activity activity) {
        if (Build.VERSION.SDK_INT >= SINCE) {
            activity.requestPermissions(
                    new String[] {Manifest.permission.ACCESS_LOCAL_NETWORK}, REQUEST);
        }
    }

    /**
     * After a refusal: whether asking again still shows the system's question. After the second
     * refusal Android answers "no" by itself, and only the app's settings can allow it.
     */
    static boolean mayAskAgain(Activity activity) {
        return Build.VERSION.SDK_INT >= SINCE && activity.shouldShowRequestPermissionRationale(
                Manifest.permission.ACCESS_LOCAL_NETWORK);
    }

    /**
     * Whether the permission was refused for good: Android no longer shows its question, only
     * the app's settings can allow it. Android's own answer ({@link #mayAskAgain}) is "no" also
     * on a fresh install, after an interrupted question and after a grant was revoked, so it
     * counts only together with a refusal the app actually received (and forgets when allowed).
     */
    static boolean refusedForGood(boolean refusedBefore, boolean mayAskAgain) {
        return refusedBefore && !mayAskAgain;
    }

    /**
     * Whether a TCP connection to the device at this address ("host[:port]") succeeds, on the
     * app's own socket. Blocks, so off the main thread. A blocked address times out.
     */
    static boolean reaches(String address) {
        try {
            URL url = new URL(DeviceAddress.remoteUrl(address));
            String host = url.getHost().replace("[", "").replace("]", "");
            int port = url.getPort() == -1 ? url.getDefaultPort() : url.getPort();
            try (Socket socket = new Socket()) {
                socket.connect(new InetSocketAddress(host, port), REACH_TIMEOUT_MS);
                return true;
            }
        } catch (IOException | IllegalArgumentException unreachable) {
            return false;
        }
    }

    /** The app's page in the system settings, where its permissions can be changed. */
    static Intent settings(Activity activity) {
        return new Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS,
                Uri.fromParts("package", activity.getPackageName(), null));
    }
}
