package dev.rivulet.app

import dev.rivulet.app.model.HomeModel
import dev.rivulet.app.model.KernelStore
import dev.rivulet.app.model.RunState
import dev.rivulet.app.model.SampleController
import dev.rivulet.app.model.subtitle
import dev.rivulet.app.sample.SampleKernel
import dev.rivulet.app.vpn.RivuletVpnService
import dev.rivulet.control.EventKind
import dev.rivulet.control.KernelConnection
import dev.rivulet.control.LatencyResult
import dev.rivulet.control.Methods
import dev.rivulet.control.ModeChange
import dev.rivulet.control.Notice
import dev.rivulet.control.RpcMethod
import dev.rivulet.control.RuntimeState
import dev.rivulet.control.TrafficPoint
import dev.rivulet.control.call
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.delay
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.advanceUntilIdle
import kotlinx.coroutines.launch
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

@OptIn(ExperimentalCoroutinesApi::class)
class StoreTest {
    private val now = 1_800_000_000_000L

    private fun TestScope.setUp(): Triple<SampleKernel, KernelStore, SampleController> {
        val sample = SampleKernel(schema = Repo.configSchema, now = now)
        val store = KernelStore(sample, backgroundScope, clock = { now })
        val controller = SampleController(sample, clock = { now })
        store.start()
        return Triple(sample, store, controller)
    }

    @Test
    fun startsStoppedAndLoadsEverythingOnceRunning() = runTest(UnconfinedTestDispatcher()) {
        val (sample, store, controller) = setUp()
        advanceUntilIdle()
        assertFalse(store.status.isOpen)
        assertEquals(RunState.Stopped(null), RunState.of(store, controller, now))
        assertEquals("已停止", RunState.of(store, controller, now).subtitle(null))

        controller.start()
        advanceUntilIdle()
        assertTrue(store.status.isOpen)
        assertEquals(RunState.Running, RunState.of(store, controller, now))
        assertEquals("正在运行 · 规则模式", RunState.Running.subtitle(store.runtime?.mode))
        assertEquals(52L, store.info?.generation)
        assertEquals(listOf("proxy", "udp", "auto", "airport"), store.groups)
        assertEquals("tokyo-naive", store.selected("proxy"))
        assertEquals(86L, store.latency("proxy")?.unifiedMs)
        assertEquals("direct", store.directOutbound)
        assertFalse(store.catalog.isEmpty)
        assertTrue(sample.calls.containsAll(listOf("daemon.info", "state.get", "config.schema", "config.get")))

        controller.stop()
        advanceUntilIdle()
        assertFalse(store.status.isOpen)
        assertEquals(RunState.Stopped(null), RunState.of(store, controller, now))
    }

    @Test
    fun ruleSetFailuresComeFromTheListAndEvents() = runTest(UnconfinedTestDispatcher()) {
        val (sample, store, controller) = setUp()
        controller.start()
        advanceUntilIdle()
        // The sample's ads list failed before the app was watching.
        assertEquals(mapOf("ads" to dev.rivulet.control.RuleSetErrorKind.Connect), store.ruleSetFailures)
        sample.push(Notice.Payload.RuleSetUpdated("ads"))
        advanceUntilIdle()
        assertEquals(emptyMap<String, Any?>(), store.ruleSetFailures)
    }

    @Test
    fun aKernelThatDoesNotComeUpIsAFailure() = runTest(UnconfinedTestDispatcher()) {
        val (sample, store, controller) = setUp()
        controller.start()
        sample.setRunning(false)
        advanceUntilIdle()
        assertTrue(RunState.of(store, controller, now + 1_000) is RunState.Starting)
        assertTrue(RunState.of(store, controller, now + RunState.START_GRACE_MS + 1) is RunState.Failed)
    }

    @Test
    fun subscribesToTrafficOnlyWhileTheHomePageShows() = runTest(UnconfinedTestDispatcher()) {
        val (sample, store, controller) = setUp()
        controller.start()
        advanceUntilIdle()
        assertFalse(EventKind.TrafficTotal in sample.subscriptions.last())
        val home = HomeModel(store, backgroundScope, clock = { now })
        home.attach()
        advanceUntilIdle()
        assertTrue(EventKind.TrafficTotal in sample.subscriptions.last())
        assertEquals(60, store.seconds.size)
        assertEquals(60, home.minutes.size)
        assertNotNull(home.stats)

        val second = TrafficPoint(downloadedBytes = 1_000, intervalMs = 1000, timeMs = now / 1000 * 1000 + 1000, uploadedBytes = 10)
        sample.push(Notice.Payload.TrafficTotal(second))
        advanceUntilIdle()
        assertEquals(second, store.seconds.last())
        assertEquals(1, home.tick)

        home.detach()
        advanceUntilIdle()
        assertFalse(EventKind.TrafficTotal in sample.subscriptions.last())

        // The page returned to shows what it last did, as of then, until the kernel has told what came since.
        assertEquals(second, store.seconds.last())
        sample.answersAfterMs = 500
        home.attach()
        runCurrent()
        assertEquals(second.timeMs, store.secondsEndMs)
        sample.push(Notice.Payload.TrafficTotal(second.copy(timeMs = second.timeMs + 20_000)))
        runCurrent()
        assertEquals(second, store.seconds.last())
        advanceTimeBy(3_000)
        assertEquals(null, store.secondsEndMs)
        assertEquals(60, store.seconds.size)
    }

    @Test
    fun saysNothingOfTheConfigurationBeforeItIsRead() = runTest(UnconfinedTestDispatcher()) {
        val (sample, store, controller) = setUp()
        sample.answersAfterMs = 500
        controller.start()
        runCurrent()
        assertTrue(store.status.isOpen)
        assertTrue(store.waits)
        advanceTimeBy(3_000)
        assertFalse(store.waits)
        assertTrue(store.summary.components.isNotEmpty())
        assertNotNull(store.runtime)

        // Read again, what is known stays.
        val again = launch { store.refreshAll() }
        runCurrent()
        assertFalse(store.waits)
        assertTrue(store.summary.components.isNotEmpty())
        again.join()
    }

    @Test
    fun followsEventsAndActions() = runTest(UnconfinedTestDispatcher()) {
        val (sample, store, controller) = setUp()
        controller.start()
        advanceUntilIdle()
        store.select("proxy", "hk-naive")
        advanceUntilIdle()
        assertEquals("hk-naive", store.selected("proxy"))
        assertTrue("selector.select" in sample.calls)

        sample.push(Notice.Payload.ModeChanged(ModeChange(mode = "global", previous = "rule")))
        advanceUntilIdle()
        assertEquals("global", store.runtime?.mode)
        assertEquals("模式切换到全局", store.recent.first().text)
    }

    @Test
    fun anUnpublishedProbeCannotOverwriteTheCurrentNode() = runTest(UnconfinedTestDispatcher()) {
        val sample = SampleKernel(schema = Repo.configSchema, now = now)
        val tag = "hk-naive"
        val discarded = LatencyResult(outbound = tag, testedAtMs = now + 10_000, unifiedMs = 1, url = "https://probe.example")
        var tested = false
        val connection = object : KernelConnection by sample {
            @Suppress("UNCHECKED_CAST")
            override suspend fun <P, R> call(method: RpcMethod<P, R>, params: P): R {
                if (method.name == Methods.outboundsTest.name) {
                    tested = true
                    return listOf(discarded) as R
                }
                if (tested && method.name == Methods.stateGet.name) delay(500)
                return sample.call(method, params)
            }
        }
        val store = KernelStore(connection, backgroundScope, clock = { now })
        store.start()
        SampleController(sample, clock = { now }).start()
        advanceUntilIdle()
        val current = requireNotNull(store.latency(tag))
        store.test(listOf(tag))
        advanceTimeBy(100)
        assertTrue(tested)
        assertEquals(current, store.latency(tag))
        assertTrue(store.testing.isEmpty())
        sample.push(Notice.Payload.LatencyTested(discarded), generation = 51)
        advanceTimeBy(100)
        assertEquals(current, store.latency(tag))
        advanceTimeBy(500)
        assertEquals(current, store.latency(tag))
    }

    /** The notification names the node most of the traffic goes through, as it is now. */
    @Test
    fun theNotificationNamesTheNode() = runTest(UnconfinedTestDispatcher()) {
        val (sample, store, controller) = setUp()
        assertNull(RivuletVpnService.title(store))
        controller.start()
        advanceUntilIdle()
        assertEquals("规则模式 · tokyo-naive", RivuletVpnService.title(store))
        store.select("proxy", "hk-naive")
        advanceUntilIdle()
        assertEquals("规则模式 · hk-naive", RivuletVpnService.title(store))
        val state: RuntimeState = sample.call(Methods.stateGet)
        for ((mode, title) in listOf("global" to "全局模式 · hk-naive", "direct" to "直连模式")) {
            sample.respond(Methods.stateGet.name, state.copy(mode = mode))
            store.loadState()
            assertEquals(title, RivuletVpnService.title(store))
        }
    }

    @Test
    fun anOutboundStaysTestingWhileAnyRoundWaitsForIt() = runTest(UnconfinedTestDispatcher()) {
        val (_, store, controller) = setUp()
        controller.start()
        advanceUntilIdle()
        val members = store.members("proxy")
        assertTrue("hk-naive" in members)
        assertEquals(members, store.testTargets(listOf("proxy")))
        val before = store.runtime?.latency?.get("hk-naive")
        // One member alone, then its group while the first test still runs.
        store.test(listOf("hk-naive"))
        advanceTimeBy(100)
        store.test(listOf("proxy"))
        assertEquals(members.toSet(), store.testing)
        // The member's own test is done (its result is in), its group's is not: still testing.
        // The kernel's tests run in the background scope, so time is advanced by hand.
        advanceTimeBy(550)
        assertTrue(store.runtime?.latency?.get("hk-naive") != before)
        assertEquals(members.toSet(), store.testing)
        advanceTimeBy(1000)
        assertEquals(emptySet<String>(), store.testing)
    }

    @Test
    fun aKernelThatGoesAwayEndsEveryTest() = runTest(UnconfinedTestDispatcher()) {
        val (_, store, controller) = setUp()
        controller.start()
        advanceUntilIdle()
        store.test(emptyList())
        assertTrue(store.testing.isNotEmpty())
        controller.stop()
        advanceUntilIdle()
        assertEquals(emptySet<String>(), store.testing)
    }

    @Test
    fun theConclusionsReachTheNotifications() = runTest(UnconfinedTestDispatcher()) {
        val sample = SampleKernel(schema = Repo.configSchema, now = now)
        val store = KernelStore(sample, backgroundScope, clock = { now })
        val seen = mutableListOf<String>()
        store.conclusionSink = object : dev.rivulet.app.model.ConclusionSink {
            override fun started(c: dev.rivulet.control.Conclusion) { seen += "started ${c.key}" }
            override fun updated(c: dev.rivulet.control.Conclusion) { seen += "updated ${c.key}" }
            override fun ended(e: dev.rivulet.control.ConclusionEnded) { seen += "ended ${e.key}" }
            override fun reconcile(held: List<dev.rivulet.control.Conclusion>) { seen += "reconcile ${held.map { it.key }}" }
        }
        store.start()
        assertTrue(EventKind.ConclusionStarted in sample.subscriptions.last() && EventKind.ConclusionEnded in sample.subscriptions.last())
        // Already holding when the app connects: the list reconciles.
        val group = conclusion("group_down", "group", "auto", mapOf("group" to "auto", "members" to "3", "failed_members" to "3"), since = now)
        sample.raise(group)
        SampleController(sample, clock = { now }).start()
        advanceUntilIdle()
        assertEquals("reconcile [group_down:group:auto]", seen.last())
        assertEquals(listOf("group_down:group:auto"), store.conclusions.map { it.key })
        seen.clear()
        val node = conclusion("node_down", "node", "hk", mapOf("outbound" to "hk"), since = now)
        sample.raise(node)
        sample.push(Notice.Payload.ConclusionUpdated(node))
        sample.push(Notice.Payload.ConclusionEnded(ended(node)))
        advanceUntilIdle()
        assertEquals(listOf("started node_down:node:hk", "updated node_down:node:hk", "ended node_down:node:hk"), seen)
        assertEquals(listOf("group_down:group:auto"), store.conclusions.map { it.key })
    }
}
