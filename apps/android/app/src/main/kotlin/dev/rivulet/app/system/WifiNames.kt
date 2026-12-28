package dev.rivulet.app.system

import android.Manifest
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.PackageManager
import android.location.LocationManager
import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkCapabilities
import android.net.NetworkRequest
import android.net.wifi.WifiInfo
import android.os.Handler
import android.os.Looper
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.core.content.ContextCompat
import dev.rivulet.app.logic.WifiName
import dev.rivulet.app.model.AppSettings
import dev.rivulet.app.model.KernelStore
import dev.rivulet.app.model.WifiNameAccess
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.launch

/** What reading the Wi-Fi name hangs on: the permission and the system's location switch. */
abstract class WifiNameConditions(protected val context: Context) {
    private val location = context.getSystemService(LocationManager::class.java)
    protected var granted by mutableStateOf(false)
        private set
    protected var locationOn by mutableStateOf(false)
        private set

    /** Looks now, and each time the switch changes. */
    protected fun follow() {
        recheck()
        ContextCompat.registerReceiver(
            context,
            object : BroadcastReceiver() {
                override fun onReceive(c: Context, i: Intent) = recheck()
            },
            IntentFilter(LocationManager.MODE_CHANGED_ACTION),
            ContextCompat.RECEIVER_NOT_EXPORTED,
        )
    }

    open fun recheck() {
        granted = ContextCompat.checkSelfPermission(context, Manifest.permission.ACCESS_FINE_LOCATION) == PackageManager.PERMISSION_GRANTED
        locationOn = location?.isLocationEnabled == true
    }
}

/** Offers the Wi-Fi name on the pages: asks only when the user picks 显示 Wi-Fi 名称 in a network's
 * menu or a rule's condition on the Wi-Fi name. */
class WifiNameAsk(context: Context, private val settings: AppSettings, private val lookAgain: () -> Unit) : WifiNameConditions(context), WifiNameAccess {
    init {
        follow()
    }

    override val offer: WifiNameAccess.Offer? get() = WifiName.offer(granted, settings.wifiNameRefused, locationOn)

    override val refused: Boolean get() = !granted && settings.wifiNameRefused

    override fun answered(canAskAgain: Boolean) {
        recheck()
        settings.wifiNameRefused = WifiName.refused(granted, canAskAgain)
    }

    override fun recheck() {
        super.recheck()
        // Granted in the system's settings after all: a later revoke may be asked again.
        if (granted) settings.wifiNameRefused = false
        lookAgain()
    }
}

/**
 * Reads the Wi-Fi name for the kernel, which cannot: Android hides it without location
 * permission. With it, in the VPN's process,
 * watches the network the kernel sees (the best one with internet, outside the VPN, as
 * `NetworkMonitor` asks for it) with location info included, and reports its name to the
 * kernel (`network.report_wifi_name`) whenever the current network or the name changes; rules
 * match on it at once. It does not go with the `NetworkSnapshot`, where it would be part of the
 * network's identifier: in the background the name can be hidden, and the same network would
 * then be another one. The macOS app's `WifiNameReader`.
 */
class WifiNames(context: Context, private val store: KernelStore, private val scope: CoroutineScope) : WifiNameConditions(context) {
    private val connectivity = context.getSystemService(ConnectivityManager::class.java)
    private val handler = Handler(Looper.getMainLooper())

    /** The Wi-Fi name last read, null when hidden or not on Wi-Fi. */
    private var ssid: String? = null
    private var watching = false

    /** Whether the name is to be read with no page open too: a rule matches on it. */
    val backgroundWanted: Boolean get() = granted && locationOn && store.summary.matchesWifiName

    /** Counts the times the app was opened or something about the access changed. */
    var checks by mutableIntStateOf(0)
        private set

    private val callback = object : ConnectivityManager.NetworkCallback(FLAG_INCLUDE_LOCATION_INFO) {
        override fun onCapabilitiesChanged(network: Network, caps: NetworkCapabilities) {
            ssid = if (caps.hasTransport(NetworkCapabilities.TRANSPORT_WIFI)) WifiName.ssid((caps.transportInfo as? WifiInfo)?.ssid) else null
            report()
        }

        override fun onLost(network: Network) {
            ssid = null
        }
    }

    fun start() {
        follow()
        scope.launch { snapshotFlow { store.info?.network }.collect { report() } }
    }

    override fun recheck() {
        super.recheck()
        checks++
        if (!granted) return
        // Registering again reads the name again: coming back to the foreground or turning
        // location on uncovers it, and the callback hears of neither. Only a callback gets
        // the name; `getNetworkCapabilities` leaves it out.
        if (watching) runCatching { connectivity.unregisterNetworkCallback(callback) }
        watching = true
        val request = NetworkRequest.Builder()
            .addCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET)
            .addCapability(NetworkCapabilities.NET_CAPABILITY_NOT_VPN)
            .build()
        connectivity.registerBestMatchingNetworkCallback(request, callback, handler)
    }

    private fun report() {
        val network = store.info?.network ?: return
        val name = WifiName.report(network, ssid) ?: return
        scope.launch { store.reportWifiName(network.id, name) }
    }
}
