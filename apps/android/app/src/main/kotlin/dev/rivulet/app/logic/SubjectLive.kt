package dev.rivulet.app.logic

import dev.rivulet.control.InsightCondition
import dev.rivulet.control.InsightMeasure
import dev.rivulet.control.InsightProblem
import dev.rivulet.control.InsightSiteDetail
import dev.rivulet.control.InsightSiteOutbound
import dev.rivulet.control.Network

/** Whether a connection was there in a span. A refusal is a moment. */
fun FlowRow.during(from: Long, until: Long): Boolean =
    if (kind == FlowRow.Kind.Rejected) (endedMs ?: startedMs) in from until until
    else startedMs < until && (endedMs?.let { it >= from } ?: (kind == FlowRow.Kind.Active))

/** What the listed period's connections say of one app, site or outbound, whatever else the list
 * is narrowed to. */
class SubjectLive(rows: List<FlowRow>, key: LinkKey, from: Long, until: Long, private val troubles: Troubles = Troubles.none, isDirect: (FlowRow) -> Boolean) {
    var total = 0
        private set
    var active = 0
        private set
    var down = 0L
        private set
    var up = 0L
        private set

    /** Of the network that most of them use: one through another node for its UDP alone does not
     * make a site go that way. */
    val latest: FlowRow?
    val usesUDP: Boolean

    /** The hosts in trouble, and whether that is all of them. */
    val troubled: List<HostReach.Trouble>
    val fails: Boolean

    /** The listed problem it is caught in, as the list marks it. */
    val trouble: Trouble?

    /** The hosts the DNS server blocks. */
    val blocked: Int

    /** The same of each site that has any, for an app or an outbound. */
    val sites: Map<String, Site>

    data class Site(val troubled: List<HostReach.Trouble>, val trouble: Trouble?)

    /** How a site of it is doing, as the list marks it. */
    fun condition(site: String): InsightCondition = (troubles[LinkKey.site(site)] ?: sites[site]?.trouble)?.condition ?: InsightCondition.Fine

    init {
        val reach = HostReach()
        val each = HashMap<String, HostReach>()
        val routed = ArrayList<FlowRow>()
        val failed = HashMap<String, Trouble>()
        for (row in rows) {
            if (!row.belongsTo(key) || !row.during(from, until)) continue
            total++
            if (row.kind == FlowRow.Kind.Rejected) continue
            routed += row
            if (row.kind == FlowRow.Kind.Active) {
                active++
                down += row.downRate
                up += row.upRate
            }
            val direct = isDirect(row)
            reach.add(row, direct)
            val site = row.to.site?.key ?: row.to.key
            if (key.axis != LinkKey.Axis.Site) each.getOrPut(site, ::HostReach).add(row, direct)
            troubles.of(row)?.let { failed[site] = Troubles.worse(failed[site], it)!! }
        }
        val (udp, tcp) = routed.partition { it.network == Network.Udp }
        latest = (if (udp.size > tcp.size) udp else tcp).maxByOrNull { it.startedMs }
        usesUDP = udp.isNotEmpty()
        troubled = reach.troubled
        fails = reach.fails(key)
        trouble = troubles[key] ?: failed.values.reduceOrNull { a, b -> Troubles.worse(a, b)!! }
        blocked = reach.blocked
        sites = each.mapNotNull { (site, reach) -> reach.troubled.ifEmpty { null }?.let { site to Site(it, troubles[LinkKey.site(site)] ?: failed[site]) } }.toMap()
    }

    private fun FlowRow.belongsTo(key: LinkKey): Boolean = when (key.axis) {
        LinkKey.Axis.Source -> from.let { it.key == key.name && it.kind.raw == key.kind }
        LinkKey.Axis.Exit -> kind != FlowRow.Kind.Rejected && outbound == key.name
        LinkKey.Axis.Site -> to.let { it.key == key.name || it.site?.key == key.name }
        else -> false
    }
}

/** As the site goes now: the kernel said where it does when it was asked, and its connections
 * since then tell at once that it goes another way. One from before tells nothing: the kernel is
 * asked again as soon as something can send the site another way ([KernelStore.turns]). */
fun InsightSiteDetail.going(live: SubjectLive): InsightSiteDetail {
    val now = (live.latest?.takeIf { it.startedMs > atMs } ?: return this).outbound
    if (now.isEmpty() || outbounds.firstOrNull { it.current == true }?.outbound == now) return this
    val way = (outbounds.firstOrNull { it.outbound == now } ?: InsightSiteOutbound(
        condition = InsightCondition.Fine, downloadedBytes = 0, failed = 0, flows = 0, outbound = now,
        response = InsightMeasure(enough = false, samples = 0), uploadedBytes = 0,
    )).copy(current = true)
    return copy(
        outbounds = listOf(way) + outbounds.filter { it.outbound != now }.map { it.copy(current = null) }, slowIn = null,
        usage = usage.copy(outbound = now, response = way.response, condition = way.condition, problem = null),
    )
}

/** With what a test measured where its connections were too few to tell. */
fun InsightSiteDetail.tested(way: InsightSiteOutbound?): InsightSiteDetail {
    val known = outbounds.firstOrNull { it.outbound == (way ?: return this).outbound } ?: return copy(outbounds = outbounds + listOfNotNull(way))
    if (way == null || known.response.nowMs != null) return this
    val filled = known.copy(response = known.response.copy(nowMs = way.response.nowMs), segments = way.segments)
    return copy(outbounds = outbounds.map { if (it === known) filled else it })
}

/** Slower through this outbound than it usually is, where that was noticed. */
fun InsightSiteDetail.isSlow(way: InsightSiteOutbound): Boolean {
    val now = way.response.nowMs ?: return false
    val high = way.response.usualHighMs ?: way.response.usualMs ?: return false
    return (way.condition != InsightCondition.Fine || way.current == true && usage.condition != InsightCondition.Fine) && now > high
}

/** How an app, a site or an outbound stands, in a few words beside its name. */
data class SubjectStatus(
    val text: String, val tone: ProblemTone,
    /** The running problem behind it. */
    val problem: InsightProblem? = null,
    /** The connections that failed are what there is to look at. */
    val failed: Boolean = false,
)

/** What stands under its name. */
data class SubjectFact(val name: String, val value: Value) {
    sealed interface Value {
        data class Text(val text: String) : Value

        /** Now, and what it usually is. */
        data class Latency(val now: Double?, val usual: Double?) : Value

        /** What came and what went, all of it or a second. */
        data class Moved(val down: Long, val up: Long, val perSecond: Boolean) : Value
    }
}
