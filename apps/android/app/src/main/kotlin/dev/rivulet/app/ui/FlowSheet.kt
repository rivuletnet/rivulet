package dev.rivulet.app.ui

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.outlined.KeyboardArrowRight
import androidx.compose.material.icons.outlined.ContentCopy
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.TextUnit
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import dev.rivulet.app.logic.FlowFacts
import dev.rivulet.app.logic.FlowRow
import dev.rivulet.app.logic.LinkTrace

/** The sheet's sizes: the prototype's, a step larger for the phone's reading distance (as the
 * iPhone's `SheetMetrics`). */
private object Sheet {
    const val SCALE = 1.25f
    val inset = 20.dp

    fun size(v: Float): TextUnit = (v * SCALE).sp

    fun style(v: Float, weight: FontWeight = FontWeight.Normal) =
        TextStyle(fontSize = size(v), lineHeight = size(v * 1.3f), fontWeight = weight, fontFeatureSettings = "tnum")

    fun mono(v: Float) = TextStyle(fontSize = size(v), lineHeight = size(v * 1.35f), fontFamily = FontFamily.Monospace)
}

/** A connection's whole record (the Apple apps' `FlowSheetView`): the header, then blocks whose
 * title line gives the conclusion. */
@Composable
internal fun FlowSheet(sheet: FlowFacts.Sheet, row: FlowRow) {
    SheetHeader(sheet.header, row)
    sheet.sections.forEachIndexed { i, s -> SheetSection(s, Modifier.padding(top = if (i == 0) 20.dp else 0.dp)) }
}

@Composable
private fun SheetHeader(h: FlowFacts.Header, row: FlowRow) {
    val colors = Data.colors
    Column(Modifier.fillMaxWidth().padding(horizontal = Sheet.inset)) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            val size = (44 * Sheet.SCALE).dp
            LinkIdentity(LinkTrace(row).run { if (row.origin != null) source.copy(title = h.from ?: h.title) else site }, size)
            Column(Modifier.padding(start = 14.dp), verticalArrangement = Arrangement.spacedBy(1.dp)) {
                h.from?.let { Text(it, style = Sheet.style(12f), color = if (h.fromUnknown) colors.t3 else colors.t2, maxLines = 1) }
                SelectionContainer { Text(h.title, style = Sheet.style(20f, FontWeight.SemiBold), color = colors.t1, maxLines = 2) }
            }
        }
        val state = when (h.state) {
            FlowFacts.State.Active -> colors.ok
            FlowFacts.State.Failed -> colors.danger
            FlowFacts.State.Rejected -> colors.reject
            FlowFacts.State.Ended, FlowFacts.State.FellBack -> colors.t3
        }
        Row(Modifier.padding(top = 12.dp), verticalAlignment = Alignment.CenterVertically) {
            if (h.state == FlowFacts.State.Active || h.state == FlowFacts.State.Failed) {
                Box(Modifier.padding(end = 6.dp).size(7.dp).clip(CircleShape).background(state))
            }
            Text(h.state.title, style = Sheet.style(12f, FontWeight.Medium), color = state)
        }
        val f = h.failure
        when {
            f != null && h.state == FlowFacts.State.Failed -> Column(Modifier.padding(top = 14.dp), verticalArrangement = Arrangement.spacedBy(1.dp)) {
                Text(f.words, style = Sheet.style(14f, FontWeight.Medium), color = colors.danger)
                f.raw?.let { SelectionContainer { Text(it, style = Sheet.style(12f), color = colors.t2) } }
            }
            f != null -> Text(f.words, Modifier.padding(top = 6.dp), style = Sheet.style(12f), color = colors.t2)
            else -> Row(Modifier.padding(top = 18.dp)) {
                Figure(tr(S.download), colors.downText, h.down, Modifier.weight(1f))
                Figure(tr(S.upload), colors.upText, h.up, Modifier.weight(1f))
                Figure(tr(S.peak_label), colors.t3, h.peak, Modifier.weight(1f))
                Figure(tr(S.current), colors.t3, h.current, Modifier.weight(1f))
            }
        }
    }
}

@Composable
private fun Figure(label: String, color: Color, f: FlowFacts.Figure?, modifier: Modifier) {
    val colors = Data.colors
    Column(modifier, verticalArrangement = Arrangement.spacedBy(1.dp)) {
        Text(label, style = Sheet.style(11f), color = color, maxLines = 1)
        if (f != null && f.unit.isNotEmpty()) {
            Text(
                buildAnnotatedString {
                    withStyle(SpanStyle(color = colors.t1, fontSize = Sheet.size(17f), fontWeight = FontWeight.Medium)) { append(f.value) }
                    withStyle(SpanStyle(color = colors.t2, fontSize = Sheet.size(11f))) { append(" " + f.unit) }
                },
                style = Sheet.style(17f), maxLines = 1,
            )
        } else {
            Text(f?.value ?: "—", style = Sheet.style(14f), color = colors.t3, maxLines = 1)
        }
    }
}

@Composable
private fun SheetSection(s: FlowFacts.Section, modifier: Modifier = Modifier) {
    val colors = Data.colors
    var pathOpen by rememberSaveable(s.title) { mutableStateOf(false) }
    Column(modifier.fillMaxWidth()) {
        Hairline()
        Column(Modifier.padding(horizontal = Sheet.inset).padding(top = 13.dp, bottom = 12.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text(s.title, Modifier.weight(1f), style = Sheet.style(12f, FontWeight.Medium), color = colors.t2)
                s.summary?.let { Summary(it, s.tone) }
            }
            if (s.rows.isNotEmpty()) Column(verticalArrangement = Arrangement.spacedBy(3.dp)) {
                for (r in s.rows) {
                    FactRow(r, pathOpen) { pathOpen = !pathOpen }
                    val v = r.value
                    if (v is FlowFacts.Value.Path && pathOpen) {
                        SelectionContainer(Modifier.fillMaxWidth().padding(top = 2.dp)) {
                            Text(v.full, style = Sheet.mono(11f), color = colors.t3, textAlign = TextAlign.End)
                        }
                    }
                }
            }
        }
    }
}

private fun Palette.tone(t: FlowFacts.Tone, plain: Color): Color = when (t) {
    FlowFacts.Tone.Warn -> reject
    FlowFacts.Tone.Bad -> danger
    FlowFacts.Tone.Top -> t1
    FlowFacts.Tone.Plain -> plain
}

@Composable
private fun Summary(s: FlowFacts.Summary, tone: FlowFacts.Tone) {
    val colors = Data.colors
    val color = colors.tone(if (tone == FlowFacts.Tone.Top) FlowFacts.Tone.Plain else tone, colors.t1)
    when (s) {
        is FlowFacts.Summary.Of -> Text(
            buildAnnotatedString {
                withStyle(SpanStyle(color = color, fontSize = Sheet.size(15f), fontWeight = FontWeight.Medium)) { append(s.figure.value) }
                if (s.figure.unit.isNotEmpty()) withStyle(SpanStyle(color = colors.t2, fontSize = Sheet.size(11f))) { append(" " + s.figure.unit) }
            },
            style = Sheet.style(15f), maxLines = 1,
        )
        is FlowFacts.Summary.Name -> SelectionContainer(Modifier.padding(start = 12.dp)) {
            Text(s.name, style = Sheet.style(15f, FontWeight.Medium), color = color, textAlign = TextAlign.End, maxLines = 1, overflow = TextOverflow.MiddleEllipsis)
        }
        is FlowFacts.Summary.Named -> Text(
            buildAnnotatedString {
                withStyle(SpanStyle(color = color, fontSize = Sheet.size(13f), fontWeight = FontWeight.Medium)) { append(s.name) }
                withStyle(SpanStyle(color = colors.t2, fontSize = Sheet.size(11f))) { append(" " + s.small) }
            },
            Modifier.padding(start = 12.dp), style = Sheet.style(13f), maxLines = 1,
        )
    }
}

/** A key (and its mark) at the left; the usual value set dim, then the value, at the right. */
@Composable
private fun FactRow(r: FlowFacts.Row, pathOpen: Boolean, togglePath: () -> Unit) {
    val colors = Data.colors
    val context = LocalContext.current
    val color = colors.tone(r.tone, colors.t2)
    val unfold = if (r.value is FlowFacts.Value.Path) {
        Modifier.clickable(role = Role.Button, onClickLabel = if (pathOpen) tr(S.collapse_path) else tr(S.expand_path), onClick = togglePath)
    } else {
        Modifier
    }
    Row(unfold.fillMaxWidth().heightIn(min = 22.dp), verticalAlignment = Alignment.CenterVertically) {
        Text(listOfNotNull(r.key, r.mark).joinToString("  "), Modifier.padding(end = 12.dp),
            style = Sheet.style(12f), color = colors.t4, maxLines = 1)
        Box(Modifier.weight(1f))
        r.usual?.let { Text(it, Modifier.padding(end = 14.dp), style = Sheet.style(12f), color = colors.t4, maxLines = 1) }
        when (val v = r.value) {
            is FlowFacts.Value.Text -> Text(v.text, Modifier.widthIn(max = 287.dp), style = Sheet.style(12f), color = color, textAlign = TextAlign.End)
            is FlowFacts.Value.Mono -> SelectionContainer(Modifier.widthIn(max = 287.dp)) {
                Text(v.text, style = Sheet.mono(11f), color = color, textAlign = TextAlign.End)
            }
            is FlowFacts.Value.Labelled -> SelectionContainer(Modifier.widthIn(max = 287.dp)) {
                Text(
                    buildAnnotatedString {
                        withStyle(SpanStyle(color = color)) { append(v.label) }
                        if (v.mono.isNotEmpty()) withStyle(SpanStyle(color = colors.t3, fontFamily = FontFamily.Monospace, fontSize = Sheet.size(11f))) {
                            append(" " + v.mono)
                        }
                    },
                    style = Sheet.style(12f), textAlign = TextAlign.End,
                )
            }
            is FlowFacts.Value.Path -> Row(verticalAlignment = Alignment.CenterVertically) {
                Text(v.short, style = Sheet.style(12f), color = colors.t2, maxLines = 1)
                Icon(
                    Icons.AutoMirrored.Outlined.KeyboardArrowRight, contentDescription = null, tint = colors.t4,
                    modifier = Modifier.padding(start = 4.dp).size(16.dp).rotate(if (pathOpen) 90f else 0f),
                )
                Box(
                    Modifier.size(32.dp).clickable(role = Role.Button) { copy(context, tr(S.path), v.full) },
                    contentAlignment = Alignment.Center,
                ) {
                    Icon(Icons.Outlined.ContentCopy, contentDescription = tr(S.copy_path), tint = colors.t4, modifier = Modifier.size(15.dp))
                }
            }
        }
    }
}
