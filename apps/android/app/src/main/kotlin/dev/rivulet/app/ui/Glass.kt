package dev.rivulet.app.ui

import androidx.compose.foundation.shape.CircleShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.GraphicsLayerScope
import androidx.compose.ui.graphics.Shape
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import com.kyant.backdrop.Backdrop
import com.kyant.backdrop.drawBackdrop
import com.kyant.backdrop.effects.blur
import com.kyant.backdrop.effects.lens
import com.kyant.backdrop.effects.vibrancy
import com.kyant.backdrop.highlight.Highlight
import com.kyant.backdrop.isRuntimeShaderSupported
import com.kyant.backdrop.shadow.Shadow

/** Whether the phone draws refraction (Android 13 and later). Before that the glass is a blur
 * behind a denser fill, so that text on it stays readable. */
private val refracts = isRuntimeShaderSupported()

/** The fill over what shows through: enough for text on any content. */
@Composable
internal fun glassFill(refracting: Float = if (Data.colors.dark) 0.58f else 0.62f): Color {
    val dark = Data.colors.dark
    val alpha = if (refracts) refracting else 0.82f
    return (if (dark) Data.colors.raised2 else Data.colors.card).copy(alpha = alpha)
}

/**
 * A control of glass floating over [backdrop], the content under it: blurred and, at the edge,
 * refracted, with a highlight along the rim.
 */
@Composable
internal fun Modifier.floatingGlass(
    backdrop: Backdrop, shape: Shape = CircleShape, fill: Color = glassFill(), lens: Dp = 20.dp, layer: (GraphicsLayerScope.() -> Unit)? = null,
): Modifier {
    val rim = if (Data.colors.dark) 0.55f else 1f
    return drawBackdrop(
        backdrop = backdrop,
        shape = { shape },
        effects = {
            vibrancy()
            blur(8.dp.toPx())
            lens(lens.toPx(), 24.dp.toPx())
        },
        highlight = { Highlight.Default.copy(alpha = rim) },
        shadow = { Shadow(radius = 18.dp) },
        layerBlock = layer,
        onDrawSurface = { drawRect(fill) },
    )
}
