package dev.rivulet.app.system

import android.content.Context
import android.net.ConnectivityManager
import android.net.NetworkCapabilities

/** Whether the phone is on a Wi-Fi that the system says costs nothing, as the kernel wants for what it
 * downloads by itself. The VPN itself says nothing of the kind. */
fun onFreeNetwork(context: Context): Boolean {
    val manager = context.getSystemService(ConnectivityManager::class.java)
    @Suppress("DEPRECATION")
    return manager.allNetworks.any { n ->
        val caps = manager.getNetworkCapabilities(n) ?: return@any false
        caps.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) && caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_NOT_VPN) &&
            caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET) && caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_NOT_METERED)
    }
}
