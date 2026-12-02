// SPDX-License-Identifier: GPL-3.0-or-later
package io.github.dpieczynski.sursum;

import android.Manifest;
import android.app.Activity;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.net.Uri;
import android.os.Build;
import android.provider.Settings;

/**
 * Android 17's local network permission (ADR 0029). An app that targets API 37 reaches nothing
 * on the local network without {@code ACCESS_LOCAL_NETWORK}, a runtime permission in the
 * "nearby devices" group: not the device's remote in the WebView (WebView traffic inherits the
 * app's permission), not DNS-SD discovery through NsdManager, not the identity checks of
 * {@link PairingMove}. Everything the launcher does is local network traffic, so it asks before
 * anything else and does nothing until it is allowed. Older Androids have no such permission:
 * there the INTERNET permission covers the local network
 * (developer.android.com/privacy-and-security/local-network-permission).
 */
final class LocalNetwork {
    /** The request code of {@link #ask}, for onRequestPermissionsResult. */
    static final int REQUEST = 2;
    /** The first Android with the permission (Android 17). */
    private static final int SINCE = 37;

    private LocalNetwork() {}

    /** Whether the app may reach the device: always below Android 17. */
    static boolean allowed(Activity activity) {
        return Build.VERSION.SDK_INT < SINCE
                || activity.checkSelfPermission(Manifest.permission.ACCESS_LOCAL_NETWORK)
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

    /** The app's page in the system settings, where its permissions can be changed. */
    static Intent settings(Activity activity) {
        return new Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS,
                Uri.fromParts("package", activity.getPackageName(), null));
    }
}
