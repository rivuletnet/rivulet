package dev.rivulet.app.vpn

import android.net.ConnectivityManager
import android.net.LinkProperties
import android.net.Network
import android.net.NetworkCapabilities
import android.net.NetworkRequest
import android.os.Handler
import dev.rivulet.embed.NetworkKind
import dev.rivulet.embed.NetworkSnapshot
import dev.rivulet.embed.occupiedNetworkPrefixes
import java.net.Inet4Address
import java.net.Inet6Address
import java.net.InetAddress

/**
 * Follows the network the device would use without the VPN (the best one with Internet that
 * is not a VPN) and reports it as a [NetworkSnapshot]: the kernel learns about network
 * changes only from here.
 */
class NetworkMonitor(
    private val connectivity: ConnectivityManager,
    private val handler: Handler,
    /** Called with the new network (null when offline) on [handler]'s thread. */
    private val changed: (Network?, NetworkSnapshot) -> Unit,
) {
    private var network: Network? = null
    private var last: NetworkSnapshot? = null

    // Seed before establish() can install our own VPN. Later changes are
    // delivered on the same handler as the default network callbacks.
    @Suppress("DEPRECATION")
    private val visible = connectivity.allNetworks.mapNotNull { n ->
        if (connectivity.getNetworkCapabilities(n)?.hasCapability(NetworkCapabilities.NET_CAPABILITY_NOT_VPN) != true) return@mapNotNull null
        connectivity.getLinkProperties(n)?.let { n to prefixes(it) }
    }.toMap(mutableMapOf())

    /** Current underlying network and the prefixes visible outside the VPN. */
    @Volatile
    var snapshot: NetworkSnapshot = (connectivity.activeNetwork?.takeIf {
        connectivity.getNetworkCapabilities(it)?.hasTransport(NetworkCapabilities.TRANSPORT_VPN) == false
    }?.let { n -> connectivity.getLinkProperties(n)?.let { of(n, it) } } ?: OFFLINE)
        .copy(prefixes = visible.values.flatten().distinct().sorted())
        private set

    private val callback = object : ConnectivityManager.NetworkCallback() {
        override fun onAvailable(n: Network) {
            network = n
            connectivity.getLinkProperties(n)?.let { report(n, it) }
        }

        override fun onLinkPropertiesChanged(n: Network, lp: LinkProperties) {
            network = n
            report(n, lp)
        }

        // A captive portal found or logged into changes the capabilities only.
        override fun onCapabilitiesChanged(n: Network, caps: NetworkCapabilities) {
            network = n
            connectivity.getLinkProperties(n)?.let { report(n, it) }
        }

        override fun onLost(n: Network) {
            if (n != network) return
            network = null
            snapshot = OFFLINE
            publish(null)
        }
    }

    private val prefixCallback = object : ConnectivityManager.NetworkCallback() {
        override fun onLinkPropertiesChanged(n: Network, lp: LinkProperties) {
            visible[n] = prefixes(lp)
            publish(network)
        }

        override fun onLost(n: Network) {
            visible.remove(n)
            publish(network)
        }
    }

    fun start() {
        val request = NetworkRequest.Builder()
            .addCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET)
            .addCapability(NetworkCapabilities.NET_CAPABILITY_NOT_VPN)
            .build()
        val nonVpn = NetworkRequest.Builder().addCapability(NetworkCapabilities.NET_CAPABILITY_NOT_VPN).build()
        connectivity.registerNetworkCallback(nonVpn, prefixCallback, handler)
        connectivity.registerBestMatchingNetworkCallback(request, callback, handler)
    }

    fun stop() {
        runCatching { connectivity.unregisterNetworkCallback(callback) }
        runCatching { connectivity.unregisterNetworkCallback(prefixCallback) }
    }

    private fun report(n: Network, lp: LinkProperties) {
        visible[n] = prefixes(lp)
        snapshot = of(n, lp)
        publish(n)
    }

    /** The handle tells this connection from the next one, which may look the same. */
    private fun of(n: Network, lp: LinkProperties) = of(lp, connectivity.getNetworkCapabilities(n)).copy(connection = n.networkHandle)

    private fun publish(n: Network?) {
        snapshot = snapshot.copy(prefixes = visible.values.flatten().distinct().sorted())
        if (snapshot == last) return
        last = snapshot
        changed(n, snapshot)
    }

    companion object {
        val OFFLINE = NetworkSnapshot(`interface` = null, ipv4Route = false, ipv4Gateway = null, ipv6Route = false, ipv6Gateway = null, addresses = emptyList(), dnsServers = emptyList(), prefixes = emptyList())

        private fun text(a: InetAddress): String = a.hostAddress.orEmpty().substringBefore('%')

        private fun prefixes(lp: LinkProperties): List<String> =
            occupiedNetworkPrefixes(
                lp.linkAddresses.map { "${text(it.address)}/${it.prefixLength}" },
                lp.routes.map { it.destination.toString() },
            )

        /**
         * The kind of the network by its transport. No Wi-Fi name: reading it needs location
         * permission; the kernel identifies the network by its gateway, subnets and name servers.
         */
        fun kind(caps: NetworkCapabilities?): NetworkKind? = when {
            caps == null -> null
            caps.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) -> NetworkKind.WIFI
            caps.hasTransport(NetworkCapabilities.TRANSPORT_ETHERNET) -> NetworkKind.WIRED
            caps.hasTransport(NetworkCapabilities.TRANSPORT_CELLULAR) -> NetworkKind.CELLULAR
            else -> NetworkKind.OTHER
        }

        /**
         * Whether the system found a login page in front of the network, until it validates; the
         * kernel then looks for none itself. Null without capabilities.
         */
        fun captive(caps: NetworkCapabilities?): Boolean? = caps?.let {
            it.hasCapability(NetworkCapabilities.NET_CAPABILITY_CAPTIVE_PORTAL) &&
                !it.hasCapability(NetworkCapabilities.NET_CAPABILITY_VALIDATED)
        }

        fun of(lp: LinkProperties, caps: NetworkCapabilities?): NetworkSnapshot {
            val defaults = lp.routes.filter { it.isDefaultRoute }
            fun gateway(v6: Boolean): String? = defaults
                .firstOrNull { (it.destination.address is Inet6Address) == v6 && it.hasGateway() }
                ?.gateway?.let(::text)
            val v4 = defaults.any { it.destination.address is Inet4Address }
            val v6 = defaults.any { it.destination.address is Inet6Address }
            return NetworkSnapshot(
                `interface` = lp.interfaceName,
                ipv4Route = v4,
                ipv4Gateway = if (v4) gateway(false) else null,
                ipv6Route = v6,
                ipv6Gateway = if (v6) gateway(true) else null,
                // With prefix lengths: the subnets identify the network.
                addresses = lp.linkAddresses.map { "${text(it.address)}/${it.prefixLength}" },
                dnsServers = lp.dnsServers.map(::text),
                prefixes = prefixes(lp),
                kind = kind(caps),
                unmetered = caps?.hasCapability(NetworkCapabilities.NET_CAPABILITY_NOT_METERED) == true,
                // The login page the network announced is a system API: none here.
                captivePortal = captive(caps),
            )
        }
    }
}
