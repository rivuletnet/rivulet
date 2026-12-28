package dev.rivulet.app.model

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import dev.rivulet.app.logic.AppScope
import dev.rivulet.app.logic.Format
import dev.rivulet.app.logic.ProblemWords
import dev.rivulet.app.sample.SampleKernel
import dev.rivulet.app.vpn.VpnFailure
import dev.rivulet.control.ConnectionStatus

/**
 * Starts and stops the kernel. With the kernel built in, starting means starting the VPN
 * service (which asks for the VPN permission the first time); before that, the sample
 * kernel stands in.
 */
interface KernelController {
    /** Whether it is known what the kernel does: not while the process it runs in is being reached. */
    val known: Boolean get() = true

    /** Whether the user switched the kernel on. */
    val wanted: Boolean
    val stopping: Boolean get() = false

    /** When it was last switched on, Unix ms. */
    val since: Long?

    /** Why the last start failed, in words; null when it did not. */
    val problem: String?

    /** What the kernel or the system said of it, when that is more. */
    val problemDetail: String? get() = null

    /** When it ended though nobody stopped it, and nothing brought it back; null otherwise. */
    val lostMs: Long? get() = null

    /** The apps the running VPN was built for; null while none runs. */
    val apps: AppScope?

    fun start()

    /** Starts it again with the configuration and the device settings as they are now. */
    fun restart()

    fun stop()
}

/** Switches the sample kernel on and off, as the VPN service will switch the real one. */
class SampleController(private val sample: SampleKernel, private val clock: () -> Long = System::currentTimeMillis, private val lost: () -> Long? = { null }) : KernelController {
    override var wanted by mutableStateOf(sample.running)
        private set
    override var since: Long? by mutableStateOf(null)
        private set
    override val problem: String? = null
    override val lostMs get() = lost().takeUnless { wanted }
    override val apps: AppScope? = null

    override fun restart() = start()

    override fun start() {
        wanted = true
        since = clock()
        sample.setRunning(true)
    }

    override fun stop() {
        wanted = false
        sample.setRunning(false)
    }
}

/** Whether the kernel runs, in the words of the home page and the notification. */
sealed interface RunState {
    data object Running : RunState
    data object Stopping : RunState

    /** Nobody has said yet whether it runs. */
    data object Unknown : RunState

    data class Starting(val why: String) : RunState

    /** [lost]: when it ended by itself, `今天 17:20`; null when it was stopped or never ran. */
    data class Stopped(val lost: String?) : RunState

    data class Failed(val why: String, val detail: String? = null) : RunState

    val title: String
        get() = when (this) {
            Running -> "正在运行"
            Stopping -> "正在停止"
            Unknown -> ""
            is Starting -> "正在启动"
            is Stopped -> "已停止"
            is Failed -> "出错"
        }

    companion object {
        /** How long the kernel may take to answer after being switched on. */
        const val START_GRACE_MS = 30_000L

        fun of(store: KernelStore, controller: KernelController, nowMs: Long = System.currentTimeMillis()): RunState {
            if (controller.stopping) return Stopping
            if (store.status.isOpen) return Running
            controller.problem?.let { return Failed(it, controller.problemDetail) }
            if (!controller.known) return Unknown
            val reason = (store.status as? ConnectionStatus.Retrying)?.reason
            if (!controller.wanted) return Stopped(controller.lostMs?.let { ProblemWords.day(it, nowMs) + " " + Format.minuteClock(it) })
            val since = controller.since
            if (since != null && nowMs - since < START_GRACE_MS) return Starting("正在启动")
            return Failed(VpnFailure.UNANSWERED, reason)
        }
    }
}

/** The status line under the title: `运行中 · 规则模式`, `已停止`. */
fun RunState.subtitle(mode: String?): String = when (this) {
    RunState.Running -> mode?.let { "正在运行 · ${dev.rivulet.app.logic.Labels.mode(it)}模式" } ?: "正在运行"
    RunState.Unknown -> ""
    RunState.Stopping -> "正在停止…"
    is RunState.Starting -> "正在启动…"
    is RunState.Stopped -> "已停止"
    is RunState.Failed -> "出错 · $why"
}
