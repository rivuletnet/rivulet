package dev.rivulet.app.vpn

import android.system.OsConstants
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36])
class PackageLookupTest {
    @Test
    fun forwardsTheProtocolAndClientTuple() {
        val lookup = PackageLookup(
            { protocol, source, destination ->
                assertEquals(OsConstants.IPPROTO_UDP, protocol)
                assertEquals("2001:db8:0:0:0:0:0:1", source.address.hostAddress)
                assertEquals(54321, source.port)
                assertEquals("2001:db8:0:0:0:0:0:2", destination.address.hostAddress)
                assertEquals(443, destination.port)
                12001
            },
            { uid ->
                assertEquals(12001, uid)
                arrayOf("dev.example.client")
            },
        )
        assertEquals("dev.example.client", lookup.find(OsConstants.IPPROTO_UDP, "2001:db8::1", 54321, "2001:db8::2", 443))
    }

    @Test
    fun missingUidPermissionAndSharedUidAreMisses() {
        fun find(lookup: PackageLookup) = lookup.find(OsConstants.IPPROTO_TCP, "127.0.0.1", 12345, "127.0.0.1", 1080)
        assertNull(find(PackageLookup({ _, _, _ -> -1 }, { error("No UID to resolve") })))
        assertNull(find(PackageLookup({ _, _, _ -> throw SecurityException() }, { error("No UID to resolve") })))
        assertNull(find(PackageLookup({ _, _, _ -> 12001 }, { arrayOf("dev.example.one", "dev.example.two") })))
    }
}
