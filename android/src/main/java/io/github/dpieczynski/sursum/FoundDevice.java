// SPDX-License-Identifier: GPL-3.0-or-later
package io.github.dpieczynski.sursum;

/**
 * Whether the find screen connects to a device discovery just reported. Plain Java, so the
 * rules are tested on the JVM; {@link MainActivity#onFound} supplies the screen's state.
 */
final class FoundDevice {
    private FoundDevice() {}

    /**
     * Discovery reports devices on its own all the time, and those must not interrupt the
     * operator typing an address, a pairing check, or a connection already under way to the
     * same device. A device the operator chose in the system's picker is an explicit choice and
     * is connected to at once, with one exception: the WebView already loading that very device
     * (its address was reachable). On Android 17 a pick can make an address reachable while the
     * app is still trying it on its own ({@code probing}); trying again then succeeds at once.
     * Nothing connects once the remote is shown.
     *
     * @param searching the find screen is shown
     * @param typing the address field has the focus
     * @param checking a pairing move is being checked ({@link PairingMove})
     * @param loading connecting to {@code address}: probing it or loading the remote from it
     * @param probing the app is trying {@code address} on its own before the WebView loads it
     * @param address the address being connected to, or null
     * @param fallback the IP tried if loading {@code address} by name fails, or null
     * @param byName the found device's mDNS name, or null
     * @param byAddress the found device's IP address
     * @param picked the operator chose it in the system's picker
     */
    static boolean connects(boolean searching, boolean typing, boolean checking, boolean loading,
            boolean probing, String address, String fallback, String byName, String byAddress,
            boolean picked) {
        if (!searching) {
            return false;
        }
        boolean sameAsLoading = loading && (byAddress.equals(address)
                || byAddress.equals(fallback) || (byName != null && byName.equals(address)));
        if (picked) {
            return !sameAsLoading || probing;
        }
        return !typing && !checking && !sameAsLoading;
    }
}
