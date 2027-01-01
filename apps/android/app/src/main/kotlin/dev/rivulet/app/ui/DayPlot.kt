package dev.rivulet.app.ui

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.drawscope.scale
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.drawText
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import dev.rivulet.app.logic.DayMarks
import dev.rivulet.app.logic.DayTicks
import dev.rivulet.app.logic.ProblemTone
import dev.rivulet.app.logic.tone
import dev.rivulet.app.model.DiscoveryReport
import dev.rivulet.app.model.KernelStore
import dev.rivulet.app.model.words
import dev.rivulet.control.InsightBar
import dev.rivulet.control.InsightProblem
import kotlin.math.ceil

/** Where the bars of a day stand, in dp. Both directions share one scale; uploads hang below the
 * line and always have some room. */
internal class DayLayout(bars: List<InsightBar>, width: Float, height: Float, names: Float) {
    val step = width / maxOf(1, bars.size)
    val bar = maxOf(1f, step - minOf(3f, step * 0.22f))
    val zero: Float
    private val scale: Float

    /** Where each bar's column begins. */
    val tops: List<Float>

    init {
        val down = (bars.maxOfOrNull { it.downloadedBytes } ?: 0).toFloat()
        val up = (bars.maxOfOrNull { it.uploadedBytes } ?: 0).toFloat()
        // The names stand above the highest bar.
        val room = maxOf(names, height - names)
        val below = if (down + up > 0) minOf(room * 0.6f, maxOf(10f, room * up / (down + up))) else 10f
        scale = minOf((room - below) / maxOf(1f, down), (below - 2) / maxOf(1f, up))
        zero = height - below
        tops = bars.map { zero - tall(it.downloadedBytes) }
    }

    /** Nothing stands where nothing moved, or nothing was watching yet. */
    fun tall(bytes: Long): Float = if (bytes == 0L) 0f else maxOf(1.5f, bytes * scale)

    /** The bar at [x], none beside them. */
    fun index(x: Float): Int? = (x / step).toInt().takeIf { x >= 0 && it < tops.size }
}

/** The traffic over time, downloads above the line and uploads below it. The stretches with a
 * problem stand out and are named. A tap chooses a bar and gives it up again; a finger that rests
 * and moves goes through them. */
@Composable
internal fun DayPlot(store: KernelStore, report: DiscoveryReport, picked: Long?, modifier: Modifier = Modifier, open: (InsightProblem) -> Unit, pick: (Long?) -> Unit) {
    val bars = report.overview?.bars.orEmpty()
    if (bars.isEmpty()) {
        Box(modifier.fillMaxWidth(), contentAlignment = Alignment.Center) {
            val words = report.unavailable ?: if (report.overview != null) tr(S.no_records) else null
            if (words != null) Text(words, style = MaterialTheme.typography.bodyMedium, color = Data.colors.t3) else CircularProgressIndicator(Modifier.size(24.dp), strokeWidth = 2.dp)
        }
        return
    }
    val colors = Data.colors
    val density = LocalDensity.current
    val measurer = rememberTextMeasurer()
    val haptics = LocalHapticFeedback.current
    // Follows the reader's own size as far as the space above the bars allows.
    val style = MaterialTheme.typography.labelMedium.copy(fontWeight = FontWeight.Medium, fontSize = (12 * minOf(density.fontScale, 1.3f) / density.fontScale).sp)
    BoxWithConstraints(modifier.fillMaxWidth()) {
        val width = maxWidth.value
        val height = maxHeight.value
        val line = remember(style, density) { with(density) { measurer.measure(tr(S.flows), style).size.height.toDp().value } }
        val layout = remember(bars, width, height, line) { DayLayout(bars, width, height, line + 5) }
        val problems = report.listed.filter { it.tone != ProblemTone.Note }
        val marks = remember(problems, bars, report.overview) { DayMarks.marks(problems, bars, report.overview?.untilMs ?: Long.MAX_VALUE) }
        val hot = remember(marks) { marks.flatMapTo(HashSet()) { it.bars } }
        val now by rememberUpdatedState(layout)
        val chosen by rememberUpdatedState(picked)
        val choose by rememberUpdatedState(pick)
        val listed by rememberUpdatedState(bars)
        fun go(at: Long?) {
            if (at == chosen) return
            haptics.performHapticFeedback(HapticFeedbackType.SegmentFrequentTick)
            choose(at)
        }
        Canvas(
            Modifier.fillMaxSize().semantics { contentDescription = tr(S.traffic_chart) }
                .pointerInput(Unit) {
                    detectTapGestures { at -> now.index(at.x.toDp().value)?.let { i -> go(listed[i].startMs.takeIf { it != chosen }) } }
                }
                // It stays chosen when the finger lifts.
                .readsUnderFinger { at -> if (at != null) now.index(with(density) { at.x.toDp().value }.coerceIn(0f, width - 1))?.let { go(listed[it].startMs) } },
        ) {
            scale(this.density, pivot = Offset.Zero) {
                drawRect(colors.line, Offset(0f, layout.zero + 0.5f), Size(width, 0.5f))
                bars.forEachIndexed { i, b ->
                    val marked = i in hot
                    val quiet = picked != null && picked != b.startMs
                    val x = layout.step * i + (layout.step - layout.bar) / 2
                    if (picked == b.startMs) {
                        val top = layout.tops[i] - 3
                        drawRoundRect(colors.fill, Offset(layout.step * i, top), Size(layout.step, height - top), CornerRadius(3f))
                    }
                    val radius = minOf(2.5f, layout.bar / 2)
                    val down = layout.tall(b.downloadedBytes)
                    if (down > 0) drawRoundRect(
                        (if (marked) colors.reject else colors.downBar).copy(alpha = if (quiet) 0.34f else if (marked) 1f else 0.86f),
                        Offset(x, layout.zero - down), Size(layout.bar, down), CornerRadius(minOf(radius, down / 2)),
                    )
                    val up = layout.tall(b.uploadedBytes)
                    if (up > 0) drawRoundRect(colors.upBar.copy(alpha = if (quiet) 0.3f else 0.8f), Offset(x, layout.zero + 2), Size(layout.bar, up), CornerRadius(minOf(radius, up / 2)))
                }
            }
        }
        val words = problems.associate { it.id to fitting(store.words(it).title, 26) }
        val placed = remember(words, layout, marks, style) {
            val widths = words.mapValues { (_, text) -> with(density) { ceil(measurer.measure(text, style).size.width.toDp().value) } }
            DayMarks.place(marks, widths, layout.tops, layout.step, width, line)
        }
        for (problem in problems) {
            val place = placed[problem.id] ?: continue
            // A finger's worth around the name.
            Text(
                words.getValue(problem.id),
                Modifier.offset(place.x.dp - 10.dp, place.y.dp - 12.dp).clickable(interactionSource = null, indication = null, role = Role.Button) { open(problem) }
                    .padding(horizontal = 10.dp, vertical = 12.dp).alpha(if (picked == null) 1f else 0.45f),
                style = style, color = colors.reject, maxLines = 1, softWrap = false,
            )
        }
    }
}

/** The hours or days under a [DayPlot]. */
@Composable
internal fun DayAxis(report: DiscoveryReport, modifier: Modifier = Modifier) {
    val measurer = rememberTextMeasurer()
    val scale = LocalDensity.current.fontScale
    val style = MaterialTheme.typography.labelSmall.copy(fontWeight = FontWeight.Normal, fontSize = (11 * minOf(scale, 1.3f) / scale).sp, color = Data.colors.homeCaption).tabular
    val bars = report.overview?.bars.orEmpty()
    val days = report.span == DiscoveryReport.Span.Days
    Canvas(modifier.fillMaxWidth().height(20.dp).clearAndSetSemantics {}) {
        val from = (bars.firstOrNull() ?: return@Canvas).startMs
        val until = bars.last().let { it.startMs + it.durationMs }
        val wide = size.width.toDp()
        val every = if (days) (if (wide > 760.dp) 1 else 2) else if (wide > 1100.dp) 3 else 6
        val top = 4.dp.toPx()
        val gap = 8.dp.toPx()
        val now = measurer.measure(tr(S.now), style)
        drawText(now, topLeft = Offset(size.width - now.size.width, top))
        var end = -gap
        for (tick in DayTicks.ticks(from, until, days, every)) {
            val words = measurer.measure(tick.label, style)
            val x = size.width * (tick.at - from) / (until - from) - words.size.width / 2
            if (x < maxOf(0f, end + gap) || x + words.size.width > size.width - now.size.width - gap) continue
            drawText(words, topLeft = Offset(x, top))
            end = x + words.size.width
        }
    }
}
