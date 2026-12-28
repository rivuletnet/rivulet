package dev.rivulet.app

import dev.rivulet.app.logic.FlowRow
import dev.rivulet.app.model.ConnectionsModel
import dev.rivulet.app.model.KernelStore
import dev.rivulet.app.model.SampleController
import dev.rivulet.app.sample.SampleInsight
import dev.rivulet.app.sample.SampleKernel
import dev.rivulet.control.*
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import org.junit.Assert.*
import org.junit.Test

@OptIn(ExperimentalCoroutinesApi::class)
class ConnectionSyncTest {
    private val now = 1_765_420_000_000L
    private val data = SampleInsight.responses(SampleInsight.Case.Failing, now)
    private val original = data[Methods.insightServices.name] as InsightServices
    private val failed = (data[SampleInsight.CLOSED_KEY] as FlowList).flows.single { it.id == 610L }.copy(service = null)

    private val flow = Flow(destination = "example.com:443", source = "127.0.0.1:1234", inbound = "tun",
        network = Network.Udp, startedMs = 100, generation = 52, id = 1, route = RouteSummary(outbound = "direct", reason = "final"))
    private fun end(id: Long) = FlowEnd(downloadedBytes = 42, id = id, reason = FlowEndReason.Completed, route = flow.route, uploadedBytes = 0)
    private fun rejection(id: Long) = FlowRejection(cause = RejectCause.Rule, destination = "ads.example.com:443", id = id,
        inbound = flow.inbound, method = RejectMethod.Drop, network = flow.network, reason = "rule 1", source = flow.source)

    // Hold one reply after the kernel took its snapshot, allowing other requests and events through.
    private class Delayed(val kernel: SampleKernel = SampleKernel(schema = Repo.configSchema)) : KernelConnection by kernel {
        val pages = mutableListOf<FlowPage>()
        var failures = emptySet<FlowScope>()
        private var hold: Pair<FlowScope, CompletableDeferred<Unit>>? = null
        fun holdNext(scope: FlowScope) = CompletableDeferred<Unit>().also { hold = scope to it }

        override suspend fun <P, R> call(method: RpcMethod<P, R>, params: P): R {
            val result = kernel.call(method, params)
            if (params is FlowPage) {
                pages += params
                hold?.takeIf { it.first == params.scope }?.let {
                    hold = null
                    it.second.await()
                }
                if (params.scope in failures) error("snapshot unavailable")
            }
            return result
        }

        fun active(vararg flows: Flow) = kernel.respond(Methods.flowsList.name, FlowList(flows.toList(), flows.size.toLong()))
    }

    private val ConnectionsModel.active get() = rows.filter { it.kind == FlowRow.Kind.Active }

    private fun TestScope.attach(c: Delayed): ConnectionsModel {
        c.active(flow)
        c.kernel.respond(SampleInsight.CLOSED_KEY, FlowList(emptyList(), 0))
        c.kernel.respond(SampleInsight.REJECTED_KEY, FlowList(emptyList(), 0))
        val store = KernelStore(c, backgroundScope)
        store.start()
        c.kernel.setRunning(true)
        runCurrent()
        return ConnectionsModel(store, backgroundScope) { 1000 + testScheduler.currentTime }.also {
            it.attach()
            runCurrent()
        }
    }

    @Test
    fun initialReadMergesEventsOnBothSidesOfTheTimer() = runTest {
        val c = Delayed()
        val reply = c.holdNext(FlowScope.Rejected)
        val model = attach(c)
        assertFalse(model.loaded)
        c.kernel.push(Notice.Payload.FlowClosed(end(1)))
        c.kernel.push(Notice.Payload.FlowOpened(flow.copy(id = 2)))
        c.kernel.push(Notice.Payload.FlowRejected(rejection(3)))
        advanceTimeBy(1100)
        assertEquals(2L, model.active.single().id)
        model.traffic(listOf(FlowTraffic(id = 2, domain = "live.test", downloadedBytes = 9, downloadRate = 9, uploadedBytes = 0, uploadRate = 0)))
        model.opened(flow.copy(id = 4))
        model.closed(end(4))
        model.rejected(rejection(5))
        reply.complete(Unit)
        runCurrent()
        assertTrue(model.loaded)
        assertEquals("live.test", model.active.single().domain)
        assertEquals(9L, model.active.single().downRate)
        assertEquals(5, model.rows.size)
        assertEquals(setOf(1L, 4L), model.rows.filter { it.kind == FlowRow.Kind.Ended }.map { it.id }.toSet())
        assertEquals(setOf(3L, 5L), model.rows.filter { it.kind == FlowRow.Kind.Rejected }.map { it.id }.toSet())
        assertEquals(1000L, model.rows.single { it.id == 1L }.endedMs)
    }

    @Test
    fun lateReaderCannotConsumeNewEventsOrReviveAnOldSession() = runTest {
        val c = Delayed()
        val model = attach(c)
        val original = model.active.single()
        model.closed(end(1))
        model.flush()
        val old = c.holdNext(FlowScope.Rejected)
        model.retry()
        runCurrent()
        c.active(flow, flow.copy(id = 2, downloadRate = 80))
        val latest = c.holdNext(FlowScope.Active)
        model.retry()
        runCurrent()
        model.opened(flow.copy(id = 3))
        model.traffic(listOf(FlowTraffic(id = 2, domain = "one-shot.test", downloadedBytes = 10, downloadRate = 10,
            uploadedBytes = 0, uploadRate = 0)))
        old.complete(Unit)
        advanceTimeBy(1100)
        model.traffic(listOf(FlowTraffic(id = 2, downloadedBytes = 20, downloadRate = 10, uploadedBytes = 0, uploadRate = 0)))
        model.traffic(emptyList())
        latest.complete(Unit)
        runCurrent()
        assertEquals(setOf(2L, 3L), model.active.map { it.id }.toSet())
        val second = model.active.single { it.id == 2L }
        assertEquals("one-shot.test", second.domain)
        assertEquals(20L, second.downloaded)
        assertEquals(0L, second.downRate)
        assertFalse(model.canClose(original))
        assertTrue(model.canClose(second))
    }

    @Test
    fun aRefreshCannotReviveOrCloseAnEndedConnection() = runTest {
        val c = Delayed()
        val model = attach(c)
        val original = model.active.single()
        val reply = c.holdNext(FlowScope.Closed)
        model.retry()
        runCurrent()
        model.opened(flow)
        model.closed(end(1))
        model.opened(flow)
        model.rejected(rejection(1))
        advanceTimeBy(1100)
        assertTrue(model.active.isEmpty())
        reply.complete(Unit)
        runCurrent()
        model.close(original)
        runCurrent()
        assertFalse(c.kernel.calls.contains(Methods.flowsClose.name))
        assertEquals(FlowRow.Kind.Ended, model.rows.single().kind)
        assertEquals(42L, model.rows.single().downloaded)
    }

    @Test
    fun sessionWinsEvenWhenItsRejectionArrivesFirst() = runTest {
        val c = Delayed()
        val model = attach(c)
        model.rejected(rejection(2))
        advanceTimeBy(1100)
        model.opened(flow.copy(id = 2))
        model.opened(flow.copy(id = 2))
        model.closed(end(1))
        model.rejected(rejection(2))
        model.flush()
        assertEquals(2L, model.active.single().id)
        assertEquals(2, model.rows.size)
        model.closed(end(2))
        model.flush()
        model.opened(flow.copy(id = 2))
        model.flush()
        assertTrue(model.rows.all { it.kind == FlowRow.Kind.Ended })
    }

    /** QUIC refused for the app to go on over TCP: the session is over with nothing gone through it,
     * and what the kernel keeps is the refusal, with its app and its way. */
    @Test
    fun aSessionThatWasOnlyRefusedIsListedOnceAndByItsRecord() = runTest {
        val c = Delayed()
        val model = attach(c)
        val session = flow.copy(id = 7, route = RouteSummary(outbound = "", reason = "routed per destination"))
        model.opened(session)
        model.rejected(rejection(7).copy(code = ReasonCode.RouteQuicUnreachable))
        model.closed(end(7).copy(route = session.route, onlyRefused = true))
        c.kernel.respond(SampleInsight.REJECTED_KEY, FlowList(listOf(session.copy(
            startedMs = 900, endedMs = 900, state = FlowState.Rejected, app = "org.example.app", route = RouteSummary(outbound = "tokyo", reason = "final"),
            rejection = FlowRefusal(cause = RejectCause.Observation, code = ReasonCode.RouteQuicUnreachable, method = RejectMethod.Default, reason = "observation 2"),
        )), 1))
        advanceTimeBy(1100)
        val row = model.rows.single { it.id == 7L }
        assertTrue(row.fellBack)
        assertEquals("tokyo" to "org.example.app", row.outbound to row.app)
        assertEquals(1L, c.pages.last { it.scope == FlowScope.Rejected }.limit)
    }

    @Test
    fun aCloseBetweenPagesUsesThePreviouslyVisibleIdentity() = runTest {
        val c = Delayed()
        val model = attach(c)
        val row = model.active.single()
        c.active()
        val reply = c.holdNext(FlowScope.Closed)
        model.retry()
        runCurrent()
        assertFalse(model.canClose(row))
        model.closed(end(row.id))
        reply.complete(Unit)
        runCurrent()
        val ended = model.rows.single()
        assertEquals(FlowRow.Kind.Ended, ended.kind)
        assertEquals(row.targetAddress, ended.targetAddress)
        assertFalse(model.canClose(row))
        advanceTimeBy(ConnectionsModel.WINDOW_MS + 1)
        model.flush()
        assertTrue(model.rows.isEmpty())
    }

    @Test
    fun missingPagesKeepEventsAndDoNotAuthorizeStaleCloses() = runTest {
        val c = Delayed()
        val model = attach(c)
        val original = model.active.single()
        for (failures in listOf(setOf(FlowScope.Active), setOf(FlowScope.Active, FlowScope.Closed, FlowScope.Rejected))) {
            c.failures = failures
            val reply = c.holdNext(FlowScope.Active)
            model.retry()
            runCurrent()
            val id = failures.size + 1L
            model.opened(flow.copy(id = id))
            model.closed(end(id))
            model.rejected(rejection(id + 10))
            advanceTimeBy(1100)
            model.opened(flow.copy(id = id + 20))
            reply.complete(Unit)
            runCurrent()
            assertNotNull(model.unavailable)
            assertEquals(FlowRow.Kind.Ended, model.rows.single { it.id == id }.kind)
            assertEquals(FlowRow.Kind.Rejected, model.rows.single { it.id == id + 10 }.kind)
            assertTrue(model.active.any { it.id == id + 20 })
            model.close(original)
            runCurrent()
            assertFalse(c.kernel.calls.contains(Methods.flowsClose.name))
        }
    }

    @Test
    fun reconnectingDiscardsOldRepliesAndEvents() = runTest {
        val c = Delayed()
        val model = attach(c)
        val original = model.active.single()
        val old = c.holdNext(FlowScope.Rejected)
        model.retry()
        runCurrent()
        model.closed(end(1))
        model.opened(flow.copy(id = 9))
        c.kernel.setRunning(false)
        runCurrent()
        c.active(flow.copy(startedMs = 200))
        c.kernel.setRunning(true)
        runCurrent()
        old.complete(Unit)
        advanceTimeBy(1100)
        val current = model.active.single()
        assertEquals(200L, current.startedMs)
        model.close(original)
        runCurrent()
        assertEquals(current, model.active.single())
        assertFalse(c.kernel.calls.contains(Methods.flowsClose.name))
    }

    @Test
    fun theEndedAreReadOnEvenWithoutAnEvent() = runTest(UnconfinedTestDispatcher()) {
        val kernel = SampleKernel(schema = Repo.configSchema, now = now)
        kernel.useInsight(SampleInsight.Case.Failing)
        kernel.respond(SampleInsight.CLOSED_KEY, FlowList(emptyList(), 0))
        val store = KernelStore(kernel, backgroundScope)
        store.start()
        SampleController(kernel).start()
        val model = ConnectionsModel(store, backgroundScope) { now + testScheduler.currentTime }
        model.attach()
        fun pages() = kernel.sent.filter { it.first == Methods.flowsList.name }.map { RivuletJson.decodeFromString<FlowPage>(it.second) }
        val before = pages().size
        kernel.respond(SampleInsight.CLOSED_KEY, FlowList(listOf(failed.copy(endedMs = now + 7000)), 1))
        advanceTimeBy(5100)
        assertEquals("超时", model.rows.single { it.id == failed.id && it.kind == FlowRow.Kind.Ended }.failure)
        val delta = pages().drop(before)
        assertEquals(listOf(now), delta.map { it.sinceMs })
        assertTrue(delta.all { it.scope == FlowScope.Closed })
        model.detach()
        advanceTimeBy(6000)
        assertEquals(before + 1, pages().size)
    }

    @Test
    fun replacingAnIdBeforeTheNextTickPreventsClosing() = runTest(UnconfinedTestDispatcher()) {
        val kernel = SampleKernel(schema = Repo.configSchema, now = now)
        kernel.useInsight(SampleInsight.Case.Failing)
        val store = KernelStore(kernel, backgroundScope)
        store.start()
        SampleController(kernel).start()
        val model = ConnectionsModel(store, backgroundScope) { now }
        model.attach()
        val row = model.active.first()
        val flows = data[Methods.flowsList.name] as FlowList
        val replacement = flows.flows.single { it.id == row.id }.copy(startedMs = now, generation = row.generation + 1)
        kernel.respond(Methods.flowsList.name, FlowList(listOf(replacement), 1))
        model.close(row)
        assertFalse(kernel.calls.any { it == Methods.flowsClose.name })
        model.detach()
    }

    @Test
    fun failedDialWithoutEventsLeavesNeitherAStaleActionNorAMissingEnding() = runTest(UnconfinedTestDispatcher()) {
        val kernel = SampleKernel(schema = Repo.configSchema, now = now)
        kernel.useInsight(SampleInsight.Case.Failing)
        val dial = failed.copy(state = FlowState.Connecting, startedMs = now, endedMs = null, end = null, uploadedBytes = 0, downloadedBytes = 0)
        val retry = dial.copy(id = 991)
        kernel.respond(Methods.flowsList.name, FlowList(listOf(dial, retry), 2))
        kernel.respond(SampleInsight.CLOSED_KEY, FlowList(emptyList(), 0))
        val store = KernelStore(kernel, backgroundScope)
        store.start()
        SampleController(kernel).start()
        val model = ConnectionsModel(store, backgroundScope) { now + testScheduler.currentTime }
        model.attach()
        val tapped = model.active.single { it.id == dial.id }
        val ended = dial.copy(endedMs = now + 1000, state = FlowState.Closed, end = failed.end)
        val live = retry.copy(state = FlowState.Established)
        kernel.respond(Methods.flowsList.name, FlowList(listOf(live), 1))
        kernel.respond(SampleInsight.CLOSED_KEY, FlowList(listOf(ended), 1))
        model.opened(live)
        advanceTimeBy(5100)
        assertEquals(FlowState.Established, model.active.single().state)
        assertFalse(model.canClose(tapped))
        assertEquals("超时", model.rows.single { it.id == dial.id }.failure)
        model.close(tapped)
        assertFalse(kernel.calls.contains(Methods.flowsClose.name))
        model.detach()
    }
}
