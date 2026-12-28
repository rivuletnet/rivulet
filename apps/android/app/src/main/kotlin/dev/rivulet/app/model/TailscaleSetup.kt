package dev.rivulet.app.model

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import dev.rivulet.app.logic.EndpointKind
import dev.rivulet.app.logic.loggedIn
import dev.rivulet.control.TailscaleState
import dev.rivulet.control.TailscaleStatus
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.launch

/**
 * Setting up Tailscale: its endpoint is added once the user goes on to the login, and taken out
 * again without a question when they turn back before it is done. Being in the browser, in
 * another tab or away while the system ends the app is not turning back.
 */
class TailscaleSetup(
    private val store: KernelStore, private val settings: AppSettings,
    private val endpoints: EndpointModel, private val tailscale: TailscaleModel, private val scope: CoroutineScope,
) {
    /** The endpoint added here, until its login came through. */
    var pending: String? by mutableStateOf(settings.tailscalePending.ifEmpty { null })
        private set

    /** The configuration is being written. */
    var busy by mutableStateOf(false)
        private set

    /** The user turned back, or closed the app. */
    private var left = false

    fun status(): TailscaleStatus? = pending?.let(tailscale::status)

    /** Whether the login page is being asked for. */
    val asking: Boolean get() = pending != null && tailscale.loggingIn == pending && tailscale.loginFailures[pending] == null

    /** Adds the endpoint unless it is there and goes on to its login; [start] turns the VPN on
     * where it is off. */
    fun login(start: (() -> Unit)?) {
        if (busy) return
        left = false
        val there = pending?.takeIf { endpoints.component(it) != null }
        if (there != null) {
            tailscale.added(there)
            start?.invoke()
            return
        }
        busy = true
        endpoints.addTailscale { name ->
            busy = false
            if (name == null) return@addTailscale
            keep(name)
            if (left) {
                leave()
            } else {
                tailscale.added(name)
                start?.invoke()
            }
        }
    }

    /** The user turned back. The configuration says whether the endpoint is still there: until it
     * is read, this waits for [settle]. */
    fun leave() {
        left = true
        val name = pending ?: return
        if (busy || store.configPath == null) return
        busy = true
        scope.launch {
            if (store.status.isOpen) store.loadTailscale()
            if (tailscale.status(name)?.loggedIn != true) {
                tailscale.forget(name)
                val removal = EndpointRemoval(store, name, EndpointKind.TAILSCALE, store.configPath)
                removal.prepare()
                removal.remove()
            }
            if (tailscale.status(name)?.loggedIn == true || endpoints.component(name) == null) keep(null)
            // What could not be taken out stays until the app is opened anew.
            else left = false
            busy = false
        }
    }

    /** The app was closed since: what it left without a login goes once the kernel says so. */
    fun closed() {
        left = true
        settle()
    }

    /** Follows the endpoints' states and the configuration, which come in any order. */
    fun settle() {
        val name = pending ?: return
        // Taken out some other way meanwhile: one of that name added later is not this one.
        if (left && !busy && store.configPath != null && endpoints.component(name) == null) return keep(null)
        val status = status() ?: return
        if (status.loggedIn == true) keep(null)
        else if (left && status.state == TailscaleState.NeedsLogin) leave()
    }

    private fun keep(name: String?) {
        pending = name
        settings.tailscalePending = name.orEmpty()
    }
}
