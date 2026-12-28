package dev.rivulet.app.logic

import dev.rivulet.control.Flow
import dev.rivulet.control.FlowState

/**
 * Evidence that a destination answered since a moment (the macOS App's `FirstConnection`). A
 * route decision, a kernel probe or a connection without returned bytes is not an answer.
 */
object FirstConnection {
    /** The newest of [flows] to [target] (`host:port`) that started at or after [since] and got bytes back. */
    fun observed(flows: List<Flow>, since: Long, target: String): Flow? {
        val (host, port) = HostPort.split(target)
        return flows.filter { f ->
            val (actual, actualPort) = HostPort.split(f.destination)
            f.startedMs >= since && f.route.kernel == null && f.inbound.isNotEmpty() && f.route.outbound.isNotEmpty() && f.downloadedBytes > 0 &&
                (f.state == FlowState.Established || f.state == FlowState.Closed) &&
                actualPort == port && (actual.equals(host, ignoreCase = true) || f.domain?.equals(host, ignoreCase = true) == true)
        }.maxByOrNull { it.startedMs }
    }
}
