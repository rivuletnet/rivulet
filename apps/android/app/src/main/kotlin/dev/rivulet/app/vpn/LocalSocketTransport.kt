package dev.rivulet.app.vpn

import android.net.LocalSocket
import android.net.LocalSocketAddress
import dev.rivulet.control.KernelTransport
import dev.rivulet.control.MessageChannel
import dev.rivulet.control.StreamChannel
import java.io.File
import java.io.IOException

/** Connects to the kernel's control socket with Android's `LocalSocket`. */
class LocalSocketTransport(private val socket: File) : KernelTransport {
    override suspend fun open(): MessageChannel {
        if (!socket.exists()) throw IOException("内核没有运行")
        val s = LocalSocket()
        try {
            s.connect(LocalSocketAddress(socket.path, LocalSocketAddress.Namespace.FILESYSTEM))
        } catch (e: IOException) {
            s.close()
            throw IOException("内核没有运行：${e.message}")
        }
        val output = s.outputStream
        return StreamChannel(s.inputStream, output, s) { bytes, fd ->
            // The descriptor goes with the next write (SCM_RIGHTS).
            s.setFileDescriptorsForSend(arrayOf(fd))
            output.write(bytes)
            output.flush()
            s.setFileDescriptorsForSend(null)
        }
    }
}
