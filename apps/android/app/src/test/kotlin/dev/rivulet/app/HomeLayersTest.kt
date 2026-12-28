package dev.rivulet.app

import androidx.compose.foundation.layout.size
import dev.rivulet.app.logic.Catalog
import dev.rivulet.app.logic.HomeData
import dev.rivulet.app.logic.HomeLayers
import dev.rivulet.app.logic.HomeReadings
import dev.rivulet.app.logic.Insight
import dev.rivulet.app.logic.InsightReportPreview
import dev.rivulet.app.logic.LinkKey
import dev.rivulet.app.logic.LinkPoint
import dev.rivulet.app.logic.Traffic
import dev.rivulet.app.sample.SampleInsight
import dev.rivulet.control.Conclusion
import dev.rivulet.control.ConclusionEvidence
import dev.rivulet.control.ConclusionKind
import dev.rivulet.control.ConclusionLevel
import dev.rivulet.control.ConclusionObject
import dev.rivulet.control.ConclusionObjectKind
import dev.rivulet.control.ConclusionScope
import dev.rivulet.control.GroupKind
import dev.rivulet.control.GroupStatus
import dev.rivulet.control.InsightCarried
import dev.rivulet.control.InsightFamily
import dev.rivulet.control.InsightFindings
import dev.rivulet.control.InsightOutbound
import dev.rivulet.control.InsightOutboundRoute
import dev.rivulet.control.InsightOutboundStage
import dev.rivulet.control.InsightOutbounds
import dev.rivulet.control.InsightReference
import dev.rivulet.control.InsightReport
import dev.rivulet.control.InsightReportQuery
import dev.rivulet.control.InsightRttSource
import dev.rivulet.control.InsightServices
import dev.rivulet.control.InsightStage
import dev.rivulet.control.InsightState
import dev.rivulet.control.InsightSubjectKind
import dev.rivulet.control.InsightTimeline
import dev.rivulet.control.InsightWay
import dev.rivulet.control.LatencyResult
import dev.rivulet.control.Methods
import dev.rivulet.control.PathObservation
import dev.rivulet.control.RivuletJson
import dev.rivulet.control.RuntimeState
import dev.rivulet.control.TrafficBytes
import dev.rivulet.control.TrafficPoint
import dev.rivulet.control.TrafficSplit
import java.io.File
import kotlinx.coroutines.test.runTest
import kotlinx.serialization.Serializable
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeNotNull
import org.junit.Test

class HomeLayersTest {
    private val now = 1_765_420_000_000L

    private fun input(case: SampleInsight.Case, runtime: RuntimeState? = null, latency: Map<String, LatencyResult> = emptyMap()): Insight.Input {
        val r = SampleInsight.responses(case, now)
        val roles = mapOf("direct" to Catalog.Role.Direct, "block" to Catalog.Role.Block) +
            listOf("tokyo-naive", "tokyo-snell6", "hk-naive", "us-naive", "sg-naive").associateWith { Catalog.Role.Node }
        @Suppress("UNCHECKED_CAST")
        return Insight.Input(
            runtime = runtime, latency = latency, roles = roles,
            outbounds = r[Methods.insightOutbounds.name] as InsightOutbounds, services = r[Methods.insightServices.name] as InsightServices,
            findings = r[Methods.insightFindings.name] as InsightFindings, observations = r[Methods.observationsList.name] as List<PathObservation>,
            timeline = (r[Methods.insightTimeline.name] as InsightTimeline).entries, nowMs = now,
        )
    }

    private fun runtime(mode: String, groups: Map<String, GroupStatus> = emptyMap()) = RuntimeState(components = emptyList(), groups = groups, mode = mode, selectors = emptyMap())

    @Test
    fun nodesAreTheGroupsTheRulesChoseBusiestFirst() {
        val nodes = HomeLayers.nodes(input(SampleInsight.Case.Calm)) as HomeLayers.Nodes.Rows
        assertEquals(HomeLayers.SHOWN_ROWS, nodes.rows.size)
        assertEquals(1, nodes.more)
        val first = nodes.rows.first()
        assertEquals("proxy" to "tokyo-naive", first.group to first.node)
        // Shares are of all bytes, direct's included; each row's way is the local leg, then the node.
        assertTrue(nodes.rows.sumOf { it.share } < 1.0)
        assertEquals(nodes.rows.map { it.share }.sortedDescending(), nodes.rows.map { it.share })
        assertEquals(listOf(Insight.Leg.Local, Insight.Leg.Node), first.chain!!.parts.map { it.leg })
    }

    /** The traffic before a choice went through another node, which the group no longer uses. */
    @Test
    fun aGroupShowsTheNodeJustChosen() {
        fun group(tcp: String, udp: String? = null) = GroupStatus(inUse = true, kind = GroupKind.Selector, manual = true, members = listOf("tokyo-naive", "tokyo-snell6", "hk-naive"), tcp = tcp, udp = udp)
        // The UDP of the sample's own group for it goes through this one too.
        fun row(state: RuntimeState, latency: Map<String, LatencyResult> = emptyMap()): HomeLayers.NodeRow {
            val i = input(SampleInsight.Case.Calm, state, latency)
            val one = i.outbounds!!.outbounds.map { o -> o.copy(routes = o.routes.map { if (it.group == "udp") it.copy(group = "proxy") else it }) }
            return (HomeLayers.nodes(i.copy(outbounds = i.outbounds!!.copy(outbounds = one)), all = true) as HomeLayers.Nodes.Rows).rows.first { it.group == "proxy" }
        }
        val before = row(runtime("rule", mapOf("proxy" to group("tokyo-naive", "tokyo-snell6"))))
        assertEquals("tokyo-naive" to "tokyo-snell6", before.node to before.udpNode)
        assertTrue(before.tcpFlows > 0 && before.udpFlows > 0)

        // One that carries no UDP: that goes through another member.
        val chosen = runtime("rule", mapOf("proxy" to group("hk-naive", "tokyo-snell6"))).copy(selectors = mapOf("proxy" to "hk-naive"))
        assertEquals("hk-naive" to "tokyo-snell6", row(chosen).let { it.node to it.udpNode })
        assertEquals(before.tcpFlows, row(chosen).tcpFlows)
        // Before the group knows of the choice.
        val early = chosen.copy(groups = mapOf("proxy" to group("tokyo-naive", "tokyo-snell6")))
        assertEquals("hk-naive" to null, row(early).let { it.node to it.udpNode })
        // Through another group, to the node in the end.
        val nested = chosen.copy(groups = mapOf("proxy" to group("auto"), "auto" to group("sg-naive")), selectors = mapOf("proxy" to "auto"))
        assertEquals("sg-naive" to null, row(nested).let { it.node to it.udpNode })
        // Nothing has gone through it yet: its last test tells.
        val fresh = chosen.copy(groups = mapOf("proxy" to group("new")), selectors = mapOf("proxy" to "new"))
        val tested = row(fresh, mapOf("new" to LatencyResult(outbound = "new", testedAtMs = now, unifiedMs = 58, url = "")))
        assertEquals("new" to 58.0, tested.node to tested.rtt?.median)
        assertEquals(Insight.RttSource.Probe(now), tested.source)
    }

    @Test
    fun aFailingNodeShowsItsFailures() {
        val groups = mapOf(
            "auto" to GroupStatus(inUse = true, kind = GroupKind.Selector, manual = true, members = listOf("hk-naive", "sg-naive", "tokyo-naive"), tcp = "hk-naive"),
        )
        val latency = mapOf("sg-naive" to LatencyResult(outbound = "sg-naive", testedAtMs = now, unifiedMs = 60, url = ""), "tokyo-naive" to LatencyResult(outbound = "tokyo-naive", testedAtMs = now, unifiedMs = 80, url = ""))
        val all = (HomeLayers.nodes(input(SampleInsight.Case.Failing, runtime("rule", groups), latency)) as HomeLayers.Nodes.Rows).rows
        val hk = all.first { it.node == "hk-naive" }
        assertNotNull(hk.failing)
    }

    @Test
    fun failureRateUsesAffectedPathAndTrafficIncludesBothFamilies() {
        val i = input(SampleInsight.Case.Calm)
        val services = requireNotNull(i.services)
        val seed = services.rows.first { it.key.name == "youtube.com" }
        val a = seed.copy(key = seed.key.copy(outbound = "A", family = InsightFamily.Ipv4), counts = seed.counts.copy(flows = 30, failed = 0))
        val v6 = a.copy(key = a.key.copy(family = InsightFamily.Ipv6))
        val b = a.copy(key = a.key.copy(outbound = "B"), counts = a.counts.copy(flows = 40, failed = 10), states = listOf(InsightState.FailingMore), stages = emptyList())
        val mixed = i.copy(services = services.copy(rows = listOf(b, a, v6)))
        HomeLayers.services(mixed).single().let {
            assertEquals("B" to 100L, it.outbound to it.flows)
            assertEquals("25%", it.failing?.figure)
            assertNull(it.chain)
        }
        assertEquals(Insight.Family.Unused, Insight.network(i.copy(services = services.copy(rows = listOf(v6)))).ipv4)
        val probe = LatencyResult(outbound = "A", testedAtMs = now, unifiedMs = 181, url = "https://probe.example")
        val testOnly = mixed.copy(latency = mapOf("A" to probe))
        for (missing in listOf(InsightStage.NodeRtt, InsightStage.Site)) {
            val incomplete = a.copy(stages = a.stages.filterNot { it.stage == missing })
            assertNull(Insight.chain(incomplete, false, null, false, testOnly))
        }
    }

    @Test
    fun directAndGlobalModes() {
        assertEquals(HomeLayers.Nodes.Direct, HomeLayers.nodes(input(SampleInsight.Case.Calm, runtime("direct"))))
        val global = HomeLayers.nodes(input(SampleInsight.Case.Calm, runtime("global"))) as HomeLayers.Nodes.Global
        assertEquals("tokyo-naive", global.row?.node)
    }

    @Test
    fun anIdleAutomaticGroupIsFilledInFromItsTest() {
        val groups = mapOf("fast" to GroupStatus(inUse = false, kind = GroupKind.Urltest, manual = false, members = listOf("sg-naive"), tcp = "sg-naive"))
        val latency = mapOf("sg-naive" to LatencyResult(outbound = "sg-naive", testedAtMs = now - 60_000, unifiedMs = 58, url = ""))
        val i = input(SampleInsight.Case.Calm, runtime("rule", groups), latency)
        val few = i.copy(outbounds = i.outbounds!!.copy(outbounds = i.outbounds!!.outbounds.filter { it.outbound == "tokyo-naive" || it.outbound == "direct" }))
        val rows = (HomeLayers.nodes(few) as HomeLayers.Nodes.Rows).rows
        val filled = rows.single { it.group == "fast" }
        assertEquals(0.0, filled.share, 0.0)
        assertTrue(filled.source is Insight.RttSource.Probe)
        assertEquals(58.0, filled.rtt!!.median, 0.01)
        assertNull(filled.chain)
        // One whose connections tell a round trip has that figure, by whichever group.
        val used = few.outbounds!!.outbounds.first { it.outbound == "tokyo-naive" }
        val other = used.copy(outbound = "sg-naive", routes = used.routes.take(1).map { it.copy(group = "other") })
        val seen = few.copy(outbounds = few.outbounds!!.copy(outbounds = few.outbounds!!.outbounds + other))
        val same = HomeReadings.of(seen).nodes.single { it.name == "sg-naive" }
        assertEquals("other、fast · TCP" to false, same.subtitle to same.tested)
    }

    private class Route(val group: String?, val node: String, val udp: Boolean = false, val rtt: InsightOutboundStage? = null)

    /** What went through [routes], the first the most, of a device whose groups are [groups]. */
    private fun through(vararg routes: Route, groups: Map<String, GroupStatus> = emptyMap(), tests: Map<String, LatencyResult> = emptyMap()): Insight.Input {
        val none = InsightCarried(downBytes = 0, flows = 0, open = 0, upBytes = 0)
        val out = routes.mapIndexed { i, r ->
            val some = InsightCarried(downBytes = (routes.size - i) * 1_000L, flows = 1, open = 0, upBytes = 0)
            val (tcp, udp) = if (r.udp) none to some else some to none
            InsightOutbound(
                ended = 1, failed = 0, nodeRtt = r.rtt, outbound = r.node, routes = listOf(InsightOutboundRoute(r.group, tcp, udp)),
                rttSource = r.rtt?.let { InsightRttSource.Session }, tcp = tcp, udp = udp,
            )
        }
        val i = input(SampleInsight.Case.Calm, runtime("rule", groups), tests)
        return i.copy(outbounds = i.outbounds!!.copy(outbounds = out))
    }

    private fun group(kind: GroupKind, tcp: String, udp: String? = null) = GroupStatus(inUse = true, kind = kind, manual = kind == GroupKind.Selector, members = listOf(tcp), tcp = tcp, udp = udp)
    private fun test(node: String, ms: Long, ago: Long = 0) = LatencyResult(outbound = node, testedAtMs = now - ago, unifiedMs = ms, url = "")
    private fun rows(input: Insight.Input) = HomeReadings.of(input).nodes.map { it.name to it.subtitle }

    @Test
    fun aGroupInAGroupLeadsToOneRow() {
        val groups = mapOf("节点选择" to group(GroupKind.Selector, "自动选择"), "自动选择" to group(GroupKind.Urltest, "香港 01"))
        val i = through(Route("节点选择", "香港 01"), Route("影音", "东京 02", udp = true), groups = groups, tests = mapOf("香港 01" to test("香港 01", 60)))
        assertEquals(listOf("香港 01" to "节点选择、自动选择 · 刚刚", "东京 02" to "影音 · UDP"), rows(i))
        assertEquals("节点选择", HomeReadings.of(i).nodes.first().group)
    }

    @Test
    fun aNodeIsListedOnceHoweverItIsUsed() {
        assertEquals(listOf("香港 01" to "影音、工作 · TCP"), rows(through(Route("影音", "香港 01"), Route("工作", "香港 01"))))
        // Of both, neither is said; the row stands where the node came first.
        val both = through(Route("影音", "香港 01"), Route("游戏", "东京 02", udp = true), Route("工作", "香港 01", udp = true))
        assertEquals(listOf("香港 01" to "影音、工作", "东京 02" to "游戏 · UDP"), rows(both))
        // One group with a node for each still has two.
        assertEquals(listOf("香港 01" to "影音 · TCP", "东京 02" to "影音 · UDP"), rows(through(Route("影音", "香港 01"), Route("影音", "东京 02", udp = true), groups = mapOf("影音" to group(GroupKind.Selector, "香港 01", "东京 02")))))
    }

    /** The figure, what is usual and where both are from are of one report. */
    @Test
    fun theRoundTripSeenMostIsShownWhole() {
        fun rtt(median: Double, usual: Double, samples: Long) = InsightOutboundStage(median, median * 1.5, InsightReference(medianMs = usual, p10Ms = usual, p90Ms = usual, samples = 100.0), samples)
        val best = rtt(45.0, 50.0, 30)
        val i = through(Route("影音", "香港 01"), Route("工作", "香港 01", rtt = rtt(60.0, 40.0, 8)), Route("游戏", "香港 01", rtt = best), tests = mapOf("香港 01" to test("香港 01", 21)))
        val row = HomeReadings.of(i).nodes.single()
        assertEquals(Insight.Measure.of(best), row.measure)
        assertEquals(false to "影音、工作、游戏 · TCP", row.tested to row.subtitle)
    }

    @Test
    fun whatMergesLeavesRoomForTheNext() {
        val groups = listOf("A" to "香港 01", "B" to "香港 01", "C" to "香港 02", "D" to "香港 03", "E" to "香港 04").associate { (g, n) -> g to group(GroupKind.Urltest, n) }
        // A test made of the group is the node's, and the newest counts.
        val tests = (1..4).associate { "香港 0$it" to test("香港 0$it", 60, ago = 60_000) } + ("A" to test("香港 01", 42))
        val idle = HomeReadings.of(through(groups = groups, tests = tests)).nodes
        assertEquals(listOf("香港 01", "香港 02", "香港 03"), idle.map { it.name })
        assertEquals(Triple("A、B · 刚刚", 42.0, true), idle.first().let { Triple(it.subtitle, it.measure?.median, it.tested) })
        val nodes = (1..HomeReadings.SHOWN).map { "节点 $it" }
        val busy = HomeReadings.of(through(Route("甲", nodes[0]), Route("乙", nodes[0]), *nodes.drop(1).map { Route("组 $it", it) }.toTypedArray())).nodes
        assertEquals(nodes, busy.take(HomeReadings.SHOWN).map { it.name })
    }

    @Test
    fun servicesAreTheFiveUsedMost() {
        val services = HomeLayers.services(input(SampleInsight.Case.Failing))
        assertTrue(services.size <= HomeLayers.SHOWN_SERVICES)
        assertEquals(services.map { it.flows }.sortedDescending(), services.map { it.flows })
        val google = services.first { it.name == "google.com" }
        assertTrue(google.problem && google.failing != null)
    }

    /** Its group was given another node: the site goes there now, though nothing did yet. */
    @Test
    fun aSiteStandsByTheWayItTakesNow() {
        val input = input(SampleInsight.Case.Calm)
        val before = HomeLayers.services(input).first { it.firstByte != null }
        fun via(outbound: String) = HomeLayers.services(input.copy(services = input.services!!.copy(ways = listOf(InsightWay(domain = before.name, outbound = outbound))))).first { it.name == before.name }
        assertEquals(before, via(before.outbound!!))
        val now = via("elsewhere")
        assertEquals("elsewhere" to before.flows, now.outbound to now.flows)
        assertTrue(now.firstByte == null && now.chain == null && now.failing == null)
    }

    /** Also of the seconds that came since the history was read: the parts make up the total. */
    @Test
    fun todaySplitsByWhereTheBytesWent() {
        val midnight = Traffic.localMidnight(now)
        fun point(at: Long, proxy: Long, direct: Long, unknown: Long = 0, interval: Long = 900_000) = TrafficPoint(
            downloadedBytes = proxy + direct + unknown, intervalMs = interval, timeMs = at, uploadedBytes = 0,
            outbounds = mapOf("tokyo-naive" to TrafficBytes(downloadedBytes = proxy, uploadedBytes = 0)),
            split = TrafficSplit(direct = direct, mesh = 0, proxy = proxy),
        )
        var quarters = listOf(point(midnight - 900_000, 1_000, 0), point(midnight, 94, 0), point(midnight + 900_000, 0, 6))
        assertEquals(HomeData.Destinations(proxy = 94, direct = 6), Traffic.todayDestinations(quarters, now))
        val later = midnight + 3_600_000
        // The first is sampled across the quarter hour's start, and belongs to it whole.
        for (at in listOf(midnight + 900_000 + 1_000, midnight + 1_800_000 - 400, midnight + 1_800_000 + 600)) {
            quarters = Traffic.accumulate(quarters, point(at, 100, 10, unknown = 1, interval = 1_000), Traffic.QUARTER_MS, 48 * 3_600_000L)
        }
        assertEquals(listOf(midnight, midnight + 900_000, midnight + 1_800_000), quarters.map { it.timeMs }.filter { it >= midnight })
        assertEquals(200L, quarters.last().outbounds!!.getValue("tokyo-naive").downloadedBytes)
        val today = Traffic.todayDestinations(quarters, later)
        assertEquals(HomeData.Destinations(proxy = 394, direct = 36, unknown = 3), today)
        val (down, up) = Traffic.todayTotals(quarters, later)
        assertEquals(down + up, today.total)
        // A point kept by a kernel that did not tell them apart.
        assertEquals(HomeData.Destinations(unknown = 5), Traffic.todayDestinations(listOf(point(midnight, 0, 0, 5).copy(split = null)), later))
    }

    @Test
    fun everyNodeAndServiceHasOneFigureOnOneScale() {
        val input = input(SampleInsight.Case.Calm)
        val r = HomeReadings.of(input)
        assertTrue(r.nodes.size > HomeLayers.SHOWN_ROWS && r.services.isNotEmpty())
        assertTrue(r.services.size <= HomeLayers.SHOWN_SERVICES && r.serviceCount >= r.services.size)
        // UDP's own member is a row of its own, named with how it is used.
        assertEquals(r.nodes.size, r.nodes.map { it.name to it.subtitle }.toSet().size)
        val measures = (r.nodes.take(HomeReadings.SHOWN) + r.services).mapNotNull { it.measure }
        assertTrue(measures.isNotEmpty() && measures.all { it.median <= r.limit && (it.reference ?: 0.0) <= r.limit })
        assertTrue(r.nodes.none { it.slower })
        // A service's figure is the time to its first byte, of one of its ways.
        for (s in r.services.filter { it.measure != null }) {
            val stages = input.services!!.rows.filter { it.key.name == s.name }.flatMap { it.stages }
            assertTrue(s.name, stages.any { it.stage == InsightStage.FirstDownload && Insight.Measure.of(it) == s.measure })
        }
    }

    @Test
    fun aSiteGoesByItsNameAndKeepsItsDomain() {
        val input = input(SampleInsight.Case.Calm)
        val report = input.services!!
        val domain = "example.org"
        val key = HomeReadings.of(input).services.first().name
        fun of(kind: InsightSubjectKind, name: String?) = input.copy(services = report.copy(activity = null, rows = report.rows.filter { it.key.name == key }.map {
            it.copy(key = it.key.copy(kind = kind, name = domain), domain = domain, siteName = name)
        }))
        assertEquals(domain, HomeReadings.of(of(InsightSubjectKind.Domain, null)).services.single().title)
        val named = of(InsightSubjectKind.Domain, "Named")
        val shown = HomeReadings.of(named).services.single()
        assertEquals(Triple("Named", domain, LinkPoint(LinkKey.site(domain), "Named")), Triple(shown.title, shown.name, shown.point))
        // An old service of the same spelling is not the site.
        assertEquals("$domain（旧分类）", HomeReadings.of(of(InsightSubjectKind.Service, "Named")).services.single().title)
    }

    @Test
    fun aSlowRoundTripIsToldOnceByItsFigure() {
        fun slow(vararg more: Pair<String, String>) = Conclusion(
            evidence = ConclusionEvidence(count = 9, firstMs = now, lastMs = now), scope = ConclusionScope.LocalNetwork,
            args = mapOf("stage" to "node_rtt", "states" to "slower", "median_ms" to "118", "reference_median_ms" to "74") + more,
            key = "node_slow:tokyo-naive", kind = ConclusionKind.NodeSlow, level = ConclusionLevel.TellsWhy,
            `object` = ConclusionObject(ConclusionObjectKind.Node, "tokyo-naive"), sinceMs = now, text = "conclusion.node_slow",
        )
        fun first(c: Conclusion) = HomeReadings.of(input(SampleInsight.Case.Calm).copy(conclusions = listOf(c))).nodes.first()
        first(slow()).let { assertTrue(it.slower && !it.flagged) }
        // Another stage says nothing about the figure: the node is marked instead.
        first(slow("stage" to "connect")).let { assertTrue(!it.slower && it.flagged) }
        // Told of its group it is about the node it names.
        fun ofGroup(node: String) = slow("outbound" to node).copy(`object` = ConclusionObject(ConclusionObjectKind.Group, "proxy"))
        first(ofGroup("tokyo-naive")).let { assertTrue(it.slower && !it.flagged) }
        first(ofGroup("hk-naive")).let { assertTrue(!it.slower && it.flagged) }
    }

    @Serializable
    private data class Replay(
        val services: InsightServices, val findings: InsightFindings, val timeline: InsightTimeline, val query: InsightReportQuery, val lines: List<String>,
    )

    /** What the engine answered in its own fault scenario (`ruler insight --android`). */
    @Test
    fun replayEngineIncident() = runTest {
        val path = System.getenv("RIVULET_INSIGHT_REPLAY")
        assumeNotNull(path)
        val replay = RivuletJson.decodeFromString<Replay>(File(requireNotNull(path)).readText())
        val site = HomeLayers.services(Insight.Input(services = replay.services, findings = replay.findings, timeline = replay.timeline.entries)).single { it.name == "youtube.com" }
        assertEquals("youtube.com", site.domain)
        assertEquals("b", site.outbound)
        assertEquals(listOf(InsightState.Slower), site.states)
        val window = InsightReportPreview.Window(requireNotNull(replay.query.sinceMs), requireNotNull(replay.query.untilMs))
        val preview = InsightReportPreview.collect(window, emptySet()) { query ->
            assertEquals(replay.query, query)
            InsightReport(replay.lines)
        }
        assertTrue(preview.kept.isEmpty())
        assertEquals(0L, preview.omitted)
        assertEquals(replay.lines, List(preview.count, preview::line))
        System.getenv("RIVULET_INSIGHT_ACK")?.let { File(it).writeText("replayed") }
    }
}
