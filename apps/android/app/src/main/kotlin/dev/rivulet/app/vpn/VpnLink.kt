package dev.rivulet.app.vpn

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import android.app.Service
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.ServiceConnection
import android.os.Debug
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.os.ParcelFileDescriptor
import android.os.RemoteException
import android.util.Log
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import dev.rivulet.app.RivuletApplication
import dev.rivulet.app.model.ConfigFolder
import dev.rivulet.app.model.KernelStore
import dev.rivulet.control.RivuletJson
import java.io.File
import java.io.IOException
import java.util.concurrent.CompletableFuture
import java.util.concurrent.ExecutionException
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import java.util.concurrent.TimeoutException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/** The pages' way to the VPN's process: what it does, and what only it may do. */
interface VpnLink : ConfigFolder {
    /** Null until its process has told, and while that is being started again. */
    val state: VpnState?

    /** Since when [state] is known, or since when it is not, Unix ms. */
    val sinceMs: Long

    /** Its process has not answered for long. */
    val silent: Boolean

    /** What its process uses of memory, as last [weigh]ed. */
    val memory: Long?

    /** Reads [memory] anew, which walks all of it: for a page that shows it only. */
    fun weigh()

    fun used(inUse: Boolean)

    fun recheck()

    fun set(setting: String, on: Boolean)

    /** The kernel's answer while it does not run; blocking. */
    fun answer(method: String, params: String): String
}

/** What this process uses of memory, with its share of what it has in common with others: what the
 * system's settings and `dumpsys meminfo` say, and what adds up. Blocking. */
fun ownMemory(): Long = Debug.getPss() * 1024

/** Both halves in one process: the sample kernel and the tests. */
class SideLink(private val side: VpnSide) : VpnLink, ConfigFolder by ConfigFolder.Files {
    override val state: VpnState get() = side.state
    override val sinceMs = System.currentTimeMillis()
    override val silent get() = false
    override var memory: Long? by mutableStateOf(null)
        private set

    override fun weigh() {
        side.scope.launch { memory = withContext(Dispatchers.IO) { ownMemory() } }
    }

    override fun used(inUse: Boolean) = side.used(inUse)

    override fun recheck() = side.recheck()

    override fun set(setting: String, on: Boolean) = side.set(setting, on)

    override fun answer(method: String, params: String): String = side.answer(method, params)
}

/**
 * The VPN's process, as the pages reach it. Every change of the configuration is made there: by the
 * kernel while it runs, by [VpnSide.answer] while it does not. The lock that keeps the two apart
 * holds within a process only.
 */
class VpnLinkService : Service() {
    private val side get() = (application as RivuletApplication).side
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private val work = Executors.newCachedThreadPool()
    @Volatile private var watcher: IVpnWatcher? = null

    private val link = object : IVpnLink.Stub() {
        override fun watch(watcher: IVpnWatcher) = onMain {
            this@VpnLinkService.watcher = watcher
            // Pages that crashed are not in use.
            runCatching { watcher.asBinder().linkToDeath({ onMain { gone(watcher) } }, 0) }.onFailure { gone(watcher) }
            tell(side.state)
        }

        override fun used(inUse: Boolean) = onMain { side.used(inUse) }

        override fun recheck() = onMain { side.recheck() }

        override fun weigh() = work.execute { toWatcher { weighed(ownMemory()) } }

        override fun set(setting: String, on: Boolean) = onMain { side.set(setting, on) }

        override fun answer(method: String, params: ParcelFileDescriptor, answer: ParcelFileDescriptor) =
            reply(params, answer) { side.answer(method, it.decodeToString()).encodeToByteArray() }

        override fun keep(base: String, name: String, content: ParcelFileDescriptor, kept: ParcelFileDescriptor) =
            reply(content, kept) { side.beside(base).keep(base, name, it).encodeToByteArray() }

        override fun drop(base: String, name: String) = work.execute { runCatching { side.beside(base).drop(base, name) } }
    }

    /** One call after another, in the order they came. */
    private fun onMain(task: () -> Unit) {
        Handler(Looper.getMainLooper()).post(task)
    }

    private fun reply(input: ParcelFileDescriptor, output: ParcelFileDescriptor, make: (ByteArray) -> ByteArray) = work.execute {
        // Closed without a word, the other end says that it failed.
        ParcelFileDescriptor.AutoCloseOutputStream(output).use { out ->
            try {
                out.write(make(ParcelFileDescriptor.AutoCloseInputStream(input).use { it.readBytes() }))
            } catch (e: Exception) {
                Log.w("Rivulet", "cannot answer the page", e)
            }
        }
    }

    private fun gone(watcher: IVpnWatcher) {
        if (this.watcher?.asBinder() != watcher.asBinder()) return
        this.watcher = null
        side.used(false)
    }

    private fun tell(state: VpnState) = toWatcher { changed(RivuletJson.encodeToString(VpnState.serializer(), state)) }

    private fun toWatcher(what: IVpnWatcher.() -> Unit) {
        try {
            watcher?.what()
        } catch (_: RemoteException) {
        }
    }

    override fun onCreate() {
        super.onCreate()
        scope.launch { snapshotFlow { side.state }.collect(::tell) }
    }

    override fun onBind(intent: Intent?): IBinder = link

    override fun onDestroy() {
        scope.cancel()
        work.shutdown()
        super.onDestroy()
    }
}

/** The pages' end of [VpnLinkService]. It is bound as long as the pages' process lives, which brings
 * the VPN's process up with it, and again after it ended. */
class BoundLink(
    private val context: Context,
    private val scope: CoroutineScope,
    private val clock: () -> Long = System::currentTimeMillis,
    /** The VPN is up, as far as it was known not to be. */
    private val cameUp: () -> Unit,
) : VpnLink, ServiceConnection {
    override var state: VpnState? by mutableStateOf(null)
        private set
    override var sinceMs = clock()
        private set
    override var silent by mutableStateOf(false)
        private set
    override var memory: Long? by mutableStateOf(null)
        private set

    @Volatile private var peer = CompletableFuture<IVpnLink>()
    private var waiting: Job? = null
    private var inUse = false

    private val watcher = object : IVpnWatcher.Stub() {
        override fun changed(state: String) {
            val new = RivuletJson.decodeFromString(VpnState.serializer(), state)
            // The immediate dispatcher would let a later one overtake.
            scope.launch(Dispatchers.Main) { show(new) }
        }

        override fun weighed(bytes: Long) {
            scope.launch(Dispatchers.Main) { if (state != null) memory = bytes }
        }
    }

    fun connect() {
        unknown()
        context.bindService(Intent(context, VpnLinkService::class.java), this, Context.BIND_AUTO_CREATE)
    }

    private fun show(new: VpnState) {
        val before = state
        if (before == null) sinceMs = clock()
        waiting?.cancel()
        silent = false
        state = new
        if (new.phase is VpnState.Phase.Running && new.phase != before?.phase) cameUp()
    }

    private fun unknown() {
        state = null
        memory = null
        sinceMs = clock()
        waiting?.cancel()
        waiting = scope.launch {
            delay(PATIENCE_MS)
            silent = true
        }
    }

    override fun onServiceConnected(name: ComponentName, binder: IBinder) {
        val link = IVpnLink.Stub.asInterface(binder)
        try {
            // First of all, as a VPN that is down but wanted comes back with it.
            if (inUse) {
                link.used(true)
                // What was allowed in the system's settings before the app was opened.
                link.recheck()
            }
            link.watch(watcher)
        } catch (_: RemoteException) {
            return
        }
        peer.complete(link)
    }

    /** The VPN's process ended; the system starts it again for this binding. */
    override fun onServiceDisconnected(name: ComponentName) {
        peer = CompletableFuture()
        unknown()
    }

    /** The app was updated underneath: this binding is over for good. */
    override fun onBindingDied(name: ComponentName) {
        context.unbindService(this)
        peer = CompletableFuture()
        connect()
    }

    override fun used(inUse: Boolean) {
        this.inUse = inUse
        // Told on connecting otherwise.
        tell { used(inUse) }
    }

    override fun recheck() = tell { recheck() }

    override fun weigh() = tell { weigh() }

    override fun set(setting: String, on: Boolean) = tell { set(setting, on) }

    private fun tell(what: IVpnLink.() -> Unit) {
        val link = peer.getNow(null) ?: return
        try {
            link.what()
        } catch (_: RemoteException) {
        }
    }

    override fun answer(method: String, params: String): String =
        ask(params.encodeToByteArray()) { input, output -> answer(method, input, output) }.decodeToString()

    override fun keep(base: String, name: String, bytes: ByteArray): String =
        ask(bytes) { input, output -> keep(base, name, input, output) }.decodeToString()

    override fun drop(base: String, name: String) = tell { drop(base, name) }

    private fun ask(body: ByteArray, send: IVpnLink.(ParcelFileDescriptor, ParcelFileDescriptor) -> Unit): ByteArray {
        val (theirInput, ourOutput) = ParcelFileDescriptor.createPipe()
        val (ourInput, theirOutput) = ParcelFileDescriptor.createPipe()
        return ParcelFileDescriptor.AutoCloseInputStream(ourInput).use { answer ->
            ParcelFileDescriptor.AutoCloseOutputStream(ourOutput).use { out ->
                try {
                    // Theirs are copies: with these open the end of the answer would not show.
                    theirInput.use { i -> theirOutput.use { o -> link().send(i, o) } }
                    out.write(body)
                } catch (e: RemoteException) {
                    throw IOException(NO_ANSWER, e)
                }
            }
            answer.readBytes().ifEmpty { throw IOException(NO_ANSWER) }
        }
    }

    private fun link(): IVpnLink = try {
        peer.get(PATIENCE_MS, TimeUnit.MILLISECONDS)
    } catch (e: TimeoutException) {
        throw IOException(NO_ANSWER, e)
    } catch (e: ExecutionException) {
        throw IOException(NO_ANSWER, e)
    }

    private fun ByteArray.ifEmpty(other: () -> ByteArray) = if (isEmpty()) other() else this

    companion object {
        /** How long its process may take to come up. */
        const val PATIENCE_MS = 10_000L
        val NO_ANSWER: String get() = tr(S.core_didn_t_respond)
    }
}
