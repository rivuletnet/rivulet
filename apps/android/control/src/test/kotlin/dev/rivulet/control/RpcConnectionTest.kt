package dev.rivulet.control

import java.net.StandardProtocolFamily
import java.net.UnixDomainSocketAddress
import java.nio.channels.Channels
import java.nio.channels.ServerSocketChannel
import java.nio.channels.SocketChannel
import java.nio.file.Files
import java.util.concurrent.CopyOnWriteArrayList
import kotlin.concurrent.thread
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.async
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test

/** A stand-in daemon on a Unix socket: newline-delimited JSON, one handler per request. */
class FakeServer(var handler: (JsonObject) -> JsonElement?) {
    val path = Files.createTempDirectory("rv").resolve("c.sock")
    private val server = ServerSocketChannel.open(StandardProtocolFamily.UNIX).apply { bind(UnixDomainSocketAddress.of(path)) }
    private val clients = CopyOnWriteArrayList<SocketChannel>()
    val requests = CopyOnWriteArrayList<JsonObject>()

    @Volatile var connections = 0

    init {
        thread(isDaemon = true) {
            while (true) {
                val c = runCatching { server.accept() }.getOrNull() ?: return@thread
                clients += c
                connections += 1
                thread(isDaemon = true) { serve(c) }
            }
        }
    }

    fun methods() = requests.mapNotNull { it["method"].string }

    private fun serve(c: SocketChannel) {
        val reader = Channels.newInputStream(c).bufferedReader()
        while (true) {
            val line = runCatching { reader.readLine() }.getOrNull() ?: return
            val req = RivuletJson.parseToJsonElement(line) as JsonObject
            requests += req
            val result = handler(req) ?: continue
            val reply = if (result is JsonObject && result["__error"] != null) {
                json("jsonrpc" to "2.0", "id" to req["id"], "error" to result["__error"])
            } else {
                json("jsonrpc" to "2.0", "id" to req["id"], "result" to result)
            }
            write(c, reply.toString())
        }
    }

    private fun write(c: SocketChannel, text: String) {
        synchronized(c) { runCatching { c.write(java.nio.ByteBuffer.wrap((text + "\n").toByteArray())) } }
    }

    /** Sends a raw message to every client. */
    fun push(message: JsonElement) = clients.forEach { write(it, message.toString()) }

    /** Closes every client connection, as a daemon that exits would. */
    fun dropClients() {
        clients.forEach { runCatching { it.close() } }
        clients.clear()
    }

    fun shutdown() {
        dropClients()
        server.close()
        Files.deleteIfExists(path)
    }
}

/** Connects with the JDK's own Unix sockets; the app uses Android's `LocalSocket`. */
class JvmSocketTransport(private val path: java.nio.file.Path) : KernelTransport {
    override suspend fun open(): MessageChannel {
        val c = SocketChannel.open(UnixDomainSocketAddress.of(path))
        return StreamChannel(Channels.newInputStream(c), Channels.newOutputStream(c), c)
    }
}

val standardHandler: (JsonObject) -> JsonElement? = { req ->
    when (req["method"].string) {
        "daemon.info" -> json("version" to "0.0.0", "generation" to 3, "features" to emptyList<String>())
        "events.subscribe" -> json()
        "selector.select" -> json("__error" to json("code" to -32003, "message" to "no such member"))
        else -> null // never answered
    }
}

class RpcConnectionTest {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Default)
    private val servers = mutableListOf<FakeServer>()
    private val fast = RpcConnection.Options(timeoutMs = 2_000, retryMinMs = 20, retryMaxMs = 80)

    @After
    fun tearDown() {
        scope.cancel()
        servers.forEach { it.shutdown() }
    }

    private fun server(handler: (JsonObject) -> JsonElement? = standardHandler) = FakeServer(handler).also { servers += it }

    private fun connect(s: FakeServer, options: RpcConnection.Options = fast): Pair<RpcConnection, MutableList<KernelSignal>> {
        val conn = RpcConnection(JvmSocketTransport(s.path), scope, options)
        val log = CopyOnWriteArrayList<KernelSignal>()
        scope.launch { conn.signals.collect { log += it } }
        return conn to log
    }

    private suspend fun eventually(condition: () -> Boolean) {
        withTimeout(5_000) { while (!condition()) delay(10) }
    }

    @Test
    fun callsAndDecodesResults() = runBlocking {
        val s = server()
        val (conn, _) = connect(s)
        conn.subscribe(setOf(EventKind.SelectorChanged, EventKind.Traffic))
        conn.start()
        val info = conn.call(Methods.daemonInfo)
        assertEquals(3L, info.generation)
        // The subscription goes first, with the kinds spelled out.
        eventually { s.methods().contains("events.subscribe") }
        val sub = s.requests.first { it["method"].string == "events.subscribe" }
        assertEquals(listOf("selector_changed", "traffic"), sub["params"]["kinds"].array!!.map { it.string })
        assertEquals("2.0", s.requests.first()["jsonrpc"].string)
    }

    /** What waits for the network is answered when it is done, after what was asked later. */
    @Test
    fun answersFindTheirRequestsInAnyOrder() = runBlocking {
        val s = server()
        val (conn, _) = connect(s)
        conn.start()
        val calls = listOf("one.example", "two.example").map { async { conn.call(Methods.insightIcon, InsightIconQuery(service = it)) } }
        val asked = { s.requests.filter { it["method"].string == "insight.icon" } }
        eventually { asked().size == 2 }
        for (request in asked().reversed()) {
            s.push(json("jsonrpc" to "2.0", "id" to request["id"], "result" to json("domain" to (request["params"] as JsonObject)["service"])))
        }
        assertEquals(listOf("one.example", "two.example"), calls.map { it.await().domain })
        conn.stop()
    }

    @Test
    fun errorResponsesThrow() = runBlocking {
        val s = server()
        val (conn, _) = connect(s)
        conn.start()
        try {
            conn.call(Methods.selectorSelect, Selection(group = "proxy", member = "x"))
            fail("no error")
        } catch (e: RpcException) {
            assertEquals(ErrorCode.NOT_FOUND, e.code)
            assertEquals("no such member", e.message)
        }
    }

    @Test
    fun deliversEvents() = runBlocking {
        val s = server()
        val (conn, log) = connect(s)
        conn.start()
        // The client can open the socket before the server accepts it and can push events.
        eventually { log.contains(KernelSignal.Opened) && "events.subscribe" in s.methods() }
        s.push(
            json(
                "jsonrpc" to "2.0", "method" to "events.notification",
                "params" to json("event" to json("generation" to 4, "kind" to "mode_changed", "data" to json("mode" to "global", "previous" to "rule"))),
            ),
        )
        s.push(json("jsonrpc" to "2.0", "method" to "events.notification", "params" to json("lost" to 3)))
        eventually { log.count { it is KernelSignal.Event } == 2 }
        val events = log.filterIsInstance<KernelSignal.Event>().map { it.update }
        val notice = (events[0] as Update.Event).value
        assertEquals(4L, notice.generation)
        assertEquals("global", (notice.payload as Notice.Payload.ModeChanged).value.mode)
        assertEquals(Update.Lost(3), events[1])
    }

    @Test
    fun reconnectsAndSubscribesAgain() = runBlocking {
        val s = server()
        val (conn, log) = connect(s)
        conn.subscribe(setOf(EventKind.ModeChanged))
        conn.start()
        eventually { s.methods().count { it == "events.subscribe" } == 1 }
        s.dropClients()
        eventually { log.any { it is KernelSignal.Status && it.status is ConnectionStatus.Retrying } }
        eventually { s.connections == 2 && s.methods().count { it == "events.subscribe" } == 2 }
        assertEquals(3L, conn.call(Methods.daemonInfo).generation)
        assertEquals(2, log.count { it == KernelSignal.Opened })
    }

    @Test
    fun callsWaitForTheConnection() = runBlocking {
        val s = server()
        // The kernel is not running at first.
        val up = java.util.concurrent.atomic.AtomicBoolean(false)
        val transport = KernelTransport {
            if (!up.get()) throw java.io.IOException("内核没有运行")
            JvmSocketTransport(s.path).open()
        }
        val conn = RpcConnection(transport, scope, fast.copy(timeoutMs = 4_000))
        val log = CopyOnWriteArrayList<KernelSignal>()
        scope.launch { conn.signals.collect { log += it } }
        conn.start()
        eventually { log.any { it is KernelSignal.Status && it.status is ConnectionStatus.Retrying } }
        val reason = (log.first { it is KernelSignal.Status && it.status is ConnectionStatus.Retrying } as KernelSignal.Status).status
        assertEquals(ConnectionStatus.Retrying("内核没有运行"), reason)
        val answer = scope.async { conn.call(Methods.daemonInfo) }
        delay(100)
        up.set(true)
        assertEquals(3L, answer.await().generation)
    }

    @Test
    fun unansweredCallsTimeOut() = runBlocking {
        val s = server()
        val (conn, _) = connect(s, fast.copy(timeoutMs = 300))
        conn.start()
        try {
            conn.call(Methods.stateGet)
            fail("no timeout")
        } catch (e: RpcException) {
            assertEquals(ErrorCode.TIMEOUT, e.code)
        }
        // The connection still works.
        assertEquals(3L, conn.call(Methods.daemonInfo).generation)
    }

    @Test
    fun oneFailedRequestKeepsTheConnection() = runBlocking {
        val s = server { req ->
            when (req["method"].string) {
                // What a kernel answers when the reply does not fit in a message.
                "flows.list" -> json("__error" to json("code" to -32005, "message" to "Message too large", "params" to json(), "reason_code" to "rpc.message_too_large"))
                "stats.get" -> json("unexpected" to true) // does not decode
                else -> standardHandler(req)
            }
        }
        val (conn, log) = connect(s)
        conn.start()
        try {
            conn.call(Methods.flowsList, FlowPage(limit = 2000, scope = FlowScope.Closed))
            fail("answered")
        } catch (e: RpcException) {
            assertEquals(ReasonCode.RpcMessageTooLarge, e.error.reasonCode)
        }
        try {
            conn.call(Methods.statsGet)
            fail("decoded")
        } catch (e: RpcException) {
            assertEquals(-32700, e.code)
        }
        assertEquals(3L, conn.call(Methods.daemonInfo).generation)
        assertEquals(1, s.connections)
        assertEquals(1, log.count { it == KernelSignal.Opened })
    }

    @Test
    fun flowsAreReadInPagesThatFit() = runBlocking {
        // 1300 flows; a reply of more than 300 does not fit.
        val all = (1..1300).map { id -> flow(id.toLong()) }
        val s = server { req ->
            val offset = req["params"]["offset"].long?.toInt() ?: 0
            val limit = req["params"]["limit"].long?.toInt() ?: 100
            when {
                req["method"].string != "flows.list" -> standardHandler(req)
                limit > 300 -> json("__error" to json("code" to -32005, "message" to "Message too large"))
                else -> json("flows" to all.drop(offset).take(limit), "total" to all.size)
            }
        }
        val (conn, _) = connect(s)
        conn.start()
        val list = conn.flows(FlowPage(limit = 2000, scope = FlowScope.Closed))
        assertEquals(all.indices.map { it + 1L }, list.flows.map { it.id })
        assertEquals(1300L, list.total)
        val limits = s.requests.filter { it["method"].string == "flows.list" }.map { it["params"]["limit"].long }
        // 500 does not fit, 250 does; a short page is the last.
        assertEquals(listOf(500L, 250L, 250L, 250L, 250L, 250L, 250L), limits)
        assertEquals(1, s.connections)
    }

    private fun flow(id: Long) = json(
        "destination" to "192.0.2.1:443", "download_rate" to 0, "downloaded_bytes" to 0, "generation" to 1, "id" to id,
        "inbound" to "tun-in", "network" to "tcp", "route" to json("outbound" to "direct", "reason" to "final", "selectors" to emptyList<Any>()),
        "source" to "172.19.0.1:50000", "started_ms" to 1, "state" to "closed", "upload_rate" to 0, "uploaded_bytes" to 0,
    )

    @Test
    fun stoppingFailsWaitingCalls() = runBlocking {
        val s = server()
        val (conn, log) = connect(s)
        conn.start()
        eventually { log.contains(KernelSignal.Opened) }
        val waiting = scope.launch {
            try {
                conn.call(Methods.stateGet)
                fail("answered")
            } catch (e: RpcException) {
                assertEquals(ErrorCode.DISCONNECTED, e.code)
            }
        }
        delay(100)
        conn.stop()
        withTimeout(2_000) { waiting.join() }
        eventually { log.lastOrNull() == KernelSignal.Status(ConnectionStatus.Stopped) }
        assertTrue(true)
    }

    @Test
    fun framesSplitAcrossReads() {
        val text = "{\"a\":1}\n\n{\"b\":\"é\"}\n{\"c\""
        val pipe = java.io.ByteArrayInputStream(text.toByteArray())
        val ch = StreamChannel(pipe, java.io.ByteArrayOutputStream(), pipe)
        assertEquals("{\"a\":1}", ch.readLine())
        assertEquals("{\"b\":\"é\"}", ch.readLine())
        assertEquals(null, ch.readLine())
        assertEquals(JsonPrimitive(1), RivuletJson.parseToJsonElement("{\"a\":1}")["a"])
    }
}
