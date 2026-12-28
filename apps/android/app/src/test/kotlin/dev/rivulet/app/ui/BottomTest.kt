package dev.rivulet.app.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.SnackbarHostState
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.PixelMap
import androidx.compose.ui.graphics.luminance
import androidx.compose.ui.graphics.toPixelMap
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.test.captureToImage
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.unit.dp
import dev.rivulet.app.TestApplication
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.launch
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

/** What comes and goes at the bottom of the screen, frame by frame. */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(application = TestApplication::class, sdk = [36], qualifiers = "w360dp-h400dp-mdpi")
class BottomTest {
    @get:Rule val compose = createComposeRule()

    /** Each of the next frames, while the clock goes on by hand. */
    private fun frames(n: Int, look: (PixelMap) -> Unit) {
        compose.mainClock.autoAdvance = false
        repeat(n) {
            compose.mainClock.advanceTimeByFrame()
            look(compose.onNodeWithTag("page").captureToImage().toPixelMap())
        }
        compose.mainClock.autoAdvance = true
    }

    /** Its buttons go down behind the edge over the tabs and are never under these. */
    @Test
    fun theBarNeverShowsThroughTheTabs() {
        var changed by mutableStateOf(false)
        var accent = Color.Unspecified
        compose.setContent {
            RivuletTheme(dark = false) {
                accent = Data.colors.accent
                CompositionLocalProvider(LocalTabBarSpace provides WindowInsets(bottom = TABS.dp)) {
                    Box(Modifier.testTag("page").fillMaxSize().background(Color.White), contentAlignment = Alignment.BottomCenter) {
                        EditBar(EditActions(shows = changed, ready = true, save = {}, discard = { changed = false }))
                    }
                }
            }
        }
        fun rows(p: PixelMap) = (0 until p.height).filter { y -> (0 until p.width).any { p[it, y] == accent } }
        changed = true
        val seen = mutableListOf<List<Int>>()
        frames(20) { seen += rows(it) }
        assertTrue("it came: $seen", seen.first().size < seen.last().size)
        compose.onNodeWithText("不保存").performClick()
        compose.onNodeWithText("已还原").assertExists()
        changed = true
        compose.waitForIdle()
        changed = false
        frames(20) { seen += rows(it) }
        assertEquals("and went: $seen", emptyList<Int>(), seen.last())
        assertTrue("$seen", seen.flatten().all { it < HEIGHT - TABS })
    }

    /** What is told is never half there: it comes from the edge as it is, and goes the same way. */
    @Test
    fun whatIsToldIsNeverSeenThrough() {
        val state = SnackbarHostState()
        lateinit var scope: CoroutineScope
        var ground = Color.Unspecified
        compose.setContent {
            RivuletTheme(dark = false) {
                scope = rememberCoroutineScope()
                ground = MaterialTheme.colorScheme.inverseSurface
                CompositionLocalProvider(LocalSnackbar provides state) {
                    Box(Modifier.testTag("page").fillMaxSize().background(Color.White)) { Told(0, guided = true, Modifier.align(Alignment.BottomCenter)) }
                }
            }
        }
        val tops = mutableListOf<Int>()
        // Its words are at the left, its shadow is light.
        fun look(p: PixelMap) {
            val column = (0 until p.height).map { p[p.width * 3 / 4, it] }
            val dark = column.filter { it.luminance() < 0.4f }
            assertTrue("$dark", dark.all { it == ground })
            tops += column.indexOfFirst { it == ground }.let { if (it < 0) p.height else it }
        }
        scope.launch { state.showSnackbar("已保存") }
        frames(24, ::look)
        assertTrue("$tops", tops.last() < HEIGHT - 40 && tops.zipWithNext().all { (a, b) -> b <= a })
        tops.clear()
        state.currentSnackbarData!!.dismiss()
        frames(24, ::look)
        assertTrue("$tops", tops.last() == HEIGHT && tops.zipWithNext().all { (a, b) -> b >= a })
        compose.onNodeWithText("已保存").assertDoesNotExist()
    }

    private companion object {
        const val HEIGHT = 400
        const val TABS = 80
    }
}
