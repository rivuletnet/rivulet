package dev.rivulet.app

import dev.rivulet.app.logic.RatePoint
import dev.rivulet.app.logic.TrafficChart
import dev.rivulet.app.logic.TrafficChart.Rect
import dev.rivulet.app.logic.TrafficRange
import java.io.File
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** The chart is the Apple apps' (`RivuletKit/Logic/TrafficChart.swift`), figure for figure. */
class TrafficChartTest {
    private fun rate(down: Double, up: Double) = RatePoint(0, down, up)

    @Test
    fun constantsAreTheAppleApps() {
        val source = File(Repo.root, "apps/macos/Sources/RivuletKit/Logic/TrafficChart.swift").readText()
        val swift = Regex("""public static let (\w+) = ([0-9.]+)""").findAll(source)
            .associate { it.groupValues[1] to it.groupValues[2].toDouble() }
        val kotlin = mapOf(
            "downShare" to TrafficChart.downShare, "minBar" to TrafficChart.minBar, "gap" to TrafficChart.gap,
            "lineGap" to TrafficChart.lineGap, "lineWidth" to TrafficChart.lineWidth,
            "lineOpacity" to TrafficChart.lineOpacity, "olderOpacity" to TrafficChart.olderOpacity,
            "dimmedOpacity" to TrafficChart.dimmedOpacity, "clipFactor" to TrafficChart.clipFactor,
            "clipTip" to TrafficChart.clipTip, "clipGap" to TrafficChart.clipGap,
        )
        assertEquals(swift, kotlin)
    }

    @Test
    fun downloadAboveTheLineUploadInItsBandOnItsOwnScale() {
        // 100 by 40 dp: the line at 30, download's room 29, upload's 9.
        val l = TrafficChart.layout(listOf(rate(4_000_000.0, 100_000.0), rate(2_000_000.0, 50_000.0)), 100.0, 40.0)
        assertEquals(30.0, l.zeroY, 0.0)
        assertEquals(Rect(0.0, 0.0, 49.0, 29.0), l.bars[0].down)
        // Upload is far slower than download yet fills its band: its own scale.
        assertEquals(Rect(0.0, 31.0, 49.0, 9.0), l.bars[0].up)
        assertEquals(14.5, l.bars[1].down!!.height, 0.0)
        assertEquals(4.5, l.bars[1].up!!.height, 0.0)
    }

    @Test
    fun barsAreADpApartAndEmptySlotsDrawNothing() {
        val l = TrafficChart.layout(listOf(rate(1.0, 1.0), null, rate(0.0, 0.0), rate(1.0, 0.0)), 40.0, 20.0)
        assertEquals(listOf(0, 3), l.bars.map { it.slot })
        assertEquals(9.0, l.bars[0].down!!.let { it.x + it.width }, 0.0)
        assertEquals(30.0, l.bars[1].down!!.x, 0.0)
        assertNull(l.bars[1].up)
    }

    @Test
    fun aFewSlotsFarAboveTheRestAreClippedWithAGap() {
        // Ten slots of 1 MB and one of 100 MB: the room ends at 3 MB, the tall bar is cut.
        val slots = List(10) { rate(1_000_000.0, 0.0) } + rate(100_000_000.0, 0.0)
        assertEquals(3_000_000.0, TrafficChart.clippedTop(slots.map { it.down }), 0.0)
        val l = TrafficChart.layout(slots, 110.0, 40.0, clip = true)
        val tall = l.bars.last()
        assertEquals(Rect(100.0, 0.0, 9.0, TrafficChart.clipTip), tall.downTip)
        assertEquals(TrafficChart.clipTip + TrafficChart.clipGap, tall.down!!.y, 0.0)
        assertNull(l.bars[0].downTip)
        // Without clip the tall bar fills the room alone.
        assertEquals(29.0, TrafficChart.layout(slots, 110.0, 40.0).bars.last().down!!.height, 0.0)
        // Even slots are never clipped.
        assertEquals(1_000_000.0, TrafficChart.clippedTop(List(10) { 1_000_000.0 }), 0.0)
    }

    @Test
    fun aTrickleIsStillADpTall() {
        val l = TrafficChart.layout(listOf(rate(10_000_000.0, 1.0), rate(1.0, 1_000.0)), 20.0, 40.0)
        assertEquals(TrafficChart.minBar, l.bars[1].down!!.height, 0.0)
        assertEquals(TrafficChart.minBar, l.bars[0].up!!.height, 0.0)
        assertEquals(0.0, TrafficChart.barHeight(0.0, 1.0, 10.0), 0.0)
    }

    @Test
    fun slidesOnlyWhenTheLastSecondActuallyMovedOneColumn() {
        val a = RatePoint(1_000, 2.0, 0.0)
        val b = RatePoint(1_997, 3.0, 1.0)
        val c = RatePoint(3_003, 5.0, 0.0)
        val old = listOf(null, a, b)
        assertTrue(TrafficChart.advances(old, listOf(a, b, c)))
        assertFalse(TrafficChart.advances(old, old))
        assertFalse(TrafficChart.advances(listOf(a, b, null), listOf(a, b, c)))
        assertFalse(TrafficChart.advances(old, listOf(b, null, c)))
        assertFalse(TrafficChart.advances(old, listOf(null, null, a)))
        assertFalse(TrafficChart.advances(emptyList(), old))
        val idle = a.copy(down = 0.0)
        assertFalse(TrafficChart.advances(listOf(null, idle), listOf(idle, idle.copy(t = b.t))))
    }

    @Test
    fun theRangeStartsUnderTheLeftEdge() {
        assertEquals("1 分钟前", TrafficChart.start(TrafficRange.Minute))
        assertEquals("1 小时前", TrafficChart.start(TrafficRange.Hour))
        assertEquals("00:00", TrafficChart.start(TrafficRange.Day))
    }
}
