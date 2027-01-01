package dev.rivulet.app.model

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import dev.rivulet.control.ErrorCode
import dev.rivulet.control.Methods
import dev.rivulet.control.RpcException
import dev.rivulet.control.TaildropCancel
import dev.rivulet.control.TaildropFile
import dev.rivulet.control.TaildropQuery
import dev.rivulet.control.TaildropReceived
import dev.rivulet.control.TaildropSend
import dev.rivulet.control.TaildropSendState
import dev.rivulet.control.TaildropSending
import dev.rivulet.control.TaildropTake
import dev.rivulet.control.TailscalePeer
import dev.rivulet.control.TailscaleStatus
import java.io.FileDescriptor
import java.util.UUID
import kotlin.coroutines.CoroutineContext
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/** A file saved from the kernel's inbox: its name in Downloads, the endpoint it came through and
 * who sent it, when. */
data class ReceivedFile(val name: String, val endpoint: String, val from: String?, val size: Long, val atMs: Long, val uri: String)

/** A file opened for sending: the descriptor passed to the kernel, closed once it has its own. */
class TaildropSource(val name: String, val size: Long, val fd: FileDescriptor, val close: () -> Unit)

/** Where received files go: the Android side ([dev.rivulet.app.system.AndroidTaildropFiles]). */
interface TaildropFiles {
    /** A received file being written, not yet visible to other apps. */
    interface Output {
        val fd: FileDescriptor

        /** Makes it visible; answers the name it was saved under (renamed when taken). */
        fun finish(): Saved

        fun discard()
    }

    class Saved(val name: String, val uri: String)

    fun create(name: String, size: Long): Output

    /** Tells the user a file arrived. */
    fun announce(saved: Saved, from: String?, size: Long)
}

/**
 * Files sent between devices of the tailnet (the macOS App's Taildrop part of `KernelStore`):
 * outgoing transfers as their last `taildrop_sending` event left them, and the kernel's inbox
 * emptied into Downloads whenever files wait in it, while the app is connected.
 */
class TaildropModel(private val store: KernelStore, private val scope: CoroutineScope) {
    /** Set by the application; without it, received files stay in the kernel's inbox. */
    var files: TaildropFiles? = null

    /** Where [files] are called (tests run them in place). */
    var io: CoroutineContext = Dispatchers.IO

    /** Outgoing transfers by identifier, oldest first. */
    var transfers: Map<String, TaildropSending> by mutableStateOf(emptyMap())
        private set

    /** Files saved since the app started, oldest first; the sender is the kernel's name for it. */
    var receivedFiles: List<ReceivedFile> by mutableStateOf(emptyList())
        private set

    private val order = ArrayDeque<String>()

    /** Who sent the files waiting, by endpoint and file name: every endpoint has its own inbox. */
    private val senders = mutableMapOf<Pair<String, String>, String>()

    /** Files that could not be saved, named alike; not tried again until the app restarts. */
    private val unsaved = mutableSetOf<Pair<String, String>>()
    private var collecting = false
    private var collectAgain = false

    /** Sends files to a device: each source goes to the kernel, which answers once the
     * transfer started and reports its progress in `taildrop_sending` events. */
    fun send(sources: List<TaildropSource>, peer: TailscalePeer, tag: String) {
        store.actionError = null
        for (src in sources) {
            val id = "app-" + UUID.randomUUID().toString().replace("-", "").take(16)
            track(TaildropSending(id = id, filename = src.name, sent = 0, size = src.size, state = TaildropSendState.Sending, name = tag, target = peer.name))
            scope.launch {
                try {
                    store.connection.call(Methods.tailscaleFileSend, TaildropSend(id = id, filename = src.name, name = tag, target = peer.id), src.fd, SEND_TIMEOUT_MS)
                } catch (e: Exception) {
                    val message = KernelStore.message(e)
                    transfers[id]?.let { track(it.copy(state = TaildropSendState.Failed, error = message)) }
                    store.actionError = tr(S.couldn_t_send, src.name, message)
                } finally {
                    src.close()
                }
            }
        }
    }

    fun cancel(t: TaildropSending) {
        scope.launch {
            try {
                store.connection.call(Methods.tailscaleFileCancel, TaildropCancel(id = t.id, name = t.name))
            } catch (e: Exception) {
                store.actionError = tr(S.couldn_t_cancel_transfer, KernelStore.message(e))
            }
        }
    }

    /** The latest transfer to [peer] through [endpoint]: another tailnet may have a device of the
     * same name. Reads [transfers] first, so a screen asking before any
     * transfer exists still follows them ([order] is not observable). */
    fun transferTo(peer: TailscalePeer, endpoint: String): TaildropSending? {
        val all = transfers
        return order.asReversed().firstNotNullOfOrNull { id -> all[id]?.takeIf { it.name == endpoint && it.target == peer.name } }
    }

    /** The files [peer] sent through [endpoint], newest first. */
    fun receivedFrom(peer: TailscalePeer, endpoint: String): List<ReceivedFile> =
        receivedFiles.filter { r -> r.endpoint == endpoint && r.from?.let { dev.rivulet.app.logic.PeerText.named(peer, it) } == true }.asReversed()

    /** A `taildrop_sending` event, or the app's own record of a transfer. */
    fun track(t: TaildropSending) {
        if (t.id !in transfers) {
            order.addLast(t.id)
            if (order.size > TRANSFER_LIMIT) transfers = transfers - order.removeFirst()
        }
        transfers = transfers + (t.id to t)
    }

    fun received(r: TaildropReceived) {
        senders[r.name to r.filename] = r.from
        collect()
    }

    /** Endpoint statuses read or updated: files may wait (some arrived while the app was away). */
    fun statusChanged(statuses: List<TailscaleStatus>) {
        if (statuses.any { (it.taildrop?.waiting ?: 0) > 0 }) collect()
    }

    /** Saves the files waiting in the kernel's inbox, one at a time. */
    fun collect() {
        if (!store.status.isOpen || files == null) return
        if (collecting) {
            collectAgain = true
            return
        }
        collecting = true
        scope.launch {
            try {
                do {
                    collectAgain = false
                    val list = runCatching { store.connection.call(Methods.tailscaleFileList, TaildropQuery()) }.getOrNull() ?: break
                    for (f in list) if (f.name to f.filename !in unsaved) save(f)
                } while (collectAgain)
            } finally {
                collecting = false
            }
        }
    }

    private suspend fun save(f: TaildropFile) {
        val files = files ?: return
        try {
            val out = withContext(io) { files.create(f.filename, f.size) }
            try {
                store.connection.call(Methods.tailscaleFileTake, TaildropTake(filename = f.filename, name = f.name), out.fd, TAKE_TIMEOUT_MS)
            } catch (e: Exception) {
                withContext(io) { out.discard() }
                // Another client (the command line) took it first.
                if (e is RpcException && e.code == ErrorCode.NOT_FOUND) return
                throw e
            }
            val saved = withContext(io) { out.finish() }
            val from = senders.remove(f.name to f.filename)
            receivedFiles = (receivedFiles + ReceivedFile(saved.name, f.name, from, f.size, System.currentTimeMillis(), saved.uri)).takeLast(RECEIVED_LIMIT)
            store.addRecent(RecentItem.Tone.Quiet, tr(S.received_file, saved.name, from?.let { tr(S.from_suffix, it) } ?: ""), null)
            files.announce(saved, from, f.size)
        } catch (e: Exception) {
            unsaved += f.name to f.filename
            store.actionError = tr(S.couldn_t_save_received_file, f.filename, KernelStore.message(e))
        }
    }

    companion object {
        const val SEND_TIMEOUT_MS = 30_000L
        const val TAKE_TIMEOUT_MS = 600_000L
        const val TRANSFER_LIMIT = 50
        const val RECEIVED_LIMIT = 100
    }
}
