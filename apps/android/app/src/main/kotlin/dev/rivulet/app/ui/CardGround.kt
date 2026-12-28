package dev.rivulet.app.ui

import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.draw.drawWithCache
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.RoundRect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.BlendMode
import androidx.compose.ui.graphics.CompositingStrategy
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.PathOperation
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp

/** How round the cards of a list are. */
internal val CardRound = 26.dp

/** What of a list is no card. */
internal enum class Gap { Above, Between, Below }

/**
 * The cards of a list whose rows change places: one ground behind all of them, [margin] from the
 * sides, and nothing where a [gap] says so. The rows go over it, so that no card comes apart while
 * they make room for each other.
 */
@Composable
internal fun Modifier.cardGround(margin: Dp, there: Boolean = true): Modifier {
    val color = Data.colors.card
    return graphicsLayer { compositingStrategy = CompositingStrategy.Offscreen }.drawBehind {
        if (there) drawRect(color, Offset(margin.toPx(), 0f), Size(size.width - 2 * margin.toPx(), size.height))
    }
}

/** No card here, up to the round ends of those next to it; [Gap.Above] and [Gap.Below] have a card
 * only on their other side. It has to be drawn as it is: an item that fades has a layer of its own. */
@Composable
internal fun Modifier.gap(which: Gap): Modifier {
    val ink = Data.colors.shadow
    return drawWithCache {
        val round = CornerRadius(CardRound.toPx())
        val far = 10_000f
        val top = if (which == Gap.Above) -far else -round.y
        val bottom = if (which == Gap.Below) size.height + far else size.height + round.y
        val none = Path().apply { addRect(Rect(0f, top, size.width, bottom)) }
        fun keep(card: RoundRect) = none.op(none, Path().apply { addRoundRect(card) }, PathOperation.Difference)
        if (which != Gap.Above) keep(RoundRect(Rect(0f, -far, size.width, if (which == Gap.Below) size.height else 0f), bottomLeft = round, bottomRight = round))
        if (which != Gap.Below) keep(RoundRect(Rect(0f, size.height, size.width, size.height + far), topLeft = round, topRight = round))
        onDrawBehind { drawPath(none, ink, blendMode = BlendMode.Clear) }
    }
}
