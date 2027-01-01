package dev.rivulet.app.model

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import dev.rivulet.app.logic.ExitNodeText
import dev.rivulet.app.logic.PeerPing
import dev.rivulet.app.logic.PeerText
import dev.rivulet.app.logic.TailscaleFilter
import dev.rivulet.control.Methods
import dev.rivulet.control.TailscaleLogin
import dev.rivulet.control.TailscalePeer
import dev.rivulet.control.TailscalePing
import dev.rivulet.control.TailscaleSetExitNode
import dev.rivulet.control.TailscaleState
import dev.rivulet.control.TailscaleStatus
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.launch

/**
 * The Tailscale page and a peer's details (the macOS App's `TailscalePage` state and
 * `TailscaleActions`): which endpoint is shown, the filter, the peer opened, pings, and the
 * exit node and login actions.
 */
class TailscaleModel(val store: KernelStore, private val scope: CoroutineScope) {
    var search by mutableStateOf("")
    var filter by mutableStateOf(TailscaleFilter())

    /** The last ping of each peer, by `id`. */
    var pings: Map<String, PeerPing> by mutableStateOf(emptyMap())
        private set

    /** A new endpoint's login: asked for once it waits for one, its page opened once it comes. */
    var loggingIn: String? by mutableStateOf(null)
        private set
    private var loginAsked: String? = null

    /** The endpoint [name] was just added: its login follows ([continueLogin]). */
    fun added(name: String) {
        loggingIn = name
        loginAsked = null
    }

    /** The endpoint [name] goes again. */
    fun forget(name: String) {
        if (loggingIn == name) loggingIn = null
        loginFailures = loginFailures - name
    }

    /** The endpoint's status; null while a new one has none yet. */
    fun status(name: String): TailscaleStatus? = store.tailscale.firstOrNull { it.name == name }

    /** The peers the list shows: filtered, online first. */
    fun shown(name: String): List<TailscalePeer> =
        status(name)?.peers.orEmpty().filter { filter.keeps(it) && PeerText.matches(it, search) }.sortedWith(PeerText.listOrder)

    val narrowed: Boolean get() = !filter.isEmpty || search.isNotBlank()

    fun peer(name: String, id: String): TailscalePeer? = status(name)?.peers?.firstOrNull { it.id == id }

    /** The endpoint and peer a log line or another page names, or null. */
    fun find(named: String): Pair<String, String>? {
        for (ts in store.tailscale) ts.peers.firstOrNull { PeerText.named(it, named) }?.let { return ts.name to it.id }
        return null
    }

    /** Goes on with a new endpoint's login as its status arrives: asks the kernel for the login
     * page once it waits for one, and gives back the page's address once there. */
    fun continueLogin(): String? {
        val name = loggingIn ?: return null
        val s = status(name) ?: return null
        when (s.state) {
            TailscaleState.NeedsLogin -> {
                s.loginUrl?.let {
                    loggingIn = null
                    return it
                }
                if (loginAsked != name) {
                    loginAsked = name
                    login(name)
                }
            }
            TailscaleState.Running, TailscaleState.NeedsApproval -> loggingIn = null
            else -> Unit
        }
        return null
    }

    /** Why the last login request of each endpoint failed, by tag; shown by its button. It is
     * the request's own failure, apart from the endpoint's `error` (the kernel's last failure
     * reaching the control server, which it clears once it connects). */
    var loginFailures: Map<String, String> by mutableStateOf(emptyMap())
        private set

    fun login(tag: String) {
        loginFailures = loginFailures - tag
        scope.launch {
            try {
                store.putTailscale(store.connection.call(Methods.tailscaleLogin, TailscaleLogin(name = tag)))
            } catch (e: Exception) {
                loginFailures = loginFailures + (tag to KernelStore.message(e))
            }
        }
    }

    /** Pings a peer once over disco (`tailscale.ping`). */
    fun ping(peer: TailscalePeer, tag: String) {
        val id = peer.id
        pings = pings + (id to PeerPing.Running)
        scope.launch {
            pings = try {
                pings + (id to PeerPing.Answered(store.connection.call(Methods.tailscalePing, TailscalePing(peer = peer.name, name = tag))))
            } catch (e: Exception) {
                pings + (id to PeerPing.Failed(KernelStore.message(e)))
            }
        }
    }

    /** Chooses [peer] as the exit node at runtime (`tailscale.set_exit_node`), or, with null,
     * drops the choice so this device's `exit_node` setting applies again. The setting is
     * not changed; the choice lasts across restarts until dropped. */
    fun setExitNode(peer: TailscalePeer?, tag: String) = setExitNode(TailscaleSetExitNode(node = peer?.name, name = tag))

    /** Uses no exit node, whatever this device's settings say, until undone. */
    fun turnOffExitNode(tag: String) = setExitNode(TailscaleSetExitNode(off = true, name = tag))

    /** Uses [peer] as the exit node: dropping the runtime choice when this device's settings
     * already name it, else choosing it. */
    fun useExitNode(peer: TailscalePeer, status: TailscaleStatus) =
        setExitNode(if (ExitNodeText.isConfigured(peer, status)) null else peer, status.name)

    /** The exit node menu's choice: a device, or none. None over the one in this device's settings
     * is a choice of its own; with none there it drops the app's choice. */
    fun chooseExitNode(peer: TailscalePeer?, status: TailscaleStatus) = when {
        peer != null -> useExitNode(peer, status)
        status.configuredExitNode != null -> turnOffExitNode(status.name)
        else -> setExitNode(null, status.name)
    }

    private fun setExitNode(request: TailscaleSetExitNode) {
        store.actionError = null
        scope.launch {
            try {
                store.putTailscale(store.connection.call(Methods.tailscaleSetExitNode, request))
            } catch (e: Exception) {
                store.actionError = tr(S.couldn_t_change_exit_node, KernelStore.message(e))
            }
        }
    }
}
