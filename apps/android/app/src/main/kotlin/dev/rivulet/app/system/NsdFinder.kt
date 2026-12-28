package dev.rivulet.app.system

import android.content.Context
import android.net.ConnectivityManager
import android.net.NetworkCapabilities
import android.net.VpnService
import android.net.nsd.NsdManager
import android.net.nsd.NsdServiceInfo
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.ParcelFileDescriptor
import androidx.annotation.RequiresApi
import dev.rivulet.embed.NearbyFinder
import java.net.InetAddress
import java.util.UUID

/**
 * Finds devices for sharing with the system's own mDNS. The kernel calls it on a thread of its own
 * that must not wait; everything but [protect] goes on in the main one, which also calls the rest.
 */
class NsdFinder(
    private val context: Context,
    /** Whether the system lets the app reach the local network. */
    private val allowed: () -> Boolean,
    private val finds: Finds,
) : NearbyFinder {
    /** What was found; all in the main thread. */
    interface Finds {
        fun saw(instance: String, addresses: List<String>, port: Int, txt: Map<String, String>)

        fun lost(instance: String)

        fun trouble(why: String?)
    }

    private val main = Handler(Looper.getMainLooper())
    private val nsd by lazy { context.getSystemService(NsdManager::class.java) }

    /** What is to be announced; null for nothing. */
    private var shown: Pair<Int, Map<String, String>>? = null
    private var looking = false
    private var registration: Registration? = null
    private var discovery: Discovery? = null
    private var said: String? = null
    private var ended = false

    override fun show(port: UShort, txt: Map<String, String>) = later {
        shown = port.toInt() to txt
        begin()
    }

    override fun hide() = later {
        shown = null
        registration?.stop()
        registration = null
        settle()
    }

    override fun look() = later {
        looking = true
        begin()
    }

    override fun rest() = later {
        looking = false
        discovery?.stop()
        discovery = null
        settle()
    }

    /** The app is one user to the system: what its VPN's service may do, it may do here. While
     * another app's VPN is on it may not; the socket is then bound to the local network. */
    override fun protect(socket: Int) {
        if (VpnService().protect(socket)) return
        val connectivity = context.getSystemService(ConnectivityManager::class.java)

        @Suppress("DEPRECATION")
        val local = connectivity.allNetworks.firstOrNull { n ->
            connectivity.getNetworkCapabilities(n)?.let { c ->
                c.hasCapability(NetworkCapabilities.NET_CAPABILITY_NOT_VPN) &&
                    (c.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) || c.hasTransport(NetworkCapabilities.TRANSPORT_ETHERNET))
            } == true
        } ?: return
        runCatching { ParcelFileDescriptor.fromFd(socket).use { local.bindSocket(it.fileDescriptor) } }
    }

    /** The permission may have changed. */
    fun recheck() = begin()

    /** Leaves at once; nothing is reported afterwards. */
    fun end() {
        ended = true
        main.removeCallbacks(again)
        registration?.stop()
        discovery?.stop()
        registration = null
        discovery = null
    }

    private fun later(what: () -> Unit) {
        main.post { if (!ended) what() }
    }

    private val again = Runnable(::begin)

    private fun begin() {
        if (ended || shown == null && !looking) return
        if (!allowed()) return say("denied")
        shown?.let { (port, txt) -> if (registration == null) registration = Registration().also { it.start(port, txt) } }
        if (looking && discovery == null) discovery = Discovery().also { it.start() }
        settle()
    }

    private fun say(trouble: String?) {
        if (trouble == said) return
        said = trouble
        finds.trouble(trouble)
    }

    /** Says that it works again, once it does. */
    private fun settle() {
        if (said != null && (shown == null || registration?.up == true) && (!looking || discovery?.up == true)) say(null)
    }

    /** Tried again, as nothing tells when it would work. */
    private fun failed() {
        say("failed")
        main.removeCallbacks(again)
        main.postDelayed(again, AGAIN_MS)
    }

    private inner class Registration : NsdManager.RegistrationListener {
        var up = false
            private set

        fun start(port: Int, txt: Map<String, String>) {
            val info = NsdServiceInfo().apply {
                // Says nothing of the phone; what others show is in the TXT entries.
                serviceName = UUID.randomUUID().toString()
                serviceType = SERVICE
                this.port = port
                txt.forEach(::setAttribute)
            }
            nsd.registerService(info, NsdManager.PROTOCOL_DNS_SD, this)
        }

        /** One that failed meanwhile is not known any more. */
        fun stop() {
            runCatching { nsd.unregisterService(this) }
        }

        override fun onServiceRegistered(info: NsdServiceInfo) = mine {
            up = true
            settle()
        }

        override fun onRegistrationFailed(info: NsdServiceInfo, error: Int) = mine {
            registration = null
            failed()
        }

        override fun onServiceUnregistered(info: NsdServiceInfo) {}

        override fun onUnregistrationFailed(info: NsdServiceInfo, error: Int) {}

        private fun mine(what: () -> Unit) = later { if (registration === this) what() }
    }

    private inner class Discovery : NsdManager.DiscoveryListener {
        var up = false
            private set

        /** The announcements there are, by instance, each with what ends watching it. */
        private val watched = mutableMapOf<String, () -> Unit>()

        /** Before Android 14 one is resolved at a time. */
        private val unresolved = ArrayDeque<NsdServiceInfo>()
        private var resolving = false

        fun start() = nsd.discoverServices(SERVICE, NsdManager.PROTOCOL_DNS_SD, this)

        fun stop() {
            runCatching { nsd.stopServiceDiscovery(this) }
            watched.values.forEach { it() }
            watched.clear()
        }

        override fun onDiscoveryStarted(type: String) = mine {
            up = true
            settle()
        }

        override fun onStartDiscoveryFailed(type: String, error: Int) = mine {
            discovery = null
            failed()
        }

        override fun onDiscoveryStopped(type: String) {}

        override fun onStopDiscoveryFailed(type: String, error: Int) {}

        override fun onServiceFound(info: NsdServiceInfo) = mine {
            val instance = info.serviceName
            if (instance in watched) return@mine
            if (Build.VERSION.SDK_INT >= 34) watched[instance] = watch(info) else {
                watched[instance] = {}
                unresolved += info
                resolveNext()
            }
        }

        override fun onServiceLost(info: NsdServiceInfo) = mine {
            watched.remove(info.serviceName)?.invoke()
            finds.lost(info.serviceName)
        }

        @RequiresApi(34)
        private fun watch(found: NsdServiceInfo): () -> Unit {
            val instance = found.serviceName
            val callback = object : NsdManager.ServiceInfoCallback {
                override fun onServiceInfoCallbackRegistrationFailed(error: Int) = mine { watched.remove(instance) }

                override fun onServiceUpdated(info: NsdServiceInfo) = mine { if (instance in watched) saw(instance, info, info.hostAddresses) }

                override fun onServiceLost() = mine { finds.lost(instance) }

                override fun onServiceInfoCallbackUnregistered() {}
            }
            nsd.registerServiceInfoCallback(found, Runnable::run, callback)
            return { runCatching { nsd.unregisterServiceInfoCallback(callback) } }
        }

        @Suppress("DEPRECATION")
        private fun resolveNext() {
            if (resolving) return
            val next = unresolved.removeFirstOrNull() ?: return
            resolving = true
            nsd.resolveService(next, object : NsdManager.ResolveListener {
                override fun onServiceResolved(info: NsdServiceInfo) = done { saw(next.serviceName, info, listOfNotNull(info.host)) }

                // Another app may be at it: tried again while it is announced.
                override fun onResolveFailed(info: NsdServiceInfo, error: Int) = done {
                    main.postDelayed({
                        mine {
                            if (next.serviceName in watched) unresolved += next
                            resolveNext()
                        }
                    }, AGAIN_MS)
                }

                private fun done(what: () -> Unit) = mine {
                    resolving = false
                    if (next.serviceName in watched) what()
                    resolveNext()
                }
            })
        }

        private fun saw(instance: String, info: NsdServiceInfo, addresses: List<InetAddress>) = finds.saw(
            instance, addresses.mapNotNull { it.hostAddress }, info.port, info.attributes.mapValues { (_, v) -> v?.decodeToString().orEmpty() },
        )

        private fun mine(what: () -> Unit) = later { if (discovery === this) what() }
    }

    private companion object {
        const val SERVICE = "_rivulet-share._tcp"
        const val AGAIN_MS = 5_000L
    }
}
