package dev.rivulet.app.ui

import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.spring
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.IntrinsicSize
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.FilledTonalButton
import androidx.compose.material3.FilterChip
import androidx.compose.material3.FilterChipDefaults
import androidx.compose.material3.Icon
import androidx.compose.material3.LocalContentColor
import androidx.compose.material3.LocalTextStyle
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextField
import androidx.compose.material3.TextFieldColors
import androidx.compose.material3.TextFieldDefaults
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.VisualTransformation
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.DpOffset
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp

/** Digits that line up as they change. */
val TextStyle.tabular: TextStyle get() = copy(fontFeatureSettings = "tnum")

/** A line of one pixel. */
@Composable
fun Hairline(modifier: Modifier = Modifier) =
    Box(modifier.fillMaxWidth().height(with(LocalDensity.current) { 1.toDp() }).background(Data.colors.line))

/** A label and its value, in a detail block. */
@Composable
internal fun Fact(key: String, value: String, keyWidth: Dp = 88.dp) {
    Row(Modifier.fillMaxWidth()) {
        Text(key, color = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.width(keyWidth))
        Text(value, modifier = Modifier.weight(1f))
    }
}

/** A menu over the page: a card with a line around it, no shadow. */
@Composable
fun Menu(expanded: Boolean, onDismissRequest: () -> Unit, modifier: Modifier = Modifier, offset: DpOffset = DpOffset.Zero, content: @Composable ColumnScope.() -> Unit) =
    DropdownMenu(
        expanded, onDismissRequest, modifier, offset, containerColor = Data.colors.control, tonalElevation = 0.dp, shadowElevation = 0.dp,
        border = BorderStroke(Dp.Hairline, Data.colors.t1.copy(alpha = 0.16f)), content = content,
    )

/** A card on the page. */
@Composable
fun RaisedCard(modifier: Modifier = Modifier, color: Color = Data.colors.card, content: @Composable ColumnScope.() -> Unit) {
    Card(modifier, colors = CardDefaults.cardColors(containerColor = color, contentColor = MaterialTheme.colorScheme.onSurface), content = content)
}

/** A card with a small title, the way the home page groups its data. */
@Composable
fun Section(title: String, modifier: Modifier = Modifier, trailing: @Composable (() -> Unit)? = null, content: @Composable () -> Unit) {
    RaisedCard(modifier.fillMaxWidth()) {
        Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text(title, style = MaterialTheme.typography.titleSmall, color = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.weight(1f))
                trailing?.invoke()
            }
            content()
        }
    }
}

@Composable
fun StatusDot(color: Color, modifier: Modifier = Modifier) {
    Box(modifier.size(10.dp).clip(CircleShape).background(color))
}

/** One line of secondary text that never wraps. */
@Composable
fun Caption(text: String, modifier: Modifier = Modifier, color: Color = MaterialTheme.colorScheme.onSurfaceVariant, maxLines: Int = 1) {
    Text(text, style = MaterialTheme.typography.bodySmall.tabular, color = color, maxLines = maxLines, overflow = TextOverflow.Ellipsis, modifier = modifier)
}

/** A figure after its small line icon, both on the text's baseline. What it means is read aloud with
 * what it is on. */
@Composable
fun IconFigure(icon: ImageVector, value: String) {
    val color = Data.colors.homeCaption
    val style = MaterialTheme.typography.bodySmall.tabular
    val size = with(LocalDensity.current) { style.fontSize.toDp() } * 1.08f
    Row(Modifier.clearAndSetSemantics {}, horizontalArrangement = Arrangement.spacedBy(5.dp)) {
        // The outlines end at 21 of their 24 units.
        Icon(icon, contentDescription = null, Modifier.size(size).alignBy { it.measuredHeight * 7 / 8 }, tint = color)
        Text(value, Modifier.alignByBaseline(), style = style, color = color, maxLines = 1)
    }
}

/** A number with its unit smaller after it: `23 ms`, `409 MB`. */
@Composable
fun UnitText(value: String, style: TextStyle, modifier: Modifier = Modifier, color: Color = Data.colors.t1, unitColor: Color = Data.colors.homeCaption) {
    val number = value.substringBeforeLast(' ')
    val unit = value.substringAfterLast(' ', "")
    Text(
        buildAnnotatedString {
            append(number)
            if (unit.isNotEmpty()) withStyle(SpanStyle(fontSize = style.fontSize * 0.8f, fontWeight = FontWeight.Normal, color = unitColor)) { append("\u00a0$unit") }
        },
        modifier, style = style.tabular, color = color, maxLines = 1,
    )
}

/** Choices next to each other in one capsule, with a selection gliding between them. */
@Composable
internal fun <T> Segments(
    options: List<T>, selected: T, label: (T) -> String, modifier: Modifier = Modifier,
    /** How many each choice holds, after its label. */
    count: ((T) -> Long)? = null,
    /** Whether that number is of something wrong. */
    alarm: (T) -> Boolean = { false },
    /** What a choice carries after its words. */
    badge: @Composable (T) -> Unit = {}, enabled: Boolean = true,
    /** Smaller, to stand beside other things on a line. */
    compact: Boolean = false,
    /** A choice's height; the capsule adds 6. */
    height: Dp = if (compact) 27.dp else 32.dp,
    labelInset: Dp = if (compact) 9.dp else 12.dp, select: (T) -> Unit,
) {
    val colors = Data.colors
    val at by animateFloatAsState(options.indexOf(selected).coerceAtLeast(0).toFloat(), spring(0.9f, 700f), label = "segment")
    val direction = LocalLayoutDirection.current
    val haptics = LocalHapticFeedback.current
    Row(
        modifier.width(IntrinsicSize.Max).clip(CircleShape).background(colors.fill).padding(3.dp).selectableGroup().drawBehind {
            val w = size.width / options.size
            val x = if (direction == LayoutDirection.Ltr) w * at else size.width - w * (at + 1)
            drawRoundRect(colors.picked, Offset(x, 0f), Size(w, size.height), CornerRadius(size.height / 2))
        },
    ) {
        options.forEach { option ->
            val on = option == selected
            Box(
                Modifier.weight(1f).clip(CircleShape).selectable(on, enabled, Role.Tab) {
                    if (!on) haptics.performHapticFeedback(HapticFeedbackType.SegmentTick)
                    select(option)
                }
                    .heightIn(min = height).padding(horizontal = labelInset, vertical = 5.dp),
                contentAlignment = Alignment.Center,
            ) {
                Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                    Text(
                        buildAnnotatedString {
                            append(label(option))
                            count?.let { withStyle(SpanStyle(color = if (alarm(option)) colors.danger else colors.t3, fontWeight = FontWeight.Normal)) { append("\u00a0${it(option)}") } }
                        },
                        style = (if (compact) MaterialTheme.typography.labelMedium else MaterialTheme.typography.bodySmall).tabular, maxLines = 1,
                        fontWeight = if (on) FontWeight.SemiBold else FontWeight.Medium, color = if (!enabled) colors.t4 else if (on) colors.t1 else colors.t2,
                    )
                    badge(option)
                }
            }
        }
    }
}

/** A button with its words in a capsule a step above the cards; [prominent] fills it with the accent. */
@Composable
internal fun CapsuleButton(onClick: () -> Unit, modifier: Modifier = Modifier, prominent: Boolean = false, enabled: Boolean = true, dimmed: Boolean = !enabled, content: @Composable RowScope.() -> Unit) {
    val colors = Data.colors
    val ink = if (prominent) colors.onAccent else colors.t1
    CompositionLocalProvider(LocalContentColor provides ink, LocalTextStyle provides MaterialTheme.typography.labelLarge.copy(color = ink)) {
        Row(
            modifier.alpha(if (dimmed) 0.5f else 1f).clip(CircleShape).background(if (prominent) colors.accent else colors.control)
                .clickable(enabled, role = Role.Button, onClick = onClick)
                .heightIn(min = BarControl).padding(horizontal = 16.dp),
            horizontalArrangement = Arrangement.spacedBy(8.dp, Alignment.CenterHorizontally), verticalAlignment = Alignment.CenterVertically, content = content,
        )
    }
}

/** The button beside or instead of the prominent one: a capsule filled like a field, without an outline. */
@Composable
internal fun QuietButton(
    onClick: () -> Unit, modifier: Modifier = Modifier, enabled: Boolean = true, contentPadding: PaddingValues = ButtonDefaults.ContentPadding,
    content: @Composable RowScope.() -> Unit,
) {
    val colors = Data.colors
    FilledTonalButton(
        onClick, modifier, enabled, contentPadding = contentPadding,
        colors = ButtonDefaults.filledTonalButtonColors(containerColor = colors.fill, contentColor = colors.t1), content = content,
    )
}

/** One choice that is on or off by itself, among others that can be on at the same time. */
@Composable
internal fun ToggleChip(selected: Boolean, onClick: () -> Unit, label: @Composable () -> Unit) {
    FilterChip(
        selected, onClick, label, shape = CircleShape, border = null,
        colors = FilterChipDefaults.filterChipColors(containerColor = Data.colors.fill, labelColor = Data.colors.t2),
    )
}

/** What a text field is filled with; the fill alone says where it is, without an outline or an underline. */
@Composable
internal fun fieldColors(): TextFieldColors {
    val fill = Data.colors.fill
    return TextFieldDefaults.colors(
        focusedContainerColor = fill, unfocusedContainerColor = fill, disabledContainerColor = fill, errorContainerColor = fill,
        focusedIndicatorColor = Color.Transparent, unfocusedIndicatorColor = Color.Transparent,
        disabledIndicatorColor = Color.Transparent, errorIndicatorColor = Color.Transparent,
    )
}

/** A text field on a card or on the page. */
@Composable
internal fun Field(
    value: String, onValueChange: (String) -> Unit, modifier: Modifier = Modifier, enabled: Boolean = true, readOnly: Boolean = false,
    textStyle: TextStyle = LocalTextStyle.current, label: @Composable (() -> Unit)? = null, placeholder: @Composable (() -> Unit)? = null,
    leadingIcon: @Composable (() -> Unit)? = null, trailingIcon: @Composable (() -> Unit)? = null, supportingText: @Composable (() -> Unit)? = null,
    isError: Boolean = false, visualTransformation: VisualTransformation = VisualTransformation.None,
    keyboardOptions: KeyboardOptions = KeyboardOptions.Default, keyboardActions: KeyboardActions = KeyboardActions.Default,
    singleLine: Boolean = false, minLines: Int = 1, maxLines: Int = if (singleLine) 1 else Int.MAX_VALUE,
) = TextField(
    value, onValueChange, modifier, enabled, readOnly, textStyle, label, placeholder, leadingIcon, trailingIcon,
    supportingText = supportingText, isError = isError, visualTransformation = visualTransformation, keyboardOptions = keyboardOptions,
    keyboardActions = keyboardActions, singleLine = singleLine, maxLines = maxLines, minLines = minLines, shape = ControlShape, colors = fieldColors(),
)
