package dev.rivulet.app.logic

import dev.rivulet.app.logic.Insight.Chain
import dev.rivulet.app.logic.Insight.Failing
import dev.rivulet.app.logic.Insight.Input
import dev.rivulet.app.logic.Insight.Measure
import dev.rivulet.app.logic.Insight.RttSource
import dev.rivulet.control.GroupKind
import dev.rivulet.control.InsightOutbound
import dev.rivulet.control.InsightRow
import dev.rivulet.control.InsightStage
import dev.rivulet.control.InsightState
import dev.rivulet.control.InsightSubjectKind
import dev.rivulet.control.LatencyResult
import dev.rivulet.control.RuntimeState

/**
 * The home page's layers under the traffic card (the macOS App's `HomeLayers`): the network
 * ([Insight.network]), the nodes the groups sent traffic through, the services used most; the
 * last few events are [Conclusions.recent]. Each layer's way is one more leg on the same chain
 * bar.
 */
object HomeLayers {
    /** A group the rules chose (or a node on its own) and the member that carried it. */
    data class NodeRow(
        val group: String?,
        val node: String,
        /** UDP's own member, when not the same. */
        val udpNode: String? = null,
        val udpRtt: Measure? = null,
        val tcpFlows: Long = 0,
        val udpFlows: Long = 0,
        /** Of all bytes, direct's included. */
        val share: Double = 0.0,
        val rtt: Measure? = null,
        val source: RttSource = RttSource.Unseen,
        val udpSource: RttSource = RttSource.Unseen,
        val states: List<InsightState> = emptyList(),
        val chain: Chain? = null,
        val udpChain: Chain? = null,
        val failing: Failing? = null,
    ) {
        val id: String get() = (group ?: "") + "›" + node
    }

    sealed interface Nodes {
        /** Up to three rows, most traffic first, and how many more. */
        data class Rows(val rows: List<NodeRow>, val more: Int) : Nodes

        /** Global mode: everything through one group. */
        data class Global(val row: NodeRow?) : Nodes

        /** Direct mode: nothing goes through a node. */
        data object Direct : Nodes
    }

    const val SHOWN_ROWS = 3

    private fun bytes(c: dev.rivulet.control.InsightCarried) = c.upBytes + c.downBytes

    /** The rows, [all] of them or the busiest few. */
    fun nodes(input: Input, all: Boolean = false): Nodes {
        val mode = input.runtime?.mode ?: "rule"
        if (mode == "direct") return Nodes.Direct
        // Direct belongs to the network layer. An endpoint counts only where a group sent flows
        // to it, as an outbound the user chose.
        val outbounds = input.outbounds?.outbounds.orEmpty().filter {
            val role = input.roles[it.outbound]
            role != Catalog.Role.Direct && role != Catalog.Role.Block
        }
        class Acc {
            val tcp = HashMap<String, Long>()
            val udp = HashMap<String, Long>()
            var tcpFlows = 0L
            var udpFlows = 0L
            var bytes = 0L
        }
        val groups = LinkedHashMap<String?, Acc>()
        var total = 0L
        for (o in outbounds) {
            for (r in o.routes) {
                if (r.group == null && input.roles[o.outbound] == Catalog.Role.Endpoint) continue
                val a = groups.getOrPut(r.group) { Acc() }
                val tcpBytes = bytes(r.tcp)
                val udpBytes = bytes(r.udp)
                if (r.tcp.flows > 0) a.tcp.merge(o.outbound, tcpBytes + 1, Long::plus)
                if (r.udp.flows > 0) a.udp.merge(o.outbound, udpBytes + 1, Long::plus)
                a.tcpFlows += r.tcp.flows
                a.udpFlows += r.udp.flows
                a.bytes += tcpBytes + udpBytes
                total += tcpBytes + udpBytes
            }
        }
        // Reported more than once, one keeps the whole report with the most samples.
        val byName = outbounds.groupBy { it.outbound }.mapValues { (_, same) -> same.maxBy { it.nodeRtt?.samples ?: -1L } }
        val tested = input.copy(latency = newestTests(input.latency))
        fun top(m: Map<String, Long>): String? = m.entries.sortedWith(compareByDescending<Map.Entry<String, Long>> { it.value }.thenBy { it.key }).firstOrNull()?.key
        // A group shows the node it uses now, whichever carried its traffic before.
        fun used(through: Map<String, Long>, group: String?, udp: Boolean): String? {
            if (through.isEmpty()) return null
            val runtime = input.runtime ?: return top(through)
            if (group == null || group !in runtime.groups && group !in runtime.selectors) return top(through)
            return runtime.leaf(group, udp)
        }
        val rows = groups.mapNotNull { (group, a) ->
            val node = used(a.tcp, group, false) ?: used(a.udp, group, true) ?: return@mapNotNull null
            val udpNode = used(a.udp, group, true)?.takeIf { it != node }
            a.bytes to row(
                group, node, udpNode, a.tcpFlows, a.udpFlows, if (total == 0L) 0.0 else a.bytes.toDouble() / total,
                byName[node], udpNode?.let { byName[it] }, tested,
            )
        }.sortedWith(compareByDescending<Pair<Long, NodeRow>> { it.first }.thenBy { it.second.id })
        // Shares are of all bytes, direct's included, as the network's is.
        val everything = Insight.allBytes(input)
        val local = Insight.localPart(Insight.network(input))
        val shown = rows.map { (_, r) ->
            r.copy(
                share = if (everything == 0L) 0.0 else r.share * total / everything,
                chain = Insight.chain(r.rtt, r.source, local, InsightState.Slower in r.states, input),
                udpChain = Insight.chain(r.udpRtt, r.udpSource, local, false, input),
            )
        }.toMutableList()
        if (mode == "global") return Nodes.Global(shown.firstOrNull())
        // Automatic groups without traffic lately, filled in from their last test.
        val leaves = shown.flatMapTo(HashSet()) { listOfNotNull(it.node, it.udpNode) }
        if (leaves.size < SHOWN_ROWS) {
            val present = shown.mapNotNull { it.group }.toSet()
            for ((tag, g) in input.runtime?.groups.orEmpty().toSortedMap()) {
                if (g.kind == GroupKind.Selector || tag in present) continue
                val member = input.runtime?.leaf(tag) ?: continue
                // One that is there already takes no more room.
                if (leaves.size >= SHOWN_ROWS && member !in leaves) continue
                val (rtt, source) = reading(member, byName[member], tested)
                shown += NodeRow(group = tag, node = member, rtt = rtt ?: continue, source = source)
                leaves += member
            }
        }
        if (all) return Nodes.Rows(shown, 0)
        return Nodes.Rows(shown.take(SHOWN_ROWS), maxOf(0, shown.size - SHOWN_ROWS))
    }

    /** With each node's newest test under its own name, also one made of a group that led to it. */
    private fun newestTests(latency: Map<String, LatencyResult>): Map<String, LatencyResult> =
        latency + latency.values.groupBy { it.outbound }.mapValues { (_, tests) -> tests.maxBy { it.testedAtMs } }

    /** What a node takes: the round trip its connections saw, the same in every row that names
     * it, or its last test while there is none. */
    private fun reading(node: String, stats: InsightOutbound?, input: Input): Pair<Measure?, RttSource> {
        stats?.nodeRtt?.let { return Measure.of(it) to Insight.source(stats) }
        val tested = input.latency[node]
        val ms = tested?.unifiedMs ?: return null to RttSource.Unseen
        return Measure(ms.toDouble()) to RttSource.Probe(tested.testedAtMs)
    }

    private fun row(
        group: String?, node: String, udpNode: String?, tcpFlows: Long, udpFlows: Long, share: Double,
        stats: InsightOutbound?, udpStats: InsightOutbound?, input: Input,
    ): NodeRow {
        val states = stats?.states.orEmpty()
        val (rtt, source) = reading(node, stats, input)
        val (udpRtt, udpSource) = udpNode?.let { reading(it, udpStats, input) } ?: (null to RttSource.Unseen)
        return NodeRow(
            group = group, node = node, udpNode = udpNode, udpRtt = udpRtt,
            tcpFlows = tcpFlows, udpFlows = udpFlows, share = share, rtt = rtt, source = source, udpSource = udpSource,
            states = states, failing = Insight.failing(stats),
        )
    }

    // MARK: Services

    data class Service(
        val name: String,
        val outbound: String?,
        val flows: Long,
        val states: List<InsightState>,
        /** The site that stands for it. */
        val domain: String? = null,
        /** The way to the site. */
        val chain: Chain? = null,
        /** The time to its first byte. */
        val firstByte: Measure? = null,
        /** Its failures, the figure instead when they are the problem. */
        val failing: Failing? = null,
        val otherProblems: List<String> = emptyList(),
        val siteKind: InsightSubjectKind? = null,
        /** What the site calls itself. */
        val siteName: String? = null,
    ) {
        val problem: Boolean get() = states.isNotEmpty()
    }

    const val SHOWN_SERVICES = 5

    /** The services with the most flows over the last 15 minutes, showing the path each takes now. */
    fun services(input: Input): List<Service> {
        val local = Insight.localPart(Insight.network(input))
        val ways = input.services?.ways.orEmpty().associate { it.domain to it.outbound }
        return Insight.siteRows(input.services?.rows.orEmpty()).entries
            .map { (key, rows) -> Triple(key.second, rows, rows.sumOf { it.counts.flows }) }
            .sortedWith(compareByDescending<Triple<String, List<InsightRow>, Long>> { it.third }.thenBy { it.first })
            .take(SHOWN_SERVICES)
            .mapNotNull { (name, rows, flows) ->
                // The one it takes now may have carried nothing yet; an affected one when the
                // kernel cannot tell.
                val now = ways[name]
                val best = Insight.shownRow(if (now == null) rows else rows.filter { it.key.outbound == now })
                val outbound = now ?: best?.key?.outbound ?: return@mapNotNull null
                val path = rows.filter { it.key.outbound == outbound }
                val states = Insight.union(path.map { it.states.orEmpty() })
                val direct = input.roles[outbound] == Catalog.Role.Direct
                Service(
                    name = name, outbound = outbound, flows = flows, states = states,
                    domain = rows.first().domain, siteKind = rows.first().key.kind, siteName = SiteNames.called(rows),
                    chain = best?.let { Insight.chain(it, direct, local, InsightState.Slower in it.states.orEmpty(), input) },
                    firstByte = best?.stages?.firstOrNull { it.stage == InsightStage.FirstDownload }?.let(Measure::of),
                    failing = Insight.failing(path),
                    otherProblems = rows.filter { !it.states.isNullOrEmpty() && it.key.outbound != outbound }
                        .mapNotNull { it.key.outbound }.distinct().sorted(),
                )
            }
    }
}

/** The node a group uses now, through the groups in between; null when it is none. UDP may go
 * through another than the one chosen, which the group says once it knows the choice. */
fun RuntimeState.leaf(group: String, udp: Boolean = false): String? {
    var tag = group
    var node: String? = null
    repeat(8) {
        val g = groups[tag]
        val chosen = selectors[tag] ?: g?.tcp
        val next = (if (udp && chosen == g?.tcp) g?.udp else chosen) ?: return if (g == null) node else null
        node = next
        tag = next
    }
    return node
}
