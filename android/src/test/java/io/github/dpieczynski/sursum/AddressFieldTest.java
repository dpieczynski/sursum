// SPDX-License-Identifier: GPL-3.0-or-later
package io.github.dpieczynski.sursum;

import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertTrue;

import org.junit.Test;

/** The find screen fills its address field only where the operator has not typed. */
public final class AddressFieldTest {
    @Test
    public void aBlankFieldIsFilled() {
        assertTrue(AddressField.mayFill("", null));
        assertTrue(AddressField.mayFill("  ", "192.168.1.20"));
    }

    @Test
    public void whatTheAppPutThereIsReplaced() {
        assertTrue(AddressField.mayFill("192.168.1.20", "192.168.1.20"));
    }

    /** Typed and not sent: a retry of the remembered address must not overwrite it. */
    @Test
    public void whatTheOperatorTypedStays() {
        assertFalse(AddressField.mayFill("192.168.1.2", "192.168.1.20"));
        assertFalse(AddressField.mayFill("192.168.1.21", null));
    }
}
