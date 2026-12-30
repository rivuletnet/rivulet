package dev.rivulet.app.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.width
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshots.Snapshot
import androidx.compose.ui.Modifier
import androidx.compose.ui.MotionDurationScale
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.toPixelMap
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.test.ComposeUiTestConfig
import androidx.compose.ui.test.assertContentDescriptionEquals
import androidx.compose.ui.test.captureToImage
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.unit.dp
import dev.rivulet.app.TestApplication
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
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
class RateTest {
    private val motion = object : MotionDurationScale { override var scaleFactor by mutableFloatStateOf(1f) }
    @get:Rule val compose = createComposeRule(ComposeUiTestConfig(effectContext = motion))

    private var value by mutableStateOf<Double?>(null)
    private var held by mutableStateOf(false)

    private fun show(initial: Double?) {
        value = initial
        compose.setContent {
            RivuletTheme(dark = false) {
                Column(Modifier.width(120.dp).background(Color.White)) {
                    Rate(value, null, false, "下载", held, Modifier.testTag("live"))
                    Rate(value, null, false, "下载", true, Modifier.testTag("reference"))
                }
            }
        }
        compose.mainClock.autoAdvance = false
    }

    private fun frame(ms: Long = 16) {
        Snapshot.sendApplyNotifications()
        compose.mainClock.advanceTimeBy(ms)
    }

    private fun pixels(tag: String = "live"): List<List<Float>> {
        val p = compose.onNodeWithTag(tag).captureToImage().toPixelMap()
        return List(p.width) { x -> List(p.height) { y -> p[x, y].red } }
    }

    private fun edges(line: List<List<Float>>): List<Int> {
        val ink = line.map { column -> column.any { it < 0.95f } }
        return ink.indices.filter { ink[it] && (it == 0 || !ink[it - 1]) }
    }

    @Test
    fun addingLeadingDigitsKeepsTheTailAndUnitInPlace() {
        show(8.0)
        val start = pixels()
        val tail = edges(start).first()
        value = 888.0
        frame(144)
        val arriving = pixels()
        val end = pixels("reference")
        assertNotEquals(start, arriving)
        assertNotEquals(end, arriving)
        assertEquals(start.drop(tail), arriving.drop(tail))
        assertEquals(start.drop(tail), end.drop(tail))
        frame(160)
        assertEquals(end, pixels())
    }

    @Test
    fun onlyTheChangingDigitMovesUpThenDown() {
        show(888.0)
        val start = pixels()
        // Locate the three eights and the unit by the gaps in the rendered line.
        val edges = edges(start)
        val last = edges[2] until edges[3]
        fun top(line: List<List<Float>>) = line.first().indices.first { y -> last.any { x -> line[x][y] < 0.95f } }
        value = 889.0
        frame(64)
        val up = pixels()
        assertTrue(top(up) < top(start))
        assertEquals(start.take(last.first), up.take(last.first))
        assertEquals(start.drop(edges[3]), up.drop(edges[3]))
        frame(240)
        val end = pixels()
        assertEquals(pixels("reference"), end)
        value = 888.0
        frame(64)
        assertTrue(top(pixels()) > top(end))
        frame(240)
        assertEquals(start, pixels())
    }

    @Test
    fun crossingAUnitRollsByBytesAndSwitchesTheSuffixWithTheDigits() {
        show(999.0)
        val start = pixels()
        value = 1000.0
        frame(64)
        compose.onNodeWithTag("live").assertContentDescriptionEquals("下载 1.00 KB/s")
        val leaving = pixels()
        val end = pixels("reference")
        // Nine hundred ninety-nine goes up even though the new number starts with one.
        fun top(line: List<List<Float>>) = line.first().indices.first { y -> line.any { it[y] < 0.95f } }
        assertTrue(top(leaving) < top(start))
        val unit = edges(start)[3]
        assertNotEquals(start.drop(unit), end.drop(unit))
        assertEquals(start.drop(unit), leaving.drop(unit))
        value = 1001.0 // Still 1.00 KB/s, so the same roll must continue.
        frame(96)
        val arriving = pixels()
        assertEquals(end.drop(unit), arriving.drop(unit))
        assertNotEquals(end, arriving)
        frame(160)
        assertEquals(end, pixels())
    }

    @Test
    @Config(fontScale = 2f)
    fun firstReadingInspectionReleaseAndDisabledMotionAreImmediate() {
        show(null)
        fun instant(next: Double, inspecting: Boolean = false) {
            value = next
            held = inspecting
            frame()
            assertEquals(pixels("reference"), pixels())
        }
        instant(9.0)
        value = 99.0
        frame(64)
        assertNotEquals(pixels("reference"), pixels())
        instant(1234567.0, true)
        instant(255.0, true)
        instant(1000.0)
        value = 2000.0
        frame(64)
        value = 3670.0
        frame(64)
        assertNotEquals(pixels("reference"), pixels())
        frame(208)
        assertEquals(pixels("reference"), pixels())
        motion.scaleFactor = 0f
        instant(0.0)
    }
}
