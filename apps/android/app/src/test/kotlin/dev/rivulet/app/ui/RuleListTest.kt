package dev.rivulet.app.ui

import android.content.Intent
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Column
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.graphics.toPixelMap
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.captureToImage
import androidx.compose.ui.test.hasScrollToNodeAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performScrollToNode
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import dev.rivulet.app.MainActivity
import dev.rivulet.app.TestApplication
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

/** The list of rules with comments in sentences, on the real activity. */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(application = TestApplication::class, sdk = [36], qualifiers = "w360dp-h1200dp-mdpi")
class RuleListTest {
    @get:Rule val compose = createEmptyComposeRule()
    private lateinit var scenario: ActivityScenario<MainActivity>

    @Before
    fun open() {
        val app = ApplicationProvider.getApplicationContext<TestApplication>()
        scenario = ActivityScenario.launch(Intent(app, MainActivity::class.java).putExtra("onboarded", true).putExtra("start", true).putExtra("page", "Rules").putExtra("rules", "explained"))
        compose.waitUntil(5_000) { compose.onAllNodesWithText("42").fetchSemanticsNodes().isNotEmpty() }
    }

    @After
    fun close() = scenario.close()

    /** A rule's whole row, by a word in it. */
    private fun row(text: String): Rect = compose.onNodeWithText(text).fetchSemanticsNode().boundsInRoot

    private fun words(text: String): Rect = compose.onNodeWithText(text, useUnmergedTree = true).fetchSemanticsNode().boundsInRoot

    private fun comment(text: String): Rect = compose.onNodeWithContentDescription(text, substring = true, useUnmergedTree = true).fetchSemanticsNode().boundsInRoot

    /** A comment is close to the rules it is about and far from the others, and is no longer than
     * two lines. */
    @Test
    fun aCommentStandsWithItsRules() {
        compose.onNodeWithText("rivulet mode direct 时全部直连").assertExists()
        val over = comment("ping 走代理")
        val icmp = row("ICMP")
        val before = row("模式 直连")
        assertTrue("$before $over $icmp", over.top - before.bottom > 2 * (icmp.top - over.bottom))
        val long = comment("只看没有域名的连接")
        assertTrue("two lines: $over $long", long.height in 1.7f * over.height..2.1f * over.height)
        val list = compose.onNode(hasScrollToNodeAction())
        list.performScrollToNode(hasText("默认"))
        val under = comment("以上两条每月看一次")
        val udp = row("UDP")
        val next = row("论文")
        assertTrue("$udp $under $next", next.top - under.bottom > 2 * (under.top - udp.bottom))
    }

    /** A rule nothing matched says so, and neither a number nor an empty bar. */
    @Test
    fun whatNeverMatchedOnlySaysSo() {
        compose.onAllNodesWithText("没命中过").assertCountEquals(3)
        compose.onAllNodesWithText("0").assertCountEquals(0)
    }

    @Test
    fun theDefaultStandsInLineWithTheRules() {
        compose.onNode(hasScrollToNodeAction()).performScrollToNode(hasText("默认"))
        assertEquals(words("论文").left, words("默认").left, 0.5f)
    }
}

@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(application = TestApplication::class, sdk = [36], qualifiers = "w360dp-h200dp-xxhdpi")
class HitBarTest {
    @get:Rule val compose = createComposeRule()

    /** It grows from the left, and the least is a short bar and no dot. */
    @Test
    fun aBarGrowsFromTheLeft() {
        val hits = listOf(0L, 1L, 500L, 1_000L)
        compose.setContent {
            RivuletTheme(dark = false) { Column(Modifier.background(Data.colors.card)) { for (n in hits) HitBar(n, 1_000, Modifier.testTag("$n")) } }
        }
        fun filled(n: Long): List<Int> {
            val none = compose.onNodeWithTag("0").captureToImage().toPixelMap()
            val p = compose.onNodeWithTag("$n").captureToImage().toPixelMap()
            return (0 until p.width).filter { p[it, p.height / 2] != none[it, p.height / 2] }
        }
        val lengths = hits.drop(1).map { n ->
            val at = filled(n)
            assertEquals("$n is one piece from the left", (0..at.last()).toList(), at)
            at.size / 3f
        }
        assertEquals("$lengths", 7f, lengths[0], 0.5f)
        assertEquals("$lengths", 7f + 25 / 2f, lengths[1], 0.5f)
        assertEquals("$lengths", 32f, lengths[2], 0.5f)
    }
}
