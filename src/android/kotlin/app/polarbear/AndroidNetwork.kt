package app.polarbear

import android.content.Context
import android.net.ConnectivityManager
import android.net.LinkProperties
import android.net.Network
import android.net.NetworkCapabilities
import android.net.wifi.WifiInfo
import android.net.wifi.WifiManager
import android.os.Build
import android.os.Handler
import android.util.Log

/**
 * Android's default network for the Linux desktop. Native code writes each
 * change into the guest, where portal-network (assets/portal-network.py)
 * publishes it to the desktop's Wi-Fi menu and to network-aware apps.
 */
internal object AndroidNetwork {
    private const val TAG = "PortalNetwork"

    @JvmStatic private external fun nativeNetworkChanged(reading: String)

    private var started = false
    private var capabilities: NetworkCapabilities? = null
    private var link: LinkProperties? = null
    private var wifi: WifiManager? = null

    /** Follow the default network for the life of the app process. [onChange] hears about routes and DNS. */
    fun start(context: Context, handler: Handler, onChange: () -> Unit) {
        if (started) return
        val manager = context.applicationContext.getSystemService(ConnectivityManager::class.java) ?: return
        wifi = context.applicationContext.getSystemService(WifiManager::class.java)
        val callback = object : ConnectivityManager.NetworkCallback() {
            override fun onAvailable(network: Network) = onChange()

            override fun onLost(network: Network) {
                capabilities = null
                link = null
                publish()
                onChange()
            }

            // While Android blocks Portal's traffic it names no active network
            // nor routes, and no other callback comes when that ends.
            override fun onBlockedStatusChanged(network: Network, blocked: Boolean) = onChange()

            override fun onCapabilitiesChanged(network: Network, value: NetworkCapabilities) {
                capabilities = value
                publish()
            }

            override fun onLinkPropertiesChanged(network: Network, value: LinkProperties) {
                link = value
                publish()
                onChange()
            }
        }
        runCatching {
            manager.registerDefaultNetworkCallback(callback, handler)
            started = true
            // No callback comes while there is no network at all.
            handler.post { if (manager.activeNetwork == null) publish() }
        }.onFailure { Log.w(TAG, "Using periodic network checks", it) }
    }

    private fun publish() {
        try {
            nativeNetworkChanged(runCatching { describe() }.getOrDefault("transport=other\nvalidated=1\n"))
        } catch (_: UnsatisfiedLinkError) {
            // The native library is not loaded yet; the next change retries.
        }
    }

    /** A VPN reports nothing about the Wi-Fi it runs over, so that is asked for separately. */
    @Suppress("DEPRECATION")
    private fun wifiInfo(caps: NetworkCapabilities): WifiInfo? =
        caps.transportInfo as? WifiInfo ?: runCatching { wifi?.connectionInfo }.getOrNull()

    private fun describe(): String {
        val caps = capabilities ?: return "transport=none\n"
        return buildString {
            fun flag(name: String, capability: Int) =
                appendLine("$name=${if (caps.hasCapability(capability)) 1 else 0}")
            // A VPN also carries the transports it runs over.
            val transport = when {
                caps.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) -> "wifi"
                caps.hasTransport(NetworkCapabilities.TRANSPORT_ETHERNET) -> "ethernet"
                caps.hasTransport(NetworkCapabilities.TRANSPORT_CELLULAR) -> "cellular"
                else -> "other"
            }
            appendLine("transport=$transport")
            flag("validated", NetworkCapabilities.NET_CAPABILITY_VALIDATED)
            flag("captive", NetworkCapabilities.NET_CAPABILITY_CAPTIVE_PORTAL)
            appendLine("metered=${if (caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_NOT_METERED)) 0 else 1}")
            if (transport == "wifi" && Build.VERSION.SDK_INT >= 29) {
                // Android leaves the network's name out without the location permission.
                wifiInfo(caps)?.let { wifi ->
                    appendLine("rssi=${wifi.rssi}")
                    appendLine("frequency=${wifi.frequency}")
                    appendLine("speed=${wifi.linkSpeed}")
                    if (Build.VERSION.SDK_INT >= 31) appendLine("security=${wifi.currentSecurityType}")
                }
            }
            link?.let { link ->
                link.interfaceName?.let { appendLine("interface=$it") }
                if (Build.VERSION.SDK_INT >= 29 && link.mtu > 0) appendLine("mtu=${link.mtu}")
                appendLine("addresses=" + link.linkAddresses.joinToString(",") {
                    "${it.address.hostAddress?.substringBefore('%')}/${it.prefixLength}"
                })
                appendLine("gateways=" + link.routes.filter { it.isDefaultRoute }
                    .mapNotNull { it.gateway?.hostAddress }.joinToString(","))
                appendLine("dns=" + link.dnsServers.mapNotNull { it.hostAddress }.joinToString(","))
            }
        }
    }
}
