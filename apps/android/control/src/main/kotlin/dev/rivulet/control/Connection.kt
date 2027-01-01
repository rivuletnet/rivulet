package dev.rivulet.control

import java.io.FileDescriptor
import kotlinx.coroutines.flow.Flow
import kotlinx.serialization.KSerializer

/** A control method with its parameter and result types (generated in `Methods`). */
class RpcMethod<P, R>(
    val name: String,
    val level: Level,
    val params: KSerializer<P>,
    val result: KSerializer<R>,
) {
    override fun toString() = name
}

/** JSON-RPC error numbers the daemon uses, and the two the app raises itself. */
object ErrorCode {
    const val GENERATION_CONFLICT = -32001
    const val INVALID_CONFIG = -32002
    const val NOT_FOUND = -32003
    const val UNSUPPORTED = -32004
    const val MESSAGE_TOO_LARGE = -32005
    const val FILE_CHANGED = -32006

    /** The caller's operation level does not allow the method. */
    const val FORBIDDEN = -32007
    const val UNREACHABLE = -32008

    /** Raised locally when no response arrives in time. */
    const val TIMEOUT = -1

    /** Raised locally when the connection closes before the response. */
    const val DISCONNECTED = -2
}

/** An error response from the daemon, or one raised locally on its behalf. */
class RpcException(val error: RpcError) : Exception(error.message) {
    constructor(code: Int, message: String) : this(RpcError(code = code, message = message))

    val code: Int get() = error.code
}

/**
 * How the app reaches the kernel. The interface hides whether the kernel is a library
 * inside this app's VPN service (`crates/embed`) or another process behind a Unix socket:
 * the screens only see calls, events and a status.
 */
interface KernelConnection {
    /** Status changes and events, for a single consumer. */
    val signals: Flow<KernelSignal>

    /** Starts connecting, and reconnecting after every drop, until [stop]. */
    fun start()

    fun stop()

    /** Calls a method. Calls made while disconnected wait for the connection, within the timeout. */
    suspend fun <P, R> call(method: RpcMethod<P, R>, params: P): R

    /** Calls a method that may take longer than the usual timeout (`diagnose.run`). */
    suspend fun <P, R> call(method: RpcMethod<P, R>, params: P, timeoutMs: Long): R = call(method, params)

    /**
     * The event kinds to receive. Sent at once when connected and again after every
     * reconnect; replaces the previous set.
     */
    fun subscribe(kinds: Set<EventKind>)

    /**
     * Calls a method that carries a file (`tailscale.file.send`, `tailscale.file.take`),
     * passing the open descriptor [fd] with the request. The call has a connection of its
     * own, so a long copy holds up nothing else. [fd] stays the caller's.
     */
    suspend fun <P, R> call(method: RpcMethod<P, R>, params: P, fd: FileDescriptor, timeoutMs: Long): R =
        throw RpcException(ErrorCode.UNSUPPORTED, ControlMessages.noFiles)
}

suspend fun <R> KernelConnection.call(method: RpcMethod<Empty, R>): R = call(method, Empty())

/** Normal polling skips the optional memory estimates. */
@JvmName("callStats")
suspend fun <R> KernelConnection.call(method: RpcMethod<StatsQuery, R>): R = call(method, StatsQuery())

/** Calls a method about one configuration, for the one in use. */
@JvmName("callInUse")
suspend fun <R> KernelConnection.call(method: RpcMethod<ProfileQuery, R>): R = call(method, ProfileQuery())

/**
 * The configuration in effect, or that of a version `config.history` lists. It comes in pages,
 * as do its facts: those of a few thousand nodes do not fit in a message.
 */
suspend fun KernelConnection.call(method: RpcMethod<ConfigQuery, ConfigPage>, generation: Long? = null): ConfigView =
    configView(generation) { call(method, it) }

/** The configuration [page] gives page by page. */
suspend fun configView(generation: Long? = null, page: suspend (ConfigQuery) -> ConfigPage): ConfigView {
    val text = StringBuilder()
    var revision = ""
    var offset = 0L
    while (true) {
        val next = page(ConfigQuery(generation = generation, offset = offset))
        if (offset == 0L) {
            text.clear()
            revision = next.revision
        } else if (next.revision != revision) {
            // It changed in between.
            offset = 0
            continue
        }
        text.append(next.text)
        offset = next.next ?: return RivuletJson.decodeFromString(text.toString())
    }
}

@JvmName("callFacts")
suspend fun KernelConnection.call(method: RpcMethod<ConfigFactsQuery, ConfigFacts>): ConfigFacts {
    var all = call(method, ConfigFactsQuery())
    while (true) {
        val page = call(method, ConfigFactsQuery(offset = all.next ?: return all))
        all = if (page.generation == all.generation) page.copy(facts = all.facts + page.facts) else call(method, ConfigFactsQuery())
    }
}

sealed interface KernelSignal {
    data class Status(val status: ConnectionStatus) : KernelSignal

    /** A connection opened and the subscription was sent; state read before is stale. */
    data object Opened : KernelSignal

    data class Event(val update: Update) : KernelSignal
}

sealed interface ConnectionStatus {
    data object Stopped : ConnectionStatus

    data object Connecting : ConnectionStatus

    data object Open : ConnectionStatus

    /** Waiting before the next attempt; [reason] says why the last one ended. */
    data class Retrying(val reason: String) : ConnectionStatus

    val isOpen: Boolean get() = this == Open
}

/** One established connection carrying whole JSON-RPC messages. */
interface MessageChannel {
    /** Receives messages until the peer closes; throws on errors. Called by one reader. */
    suspend fun receive(): String?

    /** Sends one message (without a delimiter). */
    suspend fun send(message: String)

    /** Sends one message with the open descriptor [fd] attached (`SCM_RIGHTS`). */
    suspend fun send(message: String, fd: FileDescriptor): Unit =
        throw RpcException(ErrorCode.UNSUPPORTED, ControlMessages.noFiles)

    fun close()
}

/** Opens message channels to a kernel: the transport part of a [KernelConnection]. */
fun interface KernelTransport {
    suspend fun open(): MessageChannel
}
