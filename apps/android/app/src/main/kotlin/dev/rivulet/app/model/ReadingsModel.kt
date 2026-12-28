package dev.rivulet.app.model

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import dev.rivulet.app.logic.Insight
import dev.rivulet.control.InsightIconQuery
import dev.rivulet.control.InsightOutbounds
import dev.rivulet.control.InsightOutboundsQuery
import dev.rivulet.control.InsightServices
import dev.rivulet.control.InsightServicesQuery
import dev.rivulet.control.Methods
import dev.rivulet.control.PathObservation
import dev.rivulet.control.call
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.async
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withTimeoutOrNull

/** The current network's figures over the last minutes: what the home page's panels show and what
 * a connection's record is held against. Read every few seconds while either shows. */
class ReadingsModel(val store: KernelStore, private val scope: CoroutineScope, private val clock: () -> Long = System::currentTimeMillis) {
    /** What the figures are of. A change of the configuration takes nothing back of what was measured. */
    private data class Context(val network: String?, val started: Long?)

    private data class Answer(
        val context: Context, val outbounds: InsightOutbounds?, val services: InsightServices?, val observations: List<PathObservation>,
    )

    private var answer: Answer? by mutableStateOf(null)
    private var request = 0L
    private var users = 0
    private var poller: Job? = null

    private fun context() = store.info.let { Context(it?.network?.id, it?.startedAtMs) }
    private val current: Answer? get() = answer?.takeIf { it.context == context() }

    val outbounds: InsightOutbounds? get() = current?.outbounds

    /** The kernel has answered about the network the phone is on. */
    val loaded: Boolean get() = store.info != null && current != null

    fun attach() {
        users += 1
        if (users > 1) return
        poller = scope.launch {
            while (isActive) {
                val of = store.turns to context()
                refresh()
                // At once when something can send connections another way, or it is about another
                // network or run of the kernel.
                withTimeoutOrNull(REFRESH_MS) { snapshotFlow { store.turns to context() }.first { it != of } }
            }
        }
    }

    fun detach() {
        users -= 1
        if (users > 0) return
        poller?.cancel()
        poller = null
    }

    /** What the home page is built from now. Inferences stay off it: the kernel's conclusions say
     * what they amount to. */
    fun input(nowMs: Long = clock()): Insight.Input {
        val a = current
        return Insight.Input(
            info = store.info, runtime = store.runtime, latency = store.runtime?.latency.orEmpty(), roles = store.summary.roles,
            observations = a?.observations.orEmpty(), outbounds = a?.outbounds, services = a?.services,
            nowMs = nowMs, conclusions = store.conclusions,
        ).factsOnly
    }

    suspend fun refresh() {
        val c = store.connection
        val mine = ++request
        val key = context()
        val o = scope.async { runCatching { c.call(Methods.insightOutbounds, InsightOutboundsQuery(network = key.network)) }.getOrNull() }
        val s = scope.async { runCatching { c.call(Methods.insightServices, InsightServicesQuery(network = key.network)) }.getOrNull() }
        val p = scope.async { runCatching { c.call(Methods.observationsList) }.getOrNull() }
        val read = Answer(key, o.await()?.takeIf { it.network == key.network }, s.await()?.takeIf { it.network == key.network }, p.await().orEmpty())
        if (mine != request || context() != key) return
        answer = read
        val sites = read.services?.sites.orEmpty()
        scope.launch {
            SiteIcons.shared?.offer(sites) { c.call(Methods.insightIcon, InsightIconQuery(service = it)) }
        }
    }

    companion object {
        const val REFRESH_MS = 5_000L
    }
}
