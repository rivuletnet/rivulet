package dev.rivulet.app.ui

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.EaseOut
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.size
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.ui.Modifier
import androidx.compose.ui.MotionDurationScale
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.drawscope.clipRect
import androidx.compose.ui.graphics.drawscope.scale
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.text.drawText
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.unit.dp
import dev.rivulet.app.logic.Format

/** A rate, with the fastest one under it when asked for. TalkBack always gets the latest reading. */
@Composable
internal fun Rate(value: Double?, peak: Double?, showPeak: Boolean, label: String, still: Boolean, modifier: Modifier) {
    val (number, unit) = value?.let(Format::split) ?: ("—" to Format.split(0.0).second)
    val fastest = peak?.let { tr(S.peak) + Format.rate(it) }
    Column(modifier.clearAndSetSemantics { contentDescription = listOfNotNull("$label $number ${Format.perSecond(unit)}", fastest).joinToString(Format.comma) }) {
        val sample = Reading(value ?: 0.0, number, Format.perSecond(unit))
        // Forget the last live value at either end of an inspection, including release.
        val animate = !still && value != null && rememberCoroutineScope().coroutineContext[MotionDurationScale]?.scaleFactor != 0f
        Digits(sample, if (animate) rememberRoll(sample) else null)
        if (showPeak && fastest != null) {
            Text(fastest, style = MaterialTheme.typography.labelSmall.copy(fontWeight = FontWeight.Normal).tabular, color = Data.colors.homeCaption, maxLines = 1)
        }
    }
}

private data class Reading(val value: Double, val number: String, val unit: String)

private class Roll(val from: Reading, rising: Boolean) {
    val progress = Animatable(0f)
    val direction = if (rising) 1 else -1
}

@Composable
private fun rememberRoll(sample: Reading): Roll? {
    val last = remember { mutableStateOf(sample) }
    // A new target supersedes an unfinished roll. Samples that round alike let it finish.
    val roll = remember(sample.number, sample.unit) {
        val old = last.value
        if (old == sample) null else Roll(old, sample.value > old.value)
    }
    SideEffect { last.value = sample }
    if (roll != null) LaunchedEffect(roll) { roll.progress.animateTo(1f, tween(220, easing = LinearEasing)) }
    return roll
}

private const val HANDOVER = 0.4f

@Composable
private fun Digits(sample: Reading, roll: Roll?) {
    val colors = Data.colors
    val style = MaterialTheme.typography.displaySmall.copy(fontWeight = FontWeight.Medium, color = colors.t1).tabular
    val caption = MaterialTheme.typography.bodySmall.copy(color = colors.homeCaption)
    val measurer = rememberTextMeasurer()
    val glyphs = remember(measurer, style) {
        "0123456789.,—".associateWith { measurer.measure(it.toString(), style) }
    }
    // Reserve the three significant digits and decimal point. Anchor the tail and the unit
    // even when a byte count gains or loses a digit.
    val line = glyphs.getValue('8')
    val unit = measurer.measure(Format.perSecond(Format.megabytes), caption)
    val old = roll?.from ?: sample
    val oldUnit = measurer.measure(old.unit, caption)
    val newUnit = measurer.measure(sample.unit, caption)
    val usual = 3 * line.size.width + glyphs.getValue('.').size.width
    // The largest unit can have more than three digits.
    fun length(number: String) = number.sumOf { glyphs.getValue(it).size.width }
    val end = maxOf(usual, length(old.number), length(sample.number))
    val width = with(LocalDensity.current) { end.toDp() + 5.dp + unit.size.width.toDp() }
    val height = with(LocalDensity.current) { line.size.height.toDp() }
    Canvas(Modifier.size(width, height)) {
        // Only drawing follows the clock. The unit switches with the digits, never independently.
        val t = roll?.progress?.value ?: 1f
        val leaving = t < HANDOVER
        val digits = if (leaving) old.number else sample.number
        val other = if (leaving) sample.number else old.number
        val suffix = if (leaving) oldUnit else newUnit
        val fade = if (leaving) 1 - t / HANDOVER else (t - HANDOVER) / (1 - HANDOVER)
        val travel = size.height * 0.45f * (roll?.direction ?: 1)
        val shift = ((if (leaving) 0f else 1f) - EaseOut.transform(t)) * travel
        clipRect {
            scale(minOf(1f, size.width / width.toPx()), pivot = Offset.Zero) {
                drawText(suffix, topLeft = Offset(end + 5.dp.toPx(), line.firstBaseline - suffix.firstBaseline))
                var x = end
                for (i in digits.indices.reversed()) {
                    val glyph = glyphs.getValue(digits[i])
                    x -= glyph.size.width
                    val change = digits[i] != other.getOrNull(i + other.length - digits.length)
                    drawText(glyph, topLeft = Offset(x.toFloat(), if (change) shift else 0f), alpha = if (change) fade else 1f)
                }
            }
        }
    }
}
