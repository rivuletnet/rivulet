package dev.rivulet.app.vpn

import android.net.InetAddresses
import android.system.OsConstants
import java.net.InetSocketAddress

/** Maps the client side of a TCP or UDP flow to an unambiguous package. */
internal class PackageLookup(
    private val ownerUid: (Int, InetSocketAddress, InetSocketAddress) -> Int,
    private val packagesForUid: (Int) -> Array<String>?,
) {
    fun find(
        protocol: Int,
        sourceIp: String,
        sourcePort: Int,
        destinationIp: String,
        destinationPort: Int,
    ): String? {
        if (protocol != OsConstants.IPPROTO_TCP && protocol != OsConstants.IPPROTO_UDP) return null
        return try {
            val source = InetSocketAddress(InetAddresses.parseNumericAddress(sourceIp), sourcePort)
            val destination = InetSocketAddress(InetAddresses.parseNumericAddress(destinationIp), destinationPort)
            val uid = ownerUid(protocol, source, destination)
            if (uid < 0) null else packagesForUid(uid)?.singleOrNull()
        } catch (_: IllegalArgumentException) {
            null
        } catch (_: SecurityException) {
            null
        }
    }
}
