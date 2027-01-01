package dev.rivulet.app.ui

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.wrapContentHeight
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Slider
import androidx.compose.material3.SliderState
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.layout.Layout
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.platform.LocalWindowInfo
import androidx.compose.ui.semantics.ProgressBarRangeInfo
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.progressBarRangeInfo
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.setProgress
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import dev.rivulet.app.Language
import dev.rivulet.app.logic.Phrase
import dev.rivulet.app.logic.WashChoice
import kotlin.math.roundToInt

/** The names of [WashPresets], in their order. */
internal val WashTitles get() = listOf(tr(S.rivulet_blue), tr(S.teal), tr(S.amber), tr(S.rose), tr(S.purple), tr(S.graphite))

private val Wheel = List(25) { opaque(WashChoice.ofHue(it / 24f)) }
private val ThumbSize = 22.dp
private val WordRoom = 6.dp

/** The gradient behind the pages: a colour of those offered or any hue, and how strongly it shows. */
@Composable
internal fun Appearance(wash: WashChoice, change: (WashChoice) -> Unit) {
    val own = wash.color !in WashPresets
    var picking by rememberSaveable { mutableStateOf(own) }
    FormSection(header = tr(S.appearance)) {
        FormRow(vertical = 0.dp) {
            Text(tr(S.gradient), Modifier.clearAndSetSemantics {}, style = MaterialTheme.typography.bodyLarge, color = Data.colors.t1)
            Spacer(Modifier.width(8.dp))
            Box(Modifier.weight(1f), contentAlignment = Alignment.CenterEnd) {
                Row(Modifier.widthIn(max = 280.dp).fillMaxWidth().selectableGroup()) {
                    WashPresets.forEachIndexed { i, color ->
                        Dot(SolidColor(opaque(color)), wash.color == color, WashTitles[i]) {
                            picking = false
                            change(wash.copy(color = color))
                        }
                    }
                    Dot(if (own) SolidColor(opaque(wash.color)) else Brush.sweepGradient(Wheel), own, tr(S.other_colors)) { picking = own || !picking }
                }
            }
        }
        AnimatedVisibility(picking) {
            FormRow(vertical = 0.dp) {
                Bar(
                    WashChoice.hueOf(wash.color), { change(wash.copy(color = WashChoice.ofHue(it))) }, opaque(wash.color),
                    Modifier.weight(1f).semantics { contentDescription = tr(S.hue) },
                ) { drawRoundRect(Brush.horizontalGradient(Wheel), cornerRadius = CornerRadius(size.height / 2)) }
            }
        }
        FormDivider()
        val title = @Composable { modifier: Modifier ->
            Text(tr(S.intensity), modifier.clearAndSetSemantics {}, style = MaterialTheme.typography.bodyLarge, color = Data.colors.t1)
        }
        val strength = @Composable { modifier: Modifier -> Strength(wash.strength, modifier) { change(wash.copy(strength = it)) } }
        FormRow(vertical = 0.dp) {
            // Large words need the row's whole width to stand apart under their places.
            val wide = with(LocalDensity.current) { LocalWindowInfo.current.containerSize.width.toDp() >= 440.dp * fontScale }
            if (LocalDensity.current.fontScale > 1.3f || (!wide && Language.locale.language != "zh")) Column(Modifier.padding(top = 10.dp)) {
                title(Modifier)
                strength(Modifier.fillMaxWidth())
            } else {
                title(Modifier.align(Alignment.Top).heightIn(min = 48.dp).wrapContentHeight())
                Box(Modifier.weight(1f).padding(start = 8.dp), contentAlignment = Alignment.CenterEnd) {
                    strength(Modifier.widthIn(max = 280.dp).fillMaxWidth())
                }
            }
        }
    }
}

/** The fixed places of the strength, by the word under each. */
private val Stops = listOf("switch.off" to 0f, "strength.weakest" to WashChoice.WEAKEST, "strength.strongest" to 1f)

/** How strongly the gradient shows: off, then from the weakest to the strongest, with a small mark
 * where it is as the app comes. A word goes to its place. */
@Composable
private fun Strength(strength: Float, modifier: Modifier = Modifier, change: (Float) -> Unit) {
    val haptics = LocalHapticFeedback.current
    val colors = Data.colors
    val says = Stops.firstOrNull { it.second == strength }?.let { Phrase.word(it.first) } ?: "${(strength * 100).roundToInt()}%"
    fun go(to: Float) {
        if (to == strength) return
        if (to == WashChoice.STANDARD_STRENGTH || Stops.any { it.second == to }) haptics.performHapticFeedback(HapticFeedbackType.SegmentTick)
        change(to)
    }
    Column(modifier) {
        Box(
            Modifier.clearAndSetSemantics {
                contentDescription = tr(S.intensity)
                stateDescription = says
                progressBarRangeInfo = ProgressBarRangeInfo(strength, 0f..1f)
                setProgress { to -> go(WashChoice.step(strength, to)); true }
            },
        ) {
            Bar(strength, { go(WashChoice.dragged(it)) }, colors.onAccent, Modifier.fillMaxWidth()) {
                val round = CornerRadius(size.height / 2)
                fun mark(position: Float, height: Dp) {
                    val tick = Size(1.5.dp.toPx(), height.toPx())
                    drawRect(colors.t4, Offset(size.width * position - tick.width / 2, (size.height - tick.height) / 2), tick)
                }
                Stops.forEach { mark(it.second, 14.dp) }
                mark(WashChoice.STANDARD_STRENGTH, 10.dp)
                drawRoundRect(colors.fill, cornerRadius = round)
                drawRoundRect(colors.accent, size = Size(size.width * strength, size.height), cornerRadius = round)
            }
        }
        Layout(
            {
                Stops.forEach { (word, to) ->
                    val on = to == strength
                    Text(
                        Phrase.word(word),
                        Modifier.clip(ControlShape).selectable(on, role = Role.RadioButton) { go(to) }.padding(horizontal = WordRoom, vertical = 8.dp),
                        style = MaterialTheme.typography.labelMedium, color = if (on) colors.t1 else colors.t3,
                        fontWeight = if (on) FontWeight.SemiBold else FontWeight.Medium, maxLines = 2,
                    )
                }
            },
        ) { words, limits ->
            // Into the empty lower part of the slider's height, which is there to be touched.
            val lift = 10.dp.roundToPx()
            // Reserve both ends before positioning the middle label. Its tick is only
            // one fifth of the way across, so a long word may need to start farther right.
            val room = WordRoom.roundToPx()
            val width = limits.maxWidth + 2 * room
            fun measure(i: Int, max: Int) = words[i].measure(limits.copy(minWidth = 0, minHeight = 0, maxWidth = max))
            val off = measure(0, width / 4)
            val end = measure(2, (width - off.width) / 2)
            val middle = measure(1, width - off.width - end.width)
            val inset = (ThumbSize / 2).toPx()
            val center = inset + (limits.maxWidth - 2 * inset) * WashChoice.WEAKEST
            layout(limits.maxWidth, maxOf(off.height, middle.height, end.height) - lift) {
                val right = limits.maxWidth + room - end.width
                off.place(-room, -lift)
                middle.place((center - middle.width / 2f).roundToInt().coerceIn(off.width - room, right - middle.width), -lift)
                end.place(right, -lift)
            }
        }
    }
}

@Composable
private fun RowScope.Dot(fill: Brush, on: Boolean, title: String, pick: () -> Unit) {
    val ring = Data.colors.t3
    Box(
        Modifier.weight(1f).height(48.dp).selectable(on, interactionSource = null, indication = null, role = Role.RadioButton, onClick = pick)
            .semantics { contentDescription = title },
        contentAlignment = Alignment.Center,
    ) {
        if (on) Box(Modifier.size(30.dp).border(1.5.dp, ring, CircleShape))
        Box(Modifier.size(ThumbSize).background(fill, CircleShape))
    }
}

/** A slider with a round thumb over what [track] draws. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun Bar(value: Float, change: (Float) -> Unit, thumb: Color, modifier: Modifier = Modifier, track: DrawScope.() -> Unit) {
    val state = remember { SliderState(value) }
    state.value = value
    val rim = Data.colors.t1.copy(alpha = 0.16f)
    Slider(
        state = state, onValueChange = change, modifier = modifier,
        thumb = {
            Box(
                Modifier.size(ThumbSize).background(rim, CircleShape).padding(1.dp).background(Data.colors.onAccent, CircleShape)
                    .padding(2.dp).background(thumb, CircleShape),
            )
        },
        track = { Spacer(Modifier.fillMaxWidth().height(6.dp).drawBehind(track)) },
    )
}
