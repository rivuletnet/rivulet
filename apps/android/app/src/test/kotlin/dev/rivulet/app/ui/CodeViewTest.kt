package dev.rivulet.app.ui

import android.app.Activity
import android.graphics.Bitmap
import android.graphics.Canvas
import android.os.Looper
import android.view.View.MeasureSpec
import android.view.ViewGroup
import androidx.test.core.app.ApplicationProvider
import dev.rivulet.app.TestApplication
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(application = TestApplication::class, sdk = [36])
class CodeViewTest {
    private fun view(editable: Boolean = true) = CodeView(ApplicationProvider.getApplicationContext(), CodeLook(1, 2, 3, 4, 5, 6), editable)

    private fun CodeView.lay() {
        layoutParams = ViewGroup.LayoutParams(1080, 1500)
        measure(MeasureSpec.makeMeasureSpec(1080, MeasureSpec.EXACTLY), MeasureSpec.makeMeasureSpec(1500, MeasureSpec.EXACTLY))
        layout(0, 0, 1080, 1500)
    }

    /** A file of megabytes is there a part at a time, and what is typed goes into the whole. */
    @Test
    fun aLongTextIsEditedWithoutLayingAllOfItOut() {
        val lines = (1..130_000).map { "  \"name\": \"n$it\"," }
        val text = lines.joinToString("\n")
        val view = view()
        var told: String? = null
        view.edited = { told = it }
        view.lay()
        for (line in listOf(1, 65_000, 130_000)) {
            view.show(text, setOf(line), CodePlace(line, 3))
            assertTrue("${view.length()}", view.length() in 1_000..160_000)
            assertTrue(view.text.toString().startsWith("\"name\": \"n$line\"", view.selectionStart))
            assertTrue("whole lines", view.text.toString().startsWith("  \"name\"") && view.text.toString().endsWith("\","))
        }
        assertEquals("nothing was typed", null, told)
        view.show(text, emptySet(), CodePlace(65_000, 12))
        view.text.insert(view.selectionStart, "x")
        assertEquals(lines.toMutableList().also { it[64_999] = "  \"name\": \"xn65000\"," }.joinToString("\n"), told)
    }

    /** Scrolled to the end of its part, the next one is there and what was in sight has not moved. */
    @Test
    fun scrollingGoesOnFromOnePartToTheNext() {
        val text = (1..130_000).joinToString("\n") { "line $it" }
        val activity = Robolectric.buildActivity(Activity::class.java).setup().get()
        val view = CodeView(activity, CodeLook(1, 2, 3, 4, 5, 6), true)
        activity.setContentView(view)
        view.show(text, emptySet(), CodePlace(65_000, 1))
        fun settle() {
            shadowOf(Looper.getMainLooper()).idle()
            view.viewTreeObserver.dispatchOnPreDraw()
            view.draw(Canvas(Bitmap.createBitmap(view.width, view.height, Bitmap.Config.ARGB_8888)))
        }
        fun top() = view.layout.let { l -> l.getLineForVertical(view.scrollY).let { view.text.substring(l.getLineStart(it), l.getLineEnd(it)).trim() to view.scrollY - l.getLineTop(it) } }
        settle()
        for (down in listOf(true, true, false)) {
            val part = view.text.toString()
            view.scrollTo(0, if (down) view.layout.height - view.height - 107 else 107)
            val seen = top()
            settle()
            assertNotEquals(part, view.text.toString())
            assertEquals(seen, top())
            assertTrue(view.scrollY > view.height && view.layout.height - view.scrollY > 2 * view.height)
        }
    }

    /** Minified, all in one line. */
    @Test
    fun aLongLineIsTakenApart() {
        val text = "{" + "\"a\":1,".repeat(200_000) + "}"
        val view = view()
        var told: String? = null
        view.edited = { told = it }
        view.lay()
        view.show(text, setOf(1), CodePlace(1, 700_001))
        assertTrue(view.length() <= 160_000)
        view.text.insert(view.selectionStart, "!")
        assertEquals(text.substring(0, 700_000) + "!" + text.substring(700_000), told)
    }
}
