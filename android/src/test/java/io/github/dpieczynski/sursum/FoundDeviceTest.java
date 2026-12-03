// SPDX-License-Identifier: GPL-3.0-or-later
package io.github.dpieczynski.sursum;

import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertTrue;

import org.junit.Test;

/** When the find screen connects to a device that discovery or the system's picker reported. */
public final class FoundDeviceTest {
    private static final String IP = "192.168.1.20:80";
    private static final String NAME = "sursum.local";

    private static boolean found(boolean typing, boolean checking, boolean loading,
            String address, boolean picked) {
        return FoundDevice.connects(true, typing, checking, loading, false, address, null, NAME,
                IP, picked);
    }

    private static boolean foundWhileProbing(String address, boolean picked) {
        return FoundDevice.connects(true, false, false, true, true, address, null, NAME, IP,
                picked);
    }

    @Test
    public void aDeviceFoundOnAnIdleFindScreenIsConnected() {
        assertTrue(found(false, false, false, null, false));
    }

    @Test
    public void discoveryDoesNotInterruptTheOperatorTyping() {
        assertFalse(found(true, false, false, null, false));
    }

    @Test
    public void discoveryDoesNotRestartALoadOfTheSameDevice() {
        assertFalse(found(false, false, true, IP, false));
        assertFalse("by name", found(false, false, true, NAME, false));
        assertFalse("its fallback", FoundDevice.connects(true, false, false, true, false, NAME,
                IP, null, IP, false));
        assertFalse("while probing it", foundWhileProbing(IP, false));
        assertTrue("another device", found(false, false, true, "192.168.1.21:80", false));
    }

    @Test
    public void discoveryWaitsForAPairingCheck() {
        assertFalse(found(false, true, false, null, false));
    }

    /** The operator's choice in the picker wins over typing, a check and another device. */
    @Test
    public void aPickedDeviceIsConnectedAtOnce() {
        assertTrue("with the address field focused", found(true, false, false, null, true));
        assertTrue("during a pairing check", found(false, true, false, null, true));
        assertTrue("while another device loads", found(false, false, true, "192.168.1.21:80",
                true));
    }

    /**
     * On Android 17 the pick may be what makes the address being probed reachable: probing it
     * again succeeds at once. A remote already loading from it was reachable: it goes on.
     */
    @Test
    public void aPickRestartsAProbeOfTheSameDeviceButNotItsLoad() {
        assertTrue(foundWhileProbing(IP, true));
        assertFalse(found(false, false, true, IP, true));
    }

    @Test
    public void nothingConnectsOnceTheRemoteIsShown() {
        assertFalse(FoundDevice.connects(false, false, false, false, false, null, null, NAME, IP,
                false));
        assertFalse(FoundDevice.connects(false, false, false, false, false, null, null, NAME, IP,
                true));
    }
}
