package dev.rivulet.app

import org.junit.Assert.assertFalse
import dev.rivulet.app.logic.FlowRow
import dev.rivulet.app.logic.Explanation
import dev.rivulet.app.logic.ruleFromSummary
import dev.rivulet.app.model.ConnectionsModel
import dev.rivulet.app.model.KernelStore
import dev.rivulet.app.model.SampleController
import dev.rivulet.app.sample.SampleInsight
import dev.rivulet.app.sample.SampleKernel
import dev.rivulet.control.EventKind
import dev.rivulet.control.KernelRoute
import dev.rivulet.control.Flow
import dev.rivulet.control.FlowEnd
import dev.rivulet.control.FlowEndReason
import dev.rivulet.control.FlowRejection
import dev.rivulet.control.FlowState
import dev.rivulet.control.FlowTraffic
import dev.rivulet.control.Network
import dev.rivulet.control.Notice
import dev.rivulet.control.ReasonCode
import dev.rivulet.control.RejectCause
import dev.rivulet.control.RejectMethod
import dev.rivulet.control.RouteSummary
import dev.rivulet.control.TrafficPoint
import dev.rivulet.control.TrafficSample
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.advanceUntilIdle
import kotlinx.coroutines.test.runTest
import kotlinx.serialization.json.JsonPrimitive
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

private fun json(text: String) = dev.rivulet.control.RivuletJson.parseToJsonElement(text)

class FlowsTest {
    @Test
    fun rulesAndLabels() {
        assertEquals("AI 服务", ruleFromSummary("rule 4 (AI 服务), proxy selects tokyo"))
        assertEquals("规则 2", ruleFromSummary("rule 2"))
        assertEquals("默认", ruleFromSummary("final"))
        val flow = Flow(
            destination = "198.51.100.1:80", generation = 1, id = 9, inbound = "tun-in", network = Network.Tcp,
            route = RouteSummary(outbound = "direct", reason = "final"), source = "172.19.0.1:1",
        )
        val row = FlowRow.of(flow)
        assertEquals(FlowRow.Kind.Active, row.kind)
        assertEquals("198.51.100.1", row.host)
        val ended = row.ended(
            FlowEnd(downloadedBytes = 10, id = 9, reason = FlowEndReason.Error, error = "reset", route = flow.route, uploadedBytes = 2),
            5,
        )
        assertEquals("出错：reset", ended.ending)
        val refused = FlowRow.of(
            FlowRejection(cause = RejectCause.Rule, destination = "198.51.100.1:80", id = 9, inbound = "tun-in", method = RejectMethod.Drop, network = Network.Tcp, reason = "rule 1", source = "x"),
            7,
        )
        assertEquals("规则拦截（丢弃）", refused.ending)
        val named = row.apply(FlowTraffic(domain = "example.com", downloadRate = 5, downloadedBytes = 50, id = 9, uploadRate = 1, uploadedBytes = 10))
        assertEquals("example.com", named.host)
        assertEquals("198.51.100.1", named.address)
        assertTrue(named.matches("EXAMPLE") && named.matches("direct") && !named.matches("proxy"))
    }

    @OptIn(ExperimentalCoroutinesApi::class)
    @Test
    fun theRuleIsTheConnectionsOwn() = runTest(UnconfinedTestDispatcher()) {
        val sample = SampleKernel(schema = Repo.configSchema)
        sample.useInsight(SampleInsight.Case.Failing)
        val store = KernelStore(sample, backgroundScope)
        store.start()
        SampleController(sample).start()
        advanceUntilIdle()
        val model = ConnectionsModel(store, backgroundScope)
        model.attach()
        advanceUntilIdle()
        suspend fun open(id: Long): Explanation = model.explain(model.rows.first { it.id == id }).getOrThrow()
        // Through 自动选择 to hk-naive: the rule that sent it there, and that chain.
        for (id in listOf(505L, 610L)) {
            val e = open(id)
            assertEquals("www.google.com:443", e.destination)
            assertEquals("google", e.matched?.name)
            assertEquals(Explanation.Verdict.Route("hk-naive", listOf("auto", "hk-naive")), e.verdict)
        }
        assertTrue(sample.sent.last { it.first == "route.explain" }.second.contains("www.google.com:443"))
        // Through 代理 by route.final; going direct by its rule set.
        assertEquals("默认", open(500).matched?.name)
        assertEquals(Explanation.Verdict.Route("tokyo-naive", listOf("proxy", "tokyo-naive")), open(500).verdict)
        assertEquals("cn sites", open(501).matched?.name)
    }

    @Test
    fun followsEventsAndExplains() = runTest(UnconfinedTestDispatcher()) {
        val sample = SampleKernel(schema = Repo.configSchema)
        val store = KernelStore(sample, backgroundScope)
        store.start()
        SampleController(sample).start()
        advanceUntilIdle()
        val model = ConnectionsModel(store, backgroundScope)
        model.attach()
        advanceUntilIdle()
        assertTrue(EventKind.Traffic in sample.subscriptions.last() && EventKind.FlowOpened in sample.subscriptions.last())
        // One list: the nine active connections first, then those that ended or were refused
        // in the last 15 minutes.
        assertEquals(9, model.rows.takeWhile { it.kind == FlowRow.Kind.Active }.size)
        assertTrue(model.rows.drop(9).isNotEmpty() && model.rows.drop(9).none { it.kind == FlowRow.Kind.Active })
        assertTrue(model.rows.any { it.kind == FlowRow.Kind.Rejected } && model.rows.any { it.kind == FlowRow.Kind.Ended })
        assertEquals(setOf(100L, 108L), model.rows.take(9).filter { it.host == "www.example.com" }.map { it.id }.toSet())

        // Opening and closing are applied once a second; an ended one stays, ended.
        val opened = Flow(destination = "203.0.113.200:443", domain = "new.example.com", generation = 52, id = 500, inbound = "tun-in", network = Network.Tcp,
            route = RouteSummary(outbound = "direct", reason = "final"), source = "s", startedMs = Long.MAX_VALUE)
        sample.push(Notice.Payload.FlowOpened(opened))
        sample.push(Notice.Payload.FlowClosed(FlowEnd(downloadedBytes = 0, id = 100, reason = FlowEndReason.Completed, route = opened.route, uploadedBytes = 0)))
        assertTrue(model.rows.none { it.id == 500L })
        advanceTimeBy(1100)
        assertEquals(FlowRow.Kind.Active, model.rows.first { it.host == "new.example.com" }.kind)
        assertEquals(FlowRow.Kind.Ended, model.rows.first { it.id == 100L }.kind)
        assertTrue(model.rows.indexOfFirst { it.id == 100L } > model.rows.indexOfFirst { it.id == 500L })

        sample.push(Notice.Payload.Traffic(TrafficSample(flows = listOf(FlowTraffic(downloadRate = 9, downloadedBytes = 9, id = 500, uploadRate = 1, uploadedBytes = 1)),
            point = TrafficPoint(downloadedBytes = 9, intervalMs = 1000, timeMs = 0, uploadedBytes = 1))))
        assertEquals(9L, model.rows.first { it.id == 500L }.downRate)
        assertEquals(0L, model.rows.first { it.id == 101L }.downRate)

        val row = model.rows.first { it.id == 101L }
        assertEquals(1, model.explain(row).getOrThrow().matched?.index)
        assertTrue(sample.sent.last { it.first == "route.explain" }.second.contains(""""flow_id":101"""))
        val before = sample.sent.count { it.first == "flows.close" }
        model.close(row)
        model.close(model.rows.first { it.id == 102L })
        advanceUntilIdle()
        val closes = sample.sent.filter { it.first == "flows.close" }.drop(before).map { it.second }
        assertEquals(2, closes.size)
        assertTrue(closes.toString(), closes[0].contains("101") && closes[1].contains("102"))
        model.detach()
        advanceUntilIdle()
        assertTrue(EventKind.FlowOpened !in sample.subscriptions.last())
    }

    /** A record has the number of a rule, which is another rule's once the rules change. */
    @OptIn(ExperimentalCoroutinesApi::class)
    @Test
    fun anOldConnectionIsToldByTheRulesOfThen() = runTest(UnconfinedTestDispatcher()) {
        fun rule(suffix: String) = json("""{"domain_suffix":["$suffix"],"to":"proxy"}""")
        val sample = SampleKernel(schema = Repo.configSchema)
        val store = KernelStore(sample, backgroundScope)
        store.start()
        SampleController(sample).start()
        advanceUntilIdle()
        val model = ConnectionsModel(store, backgroundScope)
        model.attach()
        advanceUntilIdle()
        assertEquals(52L, model.rulesGeneration)
        sample.remember(48, listOf(rule("a.example"), rule("b.example"), rule("example.com"), json("""{"name":"ads","domain":["x.example"],"action":"reject"}""")))
        fun row(generation: Long, reason: String) = FlowRow.of(
            Flow(destination = "203.0.113.200:443", domain = "www.example.com", generation = generation, id = 1, inbound = "tun-in", network = Network.Tcp, route = RouteSummary(outbound = "proxy", reason = reason), source = "s"),
        )
        fun asked() = sample.calls.count { it == "config.get" }
        val old = row(48, "rule 3, proxy selects tokyo-naive")
        val before = asked()
        // A list names what it has, and asks for nothing.
        assertEquals("规则 3", model.ruleTitle(old))
        assertEquals("规则 3", model.ruleThen(old))
        assertEquals(before, asked())
        model.recall(old)
        assertEquals("规则 3 · 域名后缀 example.com", model.ruleThen(old))
        assertEquals("规则 3", model.ruleTitle(old))
        val once = asked()
        assertTrue(once > before)
        model.recall(row(48, "rule 1"))
        assertEquals("规则 1 · 域名后缀 a.example", model.ruleThen(row(48, "rule 1")))
        // A name is the whole of it, and one that is not there is none of now's.
        for ((shown, reason) in listOf("ads" to "rule 4 (ads)", "默认" to "final", "规则 9" to "rule 9")) {
            model.recall(row(48, reason))
            assertEquals(shown, model.ruleThen(row(48, reason)))
        }
        assertEquals("known by now", once, asked())
        // One the kernel no longer has stays a number.
        model.recall(row(47, "rule 3"))
        assertEquals("规则 3", model.ruleThen(row(47, "rule 3")))
        val missed = asked()
        model.recall(row(47, "rule 3"))
        assertEquals(missed, asked())
        // What was refused is told the same way.
        val refused = old.copy(kind = FlowRow.Kind.Rejected, reason = "rule 3", rejectedRule = "规则 3")
        assertEquals("规则 3 · 域名后缀 example.com", model.ruleThen(refused))
        assertEquals("—", model.ruleThen(refused.copy(rejectedRule = "—")))
        // Another kernel counts anew.
        sample.setRunning(false)
        advanceUntilIdle()
        assertEquals("规则 3", model.ruleThen(old))
    }

    @Test
    fun failuresInAWordOrTwo() {
        fun p(vararg pairs: Pair<String, String>) = pairs.associate { (k, v) -> k to JsonPrimitive(v) }
        assertEquals("超时", FlowRow.failure(FlowEndReason.Error, null, ReasonCode.OutboundTimeout))
        assertEquals("被重置", FlowRow.failure(FlowEndReason.Error, null, ReasonCode.FlowRelayFailed, p("peer" to "remote", "io_kind" to "connection reset")))
        // The app resetting its own connection is not a failure.
        assertNull(FlowRow.failure(FlowEndReason.Error, null, ReasonCode.FlowRelayFailed, p("peer" to "app", "io_kind" to "connection reset")))
        assertNull(FlowRow.failure(FlowEndReason.Completed, null))
        assertNull(FlowRow.failure(FlowEndReason.Error, "app closed the connection"))
        assertEquals("失败", FlowRow.failure(FlowEndReason.Error, "something"))
    }
}
