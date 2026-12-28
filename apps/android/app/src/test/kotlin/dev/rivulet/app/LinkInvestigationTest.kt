package dev.rivulet.app

import dev.rivulet.app.FlowFactsTest.Companion.row
import dev.rivulet.app.ProblemsTest.Companion.problem
import dev.rivulet.app.logic.FlowFacts
import dev.rivulet.app.logic.FlowRow
import dev.rivulet.app.logic.InsightConnections.Show
import dev.rivulet.app.logic.LinkFacts
import dev.rivulet.app.logic.LinkKey
import dev.rivulet.app.logic.LinkNaming
import dev.rivulet.app.logic.LinkOrder
import dev.rivulet.app.logic.LinkPoint
import dev.rivulet.app.logic.LinkTrace
import dev.rivulet.app.logic.SubjectLive
import dev.rivulet.app.logic.Troubles
import dev.rivulet.app.logic.own
import dev.rivulet.app.logic.running
import dev.rivulet.app.model.LinkInvestigation
import dev.rivulet.app.model.LinkPool
import dev.rivulet.app.sample.SampleInsight
import dev.rivulet.control.ConclusionLevel
import dev.rivulet.control.ConclusionObject
import dev.rivulet.control.ConclusionObjectKind
import dev.rivulet.control.FlowOrigin
import dev.rivulet.control.FlowOriginKind
import dev.rivulet.control.FlowTarget
import dev.rivulet.control.FlowTargetKind
import dev.rivulet.control.FlowTiming
import dev.rivulet.control.FlowWait
import dev.rivulet.control.InsightProblemKind
import dev.rivulet.control.Network
import dev.rivulet.control.SelectorChoice
import dev.rivulet.control.SiteKey
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** The list of connections and what it is narrowed to. Mirrors the Mac's `LinkInvestigationTests`. */
class LinkInvestigationTest {
    private val rate = { row: FlowRow, order: LinkOrder -> (if (order == LinkOrder.UpRate) row.upRate else row.downRate).toDouble() }

    private fun frame(rows: List<FlowRow>, at: Long = 120_000) = LinkInvestigation.Frame(at, null, rows)

    private fun pool(rows: List<FlowRow>, state: LinkInvestigation, at: Long = 120_000): LinkPool = state.pool(frame(rows, at), LinkNaming.plain, rate)

    private fun choices(rows: List<FlowRow>, state: LinkInvestigation, axis: LinkKey.Axis) = state.choices(axis, frame(rows), LinkNaming.plain)

    private fun failed(id: Long, started: Long = 1_000) = row(id, state = "closed", started = started, extra = """"ended_ms": 60000""").copy(failure = "中断")

    /** One choice an axis, all of them together, and none that shares only a beginning. */
    @Test
    fun conditionsHoldTogetherAndMatchWhole() {
        val rows = (1L..14L).map { row(it, app = "app$it", host = "cdn$it.test", outbound = "jp") }
        val state = LinkInvestigation()
        assertEquals(listOf(14), choices(rows, state, LinkKey.Axis.Exit).map { it.count })
        assertEquals(14, choices(rows, state, LinkKey.Axis.Source).size)
        val trace = LinkTrace(rows[0])
        state.choose(LinkKey.Axis.Source, trace.source)
        assertEquals(listOf(trace.id), pool(rows, state).visible.map { it.id })
        assertEquals("the axis itself still offers the others", 14, choices(rows, state, LinkKey.Axis.Source).size)
        assertEquals(1, choices(rows, state, LinkKey.Axis.Exit).single().count)
        state.choose(LinkKey.Axis.Source, LinkTrace(rows[3]).source)
        assertEquals("another choice takes the place of the first", listOf(4L), pool(rows, state).visible.map { it.id.id })
        state.choose(LinkKey.Axis.Source, null)
        state.search = " cdn1. "
        assertEquals(listOf(1L), pool(rows, state).visible.map { it.id.id })
    }

    /** What Rivulet connects for itself is not among the visits, and is one choice away. */
    @Test
    fun rivuletsOwnConnectionsAreListedWhenAskedFor() {
        fun own(id: Long, host: String) = row(id, host = host).copy(origin = FlowOrigin(key = "icons", kind = FlowOriginKind.Rivulet))
        val rows = listOf(row(1, app = "app", host = "a.test"), own(2, "a.test"), own(3, "b.test"))
        val state = LinkInvestigation()
        fun ids() = pool(rows, state).visible.map { it.id.id }.sorted()
        assertEquals(listOf(1L), ids())
        assertEquals(1, pool(rows, state).count(Show.All))
        assertEquals(1, choices(rows, state, LinkKey.Axis.Site).size)
        val icons = choices(rows, state, LinkKey.Axis.Source).single { it.point.id.own }
        assertEquals("Rivulet · 网站图标" to 2, icons.point.title to icons.count)
        state.choose(LinkKey.Axis.Source, icons.point)
        assertEquals(listOf(2L, 3L), ids())
        state.follow(LinkTrace(rows[1]).host, LinkTrace(rows[1]))
        assertEquals(listOf(2L), ids())
        state.follow(LinkTrace(rows[0]).host, LinkTrace(rows[0]))
        assertEquals(listOf(1L), ids())
        state.showEvidence("a.test 变慢", frame(rows))
        assertEquals("evidence is all of it", listOf(1L, 2L), ids())
    }

    @Test
    fun aRefusalIsNeitherAFailureNorAnOutbound() {
        val live = row(1, outbound = "tokyo").copy(selectors = listOf(SelectorChoice(group = "proxy", member = "auto"), SelectorChoice(group = "auto", member = "tokyo")))
        val trace = LinkTrace(live)
        assertEquals(listOf(LinkKey.Axis.Source, LinkKey.Axis.Inlet, LinkKey.Axis.Rule, LinkKey.Axis.Group, LinkKey.Axis.Group, LinkKey.Axis.Exit, LinkKey.Axis.Host), trace.path.map { it.id.axis })
        assertEquals(listOf("proxy", "auto"), trace.groups.map { it.id.name })
        val refused = row(2, state = "rejected", outbound = "", extra = """"ended_ms": 1001, "rejection": {"reason": "rule 2 (ads)", "cause": "rule", "method": "default"}""")
        val state = LinkInvestigation()
        val rows = listOf(live, refused, failed(3))
        val all = pool(rows, state)
        assertEquals(mapOf(Show.All to 3, Show.Active to 1, Show.Failed to 1, Show.Rejected to 1), Show.entries.associateWith { all.count(it) })
        assertEquals(LinkKey.blocked, all.visible.single { it.status == Show.Rejected }.exit.id)
        state.follow(trace.groups[1])
        assertEquals(listOf(1L), pool(rows, state).visible.map { it.id.id })
        state.follow(LinkTrace(refused).exit)
        assertEquals(listOf(2L), pool(rows, state).visible.map { it.id.id })
    }

    /** A site's own domains are one site; one of them alone still names what went to it. */
    @Test
    fun aServicesDomainsAreOneSiteWithItsFailures() {
        val youtube = SiteKey(key = "youtube.com", name = "YouTube")
        val video = row(1, host = "rr3.googlevideo.com").copy(target = FlowTarget(key = "googlevideo.com", kind = FlowTargetKind.Domain, site = youtube))
        val page = failed(2).copy(domain = "www.youtube.com", target = FlowTarget(key = "youtube.com", kind = FlowTargetKind.Domain, site = youtube))
        val other = row(3, site = "example.org", host = "news.example.org")
        val state = LinkInvestigation()
        val rows = listOf(video, page, other)
        val sites = choices(rows, state, LinkKey.Axis.Site)
        assertEquals(listOf(Triple("YouTube", 2, 1), Triple("example.org", 1, 0)), sites.map { Triple(it.point.title, it.count, it.troubled.size) })
        state.follow(LinkPoint(LinkKey.site("youtube.com"), "YouTube"))
        assertEquals(setOf(1L, 2L), pool(rows, state).visible.map { it.id.id }.toSet())
        state.follow(LinkPoint(LinkKey.site("googlevideo.com"), "googlevideo.com"))
        assertEquals(listOf(1L), pool(rows, state).visible.map { it.id.id })
    }

    /** While a name has any that failed, it is marked exactly when one of them is red, and so is
     * their count; nothing is red with nothing listed. */
    @Test
    fun aNameIsMarkedExactlyWhenOneOfItsFailuresIsRed() {
        fun failed(id: Long, site: String, exit: String, network: String = "home") =
            row(id, app = "app of $site", site = site, host = site, outbound = exit, state = "closed", extra = """"ended_ms": 60000""").copy(failure = "超时", networkId = network)
        val rows = listOf(
            failed(1, "github.com", "tokyo"), failed(2, "qq.com", "osaka"), failed(3, "discord.com", "osaka"),
            row(4, app = "app of discord.com", site = "discord.com", host = "discord.com", outbound = "osaka"), failed(5, "a.example", "osaka", network = "n"),
        )
        val listed = listOf(
            problem(), problem(InsightProblemKind.Failing), problem(InsightProblemKind.Failing, ConclusionObject(ConclusionObjectKind.Site, "discord.com")),
            problem(about = ConclusionObject(ConclusionObjectKind.Network, "n")), problem(InsightProblemKind.Failing, ended = 1), problem(level = ConclusionLevel.RecordOnly),
        )
        for (problems in listed.map { listOf(it) } + listOf(emptyList(), listed)) {
            val naming = LinkNaming(null, emptyMap(), { null }, Troubles.listed(problems)) { it.rule }
            val red = rows.map { LinkTrace(it, naming) }.filter { it.trouble != null }
            assertEquals(problems.any { it.running && it.level != ConclusionLevel.RecordOnly }, red.isNotEmpty())
            val state = LinkInvestigation()
            state.status = Show.Failed
            assertEquals(red.isNotEmpty(), state.pool(frame(rows), naming, rate).troubled)
            for (axis in listOf(LinkKey.Axis.Source, LinkKey.Axis.Site, LinkKey.Axis.Exit)) for (choice in state.choices(axis, frame(rows), naming)) {
                assertEquals("${choice.point.id}", red.any { choice.point.id == it.point(axis).id }, choice.trouble != null)
                val live = SubjectLive(rows, choice.point.id, 0, 120_000, naming.troubles) { false }
                assertEquals(choice.trouble, live.trouble)
            }
        }
    }

    @Test
    fun whatMovesNowAddsUpWhateverStatusIsShown() {
        val rows = (1L..3L).map { row(it).copy(downRate = it * 100, upRate = it) } + failed(4)
        val state = LinkInvestigation()
        for (status in listOf(Show.All, Show.Failed)) {
            state.status = status
            pool(rows, state).let { assertEquals(600L to 6L, it.down to it.up) }
        }
        assertEquals(listOf(4L), pool(rows, state).visible.map { it.id.id })
    }

    @Test
    fun trafficSortsByWhatWentThroughSoFar() {
        val rows = listOf(row(1, bytes = 60_000), row(2, bytes = 450, started = 50_000))
        val state = LinkInvestigation()
        assertEquals(listOf(2L, 1L), pool(rows, state).visible.map { it.id.id })
        state.order = LinkOrder.Bytes
        assertEquals(listOf(1L, 2L), pool(rows, state).visible.map { it.id.id })
    }

    /** The numbers change every second; the rows move only when the list is put in order. */
    @Test
    fun rowsSortedByRateKeepTheirPlaces() {
        val state = LinkInvestigation()
        state.order = LinkOrder.DownRate
        fun rows(vararg rates: Long) = rates.mapIndexed { i, rate -> row(i + 1L).copy(downRate = rate) }
        fun order(vararg rates: Long) = pool(rows(*rates), state).visible.map { it.id.id }
        state.settle(frame(rows(10, 30, 20)), LinkNaming.plain, rate)
        assertEquals(listOf(2L, 3L, 1L), order(10, 30, 20))
        assertEquals(listOf(2L, 3L, 1L), order(90, 30, 20))
        // New ones come last, however quick they are.
        assertEquals(listOf(2L, 3L, 1L, 4L), order(90, 30, 20, 500))
        state.settle(frame(rows(90, 30, 20, 500)), LinkNaming.plain, rate)
        assertEquals(listOf(4L, 1L, 2L, 3L), order(90, 30, 20, 500))
        // Another direction is another list: in order at once.
        state.order = LinkOrder.UpRate
        assertEquals(4L, order(90, 30, 20, 500).first())
    }

    /** What went through grows all the time too. */
    @Test
    fun rowsSortedByTrafficKeepTheirPlaces() {
        val state = LinkInvestigation()
        state.order = LinkOrder.Bytes
        fun rows(vararg bytes: Long) = bytes.mapIndexed { i, b -> row(i + 1L, bytes = b) }
        fun order(vararg bytes: Long) = pool(rows(*bytes), state).visible.map { it.id.id }
        state.settle(frame(rows(10, 30, 20)), LinkNaming.plain, rate)
        assertEquals(listOf(2L, 3L, 1L), order(10, 30, 20))
        assertEquals(listOf(2L, 3L, 1L, 4L), order(90, 30, 20, 500))
        state.settle(frame(rows(90, 30, 20, 500)), LinkNaming.plain, rate)
        assertEquals(listOf(4L, 1L, 2L, 3L), order(90, 30, 20, 500))
    }

    /** A held list stays as it was, and one opened from it does too. */
    @Test
    fun aHeldListNeitherGrowsNorChanges() {
        val state = LinkInvestigation()
        val first = row(1, started = 100_000)
        state.paused = frame(listOf(first))
        state.open(LinkTrace(first))
        state.refresh(LinkTrace(first.copy(downloaded = 9_000_000)))
        assertEquals(first, state.opened?.row)
        state.paused = null
        state.refresh(LinkTrace(first.copy(downloaded = 9_000_000)))
        assertEquals(9_000_000L, state.opened?.row?.downloaded)
        // The number used again by a later kernel is another connection.
        state.refresh(LinkTrace(row(1, started = 200_000)))
        assertEquals(100_000L, state.opened?.row?.startedMs)
    }

    @Test
    fun aProblemsConnectionsShowWhateverThePeriod() {
        val state = LinkInvestigation()
        val old = failed(1).copy(endedMs = 2_000)
        assertTrue(pool(listOf(old), state, at = 10_000_000).visible.isEmpty())
        state.showEvidence("tokyo 变慢", frame(listOf(old), 10_000_000))
        assertEquals(1, state.pool(state.paused!!, LinkNaming.plain, rate).visible.size)
    }

    @Test
    fun aConnectionFromBeforeTheNetworkWasKnownIsListed() {
        val early = row(4).copy(networkId = null)
        assertTrue(early.isOn("home"))
        assertTrue(early.copy(networkId = "home").isOn("home"))
        assertFalse(early.copy(networkId = "cell").isOn("home"))
    }

    @Test
    fun aReplyIsFromTheSameHostPortAndNetwork() {
        val original = failed(3, started = 24_000).copy(networkId = "home")
        val valid = row(4, outbound = "other", started = 30_000).copy(networkId = "home", timing = FlowTiming(firstDownloadMs = 126.0))
        val others = listOf(
            valid.copy(startedMs = 24_001, networkId = "cell"), valid.copy(network = Network.Udp), valid.copy(destination = "audio.spotifycdn.com:80"),
            valid.copy(timing = null), valid.copy(domain = "other.spotifycdn.com"), original,
        )
        assertNull(LinkInvestigation.comparable(original, others))
        assertEquals(valid, LinkInvestigation.comparable(original, others + valid))
        val facts = LinkFacts(LinkTrace(original), LinkTrace(valid)) { it }
        val exit = facts.sections.first().fields.single { it.title == "出口" }
        assertTrue(exit.changed)
    }

    /** The parts of the first byte follow one another, and add up to it. */
    @Test
    fun thePartsOfTheFirstByteAddUpToIt() {
        fun parts(timing: FlowTiming) =
            LinkFacts(LinkTrace(row(4).copy(timing = timing)), null) { it }.sections.single { it.title == "分段与传输" }.fields
                .associate { it.title to (it.value as LinkFacts.Value.Text).text }
        val waited = parts(FlowTiming(
            firstDownloadMs = 664.0, nodeRttMs = 163.0, siteEstimated = true, siteMs = 124.0,
            wait = FlowWait(appMs = 5.0, dnsMs = 12.0, nodeMs = 398.0, routingMs = 1.0, siteMs = 248.0),
        ))
        assertEquals(mapOf("匹配规则" to "1.0 ms", "解析域名" to "12 ms", "到节点" to "398 ms", "到网站" to "≈ 248 ms", "等待 App" to "5.0 ms"), waited)
        assertEquals(664.0, waited.values.sumOf { it.removePrefix("≈ ").removeSuffix(" ms").toDouble() }, 1.0)
        for (sample in listOf(SampleInsight.timed(170.0, 40.0), SampleInsight.reused(170.0, 40.0), SampleInsight.direct(15.0, 101.0))) sample.wait!!.run {
            assertEquals(sample.firstDownloadMs!!, listOfNotNull(routingMs, dnsMs, nodeMs, siteMs, processingMs, appMs).sum(), 0.001)
        }
    }

    @Test
    fun aSearchThatNamesAHostCanBeTested() {
        assertEquals("a.example.com", LinkInvestigation.host(" https://A.example.com:8443/path "))
        for (no in listOf("", "youtube", "a b.com", ".com", "a..b")) assertNull(no, LinkInvestigation.host(no))
    }

    /** Which app a connection is of is asked of the phone; the kernel knows only its package. */
    @Test
    fun anAppGoesByItsNameHere() {
        val naming = LinkNaming(null, emptyMap(), { if (it == "com.spotify.client") "Spotify" else null }) { it.rule }
        assertEquals("Spotify", LinkTrace(row(1), naming).source.title)
        assertEquals("com.other", LinkTrace(row(2, app = "com.other"), naming).source.title)
        assertEquals("未知进程", LinkTrace(row(3, app = "unknown"), naming).source.title)
        assertTrue(LinkTrace(row(1), naming).matches("spotify"))
    }

    @Test
    fun theAppsOwnResetIsNoFailure() {
        val reset = row(3, state = "closed", extra = """"ended_ms": 2000, "end": {"reason": "error", "code": "flow.relay_failed", "params": {"peer": "app", "io_kind": "connection reset"}, "error": "x"}""")
        assertEquals(Show.All, LinkTrace(reset).status)
        assertEquals(FlowFacts.State.Ended, FlowFacts.state(reset))
    }
}
