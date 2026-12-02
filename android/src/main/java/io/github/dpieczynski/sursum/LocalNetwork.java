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

    /** The app's page in the system settings, where its permissions can be changed. */
    static Intent settings(Activity activity) {
        return new Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS,
                Uri.fromParts("package", activity.getPackageName(), null));
    }
}
