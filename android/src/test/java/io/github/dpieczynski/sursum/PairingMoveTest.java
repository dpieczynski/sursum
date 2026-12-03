// SPDX-License-Identifier: GPL-3.0-or-later
package io.github.dpieczynski.sursum;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertNotEquals;
import static org.junit.Assert.assertTrue;

import java.nio.charset.StandardCharsets;
import java.util.Arrays;
import org.junit.Test;

/**
 * The launcher's side of the pairing proof (ADR 0028), pinned to the values the server's tests
 * pin in {@code crates/sursum-server/src/identity.rs} ({@code hmac_matches_rfc_4231},
 * {@code keys_and_proofs_are_pinned}) and {@code docs/protocol.md}. If either side changes the
 * format, one of the two test suites fails.
 */
public final class PairingMoveTest {
    private static final String TOKEN_HASH =
            "6fe728b3f33f84b6bb0f253a8967fdd1253b1d330f954a6a7672f3ec8fa9cc9e";
    private static final String SERVER = "server-1";
    private static final String ADDRESS = "192.168.1.20:80";
    private static final String NONCE = "00112233445566778899aabbccddeeff";
    private static final String PROOF =
            "41b3ff232498bf28c6322eb82cbe888c1e35be462fc404e866c1b18817aeeec8";

    @Test
    public void hmacMatchesRfc4231() {
        byte[] twenty = new byte[20];
        Arrays.fill(twenty, (byte) 0x0b);
        assertEquals("b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7",
                PairingMove.hmacHex(twenty, "Hi There"));
        assertEquals("5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843",
                PairingMove.hmacHex("Jefe".getBytes(StandardCharsets.US_ASCII),
                        "what do ya want for nothing?"));
        byte[] longKey = new byte[131];
        Arrays.fill(longKey, (byte) 0xaa);
        assertEquals("60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54",
                PairingMove.hmacHex(longKey,
                        "Test Using Larger Than Block-Size Key - Hash Key First"));
    }

    @Test
    public void keysAndProofsArePinned() {
        assertEquals(TOKEN_HASH, PairingMove.tokenHash("tablet-token"));
        assertEquals("7c7f22942f78fe11c0f517024c9ee6a573bc5d0f32a06b4c5d5eb4aa74275918",
                PairingMove.pairingKey(TOKEN_HASH));
        assertEquals(PROOF, PairingMove.proof(TOKEN_HASH, SERVER, ADDRESS, NONCE));
        assertNotEquals("bound to the address",
                PROOF, PairingMove.proof(TOKEN_HASH, SERVER, "192.168.1.21:80", NONCE));
        assertNotEquals("bound to the nonce", PROOF, PairingMove.proof(TOKEN_HASH, SERVER,
                ADDRESS, "ffeeddccbbaa99887766554433221100"));
        assertNotEquals("bound to the pairing", PROOF, PairingMove.proof(
                PairingMove.tokenHash("other"), SERVER, ADDRESS, NONCE));
    }

    @Test
    public void theRightAnswerIsAccepted() {
        assertTrue(PairingMove.accepts(SERVER, ADDRESS, TOKEN_HASH, NONCE, SERVER, ADDRESS,
                PROOF));
    }

    @Test
    public void anotherServerIsRefused() {
        String proof = PairingMove.proof(TOKEN_HASH, "server-2", ADDRESS, NONCE);
        assertFalse(PairingMove.accepts(SERVER, ADDRESS, TOKEN_HASH, NONCE, "server-2", ADDRESS,
                proof));
    }

    /** A host relaying the question to the real device gets a right proof for another address. */
    @Test
    public void anAnswerForAnotherAddressIsRefused() {
        String relayed = PairingMove.proof(TOKEN_HASH, SERVER, "192.168.1.21:80", NONCE);
        assertFalse(PairingMove.accepts(SERVER, ADDRESS, TOKEN_HASH, NONCE, SERVER,
                "192.168.1.21:80", relayed));
        assertFalse("the address written another way",
                PairingMove.accepts(SERVER, ADDRESS, TOKEN_HASH, NONCE, SERVER, "192.168.1.20",
                        PairingMove.proof(TOKEN_HASH, SERVER, "192.168.1.20", NONCE)));
    }

    @Test
    public void aWrongProofIsRefused() {
        for (String wrong : new String[] {"", PROOF.toUpperCase(java.util.Locale.ROOT),
                PROOF.substring(1), PairingMove.proof(TOKEN_HASH, SERVER, ADDRESS,
                        "ffeeddccbbaa99887766554433221100")}) {
            assertFalse(wrong, PairingMove.accepts(SERVER, ADDRESS, TOKEN_HASH, NONCE, SERVER,
                    ADDRESS, wrong));
        }
    }

    @Test
    public void onlyAnOldIpv4AddressOfAnotherHostLosesTheCookie() {
        assertTrue(PairingMove.forgetsOld("192.168.1.20:18080", "192.168.1.21:18080"));
        assertTrue(PairingMove.forgetsOld("192.168.1.20", "192.168.1.21:80"));
        assertFalse("cookies ignore the port",
                PairingMove.forgetsOld("192.168.1.20:80", "192.168.1.20:18080"));
        assertFalse("a name stays the device's",
                PairingMove.forgetsOld("sursum.local", "192.168.1.21"));
    }
}
