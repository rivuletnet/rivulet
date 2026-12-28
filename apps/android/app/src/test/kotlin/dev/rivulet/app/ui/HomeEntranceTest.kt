package dev.rivulet.app.ui

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class HomeEntranceTest {
    /** What says the VPN is starting is gone before any figure shows, at whichever moments the frames fall. */
    @Test
    fun theMiddleIsGoneBeforeTheFirstPart() {
        val total = HomeEntrance.TOTAL_MS
        assertTrue(total <= 400)
        for (ms in 0..total.toInt()) {
            val parts = (0..4).map { HomeEntrance.arrived(ms.toFloat(), it) }
            if (HomeEntrance.leaving(ms.toFloat()) > 0) assertTrue("$ms", parts.all { it == 0f })
            assertEquals(parts.sortedDescending(), parts)
        }
        assertEquals(1f, HomeEntrance.leaving(0f))
        assertEquals(0f, HomeEntrance.leaving(total))
        assertEquals(1f, HomeEntrance.arrived(total, 4))
    }
}
