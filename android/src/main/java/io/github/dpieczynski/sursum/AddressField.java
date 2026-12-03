// SPDX-License-Identifier: GPL-3.0-or-later
package io.github.dpieczynski.sursum;

/**
 * Who owns the find screen's address field. The app fills it with the address it connects to
 * (the remembered device, a retry, a device found by discovery), but an address the operator
 * typed is theirs until they send it with Połącz, also after the keyboard is closed: a retry
 * every few seconds must not replace it.
 */
final class AddressField {
    private AddressField() {}

    /**
     * Whether the app may put an address into the field: when it is blank, or still shows what
     * the app (or a sent Połącz) last put there.
     *
     * @param shown the field's text now
     * @param lastFilled what the app last put there or the operator last sent, or null
     */
    static boolean mayFill(String shown, String lastFilled) {
        return shown.trim().isEmpty() || shown.equals(lastFilled);
    }
}
