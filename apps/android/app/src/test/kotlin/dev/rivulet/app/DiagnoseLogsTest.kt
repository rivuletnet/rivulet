package dev.rivulet.app

import dev.rivulet.app.logic.DiagnoseEventGroup
import dev.rivulet.app.logic.DiagnoseRow
import dev.rivulet.app.logic.LogBuffer
import dev.rivulet.app.logic.LogEvent
import dev.rivulet.app.logic.LogLine
import dev.rivulet.app.model.DiagnoseModel
import dev.rivulet.app.model.KernelStore
import dev.rivulet.app.model.LogsModel
import dev.rivulet.app.model.SampleController
import dev.rivulet.app.sample.SampleKernel
import dev.rivulet.control.DiagnoseFailure
import dev.rivulet.control.DiagnoseFailureClass
import dev.rivulet.control.DiagnoseNetwork
import dev.rivulet.control.EventKind
import dev.rivulet.control.LogEntry
import dev.rivulet.control.LogLevel
import dev.rivulet.control.LogList
import dev.rivulet.control.Notice
import dev.rivulet.control.ReasonCode
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.runTest
import kotlinx.serialization.json.JsonPrimitive
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

@OptIn(ExperimentalCoroutinesApi::class)
class DiagnoseLogsTest {
    private val now = 1_800_000_000_000L

    private fun TestScope.running(): Pair<SampleKernel, KernelStore> {
        val sample = SampleKernel(schema = Repo.configSchema, now = now)
        val store = KernelStore(sample, backgroundScope, clock = { now })
        SampleController(sample, clock = { now }).start()
        store.start()
        advanceTimeBy(1000)
        return sample to store
    }

    private fun entry(seq: Long, message: String, level: LogLevel = LogLevel.Info) = LogEntry(level = level, message = message, seq = seq, timeMs = seq * 1000)

    @Test
    fun aConnectionWhoseHandshakeFailedIsNotCalledConnected() = runTest(UnconfinedTestDispatcher()) {
        val (_, store) = running()
        val model = DiagnoseModel(store, backgroundScope)
        model.target = "example.com:443"
        model.run()
        advanceTimeBy(1000)
        val d = model.result!!
        val reached = d.probe.copy(result = d.probe.result!!.copy(tcpConnected = true, tlsHandshake = false))
        assertEquals("已连接", DiagnoseRow.rows(d.copy(probe = reached))[3].value)
        val failure = DiagnoseFailure(`class` = DiagnoseFailureClass.Handshake, message = "tls: bad certificate")
        val failed = DiagnoseRow.rows(d.copy(probe = reached.copy(failure = failure)))[3]
        assertEquals(DiagnoseRow.State.Failed, failed.state)
        assertEquals("握手失败", failed.value)
    }

    @Test
    fun aRunGivesFiveStepsAndWhereTheTimeWent() = runTest(UnconfinedTestDispatcher()) {
        val (_, store) = running()
        val model = DiagnoseModel(store, backgroundScope)
        assertFalse(model.canRun)
        model.target = " example.com:443 "
        assertTrue(model.canRun)
        model.run()
        assertTrue(model.running)
        advanceTimeBy(1000)
        assertFalse(model.running)
        assertNull(model.error)
        val rows = model.rows
        assertEquals(DiagnoseRow.Step.entries, rows.map { it.step })
        assertEquals("example.com:443", model.result?.target)
        assertEquals("TUN", rows[0].value.uppercase())
        assertTrue(rows[1].value, rows[1].value.startsWith("93.184.215.14、2606:"))
        assertTrue(rows[2].value, rows[2].value.startsWith("#2 example sites → ") && rows[2].value.endsWith("tokyo-naive"))
        assertEquals("已连接 · TLS", rows[3].value)
        assertEquals("412 ms", rows[3].elapsed)
        assertEquals("6 条 · 2 条出错", rows[4].value)
        assertEquals(DiagnoseRow.State.Warning, rows[4].state)

        assertEquals("能打开 342 ms，最慢的是到网站", model.verdict!!.text)
        assertEquals(DiagnoseRow.State.Ok, model.verdict!!.state)
        // A site's page has it for the way it went, for some minutes.
        assertEquals("tokyo-naive", model.way("example.com:443")!!.outbound)
        assertNull(model.way("other.example:443"))
        assertNull(model.way("example.com:443", System.currentTimeMillis() + 16 * 60_000))

        // Newest first; a filter keeps its groups.
        assertEquals(model.events.map { it.atMs }.sortedDescending(), model.events.map { it.atMs })
        assertEquals(DiagnoseEventGroup.entries.filter { it in model.eventGroups }, model.eventGroups)
        model.toggle(DiagnoseEventGroup.Dns)
        assertEquals(listOf(true), model.events.map { DiagnoseEventGroup.isProblem(it.kind) }.distinct())
        model.toggle(DiagnoseEventGroup.Dns)
        assertEquals(6, model.events.size)
    }

    @Test
    fun aFailedStepLeadsWithWhy() = runTest(UnconfinedTestDispatcher()) {
        val (_, store) = running()
        val model = DiagnoseModel(store, backgroundScope)
        model.target = "example.com:443"
        model.network = DiagnoseNetwork.Udp
        model.run()
        advanceTimeBy(1000)
        val d = model.result!!
        assertEquals("支持 UDP", model.rows[3].value)
        val failed = d.copy(
            probe = d.probe.copy(
                result = null,
                failure = DiagnoseFailure(
                    `class` = DiagnoseFailureClass.ConnectTarget, code = ReasonCode.DiagnoseProbeTimeout, message = "connect timed out",
                    params = mapOf("stage" to JsonPrimitive("connect_node"), "timeout_ms" to JsonPrimitive(5000)),
                ),
            ),
        )
        val probe = DiagnoseRow.rows(failed)[3]
        assertEquals(DiagnoseRow.State.Failed, probe.state)
        assertEquals("连节点超时 · 5 s", probe.value)
        assertEquals("connect timed out", probe.details.first().help)
    }

    @Test
    fun repeatsFoldIntoOneLineAtTheLatest() {
        val entries = listOf(entry(1, "a"), entry(2, "b"), entry(3, "b"), entry(4, "b", LogLevel.Warn), entry(5, "b", LogLevel.Warn), entry(6, "a"))
        val lines = LogLine.fold(entries.map { it to LogEvent.of(it) })
        // A run keeps its first entry's id while it grows, and shows at its latest.
        assertEquals(listOf(1 to 1L, 2 to 2L, 2 to 4L, 1 to 6L), lines.map { it.count to it.id })
        assertEquals(5L, lines[2].last.seq)
        // Without an event, the kernel's own text, as written.
        assertTrue(lines[2].event.raw)
        assertEquals("b", lines[2].event.text)
        assertTrue(LogLine.rawText(lines[2].entries).lines().all { it.endsWith(" WARN b") })
    }

    @Test
    fun theBufferKeepsOrderAndItsLimit() {
        val kept = LogBuffer.append(listOf(entry(1, "a"), entry(2, "b")), listOf(entry(2, "b"), entry(3, "c"), entry(4, "d")), limit = 3)
        assertEquals(listOf(2L, 3L, 4L), kept.map { it.seq })
        // Paging back drops none of the newest, and leaves out the oldest, so there is no gap.
        val older = listOf(entry(1, "a"), entry(0, "z"), entry(3, "c"))
        assertEquals(listOf(1L, 2L, 3L, 4L), LogBuffer.prepend(kept, older, limit = 4).map { it.seq })
        assertEquals(kept, LogBuffer.prepend(kept, older, limit = 3))
        assertTrue(LogBuffer.shown(LogLevel.Error, LogLevel.Info))
        assertFalse(LogBuffer.shown(LogLevel.Debug, LogLevel.Info))
    }

    @Test
    fun theLogsPageReadsTheBufferThenFollowsItsEvents() = runTest(UnconfinedTestDispatcher()) {
        val (sample, store) = running()
        val model = LogsModel(store, backgroundScope)
        model.attach()
        advanceTimeBy(1000)
        assertTrue(EventKind.Log in store.wantedKinds)
        assertEquals(10, model.entries.size)
        assertEquals(LogLevel.Info, model.kept)
        assertFalse(model.hasEarlier)
        // The sample's three timeouts in a row are one line.
        assertEquals(3, model.lines.maxOf { it.count })

        sample.push(Notice.Payload.Log(entry(11, "new line")))
        advanceTimeBy(100)
        assertEquals("new line", model.entries.last().message)
        model.search = "NEW"
        assertEquals(1, model.lines.size)
        model.search = ""
        model.level = LogLevel.Error
        assertEquals(setOf(LogLevel.Error), model.lines.map { it.level }.toSet())

        model.keep(LogLevel.Warn)
        advanceTimeBy(100)
        assertEquals(LogLevel.Warn, model.kept)

        model.detach()
        assertFalse(EventKind.Log in store.wantedKinds)
        sample.push(Notice.Payload.Log(entry(12, "unseen")))
        advanceTimeBy(100)
        assertEquals(11, model.entries.size)
    }

    /** The oldest go for the newest only while those are followed, and none is missing in between. */
    @Test
    fun linesBeingReadAreKeptAndThereIsNoGap() = runTest(UnconfinedTestDispatcher()) {
        val (sample, store) = running()
        sample.beBusy(lines = 0, flows = 0)
        val model = LogsModel(store, backgroundScope)
        fun whole() = model.entries.map { it.seq }.let { assertEquals((it.first()..it.last()).toList(), it) }
        fun come(n: Int) = repeat(n) { sample.logLine() }.also { advanceTimeBy(100) }
        model.attach()
        advanceTimeBy(1000)
        assertEquals(500, model.entries.size)
        assertTrue(model.hasEarlier)
        repeat(20) { come(100) }
        whole()
        assertEquals(LogsModel.LIMIT, model.entries.size)

        model.follow = false
        val first = model.entries.first().seq
        come(50)
        assertEquals(first, model.entries.first().seq)
        val last = model.entries.last().seq
        model.loadEarlier()
        advanceTimeBy(100)
        assertEquals(first - 500, model.entries.first().seq)
        assertEquals(last, model.entries.last().seq)
        whole()

        // More than one read has came in while the page was away.
        model.detach()
        repeat(12) { come(100) }
        model.attach()
        advanceTimeBy(1000)
        assertEquals(first - 500, model.entries.first().seq)
        assertEquals(last + 1200, model.entries.last().seq)
        whole()

        model.follow = true
        come(1)
        assertEquals(LogsModel.LIMIT, model.entries.size)
        assertTrue(model.hasEarlier)
        // More than it goes back for: begun anew instead of with a gap.
        model.detach()
        repeat(80) { come(100) }
        model.attach()
        advanceTimeBy(1000)
        whole()
        model.detach()
    }

    /** Another process numbers its entries from 1 again. */
    @Test
    fun logsStartOverWithTheKernel() = runTest(UnconfinedTestDispatcher()) {
        val (sample, store) = running()
        val model = LogsModel(store, backgroundScope)
        model.attach()
        advanceTimeBy(1000)
        assertEquals(10, model.entries.size)
        sample.setRunning(false)
        val info = store.info!!
        sample.respond("daemon.info", info.copy(startedAtMs = info.startedAtMs + 60_000))
        sample.respond("logs.read", LogList(capacity = 1000, entries = listOf(entry(1, "started"), entry(2, "second")), level = LogLevel.Info))
        sample.setRunning(true)
        advanceTimeBy(1000)
        assertEquals(listOf("started", "second"), model.entries.map { it.message })
        assertEquals("started", model.event(model.entries.first()).text)
        sample.push(Notice.Payload.Log(entry(3, "live")))
        advanceTimeBy(100)
        assertEquals("live", model.entries.last().message)

        // Restarted while the page was away.
        model.detach()
        sample.setRunning(false)
        sample.respond("daemon.info", info.copy(startedAtMs = info.startedAtMs + 120_000))
        sample.respond("logs.read", LogList(capacity = 1000, entries = listOf(entry(1, "again")), level = LogLevel.Info))
        sample.setRunning(true)
        advanceTimeBy(1000)
        model.attach()
        advanceTimeBy(1000)
        assertEquals(listOf("again"), model.entries.map { it.message })
    }
}
