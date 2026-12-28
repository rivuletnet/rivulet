package dev.rivulet.app.vpn

import android.app.ActivityManager
import android.app.ApplicationExitInfo
import android.app.ForegroundServiceStartNotAllowedException
import android.content.Context
import android.net.VpnService
import android.os.Build
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue

/** What the VPN service is doing, shared within its process. */
class KernelRuntime {
    /** Changed on the main thread only. */
    var phase: VpnState.Phase by mutableStateOf(VpnState.Phase.Stopped)

    /** When the user last switched the VPN on, Unix ms. */
    var since: Long? by mutableStateOf(null)

    /** Whether the system keeps the VPN on; false while no service runs to ask. */
    var alwaysOn by mutableStateOf(false)
        private set

    /** Asks the service that runs. */
    var asked: (() -> Boolean)? = null
        set(value) {
            field = value
            look()
        }

    fun look() {
        alwaysOn = runCatching { asked?.invoke() }.getOrNull() == true
    }
}

/**
 * Starts and stops [RivuletVpnService] from the VPN's process, where no page can ask for the
 * system's consent: the quick settings' switch, the start of the phone, the system's restart
 * after the process was killed.
 */
class VpnController(
    private val context: Context,
    private val runtime: KernelRuntime,
    private val settings: VpnSettings,
    private val clock: () -> Long = System::currentTimeMillis,
    /** Whether there is a configuration to start with. */
    private val configured: () -> Boolean,
) {
    private val wanted: Boolean
        get() = runtime.phase == VpnState.Phase.Starting || runtime.phase is VpnState.Phase.Running

    /** Ended with its process and did not come back: told where the app is opened next, until it
     * runs again. */
    var lostMs: Long? by mutableStateOf(null)
        private set

    /** The app was opened: a VPN the user left on and that is down comes back at once, without
     * waiting for the system to restart its process. One that ended [OFTEN] times in the last
     * minute is left to the system, which waits longer each time. */
    fun opened() {
        if (runtime.phase != VpnState.Phase.Stopped) return
        val since = clock() - 60_000
        if (exits(OFTEN).count { it.timestamp >= since && it.reason !in BY_HAND } < OFTEN && resume()) return
        lookBack()
    }

    /** Looks once for each run whether it ended without anybody asking. After a crash the user can
     * close the app for good in the system's dialog, and nobody says that the VPN went with it. */
    fun lookBack() {
        if (wanted || !settings.wantRunning || settings.lostUpMs == settings.upMs) return
        val end = lastExit()?.takeIf { it.reason !in BY_HAND } ?: return
        settings.lostUpMs = settings.upMs
        lostMs = end.timestamp
    }

    /** The VPN is up, whoever started it. */
    fun cameUp() {
        lostMs = null
    }

    fun start() {
        switchedOn()
        RivuletVpnService.start(context)
    }

    /** Whoever asked for it: a page, the switch in the quick settings, the system. */
    fun switchedOn() {
        settings.wantRunning = true
        if (wanted) return
        runtime.since = clock()
        runtime.phase = VpnState.Phase.Starting
    }

    fun switchedOff() {
        settings.wantRunning = false
        lostMs = null
        VpnKeeper.stop(context)
    }

    /** Starts the VPN again with no page open, when the user left it running; false when it
     * stays off. */
    fun resume(): Boolean {
        if (wanted) return true
        if (endedByUser()) settings.wantRunning = false
        if (!settings.wantRunning || !configured() || VpnService.prepare(context) != null) return false
        return try {
            start()
            true
        } catch (e: ForegroundServiceStartNotAllowedException) {
            runtime.phase = VpnState.Phase.Failed(VpnFailure.IN_BACKGROUND, e.message)
            false
        }
    }

    fun stop() {
        if (runtime.phase == VpnState.Phase.Stopping) return
        switchedOff()
        if (wanted) RivuletVpnService.stop(context) else runtime.phase = VpnState.Phase.Stopped
    }

    /** Whether the user ended the app from the system's list of running apps since the VPN came up:
     * as good as 停止, though none of the app's code ran. Before Android 14 an update of the app
     * is recorded as the same. */
    private fun endedByUser(): Boolean = Build.VERSION.SDK_INT >= 34 && lastExit()?.reason == ApplicationExitInfo.REASON_USER_REQUESTED

    /** How the VPN's process last ended, if it did since the VPN came up. */
    private fun lastExit(): ApplicationExitInfo? = exits(1).firstOrNull()?.takeIf { it.timestamp >= settings.upMs }

    /** The last [count] ends of the VPN's process. The pages' has its own, which say nothing about
     * the VPN: the system clearing it out of memory is recorded as the user's wish. */
    private fun exits(count: Int): List<ApplicationExitInfo> =
        context.getSystemService(ActivityManager::class.java).getHistoricalProcessExitReasons(null, 0, 0)
            .filter { isVpnProcess(it.processName) }.take(count)

    companion object {
        private const val OFTEN = 3

        /** Ends that the user caused, or an update of the app did. */
        private val BY_HAND = setOf(
            ApplicationExitInfo.REASON_USER_REQUESTED, ApplicationExitInfo.REASON_USER_STOPPED,
            ApplicationExitInfo.REASON_PACKAGE_UPDATED, ApplicationExitInfo.REASON_PACKAGE_STATE_CHANGE,
        )

        fun isVpnProcess(name: String) = name.endsWith(":vpn")
    }
}
