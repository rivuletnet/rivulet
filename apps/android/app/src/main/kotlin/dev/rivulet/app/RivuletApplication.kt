package dev.rivulet.app

import android.app.Activity
import android.app.Application
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import dev.rivulet.app.model.AppIdentities
import dev.rivulet.app.model.AppPackages
import dev.rivulet.app.model.AppSettings
import dev.rivulet.app.model.ConfigImport
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.runtime.snapshots.Snapshot
import dev.rivulet.app.model.EmbeddedLinks
import dev.rivulet.app.model.EmbeddedSharing
import dev.rivulet.app.model.GuideModel
import dev.rivulet.app.model.ImportFiles
import dev.rivulet.app.model.ImportModel
import dev.rivulet.app.model.KernelController
import dev.rivulet.app.model.KernelStore
import dev.rivulet.app.model.LinkCalls
import dev.rivulet.app.model.NearbyModel
import dev.rivulet.app.model.PairModel
import dev.rivulet.app.model.RestingConnection
import dev.rivulet.app.model.SampleController
import dev.rivulet.app.model.Sharing
import dev.rivulet.app.model.UpdateModel
import dev.rivulet.app.sample.SampleFiles
import dev.rivulet.app.sample.SampleKernel
import dev.rivulet.app.sample.SampleSharing
import dev.rivulet.app.logic.Notices
import dev.rivulet.app.system.NotificationChannels
import dev.rivulet.app.system.SystemPackages
import dev.rivulet.app.vpn.BoundLink
import dev.rivulet.app.vpn.KernelPaths
import dev.rivulet.app.vpn.LocalSocketTransport
import dev.rivulet.app.vpn.PageController
import dev.rivulet.app.vpn.SideLink
import dev.rivulet.app.vpn.VpnController
import dev.rivulet.app.vpn.VpnLink
import dev.rivulet.app.vpn.VpnSide
import dev.rivulet.app.vpn.VpnState
import dev.rivulet.control.RivuletJson
import dev.rivulet.control.RpcConnection
import androidx.compose.ui.graphics.asImageBitmap
import java.io.File
import java.util.concurrent.atomic.AtomicBoolean
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.MainScope
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import kotlinx.coroutines.withTimeoutOrNull
import kotlinx.serialization.json.JsonNull

/**
 * The app runs as two processes. The one of the VPN has the kernel and everything that goes on with
 * no page open ([side]); the other has the pages, a store of its own that talks to the kernel over the
 * control socket, and the [link] to the first. Debug builds with a `files/sample` file use the sample
 * kernel instead, for screenshots, with both halves in the pages' process:
 * `adb shell run-as dev.rivulet.app touch files/sample`.
 */
open class RivuletApplication : Application() {
    val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    lateinit var paths: KernelPaths
        private set

    /** The VPN's half; only in its process, and with the sample kernel. */
    lateinit var side: VpnSide
        private set

    // The pages' half, which the VPN's process never makes.
    lateinit var link: VpnLink
        private set
    lateinit var settings: AppSettings
        private set
    lateinit var vpn: PageController
        private set
    lateinit var store: KernelStore
        private set
    lateinit var controller: KernelController
        private set
    lateinit var wifiNames: dev.rivulet.app.system.WifiNameAsk
        private set
    lateinit var localNetwork: dev.rivulet.app.system.LocalNetwork
        internal set

    /** Debug, for screenshots: the page of the insight to open, as `MainActivity` names them. */
    var showing: String? by androidx.compose.runtime.mutableStateOf(null)

    /** The pages' connection to the kernel. */
    private lateinit var connection: RestingConnection

    /** No page has been on the screen for a little while: what only pages need goes. */
    var resting: Boolean by mutableStateOf(false)
        private set

    /** Counts the activities on the screen, the pages and the one files are shared to alike. */
    private val screens = object : ActivityLifecycleCallbacks {
        private var shown = 0
        private var leaving: Job? = null

        override fun onActivityStarted(activity: Activity) {
            shown++
            leaving?.cancel()
            resting = false
            connection.rest(false)
        }

        override fun onActivityStopped(activity: Activity) {
            if (--shown > 0) return
            leaving = scope.launch {
                // Turned, or back at once from another app, everything is as it was.
                delay(REST_AFTER_MS)
                resting = true
                connection.rest(true)
                AppIdentities.rest()
            }
        }

        override fun onActivityCreated(activity: Activity, savedInstanceState: Bundle?) {}
        override fun onActivityResumed(activity: Activity) {}
        override fun onActivityPaused(activity: Activity) {}
        override fun onActivitySaveInstanceState(activity: Activity, outState: Bundle) {}
        override fun onActivityDestroyed(activity: Activity) {}
    }

    /** Since when the app is in use, on the screen and in front; null while it is not. */
    var usedSinceMs: Long? by mutableStateOf(null)

    /** Where a notification asked the app to open, until the app shows it. */
    var opening: dev.rivulet.app.logic.Notices.Target? by androidx.compose.runtime.mutableStateOf(null)

    /** The import page's, while it is open over everything. Held here, so rotating the device
     * leaves what was typed and previewed. */
    var importing: ImportModel? by androidx.compose.runtime.mutableStateOf(null)
        private set
    private var importScope: CoroutineScope? = null

    /** Opens the import page: empty, or with a file another app shared or opened with Rivulet. */
    fun openImport(file: android.net.Uri? = null) {
        val model = openImport(store)
        file?.let(model::readFile)
    }

    /** Opens it to add nodes to the configuration of [store], the one in use or another; with none
     * there yet, to bring the first. */
    fun openAdding(store: KernelStore) {
        openImport(store, into = if (configured) store.profile ?: store.profileName ?: ConfigImport.DEFAULT else null)
    }

    private fun openImport(store: KernelStore, into: String? = null): ImportModel {
        closeImport()
        val scope = MainScope().also { importScope = it }
        return ImportModel(store, files, scope, pair = { code ->
            closeImport()
            openPairing(follow = true, code)
        }, into = into, open = sharing::open).also { importing = it }
    }

    fun closeImport() {
        importScope?.cancel()
        importing = null
    }

    /** Requests about paired devices and configurations, whether or not the kernel runs. */
    val links by lazy { LinkCalls(store, sample?.links ?: EmbeddedLinks(paths, importer, link), settled = ::settled) }

    /** Waits until the VPN has come up or is all the way down. */
    private suspend fun settled() {
        withTimeoutOrNull(15_000) {
            snapshotFlow { store.status.isOpen || link.state?.phase.let { it == VpnState.Phase.Stopped || it is VpnState.Phase.Failed } }.first { it }
        }
    }

    /** Whether there is a configuration to start with. */
    val configured: Boolean get() = store.status.isOpen || sample?.links?.names()?.isNotEmpty() ?: importer.any

    /** The first use, wherever it was left. */
    val guide: GuideModel by lazy { GuideModel(store, controller, settings, scope, files, pair = { openPairing(follow = true, it) }, open = sharing::open) { configured } }

    /** The pairing page's, while it is open over everything; held here as the import page's is. */
    var pairing: PairModel? by androidx.compose.runtime.mutableStateOf(null)
        private set
    private var pairScope: CoroutineScope? = null

    /** This phone's name in the system's settings; the model when the maker leaves it out. */
    private val phoneName: String
        get() = android.provider.Settings.Global.getString(contentResolver, android.provider.Settings.Global.DEVICE_NAME) ?: android.os.Build.MODEL.orEmpty()

    /** What other devices of a network call this phone when its settings name none: a name of
     * plain letters, or else the model. */
    val deviceName: String get() = phoneName.takeIf { n -> n.any { it.code < 128 && it.isLetterOrDigit() } } ?: android.os.Build.MODEL.orEmpty()

    /** Opens the page that pairs with another device, to [follow] a configuration of it or for
     * nothing more, with the [code] it shows when that was read. */
    fun openPairing(follow: Boolean, code: String? = null) {
        closePairing()
        val scope = MainScope().also { pairScope = it }
        pairing = PairModel(links, scope, phoneName, follow).also { m -> code?.let(m::edit) }
    }

    fun closePairing() {
        pairScope?.cancel()
        pairing = null
    }

    val sharing: Sharing by lazy { if (sampling) SampleSharing() else EmbeddedSharing(this) { localNetwork.granted } }

    /** Configurations given to and taken from devices nearby. */
    val nearby by lazy {
        NearbyModel(
            store, scope, sharing, files, localNetwork, { phoneName }, { configured }, { lastImport = it },
            received = { if (importing?.into == null) closeImport() },
        )
    }

    /** A newer version of the app. */
    val updates by lazy { UpdateModel(store, settings, scope, packages) { NotificationChannels.clear(this, Notices.Channel.Update) } }

    internal open val packages: AppPackages by lazy { SystemPackages(this) }

    /** How the last import went, until the pages show it. */
    var lastImport: ConfigImport.Result? by androidx.compose.runtime.mutableStateOf(null)

    val importer by lazy { ConfigImport(contentResolver, paths.config, paths.state, java.io.File(cacheDir, "import")) }

    private val files: ImportFiles by lazy { sample?.let { SampleFiles(importer, it) } ?: importer }

    /** Set when the sample kernel answers instead of the built-in one. */
    var sample: SampleKernel? = null
        private set

    /** Whether the sample kernel answers: debug builds with `files/sample`, and the tests. */
    val sampling by lazy { sampleMode() }

    protected open fun sampleMode(): Boolean = BuildConfig.DEBUG && File(filesDir, "sample").exists()

    /** The sites' icons, kept in [directory]. */
    private fun siteIcons(directory: File): dev.rivulet.app.model.SiteIcons {
        val image = dev.rivulet.app.system.SiteIconImage
        return dev.rivulet.app.model.SiteIcons(dev.rivulet.app.logic.SiteIconDisk(directory), { image.png(it) }, { png ->
            image.bitmap(png)?.let { dev.rivulet.app.model.SiteIcons.Icon(it.asImageBitmap(), image.opaqueCorners(it)) }
        })
    }

    /** Has every `snapshotFlow` hear of what changes. Compose sees to that from its first page on;
     * after the phone's start there is none, and the notification, the switch in the quick settings
     * and the Wi-Fi name follow the state all the same. */
    private fun tellOfChanges() {
        val main = Handler(Looper.getMainLooper())
        val due = AtomicBoolean()
        Snapshot.registerGlobalWriteObserver {
            if (due.compareAndSet(false, true)) {
                main.post {
                    due.set(false)
                    Snapshot.sendApplyNotifications()
                }
            }
        }
    }

    internal open fun systemLanguages(): List<java.util.Locale> {
        val list = if (android.os.Build.VERSION.SDK_INT >= 33) getSystemService(android.app.LocaleManager::class.java).systemLocales
            else resources.configuration.locales
        return List(list.size()) { list[it]!! }
    }

    override fun onConfigurationChanged(newConfig: android.content.res.Configuration) {
        super.onConfigurationChanged(newConfig)
        Language.refresh(this)
    }

    override fun onCreate() {
        super.onCreate()
        Language.refresh(this)
        dev.rivulet.app.logic.SchemaText.install(assets)
        tellOfChanges()
        paths = KernelPaths(this)
        paths.create()
        if (VpnController.isVpnProcess(getProcessName())) {
            side = VpnSide(this, scope, paths, importer, KernelStore(kernel(), scope, KernelStore.Reads.Notification))
            side.store.start()
        } else pages()
    }

    private fun kernel() = RpcConnection(LocalSocketTransport(paths.socket), scope)

    private fun pages() {
        settings = AppSettings(this)
        // A configuration that no guide brought in.
        if (!settings.onboarded && settings.guideStep.isEmpty() && paths.config.isFile) {
            settings.onboarded = true
            settings.guideDone = true
        }
        if (sampling) {
            // The sample kernel's configuration schema is the repository's, packed as an asset.
            val schema = runCatching { RivuletJson.parseToJsonElement(assets.open("config-schema.json").bufferedReader().readText()) }
                .getOrDefault(JsonNull)
            val sample = SampleKernel(schema = schema, scope = scope)
            sample.useDay(dev.rivulet.app.sample.SampleDay.Case.Calm)
            this.sample = sample
            connection = RestingConnection(sample)
            store = KernelStore(connection, scope)
            side = VpnSide(this, scope, paths, importer, store)
            link = SideLink(side)
            vpn = PageController(this, link)
            controller = SampleController(sample, lost = vpn::lostMs)
        } else {
            connection = RestingConnection(kernel())
            store = KernelStore(connection, scope)
            link = BoundLink(this, scope, cameUp = store::reconnect).also { it.connect() }
            vpn = PageController(this, link)
            controller = vpn
        }
        store.stopped = links
        store.folder = link
        store.freeNetwork = { dev.rivulet.app.system.onFreeNetwork(this) }
        store.taildrop.files = dev.rivulet.app.system.AndroidTaildropFiles(this, settings::filesNotified)
        wifiNames = dev.rivulet.app.system.WifiNameAsk(this, settings, link::recheck)
        store.wifiNames = wifiNames
        dev.rivulet.app.model.SiteIcons.shared = siteIcons(File(cacheDir, "site-icons"))
        localNetwork = dev.rivulet.app.system.LocalNetwork(this, settings, { link.state?.blocked }, link::recheck)
        store.localNetwork = localNetwork
        store.start()
        registerActivityLifecycleCallbacks(screens)
    }

    companion object {
        /** Well before the system stops the process of an app that was left. */
        const val REST_AFTER_MS = 5_000L
    }
}
