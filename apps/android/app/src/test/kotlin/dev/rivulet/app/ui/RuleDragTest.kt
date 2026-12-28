package dev.rivulet.app.ui

import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshots.Snapshot
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.test.TouchInjectionScope
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.unit.dp
import dev.rivulet.app.TestApplication
import dev.rivulet.app.logic.RuleLayout
import dev.rivulet.app.logic.RuleLayout.Place
import dev.rivulet.control.RuleBlock
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** A rule carried by the finger: where it is put, and that it stays where it was unless it is let
 * go somewhere else. */
@RunWith(RobolectricTestRunner::class)
@Config(application = TestApplication::class, sdk = [36], qualifiers = "w360dp-h800dp-mdpi")
class RuleDragTest {
    @get:Rule
    val compose = createComposeRule()

    /** Two rules; one alone under its title; two under theirs. */
    private var layout by mutableStateOf(RuleLayout(5, listOf(RuleBlock(first = 0), RuleBlock(above = "广告", first = 2, spaced = true), RuleBlock(above = "国内", first = 3, spaced = true)), emptyList()))
    private val moves = mutableListOf<Pair<Int, Place>>()
    private var still = 0
    private var shown = emptyList<String>()
    private lateinit var drag: RuleDrag

    private fun show() = compose.setContent {
        val list = rememberLazyListState()
        drag = rememberRuleDrag(list) { from, to -> moves += from to to }
        Rows(list)
    }

    @Composable
    private fun Rows(list: LazyListState) {
        val now = drag.showing(layout)
        SideEffect { shown = now.rows.map { it.id } }
        List(list, now)
    }

    @Composable
    private fun List(list: LazyListState, now: RuleLayout) = LazyColumn(Modifier.testTag("list"), state = list) {
        val rows = now.rows
        items(rows.size, key = { rows[it].id }) { i ->
            val rule = rows[i].line is RuleLayout.Line.Rule
            val at = layout.rows.firstOrNull { it.id == rows[i].id }?.line as? RuleLayout.Line.Rule
            val holds = if (at == null) Modifier else drag.holds(rows[i].id, at.at, layout) { still++ }
            Box(holds.combinedClickable(onLongClick = {}) {}.fillMaxWidth().height(if (rule) ROW.dp else TITLE.dp))
        }
    }

    /** Takes hold of the rule alone under its title and carries it by each of [steps]. */
    private fun carry(vararg steps: Int, end: TouchInjectionScope.() -> Unit) {
        val list = compose.onNodeWithTag("list")
        // While one is carried every frame looks where it is: the clock goes on by hand.
        compose.mainClock.autoAdvance = false
        list.performTouchInput { down(Offset(100f, 2 * ROW + TITLE + ROW / 2f)) }
        compose.mainClock.advanceTimeBy(700)
        for (by in steps) {
            list.performTouchInput { moveBy(Offset(0f, by.toFloat())) }
            compose.mainClock.advanceTimeBy(100)
        }
        list.performTouchInput(end)
        compose.mainClock.advanceTimeBy(2_000)
        assertEquals("nothing is held any more", null, drag.key)
    }

    @Test
    fun aRuleIsPutWhereItIsLetGo() {
        show()
        carry(-20, -30) { up() }
        assertEquals("the last of the rules above", listOf(2 to Place(2, true)), moves)
        assertEquals("with no menu", 0, still)
    }

    @Test
    fun aRuleTheSystemTakesFromTheFingerStaysWhereItWas() {
        show()
        carry(-20, -30, -20) { cancel() }
        assertEquals(emptyList<Any>(), moves)
    }

    @Test
    fun aRuleBroughtBackIsWhereItWasEvenIfItsTitleWasGoneMeanwhile() {
        show()
        carry(-20, -40, -60, 60, 40, 20) { up() }
        carry(20, 40, 60, -60, -40, -20) { up() }
        // As fast as a finger can.
        carry(-120, 120) { up() }
        assertEquals(emptyList<Any>(), moves)
    }

    @Test
    fun aRuleGoesPastItsOwnPlaceToTheOtherSide() {
        show()
        carry(-20, -50, 70, 25) { up() }
        assertEquals(listOf(2 to Place(2, false)), moves)
    }

    /** Held and let go where it is, it is asked what to do with it, and only then. */
    @Test
    fun aRuleHeldStillHasItsMenuOnceLetGo() {
        show()
        carry(3, -3) {
            assertEquals(0, still)
            up()
        }
        assertEquals(1, still)
        carry(3) { cancel() }
        assertEquals(1, still)
        assertEquals(emptyList<Any>(), moves)
    }

    /** Taken back or moved from the menu, it goes over the others to where it is now, and they make
     * room as it passes. */
    @Test
    fun aRuleMovedOtherwiseGoesThereByItself() {
        show()
        compose.waitForIdle()
        val rule = layout.row(2)!!
        val home = layout
        for ((to, down) in listOf(layout.moving(2, Place(4, true)) to true, home to false)) {
            compose.mainClock.autoAdvance = false
            val before = shown
            compose.runOnUiThread {
                layout = to
                Snapshot.sendApplyNotifications()
            }
            val tops = mutableListOf<Float>()
            val orders = mutableListOf(before)
            repeat(80) {
                compose.mainClock.advanceTimeByFrame()
                if (drag.key != null) {
                    assertEquals(rule, drag.key)
                    tops += drag.y
                }
                if (shown != orders.last()) orders += shown
            }
            assertEquals("it is there", null, drag.key)
            assertEquals(to.rows.map { it.id }, orders.last())
            assertTrue("$orders", orders.size > 2)
            assertTrue("$tops", tops.size > 20 && tops.zipWithNext().all { (a, b) -> if (down) b >= a - 1 else b <= a + 1 })
            assertTrue("from where it was: $tops", if (down) tops.first() < 2 * ROW + TITLE + 5 else tops.first() > 3 * ROW)
        }
        assertEquals(emptyList<Any>(), moves)
    }

    private companion object {
        const val ROW = 60
        const val TITLE = 30
    }
}
