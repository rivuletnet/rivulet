package dev.rivulet.app.ui

import android.app.UiModeManager
import android.os.Build
import androidx.compose.foundation.LocalIndication
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.ripple.RippleAlpha
import androidx.compose.material3.ColorScheme
import androidx.compose.material3.LocalContentColor
import androidx.compose.material3.LocalRippleConfiguration
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.RippleConfiguration
import androidx.compose.material3.Shapes
import androidx.compose.material3.Typography
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.compositeOver
import androidx.compose.ui.graphics.luminance
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import dev.rivulet.app.logic.WashChoice

// The palettes themselves are generated from the color table (`Colors.gen.kt`,
// apps/colors.toml). Surfaces and text levels build the Material colour scheme
// ([schemeOf]); the data colours (download, upload, the states) are read directly through
// [Data.colors].

/** Whether these are the dark appearance's colours. */
internal val Palette.dark: Boolean get() = page.luminance() < t1.luminance()

/**
 * The one place that says what a page is painted with: the colours of the wash at its top
 * ([Wash]) and, of the same hue, the cards, buttons and segments on it, all moved to the [wash]
 * chosen. At strength 0 a page is one plain colour under neutral cards. With [glows] off, the
 * wash has no light beside it.
 */
internal fun Palette.painted(wash: WashChoice, glows: Boolean = true): Palette {
    val dark = dark
    return moved { color, over ->
        val rgb = color.toArgb() and 0xffffff
        if (color.alpha == 1f) opaque(wash.color(rgb, over.toArgb() and 0xffffff, dark))
        else wash.glow(rgb, color.alpha).let { (moved, alpha) -> opaque(moved).copy(alpha = if (glows) alpha else 0f) }
    }
}

/**
 * The Material roles in the palette's terms: the page behind, raised cards, bars and dialogs,
 * text at the Apple levels (secondary text is `t3`), the accent for controls, and tinted
 * accent for what is selected or matched.
 */
fun schemeOf(p: Palette, dark: Boolean): ColorScheme {
    val tint = p.accent.copy(alpha = if (dark) 0.22f else 0.12f).compositeOver(p.card)
    val dangerTint = p.danger.copy(alpha = if (dark) 0.22f else 0.12f).compositeOver(p.card)
    val field = p.fill.compositeOver(p.card)
    val base = if (dark) darkColorScheme() else lightColorScheme()
    return base.copy(
        primary = p.accent, onPrimary = p.onAccent, primaryContainer = tint, onPrimaryContainer = p.accentText,
        inversePrimary = if (dark) LightPalette.accent else DarkPalette.accent,
        secondary = p.t3, onSecondary = p.onAccent, secondaryContainer = tint, onSecondaryContainer = p.accentText,
        tertiary = p.up, onTertiary = p.onAccent, tertiaryContainer = tint, onTertiaryContainer = p.accentText,
        background = p.page, onBackground = p.t1,
        surface = p.page, onSurface = p.t1, surfaceVariant = field, onSurfaceVariant = p.t3,
        // Elevation does not tint: tinting toward the page leaves a surface as it is.
        surfaceTint = p.page,
        inverseSurface = p.t1, inverseOnSurface = p.page,
        error = p.danger, onError = p.onAccent, errorContainer = dangerTint, onErrorContainer = p.danger,
        // Borders of fields and segmented buttons: a step above the hairline, softer than text.
        outline = p.t4.copy(alpha = 0.45f).compositeOver(p.card), outlineVariant = p.line, scrim = p.shadow,
        surfaceBright = p.card, surfaceDim = p.page,
        surfaceContainerLowest = p.card, surfaceContainerLow = p.card, surfaceContainer = p.card,
        surfaceContainerHigh = p.card, surfaceContainerHighest = field,
    )
}

/**
 * Apple's text styles at their default sizes, on Material's names: titles 28, 22 and 20,
 * headline 17 semibold, body 17, callout 16, subheadline 15, footnote 13, caption 12 and 11.
 */
val RivuletTypography: Typography = run {
    fun style(size: Int, line: Int, weight: FontWeight = FontWeight.Normal) =
        TextStyle(fontSize = size.sp, lineHeight = line.sp, fontWeight = weight, letterSpacing = 0.sp)
    Typography(
        displayLarge = style(34, 41, FontWeight.Bold),
        displayMedium = style(34, 41, FontWeight.Bold),
        displaySmall = style(28, 34, FontWeight.Bold),
        headlineLarge = style(28, 34, FontWeight.Bold),
        headlineMedium = style(28, 34, FontWeight.SemiBold),
        headlineSmall = style(22, 28, FontWeight.SemiBold),
        titleLarge = style(20, 25, FontWeight.SemiBold),
        titleMedium = style(17, 22, FontWeight.SemiBold),
        titleSmall = style(15, 20, FontWeight.SemiBold),
        bodyLarge = style(17, 22),
        bodyMedium = style(15, 20),
        bodySmall = style(13, 18),
        labelLarge = style(15, 20, FontWeight.Medium),
        labelMedium = style(12, 16, FontWeight.Medium),
        labelSmall = style(11, 13, FontWeight.Medium),
    )
}

/** Every card rounds as the iPhone's grouped lists do; what lies on a card or opens over it, a
 * field, a menu, a line that can be tapped, by [ControlShape]; a button is a capsule. */
val CardShape = RoundedCornerShape(26.dp)
val ControlShape = RoundedCornerShape(12.dp)

private val RivuletShapes = Shapes(extraSmall = ControlShape, small = ControlShape, medium = CardShape, large = CardShape, extraLarge = CardShape)

val LocalPalette = staticCompositionLocalOf { LightPalette }

/** The colour `0xrrggbb`. */
internal fun opaque(rgb: Int) = Color(rgb or (0xff shl 24))

/** How far down the wash reaches, as a multiple of its own positions ([WashChoice.reach]). */
internal val LocalWashReach = staticCompositionLocalOf { 1f }

/** Material 3 on the shared palette, following the system's light or dark appearance, over the
 * gradient chosen. */
@Composable
fun RivuletTheme(wash: WashChoice = WashChoice(), dark: Boolean = isSystemInDarkTheme(), content: @Composable () -> Unit) {
    // The system's request for contrast comes before the choice.
    val contrast = moreContrast()
    val drawn = if (contrast) wash.copy(strength = minOf(wash.strength, WashChoice.STANDARD_STRENGTH)) else wash
    val palette = remember(drawn, dark, contrast) { (if (dark) DarkPalette else LightPalette).painted(drawn, glows = !contrast) }
    CompositionLocalProvider(LocalPalette provides palette, LocalWashReach provides drawn.reach) {
        MaterialTheme(colorScheme = schemeOf(palette, dark), typography = RivuletTypography, shapes = RivuletShapes) {
            // The library's own buttons keep their ripple, as light as [PressShade].
            val light = RippleConfiguration(palette.t1, RippleAlpha(draggedAlpha = 0.1f, focusedAlpha = 0.09f, hoveredAlpha = 0.03f, pressedAlpha = 0.075f))
            // What names no colour is drawn in this one, also on the pages' transparent scaffolds;
            // Material's own default is black.
            CompositionLocalProvider(LocalContentColor provides palette.t1, LocalIndication provides PressShade, LocalRippleConfiguration provides light, content = content)
        }
    }
}

object Data {
    val colors: Palette
        @Composable get() = LocalPalette.current
}

/** Whether the system asks for more contrast; Android 14 and later say so. */
@Composable
private fun moreContrast(): Boolean {
    if (Build.VERSION.SDK_INT < 34) return false
    val context = LocalContext.current
    val system = remember(context) { context.getSystemService(UiModeManager::class.java) }
    var contrast by remember(system) { mutableFloatStateOf(system.contrast) }
    DisposableEffect(system) {
        val listener = UiModeManager.ContrastChangeListener { contrast = it }
        system.addContrastChangeListener(context.mainExecutor, listener)
        onDispose { system.removeContrastChangeListener(listener) }
    }
    return contrast > 0
}
