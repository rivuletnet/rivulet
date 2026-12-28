package dev.rivulet.app.model

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import dev.rivulet.app.logic.DiagnoseEventGroup
import dev.rivulet.app.logic.DiagnoseRow
import dev.rivulet.app.logic.DiagnoseVerdict
import dev.rivulet.control.DiagnoseEvent
import dev.rivulet.control.DiagnoseNetwork
import dev.rivulet.control.DiagnoseRequest
import dev.rivulet.control.Diagnosis
import dev.rivulet.control.InsightSiteOutbound
import dev.rivulet.control.Methods
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.launch

/**
 * The diagnose page's data (the Apple apps' `DiagnoseModel`): a destination, the transport, and
 * the kernel's answer (`diagnose.run`). Kept with the page models, so the last result survives a
 * visit to another page.
 */
class DiagnoseModel(val store: KernelStore, private val scope: CoroutineScope) {
    var target by mutableStateOf("")
    var network: DiagnoseNetwork by mutableStateOf(DiagnoseNetwork.Tcp)
    var running by mutableStateOf(false)
        private set
    var result: Diagnosis? by mutableStateOf(null)
        private set
    var rows: List<DiagnoseRow> by mutableStateOf(emptyList())
        private set
    var verdict: DiagnoseVerdict? by mutableStateOf(null)
        private set

    /** What the result was asked for, as it was asked, and when it came. */
    private var asked: Pair<String, Long>? = null
    var error: String? by mutableStateOf(null)
        private set

    /** The timeline's groups shown; all when empty. */
    var eventFilter: Set<DiagnoseEventGroup> by mutableStateOf(emptySet())

    val canRun: Boolean get() = !running && target.isNotBlank() && store.status.isOpen

    fun run() {
        val target = target.trim()
        if (target.isEmpty() || running) return
        running = true
        error = null
        scope.launch {
            try {
                // The probe waits up to the latency test's timeout; leave it room.
                val d = store.connection.call(Methods.diagnoseRun, DiagnoseRequest(network = network, target = target), timeoutMs = 45_000)
                result = d
                rows = DiagnoseRow.rows(d)
                verdict = DiagnoseVerdict.of(d)
                asked = target to System.currentTimeMillis()
            } catch (e: Exception) {
                error = KernelStore.message(e)
            }
            running = false
        }
    }

    /** What a test in the last minutes measured of the way to a destination. */
    fun way(target: String, now: Long = System.currentTimeMillis()): InsightSiteOutbound? {
        val (of, at) = asked ?: return null
        return result?.takeIf { of == target && now - at < 15 * 60_000 }?.probe?.result?.way
    }

    /** The related events, newest first, through the filter. */
    val events: List<DiagnoseEvent>
        get() {
            val all = result?.events?.result.orEmpty().reversed()
            val filter = eventFilter
            return if (filter.isEmpty()) all else all.filter { DiagnoseEventGroup.of(it.kind) in filter }
        }

    /** The groups the events fall into, for the filter. */
    val eventGroups: List<DiagnoseEventGroup>
        get() {
            val present = result?.events?.result.orEmpty().map { DiagnoseEventGroup.of(it.kind) }.toSet()
            return DiagnoseEventGroup.entries.filter { it in present }
        }

    fun toggle(g: DiagnoseEventGroup) {
        eventFilter = if (g in eventFilter) eventFilter - g else eventFilter + g
    }
}
