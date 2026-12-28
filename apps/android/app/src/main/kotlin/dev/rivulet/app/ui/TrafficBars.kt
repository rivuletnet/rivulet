package dev.rivulet.app.ui

import androidx.compose.foundation.Canvas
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
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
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
    Column(modifier.fillMaxWidth()) {
        Canvas(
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
            },
        ) {
            val dp = density.toDouble()
            val layout = TrafficChart.layout(slots, size.width / dp, size.height / dp, scale = dp)
            val line = (TrafficChart.lineWidth * dp).toFloat()
            drawRect(
                colors.t1.copy(alpha = 0.115f),
                Offset(0f, (layout.zeroY * dp).toFloat() - line / 2), Size(size.width, line),
            )
            val strong = touched ?: layout.bars.lastOrNull()?.slot
            val other = if (touched == null) 0.62 else TrafficChart.dimmedOpacity
            // One pitch for every column, with rounded ends and a thin gap between them.
            val pitch = size.width / slots.size
            val gap = minOf(1.5.dp.toPx(), pitch * 0.25f)
            fun rect(slot: Int, r: TrafficChart.Rect, color: Color) {
                val h = (r.height * dp).toFloat()
                drawRoundRect(color, Offset(slot * pitch + gap / 2, (r.y * dp).toFloat()), Size(pitch - gap, h), CornerRadius(minOf(1.6.dp.toPx(), h / 3)))
            }
            for (bar in layout.bars) {
                val alpha = if (bar.slot == strong) 1f else other.toFloat()
                bar.down?.let { rect(bar.slot, it, colors.downBar.copy(alpha = alpha)) }
                bar.up?.let { rect(bar.slot, it, colors.upBar.copy(alpha = alpha)) }
            }
        }
        ChartAxis(range, touched?.let { slots[it] })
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
            Text(if (range == TrafficRange.Day) "$time 起的一小时" else time, Modifier.align(Alignment.Center), style = style, color = Data.colors.t1)
        }
        Text(TrafficChart.end(range), Modifier.align(Alignment.CenterEnd), style = style, color = Data.colors.homeCaption)
    }
}
