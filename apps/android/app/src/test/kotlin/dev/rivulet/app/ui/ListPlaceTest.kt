package dev.rivulet.app.ui

import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material3.Text
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveableStateHolder
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.test.getUnclippedBoundsInRoot
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.test.swipeDown
import androidx.compose.ui.test.swipeUp
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** A list of 40 dp rows in 400 dp that changes while it is read. */
@RunWith(RobolectricTestRunner::class)
@Config(application = android.app.Application::class, sdk = [36], qualifiers = "w411dp-h891dp-xxhdpi")
class ListPlaceTest {
    @get:Rule
    val compose = createComposeRule()

    private var rows by mutableStateOf((100 downTo 1).map { "r$it" })
    private var of by mutableStateOf("all")
    private var change = false
    private var there by mutableStateOf(true)
    private lateinit var place: ListPlace

    private fun show(reversed: Boolean = false) = compose.setContent {
        val holder = rememberSaveableStateHolder()
        if (there) holder.SaveableStateProvider("list") {
            place = rememberListPlace()
            val now = rows
            place.Keep(now, of, change)
            LazyColumn(Modifier.size(300.dp, 400.dp).testTag("list").then(place.touch), place.list, reverseLayout = reversed) {
                items(now, key = { it }) { Text(it, Modifier.fillMaxWidth().height(40.dp)) }
            }
        }
    }

    private fun top(row: String): Dp = compose.onNodeWithText(row).getUnclippedBoundsInRoot().top

    private fun read() {
        compose.onNodeWithTag("list").performTouchInput { swipeUp(durationMillis = 400) }
        compose.waitForIdle()
        assertFalse(place.follows)
    }

    private fun first() = rows[place.list.firstVisibleItemIndex + 2]

    private fun come(n: Int) {
        val newest = rows.first().drop(1).toInt()
        rows = (newest + n downTo newest + 1).map { "r$it" } + rows
    }

    private fun stays(row: String, what: () -> Unit) {
        val at = top(row)
        what()
        compose.waitForIdle()
        assertEquals(at.value, top(row).value, 0.5f)
    }

    @Test
    fun atTheStartItGlidesAlong() {
        show()
        compose.mainClock.autoAdvance = false
        come(2)
        val seen = mutableListOf<Float>()
        repeat(60) {
            compose.mainClock.advanceTimeByFrame()
            seen += top("r100").value
        }
        assertEquals(80f, seen.last(), 0.5f)
        // By steps, never back and never all at once.
        seen.zipWithNext { a, b -> assertTrue("$a $b", b - a in -0.5f..30f) }
        assertTrue(seen.distinct().size > 6)
        compose.mainClock.autoAdvance = true
        assertTrue(place.follows)
    }

    @Test
    fun nothingMovesWhatIsBeingRead() {
        show()
        read()
        val row = first()
        stays(row) { come(3) }
        // More than the list looks through for its first row.
        stays(row) { come(700) }
        stays(row) { rows = rows.dropLast(20) }
        // The row the list holds on to goes, the others stay.
        stays(row) { rows = rows - rows[place.list.firstVisibleItemIndex] }
        // Fewer above by a search, and all of them again.
        val all = rows
        val at = rows.indexOf(row)
        stays(row) { rows = rows.filterIndexed { i, _ -> i >= at - 2 || i % 9 == 0 } }
        stays(row) { rows = all }
        assertFalse(place.follows)
    }

    @Test
    fun awayAndBackItIsTheSameRow() {
        show()
        read()
        val row = first()
        stays(row) {
            there = false
            compose.waitForIdle()
            come(9)
            there = true
        }
        come(1)
        // At its top it is the same too: the row that was opened.
        compose.onNodeWithTag("list").performTouchInput { repeat(8) { swipeDown(durationMillis = 100) } }
        compose.waitForIdle()
        assertTrue(place.follows)
        val newest = rows.first()
        stays(newest) {
            there = false
            compose.waitForIdle()
            come(2)
            there = true
        }
    }

    @Test
    fun aFlingBackToTheStartFollowsAgain() {
        show(reversed = true)
        compose.onNodeWithTag("list").performTouchInput { swipeDown(durationMillis = 400) }
        compose.waitForIdle()
        assertFalse(place.follows)
        // The finger leaves before the start is reached.
        compose.onNodeWithTag("list").performTouchInput { swipeUp(startY = bottom * 0.8f, endY = bottom * 0.3f, durationMillis = 40) }
        compose.waitForIdle()
        assertTrue(place.follows)
        come(4)
        compose.waitForIdle()
        assertEquals(360f, top(rows.first()).value, 0.5f)
    }

    @Test
    fun aFingerHoldsItStill() {
        show()
        val list = compose.onNodeWithTag("list")
        list.performTouchInput { down(center) }
        stays("r98") { come(2) }
        list.performTouchInput { up() }
        compose.waitForIdle()
        assertEquals(0f, top(rows.first()).value, 0.5f)
    }

    @Test
    fun anotherListStartsAtItsTop() {
        show()
        read()
        of = "some"
        rows = rows.filterIndexed { i, _ -> i % 2 == 0 }
        compose.waitForIdle()
        assertEquals(0f, top(rows.first()).value, 0.5f)
        assertTrue(place.follows)
    }

    /** Rows that change places do so under the top, which stays. */
    @Test
    fun anotherOrderKeepsTheTop() {
        change = true
        show()
        rows = rows.drop(30) + rows.take(30)
        compose.waitForIdle()
        assertEquals(0f, top(rows.first()).value, 0.5f)
    }
}
