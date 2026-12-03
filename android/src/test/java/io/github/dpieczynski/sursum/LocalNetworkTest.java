// SPDX-License-Identifier: GPL-3.0-or-later
package io.github.dpieczynski.sursum;

import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertTrue;

import org.junit.Test;

/**
 * When the find screen offers the app's settings instead of Android's question: only after a
 * refusal the app received, once Android no longer asks.
 */
public final class LocalNetworkTest {
    @Test
    public void aFreshInstallAsks() {
        assertFalse(LocalNetwork.refusedForGood(false, false));
    }

    @Test
    public void afterTheFirstRefusalAndroidStillAsks() {
        assertFalse(LocalNetwork.refusedForGood(true, true));
    }

    @Test
    public void afterTheFinalRefusalOnlyTheSettingsHelp() {
        assertTrue(LocalNetwork.refusedForGood(true, false));
    }

    /** No answer, or a grant revoked later (by hand or for an unused app): ask again. */
    @Test
    public void anInterruptedQuestionOrARevokedGrantIsNoRefusal() {
        assertFalse(LocalNetwork.refusedForGood(false, false));
    }
}
