package dev.rivulet.app.ui

import android.graphics.Insets
import android.view.WindowInsets
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.SheetState
import androidx.compose.material3.SheetValue
import androidx.compose.material3.Text
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.test.click
import androidx.compose.ui.test.getUnclippedBoundsInRoot
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.test.swipeDown
import androidx.compose.ui.test.swipeUp
import androidx.compose.ui.unit.dp
import java.io.File
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.shadows.ShadowDialog

/** A sheet with a list longer than itself, whose height changes while a flick carries it up. */
@OptIn(ExperimentalMaterial3Api::class)
@RunWith(RobolectricTestRunner::class)
@Config(application = android.app.Application::class, sdk = [36], qualifiers = "w411dp-h891dp-xxhdpi")
class SheetTest {
    @get:Rule
    val compose = createComposeRule()

    private var height by mutableStateOf(700)
    private var tapped = 0
    private var open by mutableStateOf(true)
    private lateinit var sheet: SheetState
    private lateinit var list: LazyListState

    private fun show() {
        compose.setContent {
            sheet = rememberSheet()
            list = rememberLazyListState()
            if (open) Sheet({ open = false }, sheet) {
                LazyColumn(Modifier.fillMaxWidth().height(height.dp).testTag("list"), list) {
                    items((0 until 40).toList()) { Text("r$it", Modifier.fillMaxWidth().height(56.dp).clickable { tapped++ }) }
                }
            }
        }
        compose.waitForIdle()
        assertEquals(SheetValue.PartiallyExpanded, sheet.currentValue)
    }

    private fun flickUp() {
        compose.mainClock.autoAdvance = false
        compose.onNodeWithTag("list").performTouchInput { swipeUp(startY = 900f, endY = 500f, durationMillis = 60) }
        var changed = 0
        repeat(12) {
            compose.mainClock.advanceTimeByFrame()
            if (sheet.isAnimationRunning) changed++
            height += 2
        }
        assertTrue("the height never changed on the way", changed > 0)
        compose.mainClock.advanceTimeBy(2_000)
        compose.mainClock.autoAdvance = true
        compose.waitForIdle()
        assertEquals(SheetValue.Expanded, sheet.currentValue)
    }

    @Test
    fun itsListScrollsAfterAFlick() {
        show()
        flickUp()
        assertFalse(sheet.isAnimationRunning)
        val at = list.firstVisibleItemIndex
        compose.onNodeWithTag("list").performTouchInput { swipeUp(startY = 1500f, endY = 900f, durationMillis = 400) }
        compose.waitForIdle()
        assertTrue("from $at to ${list.firstVisibleItemIndex}", list.firstVisibleItemIndex > at)
    }

    @Test
    fun itsRowsTakeATapAfterAFlick() {
        show()
        flickUp()
        compose.onNodeWithTag("list").performTouchInput { click() }
        compose.waitForIdle()
        assertEquals(1, tapped)
    }

    /** Pulled down from the top of its list it goes, first to half the screen. */
    @Test
    fun itStillCloses() {
        show()
        flickUp()
        compose.runOnIdle { list.requestScrollToItem(0) }
        repeat(2) {
            compose.onNodeWithTag("list").performTouchInput { swipeDown(startY = 200f, endY = 900f, durationMillis = 300) }
            compose.waitForIdle()
        }
        assertFalse(open)
    }

    /** It makes room for the status bar as it gets to the top, and is as high all the way. */
    @Test
    fun aListAboutAsHighAsTheScreenPullsItDown() {
        show()
        val decor = ShadowDialog.getLatestDialog().window!!.decorView
        compose.runOnUiThread {
            val bar = WindowInsets.Builder().setInsets(WindowInsets.Type.statusBars(), Insets.of(0, BAR, 0, 0)).build()
            decor.dispatchApplyWindowInsets(bar)
        }
        // With the handle a third of the bar short of the screen.
        compose.waitForIdle()
        val handle = compose.onNodeWithTag("list").getUnclippedBoundsInRoot().top.value * 3 - sheet.requireOffset()
        height = ((891 * 3 - handle - BAR / 3) / 3).toInt()
        compose.waitForIdle()
        compose.onNodeWithTag("list").performTouchInput { swipeUp(startY = 900f, endY = 100f, durationMillis = 100) }
        compose.waitForIdle()
        assertEquals(SheetValue.Expanded, sheet.currentValue)
        assertEquals(0f, sheet.requireOffset(), 0f)
        assertEquals(handle + BAR, compose.onNodeWithTag("list").getUnclippedBoundsInRoot().top.value * 3, 2f)
        compose.runOnIdle { list.requestScrollToItem(0) }
        compose.onNodeWithTag("list").performTouchInput {
            down(center)
            repeat(20) { moveBy(Offset(0f, 20f)) }
        }
        compose.waitForIdle()
        assertTrue("${sheet.requireOffset()}", sheet.requireOffset() > 200f)
    }

    @Test
    fun everySheetIsThisOne() {
        val own = File("src/main/kotlin").walkTopDown().filter { it.extension == "kt" && it.name != "Sheet.kt" }
        assertEquals(emptyList<String>(), own.filter { "ModalBottomSheet" in it.readText() }.map { it.name }.toList())
    }

    private companion object {
        const val BAR = 90
    }
}
