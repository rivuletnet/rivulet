package dev.rivulet.app.ui

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.displayCutout
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBars
import androidx.compose.foundation.layout.union
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.outlined.ArrowBack
import androidx.compose.material3.Icon
import androidx.compose.material3.LocalContentColor
import androidx.compose.material3.LocalMinimumInteractiveComponentSize
import androidx.compose.material3.LocalTextStyle
import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.layout.Layout
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.dp

/** How far a bar's title and buttons stay from the sides, on every page. */
internal val BarGutter = 20.dp

/** The row a title and its buttons share, and a button on it. */
internal val BarRow = 52.dp
internal val BarControl = 44.dp

/**
 * The bar at the top of every page but the home page, whose header has the same measures: the way
 * back on a disc, the title, and the page's buttons together on one capsule, a step above the cards.
 * With [fades], rows that scroll under it fade out just below, as on the home page; a page whose
 * own controls stay under the bar leaves that out. [under] are controls of the list below that can
 * leave ([shown] goes to 0): the bar keeps their room, so the list does not move for it.
 */
@Composable
internal fun PageBar(
    title: @Composable () -> Unit, wash: Wash = Wash.Bar, back: BarBack? = null, fades: Boolean = true, actions: @Composable RowScope.() -> Unit = {},
    under: (@Composable () -> Unit)? = null, shown: () -> Float = { 1f },
) {
    if (under == null) return BarLine(title, back, Modifier.washBar(wash, fades).noticeBar(wash), actions)
    val room = remember { floatArrayOf(0f) }
    val less = { room[0] * (1 - shown()) }
    Layout(
        contents = listOf({ BarLine(title, back, Modifier, actions) }, under),
        Modifier.fillMaxWidth().washBar(wash, fades, less).noticeBar(wash, less),
    ) { (bar, controls), constraints ->
        val line = bar.first().measure(constraints.copy(minHeight = 0))
        val below = controls.map { it.measure(constraints.copy(minHeight = 0)) }
        val height = below.maxOfOrNull { it.height } ?: 0
        room[0] = height.toFloat()
        layout(line.width, line.height + height) {
            line.place(0, 0)
            val part = shown()
            // Gone before the rows below show through where they were.
            if (part > 0) below.forEach { it.placeWithLayer(0, line.height - (12.dp.toPx() * (1 - part)).toInt()) { alpha = (part * 3 - 2).coerceIn(0f, 1f) } }
        }
    }
}

@Composable
private fun BarLine(title: @Composable () -> Unit, back: BarBack?, modifier: Modifier, actions: @Composable RowScope.() -> Unit) {
    val colors = Data.colors
    Box(modifier.fillMaxWidth()) {
        CompositionLocalProvider(
            LocalContentColor provides colors.t1, LocalTextStyle provides MaterialTheme.typography.titleLarge.copy(color = colors.t1),
        ) {
            Row(
                Modifier.fillMaxWidth().clearOfSides().windowInsetsPadding(WindowInsets.statusBars.union(WindowInsets.displayCutout).only(WindowInsetsSides.Top))
                    .padding(horizontal = BarGutter, vertical = 6.dp).heightIn(min = BarRow),
                horizontalArrangement = Arrangement.spacedBy(12.dp), verticalAlignment = Alignment.CenterVertically,
            ) {
                back?.let {
                    Box(
                        Modifier.clip(CircleShape).background(colors.control).clickable(role = Role.Button, onClick = it.go).size(BarControl), contentAlignment = Alignment.Center,
                    ) { Icon(it.icon, contentDescription = it.label, Modifier.size(22.dp)) }
                }
                Box(Modifier.weight(1f).semantics { heading() }) { title() }
                Row(verticalAlignment = Alignment.CenterVertically) {
                    PutNoticesAway()
                    BarActions(actions)
                }
            }
        }
    }
}

/** The way out of a page. */
internal class BarBack(val icon: ImageVector, val label: String, val go: () -> Unit) {
    constructor(go: () -> Unit) : this(Icons.AutoMirrored.Outlined.ArrowBack, tr(S.back), go)
}

/** Buttons side by side on one capsule; nothing at all when there are none now. */
@Composable
internal fun BarActions(actions: @Composable RowScope.() -> Unit) {
    CompositionLocalProvider(
        LocalMinimumInteractiveComponentSize provides BarControl, LocalTextStyle provides MaterialTheme.typography.labelLarge,
    ) {
        Layout(contents = listOf({ Row(verticalAlignment = Alignment.CenterVertically, content = actions) }, { Box(Modifier.background(Data.colors.control, CircleShape)) })) { (row, under), constraints ->
            val buttons = row.first().measure(constraints.copy(minWidth = 0, minHeight = 0))
            if (buttons.width == 0) return@Layout layout(0, 0) {}
            val height = maxOf(buttons.height, BarControl.roundToPx())
            val plate = under.first().measure(Constraints.fixed(buttons.width, height))
            layout(buttons.width, height) {
                plate.place(0, 0)
                buttons.place(0, (height - buttons.height) / 2)
            }
        }
    }
}
