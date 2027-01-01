package dev.rivulet.app.vpn

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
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
        if (!socket.exists()) throw IOException(tr(S.core_isn_t_running))
        val s = LocalSocket()
        try {
            s.connect(LocalSocketAddress(socket.path, LocalSocketAddress.Namespace.FILESYSTEM))
        } catch (e: IOException) {
            s.close()
            throw IOException(tr(S.core_not_running_reason, e.message))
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
