package dev.rivulet.control

import java.io.FileDescriptor
import kotlin.random.Random
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.Job
import kotlinx.coroutines.channels.BufferOverflow
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.receiveAsFlow
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put

/**
 * JSON-RPC 2.0 over a [KernelTransport]: requests with timeouts, the event subscription,
 * and reconnection with backoff. The same protocol the command line, the panel and the
 * macOS App use. Its state lives on one serial dispatcher, like the macOS App's actor.
 */
@OptIn(ExperimentalCoroutinesApi::class)
class RpcConnection(
    private val transport: KernelTransport,
    private val scope: CoroutineScope,
    private val options: Options = Options(),
) : KernelConnection {
    data class Options(
        /** Per-request timeout. */
        val timeoutMs: Long = 15_000,
        /** First and longest delay between reconnection attempts. */
        val retryMinMs: Long = 500,
        val retryMaxMs: Long = 15_000,
    )

    private class Pending(val method: String, val frame: String, var sent: Boolean, val reply: CompletableDeferred<JsonObject>)

    private val serial = Dispatchers.Default.limitedParallelism(1)
    private val events = Channel<KernelSignal>(256, BufferOverflow.DROP_OLDEST)
    override val signals: Flow<KernelSignal> = events.receiveAsFlow()

    private var channel: MessageChannel? = null
    private var runner: Job? = null
    private var sending: Job? = null
    private val pending = HashMap<Int, Pending>()
    private var nextId = 1
    private var kinds: Set<EventKind>? = null
    var status: ConnectionStatus = ConnectionStatus.Stopped
        private set

    /** Consecutive failed attempts since the last open connection. */
    var attempts = 0
        private set

    override fun start() {
        scope.launch(serial) {
            if (runner != null) return@launch
            attempts = 0
            runner = scope.launch(serial) { run() }
        }
    }

    override fun stop() {
        scope.launch(serial) {
            runner?.cancel()
            runner = null
            channel?.close()
            channel = null
            sending = null
            setStatus(ConnectionStatus.Stopped)
            failAll(sentOnly = false, message = ControlMessages.closed)
        }
    }

    override fun subscribe(kinds: Set<EventKind>) {
        scope.launch(serial) {
            if (kinds == this@RpcConnection.kinds) return@launch
            this@RpcConnection.kinds = kinds
            if (status.isOpen) sendSubscription()
        }
    }

    override suspend fun <P, R> call(method: RpcMethod<P, R>, params: P): R = call(method, params, options.timeoutMs)

    override suspend fun <P, R> call(method: RpcMethod<P, R>, params: P, timeoutMs: Long): R {
        val reply = CompletableDeferred<JsonObject>()
        val id = withContext(serial) {
            val id = nextId++
            pending[id] = Pending(method.name, request(id, method, params), false, reply)
            flush()
            id
        }
        val message = try {
            withTimeoutOrNull(timeoutMs) { reply.await() }
        } catch (e: CancellationException) {
            withContext(serial + kotlinx.coroutines.NonCancellable) { pending.remove(id) }
            throw e
        }
        if (message == null) {
            withContext(serial) { pending.remove(id) }
            throw RpcException(ErrorCode.TIMEOUT, ControlMessages.timeout(method.name))
        }
        return result(method, message)
    }

    override suspend fun <P, R> call(method: RpcMethod<P, R>, params: P, fd: FileDescriptor, timeoutMs: Long): R {
        val channel = transport.open()
        try {
            channel.send(request(1, method, params), fd)
            val message = withTimeoutOrNull(timeoutMs) {
                while (true) {
                    val text = channel.receive() ?: throw RpcException(ErrorCode.DISCONNECTED, ControlMessages.lostCore)
                    val obj = runCatching { RivuletJson.parseToJsonElement(text) }.getOrNull() as? JsonObject ?: continue
                    if (obj["id"].long == 1L) return@withTimeoutOrNull obj
                }
                @Suppress("UNREACHABLE_CODE")
                null
            } ?: throw RpcException(ErrorCode.TIMEOUT, ControlMessages.timeout(method.name))
            return result(method, message)
        } finally {
            channel.close()
        }
    }

    private fun <P, R> request(id: Int, method: RpcMethod<P, R>, params: P): String =
        buildJsonObject {
            put("jsonrpc", "2.0")
            put("id", id)
            put("method", method.name)
            put("params", RivuletJson.encodeToJsonElement(method.params, params))
        }.toString()

    private fun <P, R> result(method: RpcMethod<P, R>, message: JsonObject): R {
        message["error"]?.takeIf { it is JsonObject }?.let {
            throw RpcException(RivuletJson.decodeFromJsonElement(RpcError.serializer(), it))
        }
        try {
            return RivuletJson.decodeFromJsonElement(method.result, message["result"] ?: kotlinx.serialization.json.JsonNull)
        } catch (e: Exception) {
            throw RpcException(-32700, ControlMessages.invalid(method.name, e.message))
        }
    }

    // MARK: - Connection loop

    private suspend fun run() {
        while (scope.isActive && runner?.isActive != false) {
            setStatus(ConnectionStatus.Connecting)
            var reason = ControlMessages.disconnected
            try {
                val ch = withContext(Dispatchers.IO) { transport.open() }
                channel = ch
                attempts = 0
                setStatus(ConnectionStatus.Open)
                sendSubscription()
                flush()
                events.trySend(KernelSignal.Opened)
                while (true) {
                    val message = withContext(Dispatchers.IO) { ch.receive() } ?: break
                    receive(message)
                }
            } catch (e: CancellationException) {
                channel?.close()
                channel = null
                throw e
            } catch (e: Exception) {
                reason = e.message ?: e.toString()
            }
            channel?.close()
            channel = null
            sending = null
            // Requests already on the wire will never be answered by this connection.
            failAll(sentOnly = true, message = ControlMessages.lostCore)
            attempts += 1
            setStatus(ConnectionStatus.Retrying(reason))
            delay(retryDelay())
        }
    }

    fun retryDelay(): Long {
        val exponent = (attempts - 1).coerceIn(0, 10)
        val base = minOf(options.retryMaxMs, options.retryMinMs shl exponent)
        return (base * Random.nextDouble(0.75, 1.25)).toLong()
    }

    private fun setStatus(s: ConnectionStatus) {
        if (status == s) return
        status = s
        events.trySend(KernelSignal.Status(s))
    }

    private fun sendSubscription() {
        // An empty list means "everything but traffic and logs" to the daemon, so the list is
        // always explicit. The reply is not needed.
        val id = nextId++
        val list = (kinds ?: emptySet()).sortedBy { it.raw }
        enqueue(request(id, Methods.eventsSubscribe, Subscribe(kinds = list)), null)
    }

    /** Sends frames one after another, in the order they were queued. */
    private fun enqueue(frame: String, id: Int?) {
        val ch = channel ?: return
        val previous = sending
        sending = scope.launch(serial) {
            previous?.join()
            try {
                withContext(Dispatchers.IO) { ch.send(frame) }
            } catch (e: CancellationException) {
                throw e
            } catch (_: Exception) {
                if (id != null) fail(id, ErrorCode.DISCONNECTED, ControlMessages.lostCore)
            }
        }
    }

    private fun flush() {
        if (!status.isOpen || channel == null) return
        for (id in pending.keys.sorted()) {
            val p = pending.getValue(id)
            if (p.sent) continue
            p.sent = true
            enqueue(p.frame, id)
        }
    }

    private fun fail(id: Int, code: Int, message: String) {
        val p = pending.remove(id) ?: return
        p.reply.completeExceptionally(RpcException(code, message))
    }

    private fun failAll(sentOnly: Boolean, message: String) {
        for (id in pending.keys.toList()) {
            if (!sentOnly || pending.getValue(id).sent) fail(id, ErrorCode.DISCONNECTED, message)
        }
    }

    private fun receive(text: String) {
        val element = runCatching { RivuletJson.parseToJsonElement(text) }.getOrNull() ?: return
        dispatch(element)
    }

    private fun dispatch(element: JsonElement) {
        // A batch arrives as an array; the daemon answers single requests singly.
        if (element is JsonArray) {
            element.forEach(::dispatch)
            return
        }
        val obj = element as? JsonObject ?: return
        if ((obj["method"] as? JsonPrimitive)?.content == "events.notification") {
            val update = runCatching { RivuletJson.decodeFromJsonElement(Update.serializer(), obj["params"]!!) }.getOrNull()
            if (update != null) events.trySend(KernelSignal.Event(update))
            return
        }
        val id = obj["id"].long?.toInt() ?: return
        val p = pending.remove(id) ?: return
        p.reply.complete(obj)
    }
}
