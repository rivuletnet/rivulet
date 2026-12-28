package dev.rivulet.app.model

import dev.rivulet.control.EventKind
import dev.rivulet.control.KernelConnection
import dev.rivulet.control.KernelSignal
import dev.rivulet.control.RpcMethod
import dev.rivulet.control.Update
import java.io.FileDescriptor
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.merge
import kotlinx.coroutines.flow.receiveAsFlow

/**
 * The pages' connection, which rests while no page is on the screen ([rest]): the kernel then tells
 * only of files on their way, and what a page asks for waits until one is back. Then everything is
 * read again, as after events were lost. The system stops the process of an app that was left soon
 * after, so nothing may count on more than this.
 */
class RestingConnection(private val kernel: KernelConnection) : KernelConnection by kernel {
    private val resting = MutableStateFlow(false)
    private var kinds: Set<EventKind> = emptySet()
    private val back = Channel<KernelSignal>(Channel.CONFLATED)

    override val signals: Flow<KernelSignal> = merge(kernel.signals, back.receiveAsFlow())

    fun rest(on: Boolean) {
        if (resting.value == on) return
        resting.value = on
        subscribe(kinds)
        if (!on) back.trySend(KernelSignal.Event(Update.Lost(0)))
    }

    override fun subscribe(kinds: Set<EventKind>) {
        this.kinds = kinds
        kernel.subscribe(if (resting.value) kinds intersect FILES else kinds)
    }

    override suspend fun <P, R> call(method: RpcMethod<P, R>, params: P): R = awake(method).call(method, params)

    override suspend fun <P, R> call(method: RpcMethod<P, R>, params: P, timeoutMs: Long): R = awake(method).call(method, params, timeoutMs)

    override suspend fun <P, R> call(method: RpcMethod<P, R>, params: P, fd: FileDescriptor, timeoutMs: Long): R =
        awake(method).call(method, params, fd, timeoutMs)

    private suspend fun awake(method: RpcMethod<*, *>): KernelConnection {
        if (!method.name.startsWith(FILE)) resting.first { !it }
        return kernel
    }

    private companion object {
        val FILES = setOf(EventKind.TaildropReceived, EventKind.TaildropSending, EventKind.TailscaleStatus)
        const val FILE = "tailscale.file."
    }
}
