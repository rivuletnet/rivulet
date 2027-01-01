package dev.rivulet.app.logic

import dev.rivulet.control.Conclusion
import dev.rivulet.control.ConclusionKind
import dev.rivulet.control.ConclusionObjectKind
import dev.rivulet.control.InsightStage
import dev.rivulet.control.InsightState
import dev.rivulet.control.InsightSubjectKind

/**
 * The two panels of the home page: every node traffic goes through with its round trip, once
 * however many groups lead to it, and the services used most with their time to the first byte
 * (the Mac's `OverviewReadings`). The bars of both share one scale.
 */
data class HomeReadings(
    val nodes: List<Entry>,
    /** Direct mode: nothing goes through a node. */
    val direct: Boolean,
    val global: Boolean,
    val services: List<Entry>,
    val serviceCount: Int,
    /** The milliseconds at the end of a bar. */
    val limit: Double,
) {
    data class Entry(
        /** The node or the site. */
        val point: LinkPoint,
        val subtitle: String,
        val measure: Insight.Measure?,
        /** The first that leads to the node. */
        val group: String? = null,
        val siteKind: InsightSubjectKind? = null,
        /** The kernel found this very figure slower than usual. */
        val slower: Boolean = false,
        /** Something else is wrong with the object, which the figure does not tell. */
        val flagged: Boolean = false,
        /** A speed test, for a node no connection has told a round trip of. */
        val tested: Boolean = false,
    ) {
        /** What the bar beside the figure shows: a test is not on the scale of round trips. */
        val bar: Insight.Measure? get() = measure.takeUnless { tested }
        val name: String get() = point.id.name
        val title: String get() = point.title
    }

    companion object {
        const val SHOWN = 5

        fun of(input: Insight.Input): HomeReadings {
            val facts = input.factsOnly
            val nodes = HomeLayers.nodes(facts, all = true)
            val rows = when (nodes) {
                is HomeLayers.Nodes.Rows -> nodes.rows
                is HomeLayers.Nodes.Global -> listOfNotNull(nodes.row)
                HomeLayers.Nodes.Direct -> emptyList()
            }
            val problems = input.conclusions.filter(Conclusions::isProblem)
            // UDP's own member of one group can be what another sends everything through.
            val routes = LinkedHashMap<String, MutableList<HomeLayers.NodeRow>>()
            for (r in rows) for (name in listOfNotNull(r.node, r.udpNode)) routes.getOrPut(name) { mutableListOf() } += r
            val entries = routes.map { (name, by) ->
                // Every row that names a node has the same figure of it.
                val first = by.first()
                val (measure, source) = if (first.node == name) first.rtt to first.source else first.udpRtt to first.udpSource
                val groups = by.mapNotNull { it.group }
                val tcp = by.any { it.node == name && it.tcpFlows > 0 }
                val udp = by.any { (it.udpNode ?: it.node) == name && it.udpFlows > 0 }
                val how = when {
                    source is Insight.RttSource.Probe -> Format.ago(source.testedAtMs, facts.nowMs)
                    udp -> if (tcp) null else "UDP"
                    else -> "TCP"
                }
                val way = groups.joinToString(Format.listSeparator)
                val own = problems.filter { c ->
                    when (c.`object`.kind) {
                        ConclusionObjectKind.Node -> c.`object`.name == name
                        ConclusionObjectKind.Group -> c.`object`.name in groups
                        else -> false
                    }
                }
                val (told, other) = own.partition { measure != null && source !is Insight.RttSource.Probe && tellsRoundTrip(it, name) }
                Entry(
                    LinkPoint(LinkKey.exit(name), Labels.outbound(name)), listOfNotNull(way.ifEmpty { null }, how.takeUnless { it.equals(way, ignoreCase = true) }).joinToString(" · "),
                    measure, group = first.group,
                    slower = told.isNotEmpty(), flagged = other.isNotEmpty(), tested = source is Insight.RttSource.Probe,
                )
            }
            val services = HomeLayers.services(facts).map { s ->
                val via = s.outbound?.let { Labels.outbound(it) }
                Entry(
                    LinkPoint(LinkKey.site(s.name), s.siteName ?: SiteNames.title(s.name, s.siteKind)), via.orEmpty(), s.firstByte, siteKind = s.siteKind,
                    flagged = problems.any { it.`object`.kind == ConclusionObjectKind.Site && it.`object`.name == s.name },
                )
            }
            val longest = (entries.take(SHOWN) + services).mapNotNull { it.bar }.maxOfOrNull { maxOf(it.median, it.reference ?: 0.0) } ?: 0.0
            return HomeReadings(
                entries, nodes is HomeLayers.Nodes.Direct, nodes is HomeLayers.Nodes.Global, services,
                Insight.siteRows(input.services?.rows.orEmpty()).size, maxOf(400.0, Math.ceil(longest / 100) * 100),
            )
        }

        /** The conclusion is about the round trip of [node], which its row shows: seldom the same
         * figure, for it covers a time of its own. */
        fun tellsRoundTrip(c: Conclusion, node: String): Boolean {
            val args = c.args.orEmpty()
            return c.kind == ConclusionKind.NodeSlow && args["stage"] == InsightStage.NodeRtt.raw &&
                (args["outbound"] ?: node) == node && InsightState.Slower.raw in args["states"].orEmpty().split(',', ' ')
        }
    }
}
