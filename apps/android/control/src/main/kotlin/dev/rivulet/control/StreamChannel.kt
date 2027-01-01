package dev.rivulet.control

import java.io.ByteArrayOutputStream
import java.io.Closeable
import java.io.FileDescriptor
import java.io.InputStream
import java.io.OutputStream
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext

/**
 * Newline-delimited JSON over a pair of byte streams, as the daemon speaks it
 * (`crates/control/src/frame.rs`). The Unix socket transport wraps a socket's streams in
 * it; tests wrap pipes.
 */
open class StreamChannel(
    private val input: InputStream,
    private val output: OutputStream,
    private val closeable: Closeable,
    /** Writes a frame with a descriptor attached, where the socket supports it. */
    private val writeWithFd: ((ByteArray, FileDescriptor) -> Unit)? = null,
) : MessageChannel {
    private val writeLock = Mutex()
    private val buffer = ByteArray(64 * 1024)
    private var start = 0
    private var end = 0
    private val partial = ByteArrayOutputStream()

    @Volatile private var closed = false

    /** Reads the next message; null when the peer closed. Blocks: call it off the main thread. */
    override suspend fun receive(): String? = withContext(Dispatchers.IO) { readLine() }

    fun readLine(): String? {
        while (true) {
            for (i in start until end) {
                if (buffer[i] == '\n'.code.toByte()) {
                    partial.write(buffer, start, i - start)
                    start = i + 1
                    if (partial.size() == 0) continue
                    val text = partial.toString(Charsets.UTF_8)
                    partial.reset()
                    return text
                }
            }
            partial.write(buffer, start, end - start)
            start = 0
            end = 0
            if (partial.size() > MESSAGE_LIMIT) throw RpcException(ErrorCode.MESSAGE_TOO_LARGE, ControlMessages.tooLarge)
            val n = try {
                input.read(buffer)
            } catch (e: java.io.IOException) {
                if (closed) return null
                throw e
            }
            if (n < 0) return null
            end = n
        }
    }

    override suspend fun send(message: String) {
        val bytes = (message + "\n").toByteArray(Charsets.UTF_8)
        writeLock.withLock {
            withContext(Dispatchers.IO) {
                output.write(bytes)
                output.flush()
            }
        }
    }

    override suspend fun send(message: String, fd: FileDescriptor) {
        val write = writeWithFd ?: return super.send(message, fd)
        val bytes = (message + "\n").toByteArray(Charsets.UTF_8)
        writeLock.withLock { withContext(Dispatchers.IO) { write(bytes, fd) } }
    }

    override fun close() {
        if (closed) return
        closed = true
        runCatching { closeable.close() }
    }

    companion object {
        /** Largest message accepted from the daemon; its own limit is 1 MiB by default. */
        const val MESSAGE_LIMIT = 16 * 1024 * 1024
    }
}
