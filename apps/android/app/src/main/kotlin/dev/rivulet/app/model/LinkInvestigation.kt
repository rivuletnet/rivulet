package dev.rivulet.app.model

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import dev.rivulet.app.logic.FlowRecord
import dev.rivulet.app.logic.FlowRow
import dev.rivulet.app.logic.HostReach
import dev.rivulet.app.logic.InsightConnections
import dev.rivulet.app.logic.InsightConnections.Show
import dev.rivulet.app.logic.LinkKey
import dev.rivulet.app.logic.LinkNaming
import dev.rivulet.app.logic.LinkOrder
import dev.rivulet.app.logic.LinkPoint
import dev.rivulet.app.logic.LinkTrace
import dev.rivulet.app.logic.Trouble
import dev.rivulet.app.logic.Troubles
import dev.rivulet.app.logic.during
import dev.rivulet.app.logic.joined
import dev.rivulet.app.logic.own
import dev.rivulet.app.logic.record

/** What a list of connections is narrowed to and in which order, and the one it has open. */
class LinkInvestigation {
    enum class Period(val minutes: Int) { Minute(1), Five(5), Fifteen(15) }

    /** The connections at a moment. */
    class Frame(val end: Long, val network: String?, rows: List<FlowRow>, val incomplete: Boolean = false) {
        val rows: List<FlowRow> = rows.joined()
    }

    var filters: List<LinkPoint> by mutableStateOf(emptyList())
        private set
    var search by mutableStateOf("")
    var status by mutableStateOf(Show.All)
    var period by mutableStateOf(Period.Five)
    var order by mutableStateOf(LinkOrder.Recent)

    /** The connections as they were when the list was held. */
    var paused: Frame? by mutableStateOf(null)

    /** What a list of a problem's connections is of: a sample that does not go on. */
    var evidence: String? by mutableStateOf(null)
        private set

    /** The connection whose details show, and the one it is held against. */
    var opened: LinkTrace? by mutableStateOf(null)
        private set
    var other: LinkTrace? by mutableStateOf(null)

    /** The places a list sorted by what goes on has its rows in. The numbers change every second;
     * the rows move at most every [REST_MS], and only while the list is at its top. */
    private var standing: Pair<Narrowing, Map<FlowRecord, Int>>? by mutableStateOf(null)

    /** What decides the rows and their order: another list starts from its top. */
    data class Narrowing(val filters: List<LinkKey>, val search: String, val status: Show, val period: Period, val order: LinkOrder)

    val narrowing: Narrowing get() = Narrowing(filters.map { it.id }, search.trim(), status, period, order)
    val restricted: Boolean get() = search.isNotBlank() || status != Show.All || filters.isNotEmpty()

    fun showEvidence(title: String, frame: Frame) {
        evidence = title
        paused = frame
    }

    /** The choice on an axis, or none on it any more. */
    fun choose(axis: LinkKey.Axis, point: LinkPoint?) {
        filters = filters.filter { it.id.axis != axis } + listOfNotNull(point)
    }

    /** Only what shares one part, whatever else the list was narrowed to; [from] a connection of
     * Rivulet's own, only its others. */
    fun follow(point: LinkPoint?, from: LinkTrace? = null) {
        clear()
        filters = listOfNotNull(point, from?.source?.takeIf { it.id.own && it.id.axis != point?.id?.axis })
    }

    /** Only what shares all of [points]. */
    fun narrow(points: List<LinkPoint>) {
        clear()
        filters = points
    }

    fun clear() {
        filters = emptyList()
        status = Show.All
        search = ""
    }

    fun open(trace: LinkTrace?) {
        opened = trace
        other = null
    }

    /** The open connection as it goes on. A comparison is of two moments and stays. */
    fun refresh(trace: LinkTrace) {
        if (paused == null && other == null && opened?.id == trace.id && opened?.row?.tries.isNullOrEmpty()) opened = trace
    }

    /** Whether a row belongs, but for the status shown. The choices of an axis have all it can be
     * narrowed to, Rivulet's own among the apps. */
    private fun admits(item: LinkTrace, from: Long, until: Long, query: String, except: LinkKey.Axis? = null): Boolean =
        (evidence != null || item.row.during(from, until)) &&
            (!item.row.own || evidence != null || except == LinkKey.Axis.Source || filters.any { it.id.own }) && filters.all { it.id.axis == except || it.id in item } && item.matches(query)

    private inline fun each(frame: Frame, naming: LinkNaming, except: LinkKey.Axis? = null, body: (LinkTrace) -> Unit) {
        val query = search.trim()
        val from = frame.end - period.minutes * 60_000L
        for (row in frame.rows) LinkTrace(row, naming).let { if (admits(it, from, frame.end, query, except)) body(it) }
    }

    fun pool(frame: Frame, naming: LinkNaming, speed: (FlowRow, LinkOrder) -> Double): LinkPool {
        val shown = ArrayList<LinkTrace>()
        val totals = IntArray(Show.entries.size)
        var down = 0L
        var up = 0L
        var troubled = false
        each(frame, naming) { item ->
            val own = item.status
            if (own == Show.Failed && !troubled) troubled = item.trouble != null
            totals[Show.All.ordinal]++
            if (own != Show.All) totals[own.ordinal]++
            if (own == Show.Active) {
                down += item.row.downRate
                up += item.row.upRate
            }
            if (status == Show.All || own == status) shown += item
        }
        return LinkPool(sorted(shown, speed), totals.asList(), troubled, down, up)
    }

    private fun sorted(rows: List<LinkTrace>, speed: (FlowRow, LinkOrder) -> Double): List<LinkTrace> {
        val latest = compareByDescending<LinkTrace> { it.row.startedMs }.thenByDescending { it.row.id }
        val by = when (order) {
            LinkOrder.Recent -> latest
            LinkOrder.Ended -> compareByDescending<LinkTrace> { it.row.endedMs ?: 0 }.then(latest)
            LinkOrder.Bytes -> compareByDescending<LinkTrace> { if (it.row.kind == FlowRow.Kind.Rejected) -1 else it.row.downloaded + it.row.uploaded }.then(latest)
            LinkOrder.Latency -> compareByDescending<LinkTrace> { it.row.timing?.firstDownloadMs ?: -1.0 }.then(latest)
            LinkOrder.DownRate, LinkOrder.UpRate -> {
                // A held list is in the order of exactly what it shows.
                val speeds = rows.associate { t ->
                    t.id to if (paused == null) speed(t.row, order) else (if (order == LinkOrder.UpRate) t.row.upRate else t.row.downRate).toDouble()
                }
                compareByDescending<LinkTrace> { speeds[it.id] }.thenByDescending { it.row.kind == FlowRow.Kind.Active }.then(latest)
            }
        }
        val places = standing?.takeIf { order.live && paused == null && it.first == narrowing }?.second ?: return rows.sortedWith(by)
        val (known, new) = rows.partition { it.id in places }
        return known.sortedBy { places.getValue(it.id) } + new.sortedWith(by)
    }

    /** Puts a list sorted by what goes on in order again. */
    fun settle(frame: Frame, naming: LinkNaming, speed: (FlowRow, LinkOrder) -> Double) {
        if (!order.live || paused != null) return
        standing = null
        standing = narrowing to pool(frame, naming, speed).visible.withIndex().associate { (i, t) -> t.id to i }
    }

    /** What the other conditions leave to choose from on an axis, the most used first. */
    fun choices(axis: LinkKey.Axis, frame: Frame, naming: LinkNaming): List<LinkChoice> {
        val points = LinkedHashMap<LinkKey, LinkPoint>()
        val counts = HashMap<LinkKey, Int>()
        val reach = HashMap<LinkKey, HostReach>()
        val troubles = HashMap<LinkKey, Trouble>()
        each(frame, naming, except = axis) { item ->
            val own = item.status
            if (status == Show.All || own == status) {
                val point = item.point(axis)
                points.putIfAbsent(point.id, point)
                counts.merge(point.id, 1, Int::plus)
                reach.getOrPut(point.id, ::HostReach).add(item.row, item.direct)
                item.trouble?.let { troubles[point.id] = Troubles.worse(troubles[point.id], it)!! }
            }
        }
        return points.map { (key, point) -> reach.getValue(key).let { LinkChoice(point, counts.getValue(key), it.troubled, naming.troubles[key] ?: troubles[key]) } }.sortedWith(compareByDescending<LinkChoice> { it.count }.thenBy(String.CASE_INSENSITIVE_ORDER) { it.point.title })
    }

    companion object {
        const val REST_MS = 3_000L

        /** The destination a search names, when it can be one: something to test. */
        fun host(search: String): String? {
            val text = search.trim().lowercase()
            val name = text.substringAfter("://").substringBefore('/').substringBefore(':')
            val labels = name.split('.')
            return name.takeIf { labels.size >= 2 && labels.all { l -> l.isNotEmpty() && l.all { it.isLetterOrDigit() || it == '-' } } }
        }

        /** Of [rows], the one closest in time that got an answer from the same destination on the
         * same network. An answer says nothing of the app's own success, or of a cause. */
        fun comparable(to: FlowRow, rows: List<FlowRow>): FlowRow? = rows.filter {
            to.networkId != null && it.networkId == to.networkId && it.network == to.network && it.port == to.port && to.host.isNotEmpty() &&
                it.host.equals(to.host, ignoreCase = true) && it.record != to.record && it.timing?.firstDownloadMs != null &&
                it.kind != FlowRow.Kind.Rejected && !InsightConnections.failed(it)
        }.minByOrNull { kotlin.math.abs(it.startedMs - to.startedMs) }
    }
}

/** The connections of a list in their order, and what all of them come to. */
class LinkPool(
    val visible: List<LinkTrace>, private val totals: List<Int>,
    /** Whether one of those that failed did so in a listed problem: their count is red. */
    val troubled: Boolean,
    /** What the active ones move now, whichever status is shown. */
    val down: Long, val up: Long,
) {
    fun count(show: Show): Int = totals[show.ordinal]
}

data class LinkChoice(
    val point: LinkPoint, val count: Int,
    /** Its hosts in trouble. */
    val troubled: List<HostReach.Trouble>,
    /** What it is caught in, or a connection of it failed in: while it has any that failed, it is
     * marked exactly when one of them is red. */
    val trouble: Trouble?,
)
