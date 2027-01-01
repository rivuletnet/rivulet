package dev.rivulet.app.logic

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import kotlin.math.max
import kotlin.math.min
import kotlin.math.roundToLong

/**
 * The traffic chart every client draws the same way (`RivuletKit/Logic/TrafficChart.swift`;
 * `TrafficChartTest` checks the constants against it): dense bars a dp apart, no corners and no
 * tracks behind them. Download stands above a thin zero line and takes most of the height;
 * upload hangs below it in a narrow band on its own scale, so the chart shows what each
 * direction is doing while the numbers compare their sizes. The newest bar drawn is solid, the
 * others a little lighter. Lengths are in dp.
 */
object TrafficChart {
    /** The download's share of the chart's height, above the zero line; upload has the rest. */
    const val downShare = 0.75
    /** The least height of a bar that moved anything at all. */
    const val minBar = 1.0
    /** Space between two bars. */
    const val gap = 1.0
    /** Space between the zero line and the bars on either side. */
    const val lineGap = 1.0
    /** The zero line's thickness, in `t4` at this opacity. */
    const val lineWidth = 0.5
    const val lineOpacity = 0.5
    /** Every bar but the newest. */
    const val olderOpacity = 0.85
    /** Every bar but the one pointed at, while one is. */
    const val dimmedOpacity = 0.35
    /** A clipped chart's room ends at this many times the 90th percentile of the slots that
     * moved anything, when a few slots stand far above the rest; the taller bars stop at the
     * room's edge with a gap a little short of their end. */
    const val clipFactor = 3.0
    /** The clipped bar's piece past the gap, and the gap. */
    const val clipTip = 2.0
    const val clipGap = 1.5

    data class Rect(val x: Double, val y: Double, val width: Double, val height: Double)

    /** One slot's bars; a direction that moved nothing has none. */
    data class Bar(val slot: Int, val down: Rect?, val up: Rect?, val downTip: Rect? = null, val upTip: Rect? = null)

    /** [zeroY] is where the zero line runs, from the top; [downTop] and [upTop] fill each
     * direction's room: the range's fastest slot. */
    data class Layout(val bars: List<Bar>, val zeroY: Double, val downTop: Double, val upTop: Double)

    /** The bars of [slots] in a [width] by [height] chart, edges on the device's pixels
     * ([scale] per dp). With [clip], a direction whose few slots stand far above the rest fills
     * its room at [clippedTop] instead, and the bars above it end in a gap and a tip. */
    fun layout(slots: List<RatePoint?>, width: Double, height: Double, scale: Double = 2.0, clip: Boolean = false): Layout {
        fun px(v: Double) = (v * scale).roundToLong() / scale
        val n = max(slots.size, 1)
        val slot = width / n
        val zeroY = px(height * downShare)
        val downRoom = max(0.0, zeroY - lineGap)
        val upRoom = max(0.0, height - zeroY - lineGap)
        val downs = slots.map { it?.down ?: 0.0 }
        val ups = slots.map { it?.up ?: 0.0 }
        val downTop = if (clip) clippedTop(downs) else top(downs)
        val upTop = if (clip) clippedTop(ups) else top(ups)
        val bars = mutableListOf<Bar>()
        slots.forEachIndexed { i, p ->
            if (p == null) return@forEachIndexed
            val x = px(i * slot)
            val w = max(1 / scale, px((i + 1) * slot) - gap - x)
            val dh = barHeight(p.down, downTop, downRoom, scale)
            val uh = barHeight(p.up, upTop, upRoom, scale)
            if (dh == 0.0 && uh == 0.0) return@forEachIndexed
            var down = if (dh > 0) Rect(x, zeroY - lineGap - dh, w, dh) else null
            var up = if (uh > 0) Rect(x, zeroY + lineGap, w, uh) else null
            var downTip: Rect? = null
            var upTip: Rect? = null
            val cut = clipTip + clipGap
            if (p.down > downTop && down != null && down.height > cut + minBar) {
                downTip = Rect(down.x, down.y, w, clipTip)
                down = Rect(down.x, down.y + cut, w, down.height - cut)
            }
            if (p.up > upTop && up != null && up.height > cut + minBar) {
                upTip = Rect(up.x, up.y + up.height - clipTip, w, clipTip)
                up = Rect(up.x, up.y, w, up.height - cut)
            }
            bars += Bar(slot = i, down = down, up = up, downTip = downTip, upTip = upTip)
        }
        return Layout(bars, zeroY, downTop, upTop)
    }

    /** The largest value, which fills its direction's room; 1 when nothing moved. */
    fun top(values: List<Double>): Double {
        val m = values.maxOrNull() ?: 0.0
        return if (m > 0) m else 1.0
    }

    /** The room's top for a clipped chart: [clipFactor] times the 90th percentile of the values
     * above zero, when the largest is beyond that; else the largest. */
    fun clippedTop(values: List<Double>): Double {
        val moved = values.filter { it > 0 }.sorted()
        if (moved.isEmpty()) return 1.0
        val p90 = moved[((moved.size - 1) * 0.9).toInt()]
        return min(moved.last(), p90 * clipFactor)
    }

    /** A bar as tall as its share of the room, and at least [minBar] when anything moved. */
    fun barHeight(value: Double, top: Double, room: Double, scale: Double = 2.0): Double {
        if (value <= 0 || room <= 0) return 0.0
        val h = (value / top * room * scale).roundToLong() / scale
        return min(room, max(minBar, h))
    }

    /** A single step of live history. Kernel samples aren't aligned to the clock, so check
     * where the last sample landed. A reload, a gap or a repeated slot starts a fresh plot. */
    fun advances(old: List<RatePoint?>, next: List<RatePoint?>): Boolean {
        val last = old.indexOfLast { it != null }
        if (old.size != next.size || last <= 0 || old[last]?.t != next[last - 1]?.t) return false
        // A minute of zeroes has no bars to move.
        return old.any { it != null && (it.down > 0 || it.up > 0) } || next.any { it != null && (it.down > 0 || it.up > 0) }
    }

    /** Under the chart's edges. */
    fun start(range: TrafficRange): String = if (range == TrafficRange.Day) "00:00" else tr(S.ago, range.label)

    fun end(range: TrafficRange): String = if (range == TrafficRange.Day) "24:00" else tr(S.now)
}
