package dev.rivulet.app.ui

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.detectDragGesturesAfterLongPress
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextMeasurer
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.drawText
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import dev.rivulet.app.logic.FlowFacts
import dev.rivulet.app.logic.Format
import dev.rivulet.app.logic.HostReach
import dev.rivulet.app.logic.title
import dev.rivulet.control.InsightAppPoint
import dev.rivulet.control.InsightCurve
import dev.rivulet.control.InsightCurvePoint
import dev.rivulet.control.InsightLeg
import dev.rivulet.control.InsightMeasure
import dev.rivulet.control.InsightSegment
import dev.rivulet.control.InsightSiteOutbound
import kotlin.math.abs
import kotlin.math.floor
import kotlin.math.log10
import kotlin.math.pow

// How long things take, and how that went over time.

internal fun Palette.leg(leg: InsightLeg): Color = when (leg) {
    InsightLeg.Router, InsightLeg.Broadband, InsightLeg.Dns -> legLocal
    InsightLeg.Node -> legNode
    InsightLeg.Site -> legSite
    else -> t4
}

private fun ms(v: Double): String = FlowFacts.ms(v).text

/** `437 ms`, the unit quieter than the number. */
@Composable
internal fun Milliseconds(value: Double?, modifier: Modifier = Modifier, style: TextStyle = MaterialTheme.typography.bodyMedium, weight: FontWeight = FontWeight.Medium) = UnitText(
    value?.let(::ms) ?: "—", style.copy(fontWeight = if (value == null) FontWeight.Normal else weight), modifier,
    color = if (value == null) Data.colors.t4 else Data.colors.t1, unitColor = Data.colors.t3,
)

internal fun meterScale(times: List<InsightMeasure>): Double = maxOf(1.0, times.maxOfOrNull { maxOf(it.nowMs ?: 0.0, it.usualMs ?: 0.0) } ?: 1.0) * 1.12

/** How long something takes on a scale it shares with its neighbours, and a mark where it
 * usually ends. */
@Composable
internal fun MeasureMeter(time: InsightMeasure, scale: Double, slow: Boolean = false) {
    val colors = Data.colors
    Canvas(Modifier.fillMaxWidth().height(13.dp)) {
        val h = 5.dp.toPx()
        fun bar(width: Float, color: Color) = drawRoundRect(color, Offset(0f, (size.height - h) / 2), Size(width, h), CornerRadius(2.dp.toPx()))
        bar(size.width, colors.fill)
        time.nowMs?.let { bar((size.width * (it / scale).toFloat()).coerceIn(4.dp.toPx(), size.width), if (slow) colors.reject else colors.legNode) }
        time.usualMs?.let {
            val w = 2.dp.toPx()
            drawRoundRect(colors.t1, Offset((size.width * (it / scale).toFloat()).coerceAtMost(size.width) - w / 2, 0f), Size(w, size.height), CornerRadius(w / 2))
        }
    }
}

/** The parts of the way to a site, now above what they usually take. */
@Composable
internal fun WayTimes(way: InsightSiteOutbound, slowIn: InsightLeg?) {
    val colors = Data.colors
    val parts = way.segments.orEmpty()
    val usual = parts.sumOf { it.usualMs ?: 0.0 }
    val scale = maxOf(1.0, usual, parts.sumOf { it.nowMs ?: 0.0 })
    fun tint(leg: InsightLeg) = if (leg == slowIn) colors.reject else colors.leg(leg)
    val small = MaterialTheme.typography.bodySmall.tabular
    Column(verticalArrangement = Arrangement.spacedBy(7.dp)) {
        WayRow(tr(S.now), parts, { it.nowMs }, scale, way.response.nowMs, 18.dp, FontWeight.SemiBold, ::tint)
        if (usual > 0) WayRow(tr(S.usual), parts, { it.usualMs }, scale, way.response.usualMs, 8.dp, FontWeight.Normal) { colors.leg(it).copy(alpha = 0.5f) }
        FlowRow(Modifier.padding(top = 3.dp), horizontalArrangement = Arrangement.spacedBy(14.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
            parts.forEach { part ->
                Row(horizontalArrangement = Arrangement.spacedBy(5.dp), verticalAlignment = Alignment.CenterVertically) {
                    Box(Modifier.size(6.dp).background(tint(part.leg), CircleShape))
                    Text(part.leg.title, style = small, color = colors.t3, maxLines = 1)
                    Text(part.nowMs?.let { FlowFacts.ms(it).value } ?: "—", style = small, color = colors.t2, maxLines = 1)
                }
            }
        }
    }
}

@Composable
private fun WayRow(
    name: String, parts: List<InsightSegment>, time: (InsightSegment) -> Double?, scale: Double, total: Double?, height: Dp, weight: FontWeight, tint: (InsightLeg) -> Color,
) {
    val unit = LocalDensity.current.fontScale
    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
        Text(name, Modifier.width(30.dp * unit), style = MaterialTheme.typography.bodySmall, color = Data.colors.t3, maxLines = 1)
        Canvas(Modifier.weight(1f).height(height)) {
            val shown = parts.filter { (time(it) ?: 0.0) > 0 }
            val gap = 2.dp.toPx()
            val room = size.width - gap * (shown.size - 1).coerceAtLeast(0)
            var x = 0f
            for (part in shown) {
                val w = maxOf(3.dp.toPx(), (room * ((time(part) ?: 0.0) / scale)).toFloat())
                drawRoundRect(tint(part.leg), Offset(x, 0f), Size(w, size.height), CornerRadius(3.dp.toPx()))
                x += w + gap
            }
        }
        Milliseconds(total, Modifier.width(62.dp * unit).padding(start = 4.dp), weight = weight)
    }
}

/** The hosts that were not reached, where each of them got stuck and how often it was tried. */
@Composable
internal fun TroubledHosts(hosts: List<HostReach.Trouble>, marked: Boolean, modifier: Modifier = Modifier) {
    val colors = Data.colors
    val unit = LocalDensity.current.fontScale
    val style = MaterialTheme.typography.bodyMedium.tabular
    Column(modifier) {
        PartTitle(if (hosts.all { it.broken }) tr(S.domains_with_interrupted_transfers) else tr(S.unreachable_domains))
        hosts.take(SHOWN_HOSTS).forEach { host ->
            Row(Modifier.heightIn(min = 32.dp).semantics(mergeDescendants = true) {}, verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                Text(host.host, Modifier.weight(1f), style = style, color = if (marked) colors.danger else colors.t1, maxLines = 1, overflow = TextOverflow.MiddleEllipsis)
                Text(host.stage, style = style, color = colors.t3, maxLines = 1)
                Text(tr(S.attempts_count, host.attempts), Modifier.widthIn(min = 40.dp * unit), style = style, color = colors.t3, textAlign = TextAlign.End, maxLines = 1)
            }
        }
        if (hosts.size > SHOWN_HOSTS) Row(Modifier.heightIn(min = 32.dp), verticalAlignment = Alignment.CenterVertically) {
            Text(tr(S.more_count, hosts.size - SHOWN_HOSTS), style = style, color = colors.t3)
        }
    }
}

private const val SHOWN_HOSTS = 4

/** Where a finger that rests on a chart is, null once it left. The page scrolls under one that
 * does not rest first. */
@Composable
internal fun Modifier.readsUnderFinger(read: (Offset?) -> Unit): Modifier {
    val said by rememberUpdatedState(read)
    return pointerInput(Unit) {
        detectDragGesturesAfterLongPress(onDragStart = { said(it) }, onDragEnd = { said(null) }, onDragCancel = { said(null) }) { change, _ -> said(change.position) }
    }
}

/** Two steps of a round number that reach over everything drawn. */
internal fun curveStep(most: Double): Double {
    val unit = 10.0.pow(floor(log10(most / 2)))
    return listOf(1.0, 2.0, 2.5, 5.0, 10.0).map { it * unit }.first { it * 2 >= most }
}

/** Times over a period, the usual range behind them. The stretch a problem ran in stands out;
 * the rest is quiet. */
@Composable
internal fun MeasureCurve(curve: InsightCurve, from: Long, until: Long, stretch: LongRange?, live: Boolean, modifier: Modifier = Modifier) {
    val colors = Data.colors
    val measurer = rememberTextMeasurer()
    val haptics = LocalHapticFeedback.current
    val style = MaterialTheme.typography.labelSmall.copy(fontWeight = FontWeight.Normal).tabular
    val points = remember(curve, from, until) { curve.points.filter { it.startMs in from until until } }
    val half = remember(points) { curveStep(maxOf(1.0, points.maxOfOrNull { it.medianMs ?: 0.0 } ?: 0.0, curve.usualHighMs ?: 0.0)) }
    var held: InsightCurvePoint? by remember { mutableStateOf(null) }
    val plot = remember { floatArrayOf(1f) }
    val latest = points.lastOrNull { it.medianMs != null }?.medianMs
    val said = curve.leg.title + " " + (latest?.let(::ms) ?: "—")
    fun middle(p: InsightCurvePoint) = p.startMs + p.durationMs / 2
    val read = { at: Offset? ->
        val next = at?.let { f -> points.filter { it.medianMs != null }.minByOrNull { abs(plot[0] * (middle(it) - from) / (until - from).coerceAtLeast(1) - f.x) } }
        if (next != null && next != held) haptics.performHapticFeedback(HapticFeedbackType.SegmentFrequentTick)
        held = next
    }
    Canvas(modifier.fillMaxWidth().clearAndSetSemantics { contentDescription = said }.readsUnderFinger(read)) {
        val line = measurer.measure("0", style).size.height
        val right = maxOf(measurer.measure(ms(half * 2), style).size.width, measurer.measure(ms(half), style).size.width) + 8.dp.toPx()
        val width = size.width - right
        plot[0] = width
        // The words beside the top and the bottom line reach half over them.
        val top = line / 2f
        val height = size.height - line * 1.5f - 6.dp.toPx() - top
        fun x(at: Long) = width * ((at.coerceIn(from, until) - from).toFloat() / (until - from).coerceAtLeast(1))
        fun y(value: Double) = top + height * (1 - (value / (half * 2)).coerceAtMost(1.0)).toFloat()
        curve.usualLowMs?.let { low -> curve.usualHighMs?.let { high -> drawRect(colors.fill, Offset(0f, y(high)), Size(width, maxOf(2.dp.toPx(), y(low) - y(high)))) } }
        for (tick in listOf(0.0, half, half * 2)) {
            drawRect(colors.line, Offset(0f, y(tick)), Size(width, 1f))
            val words = measurer.measure(if (tick == 0.0) "0" else ms(tick), style.copy(color = colors.t3))
            drawText(words, topLeft = Offset(size.width - words.size.width, y(tick) - words.size.height / 2f))
        }
        fun at(p: InsightCurvePoint) = p.medianMs?.let { Offset(x(middle(p)), y(it)) }
        val stroke = 1.75.dp.toPx()
        points.zipWithNext { a, b ->
            val start = at(a) ?: return@zipWithNext
            val end = at(b) ?: return@zipWithNext
            val hit = stretch != null && (middle(a) in stretch || middle(b) in stretch)
            drawLine(if (hit) colors.reject else colors.t3, start, end, stroke, StrokeCap.Round)
        }
        // A time with none beside it draws no line.
        points.forEachIndexed { i, p ->
            if (points.getOrNull(i - 1)?.medianMs == null && points.getOrNull(i + 1)?.medianMs == null) at(p)?.let { drawCircle(colors.t3, 1.5.dp.toPx(), it) }
        }
        // The times under it.
        val under = size.height - line
        fun time(text: String, center: Float? = null, end: Boolean = false): Float {
            val words = measurer.measure(text, style.copy(color = colors.t3))
            val left = center?.let { it - words.size.width / 2 } ?: if (end) width - words.size.width else 0f
            drawText(words, topLeft = Offset(left, under))
            return words.size.width.toFloat()
        }
        val first = time(Format.hourMinute(from))
        val last = time(if (live) tr(S.now) else Format.hourMinute(until), end = true)
        stretch?.first?.takeIf { it > from }?.let { start ->
            if (x(start) > first * 1.7f && x(start) < width - last * 1.7f) time(Format.hourMinute(start), x(start))
        }
        // The time under the finger.
        held?.let { p ->
            val place = at(p) ?: return@let
            drawCircle(colors.t1, 3.dp.toPx(), place)
            reading(measurer, Format.hourMinute(p.startMs) + "  " + ms(p.medianMs ?: 0.0), style, place, width, colors)
        }
    }
}

/** What stands under the finger, on a plate beside it. */
private fun DrawScope.reading(measurer: TextMeasurer, text: String, style: TextStyle, at: Offset, width: Float, colors: Palette) {
    val words = measurer.measure(text, style.copy(color = colors.t1, fontWeight = FontWeight.Medium))
    val size = Size(words.size.width + 14.dp.toPx(), words.size.height + 6.dp.toPx())
    val left = (at.x - size.width / 2).coerceIn(0f, maxOf(0f, width - size.width))
    val top = if (at.y > size.height + 12.dp.toPx()) at.y - size.height - 9.dp.toPx() else at.y + 9.dp.toPx()
    drawRoundRect(colors.control, Offset(left, top), size, CornerRadius(5.dp.toPx()))
    drawText(words, topLeft = Offset(left + 7.dp.toPx(), top + 3.dp.toPx()))
}

/** An app's day by the hour, with the hour under the finger beside the title. */
@Composable
internal fun AppHours(hours: List<InsightAppPoint>) {
    val colors = Data.colors
    val haptics = LocalHapticFeedback.current
    val small = MaterialTheme.typography.labelSmall.copy(fontWeight = FontWeight.Normal).tabular
    var held: Int? by remember { mutableStateOf(null) }
    val width = remember { floatArrayOf(1f) }
    val hour = held?.let(hours::getOrNull)
    Column {
        Row(Modifier.fillMaxWidth().heightIn(min = 44.dp), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
            PartTitle(tr(S.hour_traffic), if (hour == null) Modifier else Modifier.weight(1f, fill = false))
            hour?.let {
                val style = MaterialTheme.typography.bodySmall
                Text(Format.hourMinute(it.startMs), style = style.tabular, color = colors.t3, maxLines = 1)
                Moved(up = false, Format.bytes(it.counts.downloadedBytes), style = style, plain = true)
                Moved(up = true, Format.bytes(it.counts.uploadedBytes), style = style, plain = true)
            }
        }
        if (hours.isEmpty()) return@Column
        Canvas(
            Modifier.fillMaxWidth().height(110.dp).clearAndSetSemantics {}.readsUnderFinger { at ->
                val next = at?.let { (it.x / width[0] * hours.size).toInt().coerceIn(hours.indices) }
                if (next != null && next != held) haptics.performHapticFeedback(HapticFeedbackType.SegmentFrequentTick)
                held = next
            },
        ) {
            width[0] = size.width
            val most = maxOf(1L, hours.maxOf { it.counts.downloadedBytes + it.counts.uploadedBytes }).toFloat()
            val step = size.width / hours.size
            val bar = minOf(14.dp.toPx(), step - 2.dp.toPx())
            hours.forEachIndexed { i, h ->
                val x = step * i + (step - bar) / 2
                val alpha = if (held == null || held == i) 0.9f else 0.45f
                val up = size.height * h.counts.uploadedBytes / most
                val down = maxOf(if (h.counts.downloadedBytes == 0L) 1.dp.toPx() else 2.dp.toPx(), size.height * h.counts.downloadedBytes / most)
                drawRoundRect(colors.downBar.copy(alpha = alpha), Offset(x, size.height - down), Size(bar, down), CornerRadius(2.dp.toPx()))
                if (up >= 1) drawRoundRect(colors.upBar.copy(alpha = alpha), Offset(x, size.height - down - up - 1), Size(bar, up), CornerRadius(1.dp.toPx()))
            }
        }
        Row(Modifier.padding(top = 5.dp)) {
            Text(Format.hourMinute(hours.first().startMs), style = small, color = colors.t3)
            Spacer(Modifier.weight(1f))
            Text(tr(S.now), style = small, color = colors.t3)
        }
    }
}
