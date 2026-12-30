package dev.rivulet.app.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.width
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshots.Snapshot
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.toPixelMap
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.test.captureToImage
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.unit.dp
import dev.rivulet.app.TestApplication
import dev.rivulet.app.logic.RatePoint
import dev.rivulet.app.logic.TrafficRange
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(application = TestApplication::class, sdk = [36], qualifiers = "w360dp-h400dp-mdpi")
class TrafficBarsTest {
    @get:Rule val compose = createComposeRule()

    @Test
    fun inspectingOrChangingRangeStopsTheSlideAtTheActualSample() {
        val a = RatePoint(1_000, 1.0, 0.0)
        val b = RatePoint(2_000, 0.0, 0.0)
        val c = RatePoint(3_000, 0.0, 0.0)
        var slots by mutableStateOf(listOf(null, null, a, b))
        var selected by mutableStateOf<Int?>(null)
        var range by mutableStateOf(TrafficRange.Minute)
        compose.setContent {
            RivuletTheme(dark = false) {
                TrafficBars(slots, range, selected, {}, Modifier.testTag("plot").width(320.dp).background(Color.White))
            }
        }
        compose.mainClock.autoAdvance = false
        fun at(x: Int): Boolean {
            Snapshot.sendApplyNotifications()
            compose.mainClock.advanceTimeByFrame()
            val pixels = compose.onNodeWithTag("plot").captureToImage().toPixelMap()
            return pixels[x, 60].red < 0.9f
        }
        slots = listOf(null, a, b, c)
        assertTrue(at(200))
        selected = 1
        assertTrue(at(120))
        assertFalse(at(200))
        selected = null
        range = TrafficRange.Hour
        slots = listOf(a, b, c, c.copy(t = 4_000))
        assertTrue(at(40))
        assertFalse(at(120))
    }

    /** A larger sample slides in while the previous peak moves left and shrinks to half height. */
    @Test
    fun anExistingBarMovesAndRescalesWithoutJumping() {
        val peak = RatePoint(2_000, 4.0, 0.0)
        val idle = RatePoint(3_000, 0.0, 0.0)
        var slots by mutableStateOf(listOf(peak.copy(t = 0), null, peak, idle))
        compose.setContent {
            RivuletTheme(dark = false) {
                TrafficBars(slots, TrafficRange.Minute, null, {}, Modifier.testTag("plot").width(320.dp).background(Color.White), height = 100.dp)
            }
        }
        compose.mainClock.autoAdvance = false
        slots = listOf(null, peak, idle, RatePoint(4_000, 8.0, 0.0))
        Snapshot.sendApplyNotifications()
        val frames = List(28) {
            compose.mainClock.advanceTimeByFrame()
            val p = compose.onNodeWithTag("plot").captureToImage().toPixelMap()
            // Only the tracked bar can occupy these two columns.
            val left = (80 until 240).first { x -> p[x, 60].red < 0.9f }
            val top = (0..60).first { y -> p[left + 30, y].red < 0.9f }
            left to top
        }
        assertTrue("$frames", frames.first().first >= 160 && frames.first().second <= 1)
        assertTrue("$frames", frames.any { (x, y) -> x in 95..145 && y in 5..32 })
        assertTrue("$frames", frames.zipWithNext().all { (a, b) -> a.first >= b.first && a.second <= b.second })
        assertTrue("$frames", frames.last().first in 80..81 && frames.last().second in 36..38)
        assertEquals(frames.last(), frames[frames.lastIndex - 2])
    }
}
