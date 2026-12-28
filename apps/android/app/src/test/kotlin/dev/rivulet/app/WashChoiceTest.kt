package dev.rivulet.app

import android.content.Context
import androidx.compose.foundation.layout.Column
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.assert
import androidx.compose.ui.test.assertIsNotSelected
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performSemanticsAction
import androidx.test.core.app.ApplicationProvider
import dev.rivulet.app.logic.Phrase
import dev.rivulet.app.logic.WashChoice
import dev.rivulet.app.model.AppSettings
import dev.rivulet.app.ui.Appearance
import dev.rivulet.app.ui.DarkPalette
import dev.rivulet.app.ui.LightPalette
import dev.rivulet.app.ui.Palette
import dev.rivulet.app.ui.RivuletTheme
import dev.rivulet.app.ui.WashPresets
import dev.rivulet.app.ui.WashTitles
import dev.rivulet.app.ui.painted
import dev.rivulet.control.RivuletJson
import java.io.File
import kotlin.math.abs
import kotlinx.serialization.json.boolean
import kotlinx.serialization.json.float
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** The gradient setting makes the colours every client makes (`apps/fixtures/wash`) and is kept. */
@RunWith(RobolectricTestRunner::class)
@Config(application = TestApplication::class, sdk = [36])
class WashChoiceTest {
    private val sample = RivuletJson.parseToJsonElement(File(Repo.root, "apps/fixtures/wash/wash.json").readText()).jsonObject

    /** The table's names that this app draws. */
    private val shared = mapOf<String, (Palette) -> Color>(
        "page" to { it.page }, "overviewTop" to { it.overviewTop }, "overviewMiddle" to { it.overviewMiddle }, "overviewBase" to { it.overviewBase },
        "glowDown" to { it.glowDown }, "glowUp" to { it.glowUp }, "glowDownQuiet" to { it.glowDownQuiet }, "glowUpQuiet" to { it.glowUpQuiet },
    )

    private fun color(text: String): Color {
        val rgb = Color(0xff000000.toInt() or text.substring(1, 7).toInt(16))
        return if (text.length == 7) rgb else rgb.copy(alpha = text.substring(8).removeSuffix("%").toFloat() / 100)
    }

    @get:Rule
    val compose = createComposeRule()

    /** A colour offered, any hue behind the last one, and the strength down to off. */
    @Test
    fun isChosenInTheSettings() {
        var choice by mutableStateOf(WashChoice())
        compose.setContent { RivuletTheme(choice) { Column { Appearance(choice) { choice = it } } } }
        compose.onNodeWithContentDescription("Rivulet 蓝").assertIsSelected()
        compose.onNodeWithContentDescription("色相").assertDoesNotExist()
        compose.onNodeWithContentDescription("琥珀").performClick().assertIsSelected()
        assertEquals(WashChoice(WashPresets[2]), choice)

        compose.onNodeWithContentDescription("其他颜色").assertIsNotSelected().performClick()
        assertEquals(WashChoice(WashPresets[2]), choice)
        compose.onNodeWithContentDescription("色相").performSemanticsAction(SemanticsActions.SetProgress) { it(0.4f) }
        assertEquals(0.4f, WashChoice.hueOf(choice.color), 0.01f)
        compose.onNodeWithContentDescription("其他颜色").assertIsSelected()

        val slider = compose.onNodeWithContentDescription("明显程度")
        fun says(text: String) = slider.assert(SemanticsMatcher.expectValue(SemanticsProperties.StateDescription, text))
        fun step(by: Float) = slider.performSemanticsAction(SemanticsActions.SetProgress) { it(choice.strength + by) }
        val (off, weakest, strongest) = listOf("switch.off", "strength.weakest", "strength.strongest").map(Phrase::word)
        says("50%")
        compose.onNodeWithText(weakest).assertIsNotSelected().performClick().assertIsSelected()
        assertEquals(WashChoice.WEAKEST, choice.strength)
        says(weakest)
        // A screen reader's short step leaves a fixed place either way.
        step(-0.05f)
        assertEquals(0f, choice.strength)
        says(off)
        step(0.05f)
        assertEquals(WashChoice.WEAKEST, choice.strength)
        step(0.05f)
        assertTrue(choice.strength > WashChoice.WEAKEST)
        compose.onNodeWithText(strongest).performClick().assertIsSelected()
        assertEquals(1f, choice.strength)
    }

    @Test
    fun matchesTheSharedSample() {
        val cases = sample.getValue("cases").jsonArray.map { it.jsonObject }
        assertEquals(132, cases.size)
        for (case in cases) {
            val choice = WashChoice(case.getValue("color").jsonPrimitive.content.drop(1).toInt(16), case.getValue("strength").jsonPrimitive.float)
            assertEquals(case.getValue("reach").jsonPrimitive.float, choice.reach, 1e-6f)
            val painted = (if (case.getValue("dark").jsonPrimitive.boolean) DarkPalette else LightPalette).painted(choice)
            for ((name, own) in shared) {
                val expected = color(case.getValue("colors").jsonObject.getValue(name).jsonPrimitive.content)
                val made = own(painted)
                assertEquals("$name at $choice", expected.copy(alpha = 1f).toArgb(), made.copy(alpha = 1f).toArgb())
                // The palette keeps an opacity in 8 bits, before and after it is moved.
                assertEquals("$name at $choice", expected.alpha, made.alpha, 2.2f / 255)
            }
        }
    }

    @Test
    fun offersTheSamePresets() {
        val presets = sample.getValue("presets").jsonArray.map { p -> p.jsonObject.let { it.getValue("name").jsonPrimitive.content to it.getValue("color").jsonPrimitive.content } }
        assertEquals(presets, WashTitles.zip(WashPresets.map { "#%06x".format(it) }))
        assertEquals(WashPresets.first(), WashChoice().color)
    }

    @Test
    fun aHueIsFoundAgainInItsColour() {
        for (i in 0 until 48) {
            val apart = abs(WashChoice.hueOf(WashChoice.ofHue(i / 48f)) - i / 48f)
            assertTrue("$i: $apart", minOf(apart, 1 - apart) < 0.01f)
        }
    }

    /** Nothing between off and the weakest; the strongest and what the app comes with hold. */
    @Test
    fun theSliderHasFixedPlaces() {
        val slider = sample.getValue("slider").jsonObject
        fun places(name: String) = slider.getValue(name).jsonArray.map { p ->
            p.jsonObject.let { it.getValue("position").jsonPrimitive.float to it.getValue("strength").jsonPrimitive.float }
        }.also { assertTrue(it.isNotEmpty()) }
        // The sample has four decimals.
        for ((position, strength) in places("draggedTo")) assertEquals("$position", strength, WashChoice.dragged(position), 6e-5f)
        // One kept from when the weakest was fainter shows as the weakest.
        for ((position, strength) in places("shownAt")) assertEquals("$strength", position, WashChoice.parse("#29b5a8 $strength")!!.strength, 6e-5f)
        for (strength in listOf(0f, WashChoice.WEAKEST, 0.3f, WashChoice.STANDARD_STRENGTH, 0.8f, 1f)) {
            assertEquals(strength, WashChoice.dragged(strength))
        }
    }

    /** Steps of any length go all the way both ways and stop at every fixed place. */
    @Test
    fun aScreenReaderStepsThroughEveryFixedPlace() {
        val stops = listOf(0f, WashChoice.WEAKEST, WashChoice.STANDARD_STRENGTH, 1f)
        for (length in listOf(0.01f, 0.05f, 0.1f, 0.3f)) {
            fun walk(from: Float, by: Float) = generateSequence(from) { s ->
                (s + by).coerceIn(0f, 1f).let { WashChoice.step(s, it) }
            }.take(150).toList()
            val up = walk(0f, length)
            val down = walk(1f, -length)
            assertEquals("up by $length", stops, up.filter { it in stops }.distinct())
            assertEquals("down by $length", stops.reversed(), down.filter { it in stops }.distinct())
            assertEquals(up.sorted(), up)
            assertEquals(down.sortedDescending(), down)
        }
    }

    @Test
    fun isKeptOnThisPhone() {
        val context = ApplicationProvider.getApplicationContext<Context>()
        assertEquals(WashChoice(), AppSettings(context).wash)
        AppSettings(context).wash = WashChoice(0x0a0b0c, 0f)
        assertEquals(WashChoice(0x0a0b0c, 0f), AppSettings(context).wash)
        context.getSharedPreferences("settings", Context.MODE_PRIVATE).edit().putString("wash", "#nonsense").commit()
        assertEquals(WashChoice(), AppSettings(context).wash)
        assertNull(WashChoice.parse(""))
        assertEquals(1f, WashChoice.parse("#29b5a8 7")!!.strength)
    }
}
