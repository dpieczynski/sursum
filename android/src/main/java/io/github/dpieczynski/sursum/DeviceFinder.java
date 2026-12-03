// SPDX-License-Identifier: GPL-3.0-or-later
package io.github.dpieczynski.sursum;

import android.content.Context;
import android.net.nsd.DiscoveryRequest;
import android.net.nsd.NsdManager;
import android.net.nsd.NsdServiceInfo;
import android.os.Build;
import android.os.Handler;
import android.os.Looper;
import java.net.Inet4Address;
import java.net.InetAddress;
import java.util.ArrayDeque;
import java.util.Collections;
import java.util.List;

/**
 * Finds sursum devices on the local network through DNS-SD: the device image announces
 * {@code _sursum._tcp} with Avahi (image/layer/sursum-device.d/.../avahi/services/sursum.service).
 * Every found device is resolved and reported on the main thread, by its mDNS name when the
 * service name allows it and by its IP address.
 *
 * <p>On Android 17 and later, without the local network permission ({@link LocalNetwork}), the
 * app may not browse the network. It finds the device through the system's picker instead
 * ({@link #pick}): the operator chooses the device once, and from then on the app may talk to
 * that device without the permission, also at a new address, and finds it again without the
 * picker. Older Androids and a granted permission browse as before.
 */
final class DeviceFinder {
    /** Reports a device found on the network, on the main thread. */
    interface Listener {
        /**
         * @param byName "sursum.local" (null if the service name is not a host name)
         * @param byAddress its IP address, for when the name does not resolve on this tablet
         * @param picked the operator chose it in the system's picker ({@link #pick})
         */
        void onFound(String byName, String byAddress, boolean picked);
    }

    private static final String SERVICE_TYPE = "_sursum._tcp";

    private final Context context;
    private final NsdManager nsd;
    private final Listener listener;
    private final Handler main = new Handler(Looper.getMainLooper());
    /** Services waiting to be resolved: older Androids resolve one at a time. */
    private final ArrayDeque<NsdServiceInfo> unresolved = new ArrayDeque<>();
    /** The running discovery, or null; a listener object serves one discovery only. */
    private Discovery discovery;
    private boolean resolving;
    /** Whether the app wants to be looking (between start and stop). */
    private boolean wanted;

    DeviceFinder(Context context, Listener listener) {
        this.context = context;
        this.nsd = (NsdManager) context.getSystemService(Context.NSD_SERVICE);
        this.listener = listener;
    }

    /**
     * Starts looking, unless already looking: for every sursum device where the app may reach
     * the local network, otherwise (Android 17 without the permission) only for the devices the
     * operator picked before.
     */
    void start() {
        wanted = true;
        if (discovery != null) {
            return;
        }
        Discovery started = new Discovery(false);
        discovery = started;
        if (LocalNetwork.allowed(context)) {
            nsd.discoverServices(SERVICE_TYPE, NsdManager.PROTOCOL_DNS_SD, started);
        } else {
            discover(DiscoveryRequest.FLAG_USER_APPROVED_ONLY, started); // Android 17 and later
        }
    }

    /**
     * Android 17 and later: the system's picker lists the sursum devices on the network and the
     * operator chooses one, which is then reported like any found device. Needs no permission.
     * Looking goes on afterwards if it was wanted.
     */
    void pick() {
        if (Build.VERSION.SDK_INT < 37) {
            return;
        }
        if (discovery != null && !discovery.picker) {
            stopDiscovery();
        }
        if (discovery == null) {
            Discovery picker = new Discovery(true);
            discovery = picker;
            discover(DiscoveryRequest.FLAG_SHOW_PICKER, picker);
        }
    }

    /** Looks again, e.g. once the local network permission allows browsing every device. */
    void restart() {
        stop();
        start();
    }

    /**
     * Stops looking; results still on their way are dropped. An open picker is left to the
     * operator: it closes by itself, and a choice made there is still reported.
     */
    void stop() {
        wanted = false;
        if (discovery != null && !discovery.picker) {
            stopDiscovery();
        }
    }

    private void stopDiscovery() {
        try {
            nsd.stopServiceDiscovery(discovery);
        } catch (IllegalArgumentException alreadyStopped) {
            // Discovery failed to start or the system already ended it.
        }
        discovery = null;
        unresolved.clear();
    }

    /** Discovery with the flags of Android 17 and later; nothing on older Androids. */
    private void discover(long flags, Discovery listener) {
        if (Build.VERSION.SDK_INT >= 37) {
            nsd.discoverServices(new DiscoveryRequest.Builder(SERVICE_TYPE).setFlags(flags).build(),
                    context.getMainExecutor(), listener);
        }
    }

    /** The picker ended (chosen or cancelled): back to looking, if that is wanted. */
    private void pickerClosed() {
        discovery = null;
        if (wanted) {
            start();
        }
    }

    private final class Discovery implements NsdManager.DiscoveryListener {
        /** The system's picker: it reports at most the one chosen service, then stops. */
        final boolean picker;

        Discovery(boolean picker) {
            this.picker = picker;
        }

        @Override
        public void onServiceFound(NsdServiceInfo service) {
            main.post(() -> {
                if (discovery != this) {
                    return;
                }
                if (picker) {
                    resolve(service, true);
                    pickerClosed();
                } else {
                    unresolved.add(service);
                    resolveNext();
                }
            });
        }

        @Override
        public void onStartDiscoveryFailed(String serviceType, int errorCode) {
            main.post(() -> {
                if (discovery != this) {
                    return;
                }
                if (picker) {
                    pickerClosed(); // back to finding approved devices
                } else {
                    discovery = null;
                }
            });
        }

        @Override
        public void onDiscoveryStarted(String serviceType) {}

        @Override
        public void onDiscoveryStopped(String serviceType) {
            main.post(() -> {
                if (discovery == this && picker) {
                    pickerClosed(); // cancelled
                }
            });
        }

        @Override
        public void onServiceLost(NsdServiceInfo service) {}

        @Override
        public void onStopDiscoveryFailed(String serviceType, int errorCode) {}
    }

    private void resolveNext() {
        if (resolving || unresolved.isEmpty()) {
            return;
        }
        resolving = true;
        resolve(unresolved.poll(), false);
    }

    /**
     * Resolves a found service and reports it. Browsing resolves one at a time (older Androids
     * cannot do more); the picker's one choice is resolved at once and reported even though
     * the picker has closed.
     */
    // resolveService is deprecated from API 34 in favour of registerServiceInfoCallback, which
    // older tablets lack; it still works and resolves once, which is all we need. After the
    // picker it needs no permission either.
    @SuppressWarnings("deprecation")
    private void resolve(NsdServiceInfo found, boolean picked) {
        nsd.resolveService(found, new NsdManager.ResolveListener() {
            @Override
            public void onServiceResolved(NsdServiceInfo service) {
                InetAddress host = usableAddress(service);
                main.post(() -> {
                    if (host != null && (picked || discovery != null)) {
                        listener.onFound(
                                DeviceAddress.fromServiceName(service.getServiceName(),
                                        service.getPort()),
                                DeviceAddress.fromResolved(host, service.getPort()), picked);
                    }
                    resolved(picked);
                });
            }

            @Override
            public void onResolveFailed(NsdServiceInfo service, int errorCode) {
                main.post(() -> resolved(picked));
            }
        });
    }

    private void resolved(boolean picked) {
        if (!picked) {
            resolving = false;
            resolveNext();
        }
    }

    /**
     * IPv4 first: a link-local IPv6 address needs a zone in the URL, which WebView does not
     * take. Null when the device announced nothing usable.
     */
    @SuppressWarnings("deprecation")
    private static InetAddress usableAddress(NsdServiceInfo service) {
        List<InetAddress> hosts = Build.VERSION.SDK_INT >= 34
                ? service.getHostAddresses()
                : Collections.singletonList(service.getHost());
        InetAddress fallback = null;
        for (InetAddress host : hosts) {
            if (host instanceof Inet4Address) {
                return host;
            }
            if (host != null && !host.isLinkLocalAddress() && fallback == null) {
                fallback = host;
            }
        }
        return fallback;
    }
}
