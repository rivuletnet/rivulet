package dev.rivulet.app.ui

import android.graphics.RuntimeShader
import android.os.Build
import androidx.annotation.RequiresApi
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.statusBars
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.BlendMode
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Paint
import androidx.compose.ui.graphics.ShaderBrush
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.compositeOver
import androidx.compose.ui.graphics.drawscope.translate
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.graphics.withSaveLayer
import androidx.compose.ui.layout.onPlaced
import androidx.compose.ui.layout.positionInWindow
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalWindowInfo
import androidx.compose.ui.unit.dp

/** The colour at the top of every page, and how far down it reaches; the Mac's three backgrounds. */
enum class Wash {
    /** The home page: down to its panels, with a breath of the chart's two colours beside it. */
    Home,
    /** Pages of cards, nodes and settings and what they open: gone sooner. */
    Page,
    /** Lists and tables: only under the title. */
    Bar,
}

/** The colour at the top, on its way and at the end, where in the window the last two are,
 * and the light from its left and its right. */
private class Fall(val top: Color, val middle: Color, val base: Color, val half: Float, val end: Float, val left: Color, val right: Color)

/**
 * A page's colour. It is placed in the window, not in what it is drawn on: a bar and the page
 * under it, both starting at the window's top, meet without a seam.
 */
@Composable
internal fun rememberWash(kind: Wash): Brush {
    val colors = Data.colors
    val window = LocalWindowInfo.current.containerSize
    val density = LocalDensity.current
    val status = WindowInsets.statusBars.getTop(density)
    val reach = LocalWashReach.current
    return remember(kind, colors, window, density, status, reach) {
        if (colors.overviewTop == colors.page) return@remember SolidColor(colors.page)
        val height = window.height.toFloat()
        val fall = when (kind) {
            Wash.Home -> Fall(colors.overviewTop, colors.overviewMiddle, colors.overviewBase, 0.38f * reach * height, (0.74f * reach).coerceAtMost(1f) * height, colors.glowDown, colors.glowUp)
            Wash.Page -> Fall(colors.overviewTop, colors.overviewMiddle, colors.overviewBase, 0.27f * reach * height, 0.58f * reach * height, colors.glowDownQuiet, colors.glowUpQuiet)
            Wash.Bar -> {
                val end = status + with(density) { 146.dp.toPx() } * reach
                val top = colors.overviewTop.copy(alpha = 0.76f).compositeOver(colors.page)
                Fall(top, top.copy(alpha = 0.5f).compositeOver(colors.page), colors.page, end / 2, end, Color.Transparent, Color.Transparent)
            }
        }
        if (Build.VERSION.SDK_INT >= 33) ShaderBrush(fall.shader(Size(window.width.toFloat(), height)))
        else Brush.verticalGradient(0f to fall.top, fall.half / fall.end to fall.middle, 1f to fall.base, endY = fall.end)
    }
}

/**
 * All of a page's colour at once and with a grain finer than the eye: these colours are so close
 * that, rounded to what a screen shows, they would stand in bands, the more so when laid over
 * each other one by one.
 */
private const val WASH = """
layout(color) uniform half4 top;
layout(color) uniform half4 middle;
layout(color) uniform half4 base;
layout(color) uniform half4 left;
layout(color) uniform half4 right;
uniform float2 stops;
uniform float4 leftAt;
uniform float4 rightAt;

half4 main(float2 p) {
    float3 c = p.y < stops.x
        ? mix(float3(top.rgb), float3(middle.rgb), p.y / stops.x)
        : mix(float3(middle.rgb), float3(base.rgb), clamp((p.y - stops.x) / (stops.y - stops.x), 0.0, 1.0));
    c = mix(c, float3(left.rgb), leftAt.w * max(0.0, 1.0 - distance(p, leftAt.xy) / leftAt.z));
    c = mix(c, float3(right.rgb), rightAt.w * max(0.0, 1.0 - distance(p, rightAt.xy) / rightAt.z));
    float grain = fract(52.9829189 * fract(dot(floor(p), float2(0.06711056, 0.00583715)))) - 0.5;
    return half4(half3(c + grain / 255.0), 1.0);
}
"""

@RequiresApi(33)
private fun Fall.shader(window: Size) = RuntimeShader(WASH).also {
    val span = maxOf(window.width, window.height)
    it.setColorUniform("top", top.toArgb())
    it.setColorUniform("middle", middle.toArgb())
    it.setColorUniform("base", base.toArgb())
    it.setColorUniform("left", left.copy(alpha = 1f).toArgb())
    it.setColorUniform("right", right.copy(alpha = 1f).toArgb())
    it.setFloatUniform("stops", half, end)
    it.setFloatUniform("leftAt", window.width * 0.05f, window.height * 0.36f, span * 0.64f, left.alpha)
    it.setFloatUniform("rightAt", window.width * 1.04f, window.height * 0.46f, span * 0.56f, right.alpha)
}

/** The page's colour behind this. */
@Composable
internal fun Modifier.wash(kind: Wash): Modifier {
    val brush = rememberWash(kind)
    return drawBehind { drawRect(brush) }
}

/** The page's colour behind a button at the window's bottom, over which what scrolls under it fades
 * out; only [there] in part while the button leaves. */
@Composable
internal fun Modifier.washBottom(kind: Wash, there: () -> Float = { 1f }): Modifier {
    val brush = rememberWash(kind)
    val colors = Data.colors
    val layer = remember { Paint() }
    var at by remember { mutableFloatStateOf(0f) }
    return onPlaced { at = it.positionInWindow().y }.drawBehind {
        val strip = Size(size.width, 12.dp.toPx())
        val alpha = there()
        translate(top = -at) {
            drawRect(brush, Offset(0f, at), size, alpha)
            val area = Rect(Offset(0f, at - strip.height), strip)
            drawContext.canvas.withSaveLayer(area, layer) {
                drawRect(brush, area.topLeft, strip, alpha)
                drawRect(Brush.verticalGradient(listOf(Color.Transparent, colors.shadow), area.top, area.bottom), area.topLeft, strip, blendMode = BlendMode.DstIn)
            }
        }
    }
}

/** The page's colour behind a bar at the window's top; with [fades], what scrolls under the bar
 * fades out just below it. The bar can end [less] above its own bottom. */
@Composable
internal fun Modifier.washBar(kind: Wash, fades: Boolean, less: () -> Float = { 0f }): Modifier {
    val brush = rememberWash(kind)
    val colors = Data.colors
    val layer = remember { Paint() }
    return drawBehind {
        val top = size.height - less()
        drawRect(brush, size = Size(size.width, top))
        if (!fades) return@drawBehind
        val strip = Size(size.width, 10.dp.toPx())
        drawContext.canvas.withSaveLayer(Rect(Offset(0f, top), strip), layer) {
            drawRect(brush, Offset(0f, top), strip)
            drawRect(Brush.verticalGradient(listOf(colors.shadow, Color.Transparent), top, top + strip.height), Offset(0f, top), strip, blendMode = BlendMode.DstIn)
        }
    }
}
