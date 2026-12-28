package dev.rivulet.app.sample

import dev.rivulet.control.Flow
import dev.rivulet.control.FlowEnd
import dev.rivulet.control.FlowEndInfo
import dev.rivulet.control.FlowEndReason
import dev.rivulet.control.FlowState
import dev.rivulet.control.LogEntry
import dev.rivulet.control.LogLevel
import dev.rivulet.control.LogList
import dev.rivulet.control.LogQuery

/** A phone in heavy use, for the pages that change while they are read: a log longer than a page
 * keeps, whose lines say their number, and connections that begin and end all the time. */
class SampleBusy(private val like: List<Flow>, nowMs: Long) {
    private val log = ArrayDeque<LogEntry>()
    private val begun = ArrayDeque<Flow>()
    private var next = 9_000_000L

    init {
        for (i in 0 until KEPT) line(nowMs - (KEPT - i) * 700L)
    }

    /** One more line; some take two rows. */
    fun line(atMs: Long): LogEntry {
        val n = (log.lastOrNull()?.seq ?: 0) + 1
        val text = if (n % 7 == 0L) "line $n: a longer one, from a component that has rather more to say of what it just did than fits on one row" else "line $n"
        val level = if (n % 31 == 0L) LogLevel.Error else if (n % 13 == 0L) LogLevel.Warn else LogLevel.Info
        return LogEntry(level = level, message = text, seq = n, timeMs = atMs).also {
            log += it
            if (log.size > KEPT) log.removeFirst()
        }
    }

    fun read(q: LogQuery) = LogList(
        capacity = KEPT.toLong(), entries = log.filter { it.seq < (q.beforeSeq ?: Long.MAX_VALUE) }.takeLast(q.limit.toInt()), level = LogLevel.Info,
    )

    /** One more connection, `host-12.example.com`. */
    fun begin(atMs: Long): Flow {
        val from = like[(next % like.size).toInt()]
        val host = "host-${next - 9_000_000}.example.com"
        return from.copy(
            domain = host, downloadRate = 0, downloadedBytes = 1200, end = null, endedMs = null, id = next++, startedMs = atMs, state = FlowState.Established,
            target = from.target?.copy(host = host), uploadRate = 0, uploadedBytes = 800,
        ).also(begun::add)
    }

    /** The oldest of those begun here ends, once there are [ACTIVE]. */
    fun end(atMs: Long): Pair<Flow, FlowEnd>? {
        if (begun.size <= ACTIVE) return null
        val f = begun.removeFirst()
        return f.copy(end = FlowEndInfo(reason = FlowEndReason.Completed), endedMs = atMs, state = FlowState.Closed) to
            FlowEnd(downloadedBytes = f.downloadedBytes, id = f.id, reason = FlowEndReason.Completed, route = f.route, uploadedBytes = f.uploadedBytes)
    }

    private companion object {
        const val KEPT = 3500
        const val ACTIVE = 12
    }
}
