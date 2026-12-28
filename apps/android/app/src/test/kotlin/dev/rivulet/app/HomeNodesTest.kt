package dev.rivulet.app

import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.text.TextLayoutResult
import dev.rivulet.app.logic.HomeReadings
import dev.rivulet.app.logic.Insight
import dev.rivulet.app.logic.LinkKey
import dev.rivulet.app.logic.LinkPoint
import dev.rivulet.app.ui.HomeTarget
import dev.rivulet.app.ui.NodesPanel
import dev.rivulet.app.ui.RivuletTheme
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

/** The nodes on the home page, with the widths of real letters. */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(application = TestApplication::class, sdk = [36], qualifiers = "w360dp-h800dp-xxhdpi")
class HomeNodesTest {
    @get:Rule
    val compose = createComposeRule()

    /** On one line, cut at its end; what reads the page aloud has all of them. */
    @Test
    fun manyGroupsStayOnOneLine() {
        val way = List(12) { "很长的组名 $it" }.joinToString("、") + " · TCP"
        val node = LinkPoint(LinkKey.exit("香港 01"), "香港 01")
        val entries = listOf(HomeReadings.Entry(node, way, Insight.Measure(44.0)), HomeReadings.Entry(LinkPoint(LinkKey.exit("东京 02"), "东京 02"), "影音 · UDP", null))
        val opened = mutableListOf<HomeTarget>()
        compose.setContent {
            RivuletTheme(dark = false) { NodesPanel(HomeReadings(entries, direct = false, global = false, services = emptyList(), serviceCount = 0, limit = 400.0)) { opened += it } }
        }
        val laid = mutableListOf<TextLayoutResult>()
        compose.onNodeWithText(way, useUnmergedTree = true).fetchSemanticsNode().config[SemanticsActions.GetTextLayoutResult].action!!(laid)
        val line = laid.single()
        assertEquals(1, line.lineCount)
        assertEquals("cut at its end", true to true, line.isLineEllipsized(0) to (line.getLineEnd(0, visibleEnd = true) in 1 until way.length))
        // No figure beside the title: it was taken for how many there are.
        val title = compose.onNode(hasText("往返延迟")).fetchSemanticsNode().config[SemanticsProperties.Text].map { it.text }
        assertEquals(listOf("节点", "往返延迟"), title)
        compose.onNodeWithText("香港 01").performClick()
        assertEquals(listOf<HomeTarget>(HomeTarget.Object(node)), opened)
    }
}
