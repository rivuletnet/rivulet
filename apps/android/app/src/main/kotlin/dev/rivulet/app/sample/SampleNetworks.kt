package dev.rivulet.app.sample

import dev.rivulet.control.DaemonInfo
import dev.rivulet.control.Methods
import dev.rivulet.control.NetworkIdentity
import dev.rivulet.control.NetworkKind
import dev.rivulet.control.NetworkNameSource
import dev.rivulet.control.NetworkNaming
import dev.rivulet.control.RpcException
import dev.rivulet.control.ErrorCode
import dev.rivulet.control.WifiNameReport

/** The networks the sample kernel remembers, and naming them as the daemon does. */
object SampleNetworks {
    /** Another Wi-Fi network, visited before, named by nothing but its gateway. */
    val office = NetworkIdentity(id = "n-office", kind = NetworkKind.Wifi, name = "Wi-Fi · 10.20.0.1", gateway = "10.20.0.1")
    val cellular = NetworkIdentity(id = "n-cell", kind = NetworkKind.Cellular, name = "Cellular", nameSource = NetworkNameSource.Derived)

    fun known(current: NetworkIdentity): List<NetworkIdentity> = listOf(current, office, cellular)

    /** `network.set_name`: the network named, or its name dropped. */
    fun setName(responses: MutableMap<String, Any>, naming: NetworkNaming): NetworkIdentity =
        update(responses, naming.network) { n ->
            val name = naming.name?.trim()?.ifEmpty { null }
            if (name != null) n.copy(name = name, nameSource = NetworkNameSource.User) else unnamed(n)
        }

    /** `network.report_wifi_name`: only for the current network, a Wi-Fi one. */
    fun reportWifiName(responses: MutableMap<String, Any>, report: WifiNameReport): NetworkIdentity {
        val current = (responses[Methods.daemonInfo.name] as? DaemonInfo)?.network
        if (current == null || current.id != report.network || current.kind != NetworkKind.Wifi) {
            throw RpcException(ErrorCode.NOT_FOUND, "not the current Wi-Fi network")
        }
        return update(responses, report.network) { n ->
            val wifi = report.wifiName?.ifEmpty { null }
            val withWifi = n.copy(wifiName = wifi)
            if (n.nameSource == NetworkNameSource.User) withWifi else unnamed(withWifi)
        }
    }

    /** The name without the user's: the Wi-Fi name, else the kind and gateway. */
    private fun unnamed(n: NetworkIdentity): NetworkIdentity = n.wifiName?.let { n.copy(name = it, nameSource = NetworkNameSource.Wifi) }
        ?: n.copy(name = n.gateway?.let { "Wi-Fi · $it" } ?: "Wi-Fi", nameSource = NetworkNameSource.Derived)

    private fun update(responses: MutableMap<String, Any>, id: String, change: (NetworkIdentity) -> NetworkIdentity): NetworkIdentity {
        val info = responses[Methods.daemonInfo.name] as? DaemonInfo
        val target = if (id == "current") info?.network?.id else id
        @Suppress("UNCHECKED_CAST")
        val list = responses[Methods.networkList.name] as? List<NetworkIdentity> ?: emptyList()
        val n = list.firstOrNull { it.id == target } ?: throw RpcException(ErrorCode.NOT_FOUND, "no network '$id'")
        val next = change(n)
        responses[Methods.networkList.name] = list.map { if (it.id == n.id) next else it }
        if (info?.network?.id == n.id) responses[Methods.daemonInfo.name] = info.copy(network = next)
        return next
    }
}
