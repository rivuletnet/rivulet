package dev.rivulet.app.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.toPixelMap
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.test.captureToImage
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.unit.dp
import dev.rivulet.app.TestApplication
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(application = TestApplication::class, sdk = [36], qualifiers = "w360dp-h600dp-mdpi")
class CardGroundTest {
    @get:Rule val compose = createComposeRule()

    /** Rows change places, and one goes to the card above: at every moment there are two whole cards,
     * and between them only the page. */
    @Test
    fun noCardComesApartWhileItsRowsMove() {
        val page = Color(0xff3060a0)
        var rows by mutableStateOf(listOf("a", GAP, "b", "c", "d"))
        var card = Color.Unspecified
        compose.setContent {
            RivuletTheme(dark = false) {
                card = Data.colors.card
                Box(Modifier.testTag("page").fillMaxSize().background(page)) {
                    LazyColumn(Modifier.fillMaxSize().cardGround(0.dp)) {
                        item("top") { Box(Modifier.gap(Gap.Above).fillMaxWidth().height(20.dp)) }
                        items(rows, key = { it }) { row ->
                            if (row == GAP) Box(Modifier.animateItem(fadeInSpec = null, fadeOutSpec = null).gap(Gap.Between).fillMaxWidth().height(30.dp))
                            else Box(Modifier.animateItem().fillMaxWidth().height(60.dp))
                        }
                        item("end") { Box(Modifier.gap(Gap.Below).fillMaxWidth().height(60.dp)) }
                    }
                }
            }
        }
        /** The page's stretches down the middle and down the edge, where the ends are round. */
        fun gaps(): Pair<List<Int>, List<Int>> {
            val p = compose.onNodeWithTag("page").captureToImage().toPixelMap()
            fun at(x: Int): List<Int> {
                val lengths = mutableListOf<Int>()
                for (y in 0 until p.height) {
                    val open = p[x, y] == page
                    if (open && (y == 0 || p[x, y - 1] != page)) lengths += 0
                    if (open) lengths[lengths.lastIndex]++ else if (x == p.width / 2) assertEquals("$y", card, p[x, y])
                }
                return lengths
            }
            return at(p.width / 2) to at(1)
        }
        val (middle, edge) = gaps()
        assertEquals(listOf(20, 30, 600 - 20 - 30 - 5 * 60), middle)
        assertTrue("$edge", edge.size == 3 && edge[1] in 60..30 + 2 * 26)
        compose.mainClock.autoAdvance = false
        for (next in listOf(listOf("a", "d", GAP, "b", "c"), listOf("a", GAP, "b", "c", "d"))) {
            rows = next
            repeat(40) {
                compose.mainClock.advanceTimeByFrame()
                val (m, e) = gaps()
                assertEquals("frame $it", middle, m)
                assertEquals("frame $it", edge, e)
            }
        }
    }

    private companion object {
        const val GAP = "gap"
    }
}
