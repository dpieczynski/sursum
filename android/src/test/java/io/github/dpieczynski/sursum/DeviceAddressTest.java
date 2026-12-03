// SPDX-License-Identifier: GPL-3.0-or-later
package io.github.dpieczynski.sursum;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertNull;
import static org.junit.Assert.assertTrue;

import java.net.InetAddress;
import org.junit.Test;

/** How the launcher writes the device's address; plain Java, so these run on the JVM. */
public final class DeviceAddressTest {
    @Test
    public void theRemoteIsAlwaysPlainHttp() {
        assertEquals("http://192.168.1.20/remote/", DeviceAddress.remoteUrl("192.168.1.20"));
        assertEquals("http://sursum.local:18080/remote/",
                DeviceAddress.remoteUrl("sursum.local:18080"));
    }

    @Test
    public void onlyTheDevicesOwnPagesStayInTheApp() {
        assertTrue(DeviceAddress.isOnDevice("http://192.168.1.20/remote/#set", "192.168.1.20"));
        assertFalse("another host that starts the same",
                DeviceAddress.isOnDevice("http://192.168.1.200/remote/", "192.168.1.20"));
        assertFalse(DeviceAddress.isOnDevice("http://192.168.1.20:8080/", "192.168.1.20"));
        assertFalse(DeviceAddress.isOnDevice("https://www.gnu.org/licenses/", "192.168.1.20"));
        assertFalse("before the first device", DeviceAddress.isOnDevice("http://x/", null));
    }

    @Test
    public void typedAddressesArePlainHostAndPort() {
        assertEquals("192.168.1.20", DeviceAddress.fromTyped("192.168.1.20"));
        assertEquals("192.168.1.20", DeviceAddress.fromTyped("  192.168.1.20:80 "));
        assertEquals("192.168.1.20", DeviceAddress.fromTyped("http://192.168.1.20/remote/#set"));
        assertEquals("sursum.local:8080", DeviceAddress.fromTyped("sursum.local:8080"));
        assertEquals("[fd00::5]:18080", DeviceAddress.fromTyped("[fd00::5]:18080"));
        assertNull(DeviceAddress.fromTyped(""));
        assertNull(DeviceAddress.fromTyped("tablet w zakrystii"));
        assertNull(DeviceAddress.fromTyped("kościół.local"));
        assertNull(DeviceAddress.fromTyped("192.168.1.20:port"));
    }

    @Test
    public void aServiceNameBecomesAnMdnsNameOnlyWhenItIsAHostName() {
        assertEquals("sursum.local", DeviceAddress.fromServiceName("sursum", 80));
        assertEquals("sursum.local:18080", DeviceAddress.fromServiceName("sursum", 18080));
        assertNull("Avahi's rename after a clash",
                DeviceAddress.fromServiceName("sursum #2", 80));
        assertNull(DeviceAddress.fromServiceName("-sursum", 80));
        assertNull(DeviceAddress.fromServiceName("sursum.local", 80));
        assertNull(DeviceAddress.fromServiceName(null, 80));
    }

    /** Written exactly as the server's canonical_address writes the address a proof covers. */
    @Test
    public void ipv4EndpointsAreWrittenOneWayWithTheirPort() {
        assertEquals("192.168.1.20:80", DeviceAddress.ipv4Endpoint("192.168.1.20"));
        assertEquals("192.168.1.20:80", DeviceAddress.ipv4Endpoint("192.168.1.20:80"));
        assertEquals("192.168.1.20:18080", DeviceAddress.ipv4Endpoint("192.168.1.20:18080"));
        assertNull(DeviceAddress.ipv4Endpoint("192.168.1.256"));
        assertNull(DeviceAddress.ipv4Endpoint("192.168.1.20:0"));
        assertNull(DeviceAddress.ipv4Endpoint("192.168.1.20:70000"));
        assertNull("a name does not move", DeviceAddress.ipv4Endpoint("sursum.local"));
        assertNull("nor IPv6", DeviceAddress.ipv4Endpoint("[fd00::5]:80"));
        assertNull(DeviceAddress.ipv4Endpoint("192.168.1"));
        assertNull(DeviceAddress.ipv4Endpoint(null));
    }

    @Test
    public void ipv4HostDropsThePort() {
        assertEquals("192.168.1.20", DeviceAddress.ipv4Host("192.168.1.20:18080"));
        assertEquals("192.168.1.20", DeviceAddress.ipv4Host("192.168.1.20"));
        assertNull(DeviceAddress.ipv4Host("sursum.local:18080"));
    }

    @Test
    public void resolvedAddressesLeaveOutPort80AndBracketIpv6() throws Exception {
        InetAddress v4 = InetAddress.getByName("192.168.1.20"); // a literal: no lookup
        assertEquals("192.168.1.20", DeviceAddress.fromResolved(v4, 80));
        assertEquals("192.168.1.20:18080", DeviceAddress.fromResolved(v4, 18080));
        String v6 = DeviceAddress.fromResolved(InetAddress.getByName("fd00::5"), 18080);
        assertTrue(v6, v6.startsWith("[fd00:") && v6.endsWith("5]:18080"));
    }
}
