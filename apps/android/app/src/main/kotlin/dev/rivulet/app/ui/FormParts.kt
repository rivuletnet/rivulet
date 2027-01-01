package dev.rivulet.app.ui

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.outlined.KeyboardArrowRight
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.TextUnit
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import dev.rivulet.app.logic.LatencyText
import dev.rivulet.app.logic.LatencyTone
import dev.rivulet.control.LatencyResult

// The Apple apps' grouped lists on a phone (`List` and `Form` in the inset grouped style): the
// nodes pages are drawn with these so they read the same on both phones. Sizes are the iPhone's
// in points, measured from its screenshots.

/** Page edge to a section's card. */
val FormMargin = 20.dp

/** Card edge to the text in a row. */
val FormInset = 20.dp

/** The list's padding: the page edges, and the bars above and below. */
fun formPadding(bars: PaddingValues, top: Dp = 8.dp, bottom: Dp = 24.dp) = PaddingValues(
    start = FormMargin, end = FormMargin, top = bars.calculateTopPadding() + top, bottom = bars.calculateBottomPadding() + bottom,
)

/** A section of a grouped list: a quiet header, the rows on one rounded card, a footer. */
@Composable
fun FormSection(
    modifier: Modifier = Modifier,
    header: String? = null,
    footer: String? = null,
    headerTrailing: (@Composable RowScope.() -> Unit)? = null,
    content: @Composable ColumnScope.() -> Unit,
) {
    Column(modifier.fillMaxWidth()) {
        if (header != null) FormHeader(header, trailing = headerTrailing)
        Column(Modifier.fillMaxWidth().clip(CardShape).background(Data.colors.card), content = content)
        if (footer != null) {
            Text(
                footer, style = MaterialTheme.typography.bodySmall, color = Data.colors.t3,
                modifier = Modifier.padding(start = FormInset, end = FormInset, top = 8.dp),
            )
        }
    }
}

/** A row of a section too long to be one item: the part of the card it is, round where that begins and
 * ends, with a line where it goes on. What is on it may be [held] away from its place. */
@Composable
fun CardPart(first: Boolean, last: Boolean, modifier: Modifier = Modifier, held: Modifier = Modifier, content: @Composable ColumnScope.() -> Unit) {
    val top = if (first) CardRound else 0.dp
    val bottom = if (last) CardRound else 0.dp
    val shape = RoundedCornerShape(top, top, bottom, bottom)
    Box(modifier.fillMaxWidth().background(Data.colors.card, shape)) {
        Column(if (held == Modifier) Modifier.clip(shape) else held) {
            if (!first) FormDivider()
            content()
        }
    }
}

/** A section's header above its card: the list's (15, semibold) or, in an editor, the small
 * quiet one ([small], 11). */
@Composable
fun FormHeader(text: String, small: Boolean = false, trailing: (@Composable RowScope.() -> Unit)? = null) {
    Row(
        Modifier.fillMaxWidth().padding(start = FormInset, end = if (trailing != null) 8.dp else FormInset, bottom = if (small) 6.dp else 8.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(
            text, modifier = Modifier.weight(1f),
            style = if (small) MaterialTheme.typography.labelSmall.copy(fontWeight = FontWeight.SemiBold) else MaterialTheme.typography.titleSmall,
            color = if (small) Data.colors.t4 else Data.colors.t3,
        )
        trailing?.invoke(this)
    }
}

/** Space between sections, as a grouped list leaves it. */
fun LazyListScope.formGap(key: Any, height: Dp = 20.dp) = item(key = key) { Spacer(Modifier.height(height)) }

/** A row of a section: the text inset from the card's edge, at least the list's row height. */
@OptIn(ExperimentalFoundationApi::class)
@Composable
fun FormRow(
    modifier: Modifier = Modifier,
    onClick: (() -> Unit)? = null,
    onLongClick: (() -> Unit)? = null,
    minHeight: Dp = 52.dp,
    vertical: Dp = 10.dp,
    content: @Composable RowScope.() -> Unit,
) {
    val tap = if (onClick != null || onLongClick != null) Modifier.combinedClickable(onLongClick = onLongClick) { onClick?.invoke() } else Modifier
    Row(
        modifier.fillMaxWidth().heightIn(min = minHeight).then(tap).padding(start = FormInset, end = 16.dp, top = vertical, bottom = vertical),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        content = content,
    )
}

/** The line between rows, from the text's start to the card's end. */
@Composable
fun FormDivider(start: Dp = FormInset) = Hairline(Modifier.padding(start = start))

/** A row's label and its value at the trailing edge (`LabeledContent`). */
@Composable
fun FormValueRow(label: String, value: String, onClick: (() -> Unit)? = null, valueColor: Color = Data.colors.t3, chevron: Boolean = onClick != null) {
    FormRow(onClick = onClick) {
        Text(label, style = MaterialTheme.typography.bodyLarge, color = Data.colors.t1, modifier = Modifier.weight(1f), maxLines = 1, overflow = TextOverflow.Ellipsis)
        Text(value, style = MaterialTheme.typography.bodyLarge.tabular, color = valueColor, maxLines = 1, overflow = TextOverflow.Ellipsis)
        if (chevron) Chevron()
    }
}

/** The disclosure mark at a row's end. */
@Composable
fun Chevron() = Icon(Icons.AutoMirrored.Outlined.KeyboardArrowRight, contentDescription = null, tint = Data.colors.t4, modifier = Modifier.size(20.dp))

/** A latency as a coloured figure: `165 ms`, or the failure in words; grey when untested. */
@Composable
fun LatencyFigure(r: LatencyResult?, size: TextUnit = 13.sp) {
    Text(
        LatencyText.short(r), maxLines = 1,
        style = MaterialTheme.typography.labelMedium.copy(fontSize = size, lineHeight = size * 1.3f, fontWeight = FontWeight.Medium).tabular,
        color = if (r == null) Data.colors.t4 else toneColor(LatencyTone.of(r)),
    )
}

/** A dot in the latency's colour and the figure (`LatencyLabel`); a spinner while testing. */
@Composable
fun LatencyLabel(r: LatencyResult?, testing: Boolean = false) {
    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(5.dp)) {
        if (testing) {
            CircularProgressIndicator(Modifier.size(10.dp), strokeWidth = 1.5.dp)
            Text(tr(S.measuring), style = MaterialTheme.typography.bodySmall.tabular, color = Data.colors.t3)
        } else {
            Box(Modifier.size(7.dp).clip(CircleShape).background(toneColor(LatencyTone.of(r))))
            Text(LatencyText.short(r), style = MaterialTheme.typography.bodySmall.tabular, color = if (r == null) Data.colors.t4 else Data.colors.t2, maxLines = 1)
        }
    }
}

/** The Apple apps' latency colours: green below 300 ms, orange below 800, red past it. */
@Composable
fun toneColor(t: LatencyTone): Color = when (t) {
    LatencyTone.None -> Data.colors.t4
    LatencyTone.Fast -> Data.colors.ok
    LatencyTone.Usable -> Data.colors.reject
    LatencyTone.Slow -> Data.colors.danger
}

/** Words in small grey capsules (`TokenLine`). */
@Composable
fun TokenLine(tokens: List<String>) {
    Row(horizontalArrangement = Arrangement.spacedBy(4.dp)) {
        tokens.forEach { t ->
            Text(
                t, style = MaterialTheme.typography.labelMedium.copy(fontWeight = FontWeight.Normal), color = Data.colors.t3, maxLines = 1,
                modifier = Modifier.clip(CircleShape).background(Data.colors.t3.copy(alpha = 0.12f)).padding(horizontal = 7.dp, vertical = 2.dp),
            )
        }
    }
}

/** Fixed width, for a spacer between texts. */
@Composable
fun Gap(width: Dp) = Spacer(Modifier.width(width))
