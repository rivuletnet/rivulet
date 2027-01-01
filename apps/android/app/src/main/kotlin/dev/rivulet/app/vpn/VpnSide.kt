package dev.rivulet.app.vpn

import android.app.Application
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.core.app.NotificationManagerCompat
import dev.rivulet.app.logic.Notices
import dev.rivulet.app.model.ConfigFolder
import dev.rivulet.app.model.ConfigImport
import dev.rivulet.app.model.KernelStore
import dev.rivulet.app.system.AttentionNotifier
import dev.rivulet.app.system.ExpiryReminders
import dev.rivulet.app.system.LocalNetworkWatch
import dev.rivulet.app.system.NotificationChannels
import dev.rivulet.app.system.WifiNames
import dev.rivulet.app.system.onFreeNetwork
import dev.rivulet.control.AppRelease
import dev.rivulet.control.Empty
import dev.rivulet.control.Methods
import dev.rivulet.control.call
import dev.rivulet.embed.offlineRequest
import java.io.File
import java.util.concurrent.atomic.AtomicInteger
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.launch

/**
 * The half of the app that goes on with no page open, in the process of [RivuletVpnService]: the
 * VPN's switch, what is kept about it, the notifications, and the configuration, which no other
 * process changes. The pages see it through [VpnLink]. Their crash, or the system clearing them out
 * of memory, leaves it alone.
 */
class VpnSide(private val app: Application, val scope: CoroutineScope, val paths: KernelPaths, val importer: ConfigImport, val store: KernelStore, network: (String) -> String? = store::networkName) {
    val runtime = KernelRuntime()
    val settings = VpnSettings(app)
    val vpn = VpnController(app, runtime, settings) { importer.any }

    /** The pages are in use, and tell themselves of what begins. */
    private var inUse = false
    val expiries = ExpiryReminders(app)
    val notifier = AttentionNotifier(app, network, { inUse }, on = settings::notifies, reminded = expiries::told)
    val localNetwork = LocalNetworkWatch(app, settings, notifier)
    val wifiNames = WifiNames(app, store, scope)

    /** The system shows the app's notifications. One posted before it did is gone. */
    var notified by mutableStateOf(notifies())
        private set

    private fun notifies() = NotificationManagerCompat.from(app).areNotificationsEnabled()

    init {
        NotificationChannels.takeOver(app)?.let { settings.set(Notices.Channel.TellsWhy.id, it) }
        store.conclusionSink = notifier
        store.freeNetwork = { onFreeNetwork(app) }
        store.updateSink = ::newVersion
        wifiNames.start()
    }

    val state: VpnState
        get() = VpnState(runtime.phase, runtime.since, vpn.lostMs, localNetwork.blocked, settings.startAtBoot, settings.speedInNotification, settings.tileAdded, settings.notificationsOff, runtime.alwaysOn)

    /** Each version is told of once: here, or by the pages while they are in use. */
    private fun newVersion(release: AppRelease?) {
        if (release == null) notifier.noUpdate()
        else if (settings.updateNotified != release.version && (inUse || notifier.update(release.version))) settings.updateNotified = release.version
    }

    fun used(inUse: Boolean) {
        this.inUse = inUse
        if (inUse) vpn.opened()
    }

    /** Changes a setting of [VpnSettings]. A notification that is turned off goes at once. */
    fun set(setting: String, on: Boolean) {
        settings.set(setting, on)
        if (!on) Notices.Channel.entries.firstOrNull { it.id == setting }?.let { NotificationChannels.clear(app, it) }
    }

    /** What may have changed in the system's settings: a permission, whether the VPN is always on. */
    fun recheck() {
        if (app is dev.rivulet.app.RivuletApplication) dev.rivulet.app.Language.refresh(app)
        runtime.look()
        notified = notifies()
        wifiNames.recheck()
        localNetwork.recheck()
    }

    /** The kernel's answer while it does not run. The embedded kernel does not start meanwhile. */
    fun answer(method: String, params: String): String {
        val long = method == Methods.updateCheck.name || method == Methods.updateDownload.name
        if (!long) return offline(method, params)
        fetching.incrementAndGet()
        try {
            check(runtime.phase != VpnState.Phase.Starting) { "the VPN starts" }
            return offline(method, params)
        } finally {
            fetching.decrementAndGet()
        }
    }

    private fun offline(method: String, params: String) = offlineRequest(paths.config.path, paths.state.path, paths.cache.path, method, params)

    /** Updates of the app looked for or downloaded by [answer], which can take minutes. */
    private val fetching = AtomicInteger()

    /** The VPN is about to start: ends what of [answer] would keep it waiting. Blocking. */
    fun makeWay() {
        while (fetching.get() > 0) {
            offline(Methods.updateCancel.name, "{}")
            Thread.sleep(20)
        }
    }

    /** The files beside [base], which must be one of the app's configurations. */
    fun beside(base: String): ConfigFolder {
        val folder = checkNotNull(paths.config.parentFile).canonicalFile
        require(File(base).canonicalFile.startsWith(folder)) { "not a configuration" }
        return ConfigFolder.Files
    }

    /** Tells of the subscriptions whose expiry has come near or passed. A kernel that runs does it
     * itself, but looks at the time only when something else happens: it is asked to look now. */
    fun remindOfExpiries() {
        expiries.due { r ->
            !store.status.isOpen && runtime.phase !is VpnState.Phase.Running && notifier.expiry(r)
        }
        if (store.status.isOpen) scope.launch { runCatching { store.connection.call(Methods.attentionList, Empty()) } }
    }
}
