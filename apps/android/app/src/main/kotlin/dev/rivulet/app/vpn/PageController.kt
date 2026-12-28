package dev.rivulet.app.vpn

import android.content.Context
import android.content.Intent
import android.net.VpnService
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import dev.rivulet.app.logic.AppScope
import dev.rivulet.app.model.KernelController

/**
 * The pages' switch of the VPN, which runs in another process. The first start asks for the VPN
 * permission: [permissionRequest] holds the system's dialog until the activity shows it and
 * reports back with [permissionResult].
 */
class PageController(private val context: Context, private val link: VpnLink) : KernelController {
    private val phase get() = link.state?.phase

    /** The system's VPN consent dialog, waiting to be shown. */
    var permissionRequest: Intent? by mutableStateOf(null)
        private set
    private var refused by mutableStateOf(false)

    override val known: Boolean get() = link.state != null

    override val stopping: Boolean get() = phase == VpnState.Phase.Stopping

    override val wanted: Boolean get() = phase == VpnState.Phase.Starting || phase is VpnState.Phase.Running

    /** From when the kernel could answer these pages. */
    override val since: Long? get() = link.state?.since?.let { maxOf(it, link.sinceMs) }

    override val problem: String?
        get() = when {
            refused -> VpnFailure.NOT_ALLOWED
            link.silent -> VpnFailure.SILENT
            else -> (phase as? VpnState.Phase.Failed)?.message
        }

    override val problemDetail: String? get() = (phase as? VpnState.Phase.Failed)?.detail?.takeUnless { refused }

    override val apps: AppScope? get() = (phase as? VpnState.Phase.Running)?.apps

    override val lostMs: Long? get() = link.state?.lostMs

    override fun start() {
        refused = false
        val consent = VpnService.prepare(context)
        if (consent != null) permissionRequest = consent else RivuletVpnService.start(context)
    }

    override fun restart() = RivuletVpnService.restart(context)

    fun permissionResult(granted: Boolean) {
        permissionRequest = null
        if (granted) start() else refused = true
    }

    override fun stop() {
        refused = false
        RivuletVpnService.stop(context)
    }
}
