package dev.rivulet.app

import dev.rivulet.app.logic.DayMarks
import dev.rivulet.app.logic.DayTicks
import dev.rivulet.app.logic.LinkKey
import dev.rivulet.app.logic.ProblemDay
import dev.rivulet.app.logic.ProblemTone
import dev.rivulet.app.logic.ProblemWords
import dev.rivulet.app.logic.said
import dev.rivulet.app.logic.tone
import dev.rivulet.app.model.DiscoveryReport
import dev.rivulet.app.model.KernelStore
import dev.rivulet.app.sample.SampleKernel
import dev.rivulet.control.ConclusionAction
import dev.rivulet.control.ConclusionEnd
import dev.rivulet.control.ConclusionLevel
import dev.rivulet.control.ConclusionObject
import dev.rivulet.control.ConclusionObjectKind
import dev.rivulet.control.ErrorCode
import dev.rivulet.control.FlowOriginKind
import dev.rivulet.control.InsightAppBytes
import dev.rivulet.control.InsightBar
import dev.rivulet.control.InsightCondition
import dev.rivulet.control.InsightLeg
import dev.rivulet.control.InsightMeasure
import dev.rivulet.control.InsightOrigin
import dev.rivulet.control.InsightOrigins
import dev.rivulet.control.InsightProblem
import dev.rivulet.control.InsightProblemKind
import dev.rivulet.control.InsightProblemMeasure
import dev.rivulet.control.InsightProblemPart
import dev.rivulet.control.InsightProblemSite
import dev.rivulet.control.InsightProblems
import dev.rivulet.control.Methods
import dev.rivulet.control.RpcException
import dev.rivulet.control.SiteKey
import dev.rivulet.control.TextTable
import java.time.ZoneId
import java.time.ZonedDateTime
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.advanceUntilIdle
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** What the problems are called, where they stand and what the pages read of them. Mirrors the
 * Mac's `InsightReportTests`. */
@OptIn(ExperimentalCoroutinesApi::class)
class ProblemsTest {
    companion object {
        private val zone = ZoneId.of("Asia/Shanghai")
        private val now = ZonedDateTime.of(2026, 12, 24, 10, 0, 0, 0, zone).toInstant().toEpochMilli()
        private val minute = 60_000L

        fun problem(
            kind: InsightProblemKind = InsightProblemKind.Slow, about: ConclusionObject = node("tokyo"), id: Long = 1, level: ConclusionLevel = ConclusionLevel.TellsWhy,
            started: Long = now - 38 * minute, last: Long? = null, ended: Long? = null, slowIn: InsightLeg? = null, measures: List<InsightProblemMeasure>? = null,
            sites: List<InsightProblemSite>? = null, site: SiteKey? = null, parts: List<InsightProblemPart>? = null,
        ) = InsightProblem(
            downloadedBytes = 0, endedMs = ended, id = id, kind = kind, lastMs = last ?: ended ?: now, level = level, measures = measures, networkId = "n", `object` = about,
            parts = parts, site = site, sites = sites, sitesTotal = sites?.size?.toLong() ?: 0, slowIn = slowIn, startedMs = started, uploadedBytes = 0,
        )

        private fun node(name: String) = ConclusionObject(ConclusionObjectKind.Node, name)
    }

    private val day = 24 * 60 * minute

    private val network = ConclusionObject(ConclusionObjectKind.Network, "n")
    private fun site(name: String) = ConclusionObject(ConclusionObjectKind.Site, name)
    private fun measure(name: String, slow: Boolean, ms: Double = 300.0) = InsightProblemMeasure(enough = true, leg = InsightLeg.Node, nowMs = ms, outbound = name, samples = 9, slow = if (slow) true else null)
    private fun hit(key: String, name: String? = null) =
        InsightProblemSite(condition = InsightCondition.Slow, failed = 0, flows = 3, response = InsightMeasure(enough = true, samples = 3), site = SiteKey(key = key, name = name))

    private fun words(p: InsightProblem) = ProblemWords(p, { if (it == "n") "家里" else null }, zone)

    @Test
    fun aTitleSaysWhatHappenedToWhat() {
        assertEquals("tokyo 变慢", words(problem()).title)
        assertEquals("变慢", words(problem()).state)
        assertEquals("GitHub 打不开", words(problem(InsightProblemKind.Failing, site("github.com"), site = SiteKey(key = "github.com", name = "GitHub"))).title)
        assertEquals("github.com 打不开", words(problem(InsightProblemKind.Failing, site("github.com"), site = SiteKey(key = "github.com"))).title)
        assertEquals("tokyo 连不上", words(problem(InsightProblemKind.Failing)).title)
    }

    @Test
    fun statesStandAloneEvenWhenTheTitleEndsWithTheSubject() {
        val original = TextTable.language
        val node = problem(InsightProblemKind.Failing)
        val site = problem(InsightProblemKind.Failing, site("github.com"))
        try {
            for ((language, unreachable, unavailable, loss) in listOf(
                listOf("zh", "连不上", "打不开", "丢包"),
                listOf("en", "Unreachable", "Unavailable", "Packet loss"),
                listOf("ru", "Нет связи", "Недоступен", "Потери пакетов"),
            )) {
                TextTable.language = language
                assertEquals(unreachable, words(node).state)
                assertEquals(unreachable, InsightCondition.Failing.said(LinkKey.Axis.Exit))
                assertEquals(unavailable, words(site.copy(text = "problem.failing/new")).state)
                assertEquals(unavailable, InsightCondition.Failing.said(LinkKey.Axis.Site))
                assertEquals(loss, words(problem().copy(text = "problem.slow/lossy")).state)
            }
        } finally {
            TextTable.language = original
        }
    }

    /** `蜂窝的 DNS`, `Home 的 DNS`. */
    @Test
    fun noSpaceStandsBetweenAChineseNameAndDe() {
        for ((name, title) in listOf("蜂窝" to "蜂窝的 DNS 不回应", "Home" to "Home 的 DNS 不回应"))
            assertEquals(title, ProblemWords(problem(InsightProblemKind.DnsFailing, network), { name }).title)
    }

    /** Those that were only in use when a DNS server did not answer are not affected. */
    @Test
    fun onlyAffectedSitesAreCounted() {
        val p = problem(InsightProblemKind.DnsFailing, network).copy(sitesTotal = 30)
        assertEquals(emptyList<ProblemWords.Fact>(), words(p).facts)
        assertEquals(emptyList<ProblemWords.Fact>(), words(p.copy(sitesAffected = 0)).facts)
        assertEquals(listOf("2 个"), words(p.copy(sitesAffected = 2)).facts.map { it.value })
    }

    @Test
    fun whatTookItsPlaceIsNamedOrNothingIsSaid() {
        fun end(p: InsightProblem) = words(p).facts.firstOrNull { it.label == "结束" }?.value
        val over = problem(ended = now).copy(end = ConclusionEnd.Superseded)
        assertNull(end(over))
        assertEquals("被「家里的 DNS 不回应」取代", end(over.copy(supersededBy = InsightProblemPart(kind = InsightProblemKind.DnsFailing, `object` = network, startedMs = 1))))
        assertEquals("之后没有数据", end(over.copy(end = ConclusionEnd.NoSamples)))
    }

    @Test
    fun whatHasNoWordsIsNotGuessed() {
        val unheard = words(problem(InsightProblemKind.Unknown("sideways")))
        assertEquals("tokyo", unheard.title)
        assertNull(unheard.state)
        assertEquals("tokyo", unheard.headline)
        assertEquals("tokyo 变慢", words(problem(slowIn = InsightLeg.Unknown("node_or_local"))).headline)
        assertEquals("慢在路由器", words(problem(slowIn = InsightLeg.Router)).headline)
        assertEquals("慢在 tokyo", words(problem(slowIn = InsightLeg.Node)).headline)
        for (kind in InsightProblemKind.knownCases) assertNotNull(kind.raw, words(problem(kind)).state)
        for (leg in InsightLeg.knownCases) assertTrue(leg.raw, leg.raw in TextTable.leg && leg.raw + "/slow" in TextTable.leg)
    }

    /** Of a network, the node is named only when one alone was slow. */
    @Test
    fun aNodeIsNamedOnlyWhenOneCanBeMeant() {
        val home = ConclusionObject(ConclusionObjectKind.Network, "n")
        fun headline(both: Boolean) = words(problem(about = home, slowIn = InsightLeg.Node, measures = listOf(measure("a", true), measure("b", both)))).headline
        assertEquals("慢在 a", headline(false))
        assertEquals("慢在 节点", headline(true))
    }

    /** The sites stand beside it already; what is left goes by the name the kernel has for it. */
    @Test
    fun whatHadTheSameCauseIsSaidOnceAndByName() {
        fun part(name: String, called: String? = null) = InsightProblemPart(kind = InsightProblemKind.Slow, `object` = site(name), siteName = called, startedMs = now)
        fun cause(vararg parts: InsightProblemPart) =
            words(problem(measures = listOf(measure("tokyo", true)), sites = listOf(hit("github.com", "GitHub")), parts = parts.toList())).facts.firstOrNull { it.label == "同一个原因" }?.value
        assertEquals("openai.com", cause(part("github.com"), part("openai.com")))
        assertEquals("OpenAI", cause(part("github.com"), part("openai.com", "OpenAI")))
        assertNull(cause(part("github.com")))
    }

    @Test
    fun aConditionIsCalledAsTheProblemBehindIt() {
        assertEquals("变慢", InsightCondition.Slow.said(LinkKey.Axis.Exit))
        assertEquals("打不开", InsightCondition.Failing.said(LinkKey.Axis.Site))
        assertEquals("连不上", InsightCondition.Failing.said(LinkKey.Axis.Exit))
    }

    @Test
    fun whenItWas() {
        val start = now - 38 * minute
        assertEquals("09:22 起", words(problem()).`when`(now))
        assertEquals("09:22 · 23 分钟", words(problem(ended = start + 23 * minute)).`when`(now))
        assertEquals("昨天 09:22 起", words(problem(started = start - day)).`when`(now))
        assertEquals("昨天 09:22 · 不到 1 分钟", words(problem(started = start - day, ended = start - day + 5000)).full(now))
        assertEquals(listOf("59 分钟", "1 小时", "1 小时 1 分", "10 小时", "1 天", "1 天 4 小时"), listOf(59, 60, 61, 600, 1440, 1680).map { ProblemWords.length(it * minute) })
    }

    @Test
    fun theListPutsWhatHoldsNowFirstThenByDay() {
        val start = now - 38 * minute
        val days = ProblemDay.group(
            listOf(problem(id = 1, started = start - 3 * day), problem(id = 2, started = start, ended = start + 1), problem(id = 3, started = start - 2 * day, ended = start - day), problem(id = 4, started = start - 1, ended = start)),
            now, zone,
        )
        assertEquals(listOf("现在" to listOf(1L), "今天" to listOf(2L, 4L), "12月22日" to listOf(3L)), days.map { d -> d.title to d.problems.map { it.id } })
    }

    /** What Rivulet dealt with stands apart from what goes wrong, and says what was done. */
    @Test
    fun whatNeedsNobodyComesLast() {
        val quic = problem(InsightProblemKind.QuicUnreachable, id = 7, level = ConclusionLevel.Handled).copy(action = ConclusionAction.RefuseQuic)
        val days = ProblemDay.group(listOf(quic, problem(id = 1), problem(id = 2, started = now - day, ended = now - day + 1)), now, zone)
        assertEquals(listOf("现在" to listOf(1L), "昨天" to listOf(2L), "已自动处理" to listOf(7L)), days.map { d -> d.title to d.problems.map { it.id } })
        assertEquals(listOf(false, false, true), days.map { it.dated })
        assertEquals("改走 TCP", words(quic).done)
        assertNull(words(problem()).done)
    }

    /** Red is for what does not work, orange for what the user can feel, and neither for what
     * Rivulet already dealt with. */
    @Test
    fun theToneFollowsWhatTheUserFeels() {
        assertEquals(ProblemTone.Failing, problem(InsightProblemKind.Failing).tone)
        assertEquals(ProblemTone.Slow, problem(level = ConclusionLevel.Handled).tone)
        assertEquals(ProblemTone.Slow, problem(InsightProblemKind.CaptivePortal, level = ConclusionLevel.NeedsYou).tone)
        assertEquals(ProblemTone.Note, problem(InsightProblemKind.Ipv6Unreachable, level = ConclusionLevel.Handled).tone)
    }

    // MARK: What the pages read

    private suspend fun TestScope.report(problems: List<InsightProblem>, showing: Boolean = false, prepare: (SampleKernel) -> Unit = {}): DiscoveryReport {
        val kernel = SampleKernel(schema = Repo.configSchema)
        prepare(kernel)
        kernel.respond(Methods.insightProblems.name, InsightProblems(atMs = now, problems = problems))
        val store = KernelStore(kernel, backgroundScope)
        store.start()
        kernel.setRunning(true)
        advanceUntilIdle()
        return DiscoveryReport(store, backgroundScope, { null }) { now }.also { it.refresh(showing) }
    }

    /** One too brief to be told of is in no list and marks nothing. */
    @Test
    fun whatIsOnlyRecordedStaysOutOfTheListAndMarksNothing() = runTest(UnconfinedTestDispatcher()) {
        val r = report(listOf(
            problem(id = 1), problem(about = site("openai.com"), id = 2, level = ConclusionLevel.RecordOnly, sites = listOf(hit("openai.com"))),
            problem(InsightProblemKind.Ipv6Unreachable, ConclusionObject(ConclusionObjectKind.Network, "n"), id = 3, level = ConclusionLevel.Handled),
        ))
        assertEquals(listOf(1L, 3L), r.listed.map { it.id })
        assertEquals(1, r.pressing)
        assertEquals(InsightCondition.Slow, r.conditions[LinkKey.site("openai.com")])
        assertEquals(InsightCondition.Slow, r.troubles[LinkKey.exit("tokyo")]?.condition)
        assertNull(r.troubles[LinkKey.site("openai.com")])
        assertEquals("still there for who comes from the site", 2L, r.problem(2)?.id)
    }

    @Test
    fun aFailureIsNotHiddenByASlowerOneAndAnEndedOneMarksNothing() = runTest(UnconfinedTestDispatcher()) {
        val r = report(listOf(problem(InsightProblemKind.Failing, node("a"), id = 1), problem(about = node("a"), id = 2), problem(InsightProblemKind.Failing, node("b"), id = 3, ended = now - 1)))
        assertEquals(mapOf(LinkKey.exit("a") to InsightCondition.Failing), r.conditions)
    }

    /** Every place that offers another node for one in trouble goes by the same numbers. */
    @Test
    fun theOthersMeasuredWithANodeAreThoseOfItsRunningProblem() = runTest(UnconfinedTestDispatcher()) {
        fun ways(ms: Double) = listOf(measure("a", true, 310.0), measure("b", false, ms), measure("c", true, 900.0))
        val r = report(listOf(problem(about = node("a"), id = 1, measures = ways(45.0)), problem(about = node("a"), id = 2, ended = now - 1, measures = ways(9.0))))
        assertEquals(mapOf("b" to 45.0), r.measured("a"))
        assertTrue(r.measured("b").isEmpty())
    }

    /** The kernel calls each app of a problem an app there, the system's processes too. */
    @Test
    fun anAppOfAProblemIsWhoItIsElsewhere() = runTest(UnconfinedTestDispatcher()) {
        val r = report(emptyList(), showing = true) {
            it.respond(Methods.insightOrigins.name, InsightOrigins(atMs = now, origins = listOf(
                InsightOrigin(downloadedBytes = 9, failed = 0, flows = 1, key = "netd", kind = FlowOriginKind.System, uploadedBytes = 0),
            ), sinceMs = 0, supported = true, untilMs = now))
        }
        fun kind(key: String) = r.origin(InsightAppBytes(downloadedBytes = 0, flows = 0, key = key, kind = FlowOriginKind.App, uploadedBytes = 0)).id.kind
        assertEquals(listOf("system", "app"), listOf("netd", "com.android.chrome").map(::kind))
    }

    /** The problems and what moved the most stand under the chart together, or not yet. */
    @Test
    fun whatStandsUnderTheChartComesAtOnce() = runTest(UnconfinedTestDispatcher()) {
        lateinit var kernel: SampleKernel
        val r = report(listOf(problem(id = 1))) { kernel = it }
        assertTrue("the problems alone", r.loaded && !r.ready)
        r.refresh(showing = true)
        assertTrue(r.ready)
        r.show("n")
        assertFalse("another network's are not this one's", r.ready)
        r.refresh(showing = true)
        assertTrue(r.ready)
        // One of them failing keeps the other from nobody.
        kernel.fail(Methods.insightProblems.name, RpcException(ErrorCode.UNREACHABLE, "no"))
        r.show(null)
        r.refresh(showing = true)
        assertTrue(r.ready && !r.loaded)
    }

    // MARK: The chart

    @Test
    fun aProblemCoversTheBarsItFellInto() {
        val bars = (0 until 10).map { InsightBar(downloadedBytes = 1, durationMs = 100, startMs = it * 100L, uploadedBytes = 1) }
        val marks = DayMarks.marks(listOf(
            problem(id = 1, started = 250, ended = 420), problem(id = 2, started = 910), problem(id = 3, started = 310, ended = 310), problem(id = 4, started = 2_000),
            // It may be over, though that is not certain yet: as long as it was seen.
            problem(id = 5, started = 250, last = 640),
        ), bars, 1_000)
        assertEquals(listOf(1L to 2..4, 2L to 9..9, 3L to 3..3, 5L to 2..6), marks.map { it.id to it.bars })
        assertEquals(listOf(false, true, false, true), marks.map { it.running })
    }

    @Test
    fun namesHideNeitherBarsNorOneAnother() {
        val tops = listOf(90f, 90f, 40f, 90f, 90f, 90f, 90f, 90f, 90f, 90f)
        val marks = listOf(2, 3, 9).mapIndexed { i, bar -> DayMarks.Mark(i.toLong(), bar..bar, false, bar.toLong()) }
        val placed = DayMarks.place(marks, mapOf(0L to 60f, 1L to 60f, 2L to 60f), tops, 20f, 200f, 14f)
        assertEquals(setOf(0L, 1L, 2L), placed.keys)
        for ((id, p) in placed) {
            assertTrue(p.x >= 0 && p.x + p.width <= 200 && p.y >= 0)
            tops.forEachIndexed { bar, top -> if (p.x < (bar + 1) * 20 && p.x + p.width > bar * 20) assertTrue(p.y + p.height <= top) }
            for ((other, q) in placed) if (other != id) assertTrue(p.x + p.width <= q.x || q.x + q.width <= p.x || p.y + p.height <= q.y || q.y + q.height <= p.y)
        }
        // No room above a full bar: left out, not drawn over it.
        assertTrue(DayMarks.place(marks.take(1), mapOf(0L to 60f), tops.map { 10f }, 20f, 200f, 14f).isEmpty())
    }

    @Test
    fun theTimesStandOnWholeHoursAcrossAShorterDay() {
        // The clock skips 02:00 on 2026-03-29.
        val berlin = ZoneId.of("Europe/Berlin")
        val start = ZonedDateTime.of(2026, 3, 28, 20, 0, 0, 0, berlin).toInstant().toEpochMilli()
        assertEquals(listOf("00:00", "06:00", "12:00", "18:00"), DayTicks.ticks(start, start + day, days = false, every = 6, zone = berlin).map { it.label })
        assertEquals(listOf("3月29日", "3月30日", "3月31日"), DayTicks.ticks(start, start + 3 * day, days = true, every = 1, zone = berlin).map { it.label })
    }
}
