package dev.rivulet.app

import dev.rivulet.app.logic.FlowRow
import dev.rivulet.app.logic.LinkKey
import dev.rivulet.app.logic.Phrase
import dev.rivulet.app.logic.SubjectFact
import dev.rivulet.app.logic.SubjectLive
import dev.rivulet.app.logic.going
import dev.rivulet.app.model.InsightModel
import dev.rivulet.app.model.KernelStore
import dev.rivulet.app.model.SampleController
import dev.rivulet.app.model.SubjectReport
import dev.rivulet.app.sample.SampleDay
import dev.rivulet.app.sample.SampleKernel
import dev.rivulet.control.FlowPage
import dev.rivulet.control.FlowTarget
import dev.rivulet.control.FlowTargetKind
import dev.rivulet.control.InsightCondition
import dev.rivulet.control.InsightMeasure
import dev.rivulet.control.InsightSiteDetail
import dev.rivulet.control.InsightSiteOutbound
import dev.rivulet.control.InsightSiteUsage
import dev.rivulet.control.GroupSwitch
import dev.rivulet.control.GroupSwitchReason
import dev.rivulet.control.Methods
import dev.rivulet.control.Network
import dev.rivulet.control.NetworkChangeKind
import dev.rivulet.control.NetworkChanged
import dev.rivulet.control.Notice
import dev.rivulet.control.RuntimeState
import dev.rivulet.control.SiteKey
import dev.rivulet.control.call
import androidx.compose.runtime.snapshots.Snapshot
import dev.rivulet.app.model.ReadingsModel
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.launch
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.advanceUntilIdle
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** How an app, a site or an outbound is doing, and which way to go instead. */
@OptIn(ExperimentalCoroutinesApi::class)
class SubjectReportTest {
    private val now = 1_765_420_000_000L

    private suspend fun TestScope.opened(case: SampleDay.Case = SampleDay.Case.Slow): Pair<SampleKernel, KernelStore> {
        val kernel = SampleKernel(schema = Repo.configSchema)
        kernel.setRunning(true)
        kernel.useDay(case, now)
        // A group can also go direct.
        val state: RuntimeState = kernel.call(Methods.stateGet)
        val proxy = state.groups.getValue("proxy")
        kernel.respond(Methods.stateGet.name, state.copy(groups = state.groups + ("proxy" to proxy.copy(members = proxy.members + "direct"))))
        val store = KernelStore(kernel, backgroundScope)
        store.start()
        SampleController(kernel).start()
        advanceUntilIdle()
        assertTrue(store.isDirect("direct"))
        return kernel to store
    }

    private fun way(name: String, ms: Double?, condition: InsightCondition = InsightCondition.Fine, current: Boolean = false, udp: Boolean? = null, enough: Boolean = true) = InsightSiteOutbound(
        condition = condition, current = if (current) true else null, downloadedBytes = 0, failed = 0, flows = 9, outbound = name,
        response = InsightMeasure(enough = enough, nowMs = ms, samples = 9), udp = udp, uploadedBytes = 0,
    )

    @Test
    fun anotherOutboundIsOfferedOnlyWhenItWouldHelp() = runTest(UnconfinedTestDispatcher()) {
        val report = SubjectReport(opened().second)
        fun better(condition: InsightCondition, vararg ways: InsightSiteOutbound, udp: Boolean = false): String? {
            val usage = InsightSiteUsage(condition = condition, downloadedBytes = 0, failed = 0, flows = 9, response = InsightMeasure(enough = true, samples = 9), site = SiteKey(key = "github.com"), uploadedBytes = 0)
            return report.better(InsightSiteDetail(atMs = 0, domains = emptyList(), outbounds = ways.toList(), sinceMs = 0, testUrl = "", untilMs = 0, usage = usage), udp)?.outbound
        }
        val slow = way("a", 500.0, InsightCondition.Slow, current = true)
        assertEquals("c", better(InsightCondition.Slow, slow, way("b", 200.0), way("c", 150.0)))
        assertNull(better(InsightCondition.Fine, slow, way("b", 200.0)))
        // Not clearly quicker, not known well enough, in trouble itself, or not through a node.
        assertNull(better(InsightCondition.Slow, slow, way("b", 450.0)))
        assertNull(better(InsightCondition.Slow, slow, way("b", 100.0, enough = false)))
        assertNull(better(InsightCondition.Slow, slow, way("b", 100.0, InsightCondition.Slow)))
        assertNull(better(InsightCondition.Slow, slow, way("direct", 10.0)))
        // What carries no UDP does not help a site that uses it.
        assertEquals("c", better(InsightCondition.Slow, slow, way("b", 100.0, udp = false), way("c", 200.0, udp = true), udp = true))
        // Where nothing gets through, slower is still better.
        assertEquals("b", better(InsightCondition.Failing, way("a", null, InsightCondition.Failing, current = true), way("b", 900.0)))
    }

    /** The page shows how the other nodes did meanwhile: the one offered is the best of those. */
    @Test
    fun aNodeInTroubleIsLeftForTheBestOfThoseMeasuredWithIt() = runTest(UnconfinedTestDispatcher()) {
        val report = SubjectReport(opened().second)
        val conditions = mapOf<LinkKey, InsightCondition>(LinkKey.exit("tokyo-naive") to InsightCondition.Slow, LinkKey.exit("sg-naive") to InsightCondition.Slow)
        val measured = mapOf("hk-naive" to 45.0, "tokyo-snell6" to 70.0, "sg-naive" to 9.0, "direct" to 1.0)
        assertEquals("hk-naive", report.better("tokyo-naive", "proxy", conditions, measured))
        assertNull(report.better("tokyo-naive", "proxy", emptyMap(), measured))
        assertTrue("direct" !in report.candidates("tokyo-naive"))
    }

    @Test
    fun aChoiceMadeHereCanBeTakenBack() = runTest(UnconfinedTestDispatcher()) {
        val (kernel, store) = opened()
        val report = SubjectReport(store)
        report.switchGroup("proxy", "tokyo-naive", "hk-naive")
        advanceUntilIdle()
        assertEquals("hk-naive", store.selected("proxy"))
        assertEquals(listOf("proxy"), report.standing.map { it.group })
        report.switchGroup("proxy", "hk-naive", "tokyo-naive")
        advanceUntilIdle()
        assertEquals("tokyo-naive", store.selected("proxy"))
        assertTrue(report.standing.isEmpty())
        assertEquals(2, kernel.calls.count { it == Methods.selectorSelect.name })
    }

    /** A connection from before the kernel was asked tells nothing of where the site goes now. */
    @Test
    fun aSiteGoesWhereItsConnectionsWentSince() = runTest(UnconfinedTestDispatcher()) {
        val (kernel, store) = opened()
        val flow = kernel.call(Methods.flowsList, FlowPage()).flows.first { it.domain == "chatgpt.com" }
        val key = LinkKey.site("chatgpt.com")
        val site = InsightSiteDetail(
            atMs = now - 60_000, domains = emptyList(), outbounds = listOf(way("sg", 80.0, current = true), way("hk", null)), sinceMs = 0, testUrl = "", untilMs = now,
            usage = InsightSiteUsage(condition = InsightCondition.Fine, downloadedBytes = 0, failed = 0, flows = 9, outbound = "sg", response = InsightMeasure(enough = true, samples = 9), site = SiteKey(key = key.name), uploadedBytes = 0),
        )
        val model = InsightModel(store, backgroundScope) { now }
        fun facts(startedMs: Long): Map<String, SubjectFact.Value> {
            val live = SubjectLive(listOf(FlowRow.of(flow.copy(startedMs = startedMs, route = flow.route.copy(outbound = "hk")))), key, 0, now + 1) { false }
            return model.facts(SubjectReport.Answer.Site(site.going(live)), live).associate { it.name to it.value }
        }
        assertEquals(SubjectFact.Value.Text("hk"), facts(now - 9_000)["出口"])
        assertTrue(Phrase.rule in facts(now - 9_000))
        // What stands under its name says the same, without the rule it went by before.
        assertEquals(SubjectFact.Value.Text("sg"), facts(now - 90_000)["出口"])
        assertFalse(Phrase.rule in facts(now - 90_000))
    }

    /** Whoever sends it another way, and however: the kernel is asked again at once. */
    @Test
    fun whatCanSendASiteAnotherWayHasTheKernelAskedAgain() = runTest(UnconfinedTestDispatcher()) {
        val (kernel, store) = opened()
        val report = SubjectReport(store)
        val home = ReadingsModel(store, backgroundScope) { now }
        fun asked() = kernel.calls.count { it == Methods.insightSite.name }
        fun askedForHome() = kernel.calls.count { it == Methods.insightServices.name }
        fun settle() { Snapshot.sendApplyNotifications(); testScheduler.runCurrent() }
        backgroundScope.launch { report.follow(SubjectReport.Question(LinkKey.site("github.com"), null)) }
        home.attach()
        settle()
        assertEquals(1 to 1, asked() to askedForHome())
        // On the nodes' page, not here.
        store.select("proxy", "hk-naive")
        settle()
        assertEquals("a choice", 2, asked())
        val generation = store.info!!.generation
        val turns = listOf(
            "an automatic group" to Notice.Payload.GroupSwitched(GroupSwitch(group = "auto", member = "hk-naive", network = Network.Tcp, previous = "tokyo-naive", reason = GroupSwitchReason.Probe)),
            "the rules" to Notice.Payload.RuleSetUpdated("ads"),
            "the network" to Notice.Payload.NetworkChanged(NetworkChanged(change = NetworkChangeKind.Started, network = store.info?.network)),
        )
        turns.forEachIndexed { i, (what, payload) ->
            store.apply(Notice(generation = generation, payload = payload))
            settle()
            assertEquals(what, 3 + i, asked())
        }
        // What says nothing of ways does not.
        store.apply(Notice(generation = generation, payload = Notice.Payload.NetworkNamed(store.info!!.network!!)))
        settle()
        assertEquals(2 + turns.size, asked())
        assertEquals("the home page", asked(), askedForHome())
        home.detach()
    }

    /** The pages of one day say the same of it. */
    @Test
    fun theSamplesPagesAgree() = runTest(UnconfinedTestDispatcher()) {
        val (_, store) = opened()
        val model = InsightModel(store, backgroundScope) { now }
        model.flows.attach()
        model.discovery.refresh(showing = true)
        advanceUntilIdle()
        val key = LinkKey.exit("tokyo-naive")
        val question = SubjectReport.Question(key, store.info?.network?.id)
        model.subjects.read(question)
        val answer = model.subjects.answer(question) as SubjectReport.Answer.Exit
        assertEquals("变慢", model.status(answer, SubjectLive(emptyList(), key, 0, now) { false }, now)?.text?.substringBefore("，"))
        assertEquals("tokyo-naive", model.discovery.running(answer.use.problem)?.`object`?.name)
        assertTrue(model.namesApps && model.discovery.movers(LinkKey.Axis.Source).isNotEmpty())
        model.flows.detach()
    }

    /** One of a site's names sent elsewhere is named: the others still go the usual way. */
    @Test
    fun aRuleForOneOfItsNamesSaysWhich() {
        val site = SiteKey(key = "github", name = "GitHub")
        fun rule(target: String) = SubjectReport.Rerouted(1, target, "direct", null)
        assertEquals("github.com", rule("github.com").alone(site))
        assertNull(rule("github").alone(site))
    }
}
