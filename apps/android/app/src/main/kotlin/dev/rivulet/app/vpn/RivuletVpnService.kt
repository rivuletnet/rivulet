package dev.rivulet.app.vpn

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.PackageManager
import android.content.pm.ServiceInfo
import android.net.ConnectivityManager
import android.net.Network
import android.net.VpnService
import android.os.Build
import android.os.Handler
import android.os.HandlerThread
import android.os.Looper
import android.os.PowerManager
import android.system.OsConstants
import android.util.Log
import androidx.compose.runtime.snapshotFlow
import androidx.compose.runtime.snapshots.Snapshot
import dev.rivulet.app.MainActivity
import dev.rivulet.app.R
import dev.rivulet.app.RivuletApplication
import dev.rivulet.app.logic.AppScope
import dev.rivulet.app.logic.Format
import dev.rivulet.app.logic.Labels
import dev.rivulet.app.logic.Traffic
import dev.rivulet.app.model.AppIdentities
import dev.rivulet.app.model.KernelStore
import dev.rivulet.app.system.ExpiryReminders
import dev.rivulet.app.system.ScreenLight
import dev.rivulet.app.ui.shortName
import dev.rivulet.embed.NetworkSnapshot
import dev.rivulet.embed.Platform
import dev.rivulet.embed.StartOptions
import dev.rivulet.embed.Startup
import dev.rivulet.embed.SubscriptionExpiry
import dev.rivulet.embed.TunPlan
import dev.rivulet.embed.didWake as kernelDidWake
import dev.rivulet.embed.memoryPressure as kernelMemoryPressure
import dev.rivulet.embed.networkChanged as kernelNetworkChanged
import dev.rivulet.embed.prepareStop as kernelPrepareStop
import dev.rivulet.embed.stop as kernelStop
import dev.rivulet.embed.subscriptionExpiries as kernelExpiries
import dev.rivulet.embed.tunPlanOnNetwork as kernelTunPlan
import dev.rivulet.embed.tunReplaced as kernelTunReplaced
import dev.rivulet.embed.updatePowerSaving as kernelUpdatePowerSaving
import dev.rivulet.embed.willSleep as kernelWillSleep
import java.util.concurrent.Executors
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.launch

/**
 * The kernel inside a foreground VPN service: builds the interface the configuration asks
 * for (`tunPlan`), hands its descriptor to the kernel, keeps the kernel's own sockets out
 * of the VPN (`protect`), and passes on network changes, Doze and memory pressure. The
 * notification shows the speed while it runs.
 */
class RivuletVpnService : VpnService(), Platform {
    private val app get() = application as RivuletApplication
    private val side get() = app.side
    private val main = Handler(Looper.getMainLooper())

    /** Stop must reach an initial download without queuing behind it. */
    @Volatile private var startup: Startup? = null
    @Volatile private var generation = 0
    @Volatile private var destroyed = false
    private val networkThread = HandlerThread("rivulet-network").apply { start() }
    private lateinit var monitor: NetworkMonitor
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private var demand: Job? = null
    private var speed: Job? = null

    private lateinit var screen: ScreenLight
    private var location: Job? = null

    /** The notification now shown. */
    private var shown: Notification? = null

    /** Stopped or started from the notification, which then stays to switch it again. */
    private var stays = false

    /** The last start asked of the service: one the system has taken in and not handed over yet keeps it. */
    private var last = 0

    /** Touched only on the kernel thread. */
    private var running = false

    /** What the interface was opened with; null without one. */
    private var opened: Pair<TunPlan, AppScope>? = null

    private val doze = object : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) {
            val power = getSystemService(PowerManager::class.java)
            val idle = power.isDeviceIdleMode
            onKernel {
                if (!running) return@onKernel
                kernelUpdatePowerSaving(idle || power.isPowerSaveMode)
                if (intent.action == PowerManager.ACTION_DEVICE_IDLE_MODE_CHANGED) {
                    if (idle) kernelWillSleep() else kernelDidWake()
                }
            }
        }
    }

    override fun onCreate() {
        super.onCreate()
        createChannel(this)
        monitor = NetworkMonitor(getSystemService(ConnectivityManager::class.java), Handler(networkThread.looper), ::networkChanged)
        monitor.start()
        registerReceiver(doze, IntentFilter(PowerManager.ACTION_DEVICE_IDLE_MODE_CHANGED).apply {
            addAction(PowerManager.ACTION_POWER_SAVE_MODE_CHANGED)
        })
        screen = ScreenLight(this).apply { start() }
    }

    /** Memory is short: the kernel gives back its idle buffers. Hiding the UI is not pressure. */
    @Suppress("DEPRECATION") // the RUNNING_* levels still arrive before Android 14
    override fun onTrimMemory(level: Int) {
        super.onTrimMemory(level)
        val short = level == TRIM_MEMORY_RUNNING_LOW || level == TRIM_MEMORY_RUNNING_CRITICAL || level >= TRIM_MEMORY_BACKGROUND
        if (short) onKernel { if (running) kernelMemoryPressure() }
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        last = startId
        val phase = side.runtime.phase
        if (intent?.action != ACTION_RESTART) stays = intent?.getBooleanExtra(EXTRA_STAYS, false) == true
        // Stopped by the user, or restarted by the system after the user had stopped it.
        if (intent?.action == ACTION_STOP || (intent == null && !side.settings.wantRunning)) {
            getSystemService(NotificationManager::class.java).cancel(STOPPED_ID)
            switchedOff()
            return START_NOT_STICKY
        }
        // Whatever happens next, a service started with startForegroundService must go to the
        // foreground first, or the system ends the process. One that runs says what it said.
        val foreground = runCatching { toForeground(shown?.takeIf { phase is VpnState.Phase.Running } ?: notification(tr(S.starting), null)) }
        getSystemService(NotificationManager::class.java).cancel(STOPPED_ID)
        // Debug builds showing the sample kernel run no VPN (the store talks to the sample).
        if (app.sampling) {
            down()
            return START_NOT_STICKY
        }
        // The system can refuse a foreground service started from the background.
        foreground.exceptionOrNull()?.let {
            failed(VpnFailure(VpnFailure.IN_BACKGROUND, it.message))
            return START_NOT_STICKY
        }
        val requested = generation
        if (intent?.action == ACTION_RESTART) {
            // Stopped meanwhile: it stays so.
            if (phase !is VpnState.Phase.Running && phase != VpnState.Phase.Starting) {
                down()
                return START_NOT_STICKY
            }
            side.runtime.since = System.currentTimeMillis()
            side.runtime.phase = VpnState.Phase.Starting
            side.vpn.switchedOn()
            // A new configuration: the interface may change too, so everything is built again.
            onKernel {
                if (running) {
                    kernelStop()
                    running = false
                }
                bringUp(requested)
            }
            return START_STICKY
        }
        // Started by a page, the quick settings, the notification, by the system after a restart (null
        // intent) or as always-on VPN. One that runs goes on.
        side.vpn.switchedOn()
        onKernel { bringUp(requested) }
        return START_STICKY
    }

    /** Whether the service holds the location type: only then does Android let the app read the
     * Wi-Fi name with no page open. */
    private var locating = false

    /** Shows [n] as the foreground service's, with the location type while a rule matches on the
     * Wi-Fi name and the user allowed location. The system refuses that type to a service
     * started or changed in the background; the next time the app is opened it is tried again. */
    private fun toForeground(n: Notification) {
        // The special-use type exists from Android 14; before it, no type is needed.
        val own = if (Build.VERSION.SDK_INT >= 34) ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE else ServiceInfo.FOREGROUND_SERVICE_TYPE_NONE
        locating = side.wifiNames.backgroundWanted &&
            runCatching { startForeground(NOTIFICATION_ID, n, own or ServiceInfo.FOREGROUND_SERVICE_TYPE_LOCATION) }.isSuccess
        if (!locating) startForeground(NOTIFICATION_ID, n, own)
    }

    override fun onRevoke() {
        // Another VPN took over, or the user switched this one off in the system settings.
        side.notifier.revoked()
        main.post(::switchedOff)
    }

    override fun onDestroy() {
        monitor.stop()
        networkThread.quitSafely()
        runCatching { unregisterReceiver(doze) }
        screen.stop()
        scope.cancel()
        destroyed = true
        cancelStartup()
        val runtime = side.runtime
        runtime.asked = null
        val stopping = runtime.phase != VpnState.Phase.Stopped && runtime.phase !is VpnState.Phase.Failed
        if (stopping) {
            runtime.phase = VpnState.Phase.Stopping
        }
        kernel.execute {
            stopKernel()
            if (stopping) main.post {
                if (runtime.phase == VpnState.Phase.Stopping) runtime.phase = VpnState.Phase.Stopped
            }
        }
        side.store.setDemand(DEMAND, false)
        super.onDestroy()
    }

    /** Runs [task] on the kernel thread; after the service ended (a late network or Doze
     * callback) there is nothing to do. */
    private fun onKernel(task: () -> Unit) {
        if (!destroyed) kernel.execute { if (!destroyed) task() }
    }

    /** Keeps one of the kernel's sockets out of the VPN; any thread. */
    override fun networkDns(): dev.rivulet.embed.NetworkDns? = null

    override fun protect(fd: Int): Boolean = super.protect(fd)

    private val packageLookup by lazy {
        PackageLookup(
            getSystemService(ConnectivityManager::class.java)::getConnectionOwnerUid,
            packageManager::getPackagesForUid,
        )
    }

    override fun findPackage(
        protocol: UByte,
        sourceIp: String,
        sourcePort: UShort,
        destinationIp: String,
        destinationPort: UShort,
    ): String? = packageLookup.find(
        protocol.toInt(), sourceIp, sourcePort.toInt(), destinationIp, destinationPort.toInt(),
    )

    // MARK: - Kernel thread

    private fun bringUp(requested: Int) {
        if (running || requested != generation) return
        val attempt = Startup()
        startup = attempt
        try {
            if (requested != generation) return
            val paths = side.paths
            paths.create()
            side.makeWay()
            if (!side.importer.any) throw VpnFailure(VpnFailure.NO_CONFIGURATION)
            val network = monitor.snapshot
            val plan = kernelTunPlan(paths.config.path, paths.state.path, network)
            val apps = plan?.let { it.appScope.on { p -> AppIdentities.installed(this, p) } }
            if (requested != generation) return
            val fd = plan?.let { establish(it, apps!!, network) }
            opened = plan?.let { it to apps!! }
            val startedMs = System.currentTimeMillis()
            val started = attempt.start(
                StartOptions(
                    configPath = paths.config.path,
                    stateDir = paths.state.path,
                    cacheDir = paths.cache.path,
                    runtimeDir = paths.runtime.path,
                    tunFd = fd,
                    network = network,
                    localNetwork = side.localNetwork,
                    deviceName = app.deviceName,
                ),
                this,
            )
            running = true
            val power = getSystemService(PowerManager::class.java)
            kernelUpdatePowerSaving(power.isDeviceIdleMode || power.isPowerSaveMode)
            if (requested != generation) return
            planReminders(kernelExpiries())
            // Not when a stop already waits behind this.
            main.post {
                if (requested == generation && side.settings.wantRunning) {
                    up(VpnState.Phase.Running(started.controlSocket, apps, startedMs))
                }
            }
        } catch (e: Exception) {
            // One given up while it started failed at nothing: the stop waits behind this.
            if (requested == generation && side.settings.wantRunning) failed(VpnFailure.of(e), requested)
        } finally {
            startup = null
        }
    }

    /** Opens the interface anew when the routes [snapshot] asks for differ: they leave out the
     * subnet the phone is on. The system swaps it in place, and the kernel keeps every connection. */
    private fun reroute(snapshot: NetworkSnapshot, requested: Int) {
        val (plan, apps) = opened ?: return
        // Between two networks the routes stay as they are: the next one is about to come.
        if (snapshot.`interface` == null) return
        val paths = side.paths
        // A file being edited may not read just now; the interface it has goes on.
        val routes = runCatching { kernelTunPlan(paths.config.path, paths.state.path, snapshot) }.getOrNull()?.routes ?: return
        if (routes == plan.routes || requested != generation) return
        val next = plan.copy(routes = routes)
        try {
            kernelTunReplaced(establish(next, apps, snapshot))
            opened = next to apps
        } catch (e: Exception) {
            Log.w("Rivulet", "cannot open the interface anew", e)
            kernelStop()
            running = false
            bringUp(requested)
        }
    }

    /** Declares the interface to the system as [plan] says, for [apps], and returns its descriptor. */
    private fun establish(plan: TunPlan, apps: AppScope, network: NetworkSnapshot): Int {
        val b = Builder().setSession(plan.interfaceName ?: getString(R.string.app_name)).setMtu(plan.mtu.toInt())
        for (a in plan.addresses) b.addAddress(a.address, a.prefixLength.toInt())
        for (r in plan.routes) b.addRoute(r.address, r.prefixLength.toInt())
        for (d in plan.dnsServers) b.addDnsServer(d)
        if (plan.allowOtherFamilies) {
            // Families without a route bypass the interface instead of being blocked.
            val v6 = plan.routes.any { it.address.contains(':') }
            val v4 = plan.routes.any { !it.address.contains(':') }
            if (!v4) b.allowFamily(OsConstants.AF_INET)
            if (!v6) b.allowFamily(OsConstants.AF_INET6)
        }
        try {
            when (apps.mode) {
                AppScope.Mode.All -> {}
                // A list with nobody on it would mean every app; with this one alone, none other.
                AppScope.Mode.Only -> apps.packages.ifEmpty { listOf(packageName) }.forEach(b::addAllowedApplication)
                AppScope.Mode.Except -> apps.packages.forEach(b::addDisallowedApplication)
            }
        } catch (e: PackageManager.NameNotFoundException) {
            // Removed between the look and the call.
            throw VpnFailure(VpnFailure.APP_REMOVED, e.message)
        }
        // Metering follows the network underneath, as [networkChanged] says while it runs.
        network.underlyingNetworks?.let { b.setUnderlyingNetworks(it) }
        b.setConfigureIntent(openApp(this))
        val pfd = b.establish() ?: throw VpnFailure(VpnFailure.NOT_ALLOWED)
        return pfd.detachFd()
    }

    private val TunPlan.appScope: AppScope
        get() = when {
            includePackage.isNotEmpty() -> AppScope(AppScope.Mode.Only, includePackage)
            excludePackage.isNotEmpty() -> AppScope(AppScope.Mode.Except, excludePackage)
            else -> AppScope()
        }

    /** When the subscriptions end, for the time no kernel runs. */
    private fun planReminders(expiries: List<SubscriptionExpiry>?) {
        if (expiries == null) return
        runCatching {
            side.expiries.plan(expiries.map {
                ExpiryReminders.Expiry(it.name, it.expireMs.toLong(), it.aheadMs?.toLong(), it.managed)
            })
        }.onFailure { Log.w("Rivulet", "cannot schedule expiry reminders", it) }
    }

    /** Said before the kernel ends: the pages see its socket close, and would take a kernel that
     * is still wanted for one that broke. */
    private fun switchedOff() {
        if (destroyed) return
        side.vpn.switchedOff()
        cancelStartup()
        side.runtime.phase = VpnState.Phase.Stopping
        // On its way to them now, not after this.
        Snapshot.sendApplyNotifications()
        val requested = generation
        onKernel { bringDown(requested) }
    }

    private fun cancelStartup() {
        generation++
        startup?.cancel()
    }

    private fun stopKernel() {
        if (!running) return
        // Release the VPN before reading expiries. An alarm failure must
        // never keep the kernel alive or prevent its final state being saved.
        val expiries = try {
            kernelPrepareStop()
        } finally {
            kernelStop()
            running = false
            opened = null
        }
        planReminders(expiries)
    }

    private fun bringDown(requested: Int) {
        stopKernel()
        main.post {
            if (requested != generation) return@post
            // Switched on again meanwhile: that start waits behind this.
            side.runtime.phase = if (side.settings.wantRunning) VpnState.Phase.Starting else VpnState.Phase.Stopped
            Snapshot.sendApplyNotifications()
            if (!side.settings.wantRunning) down()
        }
    }

    private fun failed(why: VpnFailure, requested: Int = generation) {
        main.post {
            if (requested != generation) return@post
            side.runtime.phase = VpnState.Phase.Failed(why.said, why.detail)
            down()
        }
    }

    // MARK: - Main thread

    private fun up(phase: VpnState.Phase.Running) {
        side.runtime.phase = phase
        side.runtime.asked = ::isAlwaysOn
        stays = false
        side.vpn.cameUp()
        VpnKeeper.start(this)
        side.settings.upMs = phase.startedMs
        side.notifier.started()
        side.store.reconnect()
        demand?.cancel()
        // Each second of traffic wakes the kernel and this process: only for someone who sees it.
        demand = scope.launch {
            snapshotFlow { screen.on && side.settings.speedInNotification }.collect { side.store.setDemand(DEMAND, it) }
        }
        speed?.cancel()
        speed = scope.launch {
            // Posted again only when the text changes, an idle connection costs no updates, or once
            // the system lets it be seen.
            snapshotFlow {
                val rate = side.store.seconds.lastOrNull()?.takeIf { side.settings.speedInNotification }
                    ?.let { Traffic.rate(it, System.currentTimeMillis()) }
                val text = rate?.let { "↓ ${Format.rate(it.down)} · ↑ ${Format.rate(it.up)}" } ?: tr(S.running)
                Triple(text, title(side.store), side.notified)
            }.distinctUntilChanged().collect { (text, title) ->
                shown = notification(text, title)
                getSystemService(NotificationManager::class.java).notify(NOTIFICATION_ID, shown)
            }
        }
        location?.cancel()
        location = scope.launch {
            // A rule on the Wi-Fi name came or went, or the app was opened, which is when the
            // system lets the location type be taken.
            snapshotFlow { side.wifiNames.backgroundWanted to side.wifiNames.checks }.collect { (wanted, _) ->
                if (wanted != locating) shown?.let { n -> runCatching { toForeground(n) } }
            }
        }
    }

    private fun down() {
        VpnKeeper.stop(this)
        side.runtime.asked = null
        side.notifier.stopped()
        side.localNetwork.stopped()
        demand?.cancel()
        speed?.cancel()
        location?.cancel()
        side.store.setDemand(DEMAND, false)
        stopForeground(STOP_FOREGROUND_REMOVE)
        if (stays) getSystemService(NotificationManager::class.java).notify(STOPPED_ID, stopped())
        stopSelf(last)
    }

    private val NetworkSnapshot.underlyingNetworks: Array<Network>?
        get() = connection?.let { arrayOf(Network.fromNetworkHandle(it)) }

    private fun networkChanged(snapshot: NetworkSnapshot) {
        val requested = generation
        onKernel {
            if (!running || requested != generation || !side.settings.wantRunning) return@onKernel
            // A change during establish() must reach the new VPN, not the one being replaced.
            setUnderlyingNetworks(snapshot.underlyingNetworks)
            kernelNetworkChanged(snapshot)
            reroute(snapshot, requested)
        }
    }

    private fun notification(text: String, title: String?): Notification {
        val stop = PendingIntent.getService(
            this, 1, Intent(this, RivuletVpnService::class.java).setAction(ACTION_STOP).putExtra(EXTRA_STAYS, true), PendingIntent.FLAG_IMMUTABLE,
        )
        return Notification.Builder(this, CHANNEL)
            .setSmallIcon(R.drawable.ic_stat_rivulet)
            .setContentTitle(title ?: "Rivulet")
            .setContentText(text)
            .setContentIntent(openApp(this))
            .setOngoing(true)
            .setOnlyAlertOnce(true)
            .setShowWhen(false)
            .setCategory(Notification.CATEGORY_SERVICE)
            .setForegroundServiceBehavior(Notification.FOREGROUND_SERVICE_IMMEDIATE)
            .addAction(Notification.Action.Builder(null, tr(S.stop), stop).build())
            .build()
    }

    /** After 停止 on the notification: 启动 in its place, until used or swiped away. */
    private fun stopped(): Notification {
        val problem = (side.runtime.phase as? VpnState.Phase.Failed)?.message
        // The system's consent is asked for by a page only: gone once another VPN took over.
        val start = if (prepare(this) == null) {
            PendingIntent.getForegroundService(
                this, 3, Intent(this, RivuletVpnService::class.java).setAction(ACTION_START).putExtra(EXTRA_STAYS, true), PendingIntent.FLAG_IMMUTABLE,
            )
        } else {
            PendingIntent.getActivity(
                this, 3, Intent(this, MainActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP).putExtra(MainActivity.EXTRA_START, true), PendingIntent.FLAG_IMMUTABLE,
            )
        }
        return Notification.Builder(this, CHANNEL)
            .setSmallIcon(R.drawable.ic_stat_rivulet)
            .setContentTitle(if (problem != null) tr(S.didn_t_start) else tr(S.stopped))
            .setContentText(problem)
            .setStyle(problem?.let { Notification.BigTextStyle().bigText(it) })
            .setContentIntent(openApp(this))
            .setAutoCancel(true)
            .setShowWhen(false)
            .setCategory(Notification.CATEGORY_SERVICE)
            .addAction(Notification.Action.Builder(null, tr(S.start), start).build())
            .build()
    }

    companion object {
        /** A new service can start while the previous one's onDestroy still has work queued. */
        private val kernel = Executors.newSingleThreadExecutor { Thread(it, "rivulet-kernel") }

        const val ACTION_START = "dev.rivulet.app.START"
        const val ACTION_STOP = "dev.rivulet.app.STOP"
        const val ACTION_RESTART = "dev.rivulet.app.RESTART"
        const val CHANNEL = "vpn"
        const val NOTIFICATION_ID = 1
        const val STOPPED_ID = 2

        /** From the notification's own button. */
        const val EXTRA_STAYS = "stays"
        private const val DEMAND = "notification"

        fun start(context: Context) {
            context.startForegroundService(Intent(context, RivuletVpnService::class.java).setAction(ACTION_START))
        }

        fun restart(context: Context) {
            context.startService(Intent(context, RivuletVpnService::class.java).setAction(ACTION_RESTART))
        }

        fun stop(context: Context) {
            context.startService(Intent(context, RivuletVpnService::class.java).setAction(ACTION_STOP))
        }

        /** The mode and the node most of the traffic goes through: `规则模式 · 香港 01`. */
        fun title(store: KernelStore): String? {
            val mode = store.runtime?.mode ?: return null
            val node = store.summary.exit(mode)?.let(store::node)?.takeUnless { mode == "direct" && store.isDirect(it) }
            return listOfNotNull(tr(S.current_mode, Labels.mode(mode)), node?.let { shortName(Labels.outbound(it), store.summary.subscriptions) }).joinToString(" · ")
        }

        fun openApp(context: Context): PendingIntent = PendingIntent.getActivity(
            context, 0, Intent(context, MainActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP),
            PendingIntent.FLAG_IMMUTABLE,
        )

        fun createChannel(context: Context) {
            val channel = NotificationChannel(CHANNEL, tr(S.vpn_status), NotificationManager.IMPORTANCE_LOW).apply {
                description = tr(S.shows_network_speed_in_a_persistent_notification)
                setShowBadge(false)
            }
            context.getSystemService(NotificationManager::class.java).createNotificationChannel(channel)
        }
    }
}
