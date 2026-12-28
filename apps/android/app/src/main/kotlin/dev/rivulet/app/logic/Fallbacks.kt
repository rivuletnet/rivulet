package dev.rivulet.app.logic

import dev.rivulet.control.FlowOriginKind

/** One of the tries of a row that stands for several. The port is the app's own; the same again is the
 * same packet sent again. */
data class Try(val id: Long, val atMs: Long, val port: String)

/** `×7`; empty for one that stands for itself. */
val FlowRow.times: String get() = if (tries.size > 1) "×${tries.size}" else ""

/** `改走 TCP`, and how many times it was made to: `改走 TCP ×7`. */
val FlowRow.fallback: String get() = "${InsightConnections.fallback} $times".trim()

/** What tells the tries of one kind from those of another; null for one that is no such try. */
private val FlowRow.repeated: String?
    get() = when {
        fellBack -> ""
        InsightConnections.failed(this) -> "${endCode?.raw}/${timing?.failedStage?.raw}"
        else -> null
    }

/** The rows with the tries of one app for one name that came to the same in one row.
 *
 * An app whose QUIC was refused for it to go on over TCP tries again, for the same name and for
 * others, and none of the tries is a connection to anyone but the kernel. One that cannot get
 * through tries again as well. The tries of one app for one name are one connection to the reader,
 * listed where the first one was. The cases every client keeps to are in
 * `apps/cases/fallbacks.json`. */
fun List<FlowRow>.joined(): List<FlowRow> {
    val tries = filter { it.repeated != null }
    if (tries.size < 2) return this
    val runs = mutableListOf<Run>()
    val byName = HashMap<Triple<String, String?, String?>, MutableList<Run>>()
    for (row in tries.sortedWith(compareBy({ it.startedMs }, { it.id }))) {
        val known = byName.getOrPut(Triple(row.host.lowercase(), row.port, row.repeated), ::mutableListOf)
        // The latest one it can be of.
        known.lastOrNull { it.takes(row) }?.add(row) ?: Run(row).let { known += it; runs += it }
    }
    val rows = runs.associateTo(HashMap()) { it.first to it.row }
    return mapNotNull { if (it.repeated != null) rows.remove(it) else it }
}

private class Run(val first: FlowRow) {
    private data class Marks(val app: String?, val exit: String?, val network: String?) {
        constructor(row: FlowRow) : this(
            row.from.takeUnless { it.kind == FlowOriginKind.System && it.key == "unknown" }?.let { "${it.kind.raw}/${it.key}" },
            row.outbound.ifEmpty { null }, row.networkId,
        )

        val said: Int get() = listOfNotNull(app, exit, network).size
    }

    private val rows = mutableListOf(first)
    private var marks = Marks(first)

    /** What the kernel does not say of one, or not yet, does not tell it from the others. */
    fun takes(row: FlowRow): Boolean {
        fun same(a: String?, b: String?) = a == null || b == null || a == b
        val other = Marks(row)
        return same(marks.app, other.app) && same(marks.exit, other.exit) && same(marks.network, other.network)
    }

    fun add(row: FlowRow) {
        val other = Marks(row)
        rows += row
        marks = Marks(marks.app ?: other.app, marks.exit ?: other.exit, marks.network ?: other.network)
    }

    /** The first that says the most, from the first try to the last. */
    val row: FlowRow
        get() = if (rows.size == 1) first else rows.maxBy { Marks(it).said }.copy(
            startedMs = first.startedMs, endedMs = rows.maxOf { it.endedMs ?: it.startedMs },
            tries = rows.map { Try(it.id, it.startedMs, HostPort.split(it.source).second.orEmpty()) },
        )
}
