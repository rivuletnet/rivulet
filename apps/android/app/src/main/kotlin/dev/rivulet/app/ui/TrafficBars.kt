package dev.rivulet.app.ui

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.LinearOutSlowInEasing
import androidx.compose.animation.core.tween
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.MotionDurationScale
import androidx.compose.ui.draw.drawWithCache
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.drawscope.clipRect
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import dev.rivulet.app.logic.Format
import dev.rivulet.app.logic.RatePoint
import dev.rivulet.app.logic.TrafficChart
import dev.rivulet.app.logic.TrafficRange
import kotlinx.coroutines.currentCoroutineContext

/**
 * The traffic chart as `TrafficChart` lays it out, the Apple apps' figures: download over the
 * zero line, upload in the band under it, with where the range starts and now underneath. The
 * newest bar is solid. Holding a bar and moving along selects it and dims the others, with its
 * time under the chart; whoever holds [selected] shows its rates.
 */
@Composable
fun TrafficBars(
    slots: List<RatePoint?>,
    range: TrafficRange,
    selected: Int?,
    select: (Int?) -> Unit,
    modifier: Modifier = Modifier,
    height: Dp = 128.dp,
) {
    val colors = Data.colors
    val haptics = LocalHapticFeedback.current
    val points by rememberUpdatedState(slots)
    val choose by rememberUpdatedState(select)
    val touched = selected?.takeIf { slots.getOrNull(it) != null }
    LaunchedEffect(selected) { if (selected != null) haptics.performHapticFeedback(HapticFeedbackType.SegmentFrequentTick) }
    // Start in place on entry, a range change, or either end of an inspection.
    val plot = remember(range, selected != null) { LivePlot(slots) }
    LaunchedEffect(plot, slots) { plot.update(slots, live = range == TrafficRange.Minute && selected == null) }
    Column(modifier.fillMaxWidth()) {
        Box(
            Modifier.fillMaxWidth().height(height).pointerInput(range) {
                awaitEachGesture {
                    val down = awaitFirstDown(requireUnconsumed = false)
                    // Held, then moved along: a scroll that starts on the chart still scrolls.
                    val left = withTimeoutOrNull(HOLD_MS) {
                        while (true) {
                            val change = awaitPointerEvent().changes.firstOrNull { it.id == down.id } ?: break
                            if (!change.pressed || change.isConsumed || (change.position - down.position).getDistance() > viewConfiguration.touchSlop) break
                        }
                    }
                    if (left != null) return@awaitEachGesture
                    fun at(x: Float) {
                        val i = (x / size.width * points.size).toInt()
                        if (points.getOrNull(i) != null) choose(i)
                    }
                    try {
                        at(down.position.x)
                        while (true) {
                            val change = awaitPointerEvent().changes.firstOrNull { it.id == down.id } ?: break
                            if (!change.pressed) break
                            change.consume()
                            at(change.position.x)
                        }
                    } finally {
                        choose(null)
                    }
                }
            }.bars(plot, touched, colors),
        )
        ChartAxis(range, touched?.let { slots[it] })
    }
}

private fun Modifier.bars(plot: LivePlot, touched: Int?, colors: Palette) = drawWithCache {
    val dp = density.toDouble()
    fun measure(samples: List<RatePoint?>) = TrafficChart.layout(samples, size.width / dp, size.height / dp, scale = dp)
    val layout = measure(plot.slots)
    val old = plot.previous?.let { measure(it).bars.associateBy { bar -> bar.slot } }
    val line = (TrafficChart.lineWidth * dp).toFloat()
    val zero = (layout.zeroY * dp).toFloat()
    val lineGap = (TrafficChart.lineGap * dp).toFloat()
    val strong = touched ?: layout.bars.lastOrNull()?.slot
    val other = if (touched == null) 0.62f else TrafficChart.dimmedOpacity.toFloat()
    val pitch = size.width / plot.slots.size.coerceAtLeast(1)
    val gap = minOf(1.5.dp.toPx(), pitch * 0.25f)
    val radius = 1.6.dp.toPx()
    onDrawBehind {
        drawRect(colors.t1.copy(alpha = 0.115f), Offset(0f, zero - line / 2), Size(size.width, line))
        // Read progress only here. The axis, gestures and bar layouts stay put between samples.
        val offset = plot.offset.value
        val remaining = offset.coerceAtMost(1f)
        clipRect {
            fun bar(slot: Int, now: TrafficChart.Bar, before: TrafficChart.Bar?) {
                val x = (slot + offset) * pitch + gap / 2
                val alpha = if (slot == strong) 1f else other
                fun rect(r: TrafficChart.Rect?, was: TrafficChart.Rect?, down: Boolean, color: Color) {
                    val target = r?.height ?: return
                    // A new peak rescales the existing bars about the zero line.
                    val start = was?.height ?: target
                    val h = ((target + (start - target) * remaining) * dp).toFloat()
                    val y = if (down) zero - lineGap - h else zero + lineGap
                    drawRoundRect(color.copy(alpha = alpha), Offset(x, y), Size(pitch - gap, h), CornerRadius(minOf(radius, h / 3)))
                }
                rect(now.down, before?.down, true, colors.downBar)
                rect(now.up, before?.up, false, colors.upBar)
            }
            if (offset > 0f) old?.get(0)?.let { bar(-1, it, null) }
            for (b in layout.bars) bar(b.slot, b, old?.get(b.slot + 1))
        }
    }
}

/** A new set of bars starts one column to the right, including the column leaving on the left.
 * A second sample arriving early continues from the offset still on screen. */
private class LivePlot(initial: List<RatePoint?>) {
    var slots by mutableStateOf(initial)
    var previous by mutableStateOf<List<RatePoint?>?>(null)
    val offset = Animatable(0f)

    suspend fun update(next: List<RatePoint?>, live: Boolean) {
        if (slots == next) return
        val slide = live && currentCoroutineContext()[MotionDurationScale]?.scaleFactor != 0f && TrafficChart.advances(slots, next)
        previous = slots.takeIf { slide }
        slots = next
        offset.snapTo(if (slide) 1f + offset.value else 0f)
        if (slide) offset.animateTo(0f, tween(350, easing = LinearOutSlowInEasing))
    }
}

private const val HOLD_MS = 200L

/** The ends of the range under the plot's edges, and between them the time of the bar held. */
@Composable
private fun ChartAxis(range: TrafficRange, held: RatePoint?) {
    val style = MaterialTheme.typography.labelSmall.copy(fontWeight = FontWeight.Normal).tabular
    Box(Modifier.fillMaxWidth().padding(top = 5.dp)) {
        Text(TrafficChart.start(range), Modifier.align(Alignment.CenterStart), style = style, color = Data.colors.homeCaption)
        if (held != null) {
            val time = if (range == TrafficRange.Minute) Format.clock(held.t) else Format.minuteClock(held.t)
            Text(if (range == TrafficRange.Day) tr(S.one_hour_from, time) else time, Modifier.align(Alignment.Center), style = style, color = Data.colors.t1)
        }
        Text(TrafficChart.end(range), Modifier.align(Alignment.CenterEnd), style = style, color = Data.colors.homeCaption)
    }
}
