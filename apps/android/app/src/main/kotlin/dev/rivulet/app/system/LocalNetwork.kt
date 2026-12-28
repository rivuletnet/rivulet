package dev.rivulet.app.system

import android.Manifest
import android.annotation.SuppressLint
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.provider.Settings
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.core.content.ContextCompat
import androidx.core.net.toUri
import dev.rivulet.app.logic.Notices
import dev.rivulet.app.model.AppSettings
import dev.rivulet.app.model.LocalNetworkAccess
import dev.rivulet.app.vpn.VpnSettings
import dev.rivulet.app.vpn.VpnState

/** Without the permission the system drops what the kernel sends to the network's own subnets. */
private fun allowed(context: Context, demanded: Boolean) =
    !demanded || ContextCompat.checkSelfPermission(context, LocalNetwork.PERMISSION) == PackageManager.PERMISSION_GRANTED

/** Before Android 17 every app may reach the local network. */
private val DEMANDED = Build.VERSION.SDK_INT >= 37

/**
 * Follows what the local network permission keeps from the kernel, in the VPN's process. Without it
 * a connection to the network's own subnets only times out; the kernel tells which addresses it
 * reaches there ([reached]). A grant holds at once, without a restart; when it is taken back the
 * system ends the app's processes.
 */
class LocalNetworkWatch(
    private val context: Context,
    private val settings: VpnSettings,
    private val notifier: AttentionNotifier,
    private val demanded: Boolean = DEMANDED,
) : dev.rivulet.embed.LocalNetwork {
    private val main = Handler(Looper.getMainLooper())

    /** The address last blocked since the VPN started. */
    var blocked: VpnState.Blocked? by mutableStateOf(null)
        private set

    /** The permission may have changed in the system's settings. */
    fun recheck() {
        if (!allowed(context, demanded)) return
        blocked = null
        settings.localNetworkNotified = false
        notifier.localNetworkAllowed()
    }

    /** The kernel, on its own threads. */
    override fun reached(address: String) {
        if (allowed(context, demanded)) return
        main.post {
            if (allowed(context, demanded)) return@post
            blocked = VpnState.Blocked(address, blocked?.sinceMs ?: System.currentTimeMillis())
            if (settings.localNetworkNotified) return@post
            settings.localNetworkNotified = notifier.localNetworkBlocked(address)
        }
    }

    /** The VPN stopped: apps reach the local network themselves. */
    fun stopped() {
        blocked = null
    }
}

/** Asks for the local network permission, and tells on the pages what goes without it. */
class LocalNetwork(
    private val context: Context,
    private val settings: AppSettings,
    /** What was blocked last. */
    private val blocked: () -> VpnState.Blocked?,
    /** Has the VPN's process look again. */
    private val lookAgain: () -> Unit,
    private val demanded: Boolean = DEMANDED,
) : LocalNetworkAccess {
    /** The system's request is to be shown, by the activity, which then calls [answered]. */
    var asking by mutableStateOf(false)
        private set

    override val note: Notices.Note? get() = blocked()?.let { Notices.localNetwork(it.address, it.sinceMs) }

    val granted: Boolean get() = allowed(context, demanded)

    /** Whether to ask for the permission where it is needed first: until the user has answered. */
    fun askFirst(): Boolean = !granted && !settings.localNetworkAsked

    override fun allow() {
        if (granted) return recheck()
        if (!settings.localNetworkRefused) {
            asking = true
            return
        }
        context.startActivity(
            Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, "package:${context.packageName}".toUri()).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
        )
    }

    /** The user answered the request; [canAskAgain] is whether the system would show it again. */
    fun answered(canAskAgain: Boolean) {
        asking = false
        settings.localNetworkAsked = true
        settings.localNetworkRefused = !granted && !canAskAgain
        recheck()
    }

    /** The request ended without an answer. */
    fun unanswered() {
        asking = false
    }

    /** The permission may have changed in the system's settings. */
    fun recheck() {
        if (granted) settings.localNetworkRefused = false
        lookAgain()
    }

    companion object {
        /** A name that says nothing before Android 17, where nobody asks for it. */
        @SuppressLint("InlinedApi")
        const val PERMISSION = Manifest.permission.ACCESS_LOCAL_NETWORK
    }
}
