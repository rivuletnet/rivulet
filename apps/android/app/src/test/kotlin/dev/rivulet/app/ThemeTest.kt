package dev.rivulet.app

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.LocalContentColor
import androidx.compose.material3.Scaffold
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.compositeOver
import androidx.compose.ui.graphics.luminance
import androidx.compose.ui.test.junit4.v2.createComposeRule
import dev.rivulet.app.logic.WashChoice
import dev.rivulet.app.ui.DarkPalette
import dev.rivulet.app.ui.Data
import dev.rivulet.app.ui.LightPalette
import dev.rivulet.app.ui.Palette
import dev.rivulet.app.ui.RivuletTheme
import dev.rivulet.app.ui.WashPresets
import dev.rivulet.app.ui.dark
import dev.rivulet.app.ui.painted
import java.io.File
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/**
 * The palette and the color resources are generated from the color table (`apps/colors.toml`)
 * and checked by doccheck's `colors` test; this checks how the window uses them.
 */
@RunWith(RobolectricTestRunner::class)
@Config(application = TestApplication::class, sdk = [36])
class ThemeTest {
    @get:Rule
    val compose = createComposeRule()

    /** The pages' scaffolds are transparent over the wash; text without a colour of its own was
     * black there in dark mode. */
    @Test
    fun textWithoutAColourIsReadableOnATransparentPageInTheDark() {
        var ink = Color.Unspecified
        var expected = Color.Unspecified
        compose.setContent {
            RivuletTheme(dark = true) {
                expected = Data.colors.t1
                Scaffold(containerColor = Color.Transparent) { padding ->
                    ink = LocalContentColor.current
                    Box(Modifier.padding(padding))
                }
            }
        }
        compose.waitForIdle()
        assertEquals(expected, ink)
    }

    /** Until a gradient is chosen the colours are the table's. Without one the pages are one plain
     * colour, their cards neutral and as light as the table's flat ones; the rest keeps its colour. */
    @Test
    fun withoutTheWashAPageIsOneColour() {
        for (p in listOf(LightPalette, DarkPalette)) {
            assertEquals(p, p.painted(WashChoice()))
            val plain = p.painted(WashChoice(0xe36c87, 0f))
            assertEquals(setOf(plain.page), setOf(plain.overviewTop, plain.overviewMiddle, plain.overviewBase))
            assertEquals(listOf(plain.cardFlat, plain.cardFlat, plain.pickedFlat), listOf(plain.card, plain.control, plain.picked))
            for ((flat, own) in listOf(plain.page to p.page, plain.card to p.cardFlat, plain.picked to p.pickedFlat)) {
                assertTrue(flat.red == flat.green && flat.green == flat.blue)
                assertEquals(own.luminance(), flat.luminance(), 0.002f)
            }
            assertEquals(p.accent to p.t1, plain.accent to plain.t1)
            assertEquals(p == DarkPalette, plain.dark)
        }
    }

    /** Around the wheel at every strength, text on the page's top, its cards, buttons and chosen
     * segments keeps the contrast it has as the app comes, or is easy to read anyway. */
    @Test
    fun noGradientMakesTextHardToRead() {
        fun contrast(ink: Color, ground: Color): Float {
            val (a, b) = ink.compositeOver(ground).luminance() to ground.luminance()
            return (maxOf(a, b) + 0.05f) / (minOf(a, b) + 0.05f)
        }
        fun grounds(p: Palette) = listOf(p.page, p.overviewTop, p.overviewMiddle, p.overviewBase, p.card, p.control, p.picked)
        val hues = List(24) { WashChoice.ofHue(it / 24f) } + WashPresets + listOf(0x000000, 0xffffff, 0xffee00, 0xff0000, 0x00ff00, 0x0000ff)
        for (p in listOf(LightPalette, DarkPalette)) for (color in hues) for (strength in listOf(0f, 0.25f, 0.5f, 0.75f, 1f)) {
            val painted = p.painted(WashChoice(color, strength))
            for (ink in listOf(p.t1, p.t2, p.t3, p.accentText, p.downText, p.upText, p.danger)) {
                grounds(p).zip(grounds(painted)).forEachIndexed { i, (before, now) ->
                    val was = contrast(ink, before)
                    val worst = contrast(ink, now)
                    assertTrue("$ink on ground $i of ${WashChoice(color, strength)}: $worst, $was as it comes", worst >= minOf(4.5f, was * 0.9f))
                }
            }
        }
    }

    /** The window behind Compose shows while a screen fades in; a light one flashed in dark
     * mode. Its colour in each appearance is the page's, from the generated resources. */
    @Test
    fun theWindowIsThePagesColourInBothAppearances() {
        for (dir in listOf("values", "values-night")) {
            val colors = File(Repo.root, "apps/android/app/src/main/res/$dir/colors.xml").readText()
            assertTrue(dir, colors.contains("""<color name="page">"""))
            val theme = File(Repo.root, "apps/android/app/src/main/res/$dir/themes.xml").readText()
            assertTrue(dir, theme.contains("""<item name="android:windowBackground">@color/page</item>"""))
        }
        assertTrue(File(Repo.root, "apps/android/app/src/main/res/values-night/themes.xml").readText().contains("android:Theme.Material.NoActionBar"))
    }
}
