// The layers of the bar and the motion of its slider are adapted from the LiquidBottomTabs sample
// of AndroidLiquidGlass (https://github.com/Kyant0/AndroidLiquidGlass), Copyright 2025 Kyant,
// Apache License 2.0; see third_party/backdrop. Changed: one tab description drawn in both
// layers, tapping the slider, a stretch while it glides as well as while it is dragged,
// selection for accessibility, a side by side layout for low windows, no colour fringes (they
// tear the labels apart), a gradient for the shine, colours from the shared table.
package dev.rivulet.app.ui

import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.EaseOut
import androidx.compose.animation.core.spring
import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.horizontalDrag
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.add
import androidx.compose.foundation.layout.asPaddingValues
import androidx.compose.foundation.layout.displayCutout
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.ime
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.union
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.text.TextAutoSize
import androidx.compose.material3.Badge
import androidx.compose.material3.BadgedBox
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ScaffoldDefaults
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.BlendMode
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.input.pointer.positionChange
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.platform.LocalWindowInfo
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.util.lerp
import com.kyant.backdrop.Backdrop
import com.kyant.backdrop.backdrops.layerBackdrop
import com.kyant.backdrop.backdrops.rememberCombinedBackdrop
import com.kyant.backdrop.backdrops.rememberLayerBackdrop
import com.kyant.backdrop.drawBackdrop
import com.kyant.backdrop.effects.blur
import com.kyant.backdrop.effects.lens
import com.kyant.backdrop.effects.vibrancy
import com.kyant.backdrop.highlight.Highlight
import com.kyant.backdrop.shadow.InnerShadow
import com.kyant.backdrop.shadow.Shadow
import kotlin.math.abs
import kotlin.math.roundToInt
import kotlin.math.sign
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch

/** How much of the bottom of a screen the bar takes, above the system's own navigation. */
internal val LocalTabBarSpace = staticCompositionLocalOf<WindowInsets> { WindowInsets(0) }

private val BarHeight = 64.dp
private val LowBarHeight = 50.dp
private val BarInset = 4.dp
private val BarMaxWidth = 460.dp

/** A phone held sideways: labels go next to the icons and the bar gets lower. */
@Composable
private fun low(): Boolean = with(LocalDensity.current) { LocalWindowInfo.current.containerSize.height.toDp() } < 480.dp

@Composable
private fun barHeight(): Dp = if (low()) LowBarHeight else BarHeight

@Composable
private fun barGap(): Dp {
    val system = WindowInsets.navigationBars.asPaddingValues().calculateBottomPadding()
    return if (system == 0.dp) 12.dp else 4.dp
}

@Composable
internal fun tabBarSpace(): Dp = barHeight() + barGap() + 8.dp

/** The room of [tabBarSpace] as far as the keyboard, which goes over the bar, leaves it: what is
 * at the bottom goes down with the keyboard no further than it stays. */
@Composable
internal fun tabBarRoom(): WindowInsets {
    val keyboard = WindowInsets.ime
    val system = WindowInsets.navigationBars
    val space = tabBarSpace()
    return remember(keyboard, system, space) { TabBarRoom(keyboard, system, space) }
}

private class TabBarRoom(private val keyboard: WindowInsets, private val system: WindowInsets, private val space: Dp) : WindowInsets {
    override fun getBottom(density: Density): Int {
        val bar = with(density) { space.roundToPx() }
        return (system.getBottom(density) + bar - keyboard.getBottom(density)).coerceIn(0, bar)
    }

    override fun getTop(density: Density) = 0

    override fun getLeft(density: Density, layoutDirection: LayoutDirection) = 0

    override fun getRight(density: Density, layoutDirection: LayoutDirection) = 0
}

/** The system bars, and at the bottom the tab bar floating over the screen: what the content of
 * a screen, or a bar at its bottom, keeps clear of. */
@Composable
internal fun aboveTabBar(): WindowInsets =
    ScaffoldDefaults.contentWindowInsets.union(sideInsets()).union(WindowInsets.navigationBars.add(LocalTabBarSpace.current))

/** A phone held sideways: the camera's hole and a bar of buttons at the sides. */
@Composable
internal fun sideInsets(): WindowInsets = WindowInsets.navigationBars.union(WindowInsets.displayCutout).only(WindowInsetsSides.Horizontal)

/** What is in a page, clear of [sideInsets]; the page's colour goes to the edges. */
@Composable
internal fun Modifier.clearOfSides(): Modifier = windowInsetsPadding(sideInsets())

internal data class GlassTab(val title: String, val icon: ImageVector, val badge: Boolean = false)

/**
 * The bottom tabs on a bar of glass over [backdrop]. A slider of glass marks the selected tab; it
 * can be dragged to another one. Tapping the selected tab calls [select] with it again.
 */
@Composable
internal fun GlassTabBar(tabs: List<GlassTab>, selected: Int, backdrop: Backdrop, select: (Int) -> Unit) {
    val colors = Data.colors
    val dark = colors.dark
    val fill = glassFill(if (dark) 0.42f else 0.46f)
    val height = barHeight()
    val density = LocalDensity.current
    // The bar keeps its size: its labels grow with the text size as far as they fit.
    CompositionLocalProvider(LocalDensity provides Density(density.density, density.fontScale.coerceAtMost(1.25f))) {
        BoxWithConstraints(
            Modifier.windowInsetsPadding(sideInsets().union(WindowInsets.navigationBars.only(WindowInsetsSides.Bottom)))
                .padding(start = 16.dp, end = 16.dp, bottom = barGap()).widthIn(max = BarMaxWidth).fillMaxWidth(),
            contentAlignment = Alignment.CenterStart,
        ) {
            val tab = with(density) { (constraints.maxWidth - 2 * BarInset.toPx()) / tabs.size }
            val direction = if (LocalLayoutDirection.current == LayoutDirection.Ltr) 1 else -1
            val scope = rememberCoroutineScope()
            val slider = remember(tabs.size) { Slider(scope, selected, tabs.size) }
            val current by rememberUpdatedState(selected)
            val choose by rememberUpdatedState(select)
            LaunchedEffect(slider, selected) { slider.settle(selected) }
            // The whole bar gives a little under a drag.
            val width = constraints.maxWidth.toFloat()
            fun lean(density: Density): Float {
                val part = (slider.lean / width).coerceIn(-1f, 1f)
                return with(density) { 4.dp.toPx() } * sign(part) * EaseOut.transform(abs(part))
            }
            val inset = with(density) { BarInset.toPx() }
            val shine = Modifier.drawWithContent {
                if (slider.press > 0f) {
                    drawRect(colors.onAccent.copy(alpha = 0.08f * slider.press), blendMode = BlendMode.Plus)
                    val along = inset + (slider.value + 0.5f) * tab
                    val light = colors.onAccent.copy(alpha = 0.15f * slider.press)
                    drawRect(
                        Brush.radialGradient(
                            0f to light, 0.5f to light, 1f to light.copy(alpha = 0f),
                            center = Offset(if (direction > 0) along else size.width - along, size.height / 2), radius = size.minDimension * 1.5f,
                        ),
                        blendMode = BlendMode.Plus,
                    )
                }
                drawContent()
            }

            Row(
                Modifier.graphicsLayer { translationX = lean(this) }.floatingGlass(backdrop, fill = fill, lens = 24.dp) {
                    val grow = lerp(1f, 1f + 16.dp.toPx() / size.width, slider.press)
                    scaleX = grow
                    scaleY = grow
                }.then(shine).selectableGroup().height(height).fillMaxWidth().padding(BarInset),
            ) {
                tabs.forEachIndexed { i, t ->
                    TabFace(
                        t, colors.t1,
                        Modifier.weight(1f).selectable(i == selected, interactionSource = null, indication = null, role = Role.Tab) { select(i) },
                    )
                }
            }

            // The same tabs in the accent colour, not shown themselves: the slider shows the
            // part of them it lies over.
            val marked = rememberLayerBackdrop()
            Row(
                Modifier.clearAndSetSemantics {}.alpha(0f).layerBackdrop(marked).graphicsLayer { translationX = lean(this) }
                    .drawBackdrop(
                        backdrop, shape = { CircleShape },
                        effects = { vibrancy(); blur(8.dp.toPx()); lens(24.dp.toPx() * slider.press, 24.dp.toPx() * slider.press) },
                        highlight = { Highlight.Default.copy(alpha = slider.press) }, shadow = null, onDrawSurface = { drawRect(fill) },
                    )
                    .then(shine)
                    .height(height - BarInset * 2).fillMaxWidth().padding(horizontal = BarInset),
            ) {
                tabs.forEach { TabFace(it, colors.accentText, Modifier.weight(1f)) { lerp(1f, 1.2f, slider.press) } }
            }

            val veil = colors.t1.copy(alpha = if (dark) 0.12f else 0.07f)
            Box(
                Modifier.padding(horizontal = BarInset)
                    .graphicsLayer { translationX = direction * slider.value * tab + lean(this) }
                    .pointerInput(slider, tab, direction) {
                        awaitEachGesture {
                            val down = awaitFirstDown()
                            slider.press()
                            var moved = 0f
                            val up = horizontalDrag(down.id) { change ->
                                val dx = change.positionChange().x
                                moved += abs(dx)
                                slider.drag(direction * dx / tab, dx)
                                change.consume()
                            }
                            val target = if (up && moved > viewConfiguration.touchSlop) slider.target.roundToInt() else current
                            slider.settle(target)
                            // A tap on the selected tab lands on the slider.
                            if (up && (target != current || moved <= viewConfiguration.touchSlop)) choose(target)
                        }
                    }
                    .drawBackdrop(
                        rememberCombinedBackdrop(backdrop, marked), shape = { CircleShape },
                        effects = { lens(14.dp.toPx() * slider.press, 7.dp.toPx() * slider.press) },
                        highlight = { Highlight.Default.copy(alpha = lerp(0.3f, 1f, slider.press)) },
                        shadow = { Shadow(alpha = slider.press) },
                        innerShadow = { InnerShadow(radius = 8.dp * slider.press, alpha = slider.press) },
                        layerBlock = {
                            // Stretched along the way while it moves, as a drop is.
                            val speed = slider.speed
                            scaleX = slider.wide / (1f - (speed * 0.75f).coerceIn(-0.2f, 0.2f))
                            scaleY = slider.tall * (1f - (speed * 0.25f).coerceIn(-0.2f, 0.2f))
                        },
                        onDrawSurface = {
                            drawRect(veil, alpha = 1f - slider.press)
                            drawRect(colors.shadow.copy(alpha = 0.03f * slider.press))
                        },
                    )
                    .height(height - BarInset * 2).fillMaxWidth(1f / tabs.size),
            )
        }
    }
}

@Composable
private fun TabFace(tab: GlassTab, color: Color, modifier: Modifier, scale: () -> Float = { 1f }) {
    val icon = @Composable {
        BadgedBox(badge = { if (tab.badge) Badge() }) { Icon(tab.icon, contentDescription = null, Modifier.size(24.dp), tint = color) }
    }
    val label = @Composable {
        val style = MaterialTheme.typography.labelSmall
        val minimum = 8.5.sp / LocalDensity.current.fontScale.coerceAtLeast(1f)
        Text(
            // Leave room for the curved edge of the selection below the icon.
            tab.title, modifier = Modifier.padding(horizontal = if (low()) 0.dp else 6.dp),
            color = color, style = style, maxLines = 1,
            autoSize = TextAutoSize.StepBased(minFontSize = minimum, maxFontSize = style.fontSize, stepSize = 0.5.sp),
        )
    }
    val face = modifier.fillMaxHeight().graphicsLayer { scaleX = scale(); scaleY = scale() }
    if (low()) {
        Row(face, Arrangement.spacedBy(6.dp, Alignment.CenterHorizontally), Alignment.CenterVertically) { icon(); label() }
    } else {
        Column(face, Arrangement.spacedBy(2.dp, Alignment.CenterVertically), Alignment.CenterHorizontally) { icon(); label() }
    }
}

/** What scrolls behind the bar fades into the page toward the bottom of the screen, so that the
 * glass can be thin and what is on it still reads. */
@Composable
internal fun TabBarShade(modifier: Modifier = Modifier) {
    val system = WindowInsets.navigationBars.asPaddingValues().calculateBottomPadding()
    val page = Data.colors.page
    Box(
        modifier.fillMaxWidth().height(system + tabBarSpace() + 20.dp)
            .background(Brush.verticalGradient(0f to page.copy(alpha = 0f), 0.55f to page.copy(alpha = 0.72f), 1f to page.copy(alpha = 0.96f))),
    )
}

/** Where the slider is, in tabs, and how it is pressed, stretched and pulled. */
private class Slider(private val scope: CoroutineScope, start: Int, private val count: Int) {
    private val position = Animatable(start.toFloat(), 0.001f)
    private val pressing = Animatable(0f, 0.001f)
    private val width = Animatable(1f, 0.001f)
    private val height = Animatable(1f, 0.001f)
    private val velocity = Animatable(0f, 0.01f)
    private val pulled = Animatable(0f, 0.5f)
    private var releasing: Job? = null

    val value: Float get() = position.value
    val target: Float get() = position.targetValue
    val press: Float get() = pressing.value
    val wide: Float get() = width.value
    val tall: Float get() = height.value
    val speed: Float get() = velocity.value / 10f

    /** How far the finger went, in pixels, until the bar springs back. */
    val lean: Float get() = pulled.value

    fun press() {
        releasing?.cancel()
        scope.launch { pressing.animateTo(1f, spring(1f, 1000f)) }
        scope.launch { width.animateTo(PRESSED, spring(0.6f, 250f)) }
        scope.launch { height.animateTo(PRESSED, spring(0.7f, 250f)) }
    }

    fun drag(by: Float, dx: Float) {
        val to = (target + by).coerceIn(0f, count - 1f)
        scope.launch { pulled.snapTo(pulled.value + dx) }
        move(to, 1000f)
    }

    /** Glides to a tab, lifted while it is on its way, and lets go of it there. */
    fun settle(tab: Int) {
        val away = value != tab.toFloat()
        if (!away && pressing.targetValue == 0f) return
        if (away) press()
        move(tab.toFloat(), 600f)
        scope.launch { pulled.animateTo(0f, spring(1f, 300f)) }
        releasing?.cancel()
        releasing = scope.launch {
            withFrameNanos {}
            snapshotFlow { position.value }.first { abs(it - tab) < 0.025f * (count - 1) }
            launch { pressing.animateTo(0f, spring(1f, 1000f)) }
            launch { width.animateTo(1f, spring(0.6f, 250f)) }
            launch { height.animateTo(1f, spring(0.7f, 250f)) }
        }
    }

    private fun move(to: Float, stiffness: Float) {
        scope.launch {
            position.animateTo(to, spring(1f, stiffness)) {
                val now = this.velocity / (count - 1)
                scope.launch { this@Slider.velocity.animateTo(now, spring(0.5f, 300f)) }
            }
            this@Slider.velocity.animateTo(0f, spring(0.5f, 300f))
        }
    }

    private companion object {
        const val PRESSED = 78f / 56f
    }
}
