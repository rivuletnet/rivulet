package dev.rivulet.app.ui

import android.annotation.SuppressLint
import android.content.Context
import android.graphics.Canvas
import android.graphics.Paint
import android.graphics.Typeface
import android.graphics.drawable.GradientDrawable
import android.text.Editable
import android.text.InputType
import android.text.Spanned
import android.text.style.ForegroundColorSpan
import android.view.GestureDetector
import android.view.Gravity
import android.view.MotionEvent
import android.view.inputmethod.EditorInfo
import android.widget.EditText
import android.widget.OverScroller
import androidx.compose.runtime.Composable
import androidx.compose.runtime.key
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.viewinterop.AndroidView
import androidx.core.view.doOnPreDraw
import dev.rivulet.app.logic.ConfigText

/** A place in a text to show, both from 1; a new one each time it is asked for. */
class CodePlace(val line: Int, val column: Int)

/**
 * A configuration's text with its lines numbered, those of [wrong] marked. The system's own text
 * field: it lays out again only what changed, where Compose's lays out the whole text at each key.
 */
@Composable
fun CodeText(text: String, editable: Boolean, wrong: Set<Int>, place: CodePlace?, modifier: Modifier = Modifier, edit: (String) -> Unit) {
    val colors = Data.colors
    val look = CodeLook(
        text = colors.t1.toArgb(), quiet = colors.t4.toArgb(), accent = colors.accent.toArgb(),
        chosen = colors.accent.copy(alpha = 0.28f).toArgb(), number = colors.danger.toArgb(), line = colors.danger.copy(alpha = 0.12f).toArgb(),
    )
    key(editable, look) {
        AndroidView({ CodeView(it, look, editable) }, modifier) { view ->
            view.edited = edit
            view.show(text, wrong, place)
        }
    }
}

internal data class CodeLook(val text: Int, val quiet: Int, val accent: Int, val chosen: Int, val number: Int, val line: Int)

@SuppressLint("ViewConstructor", "AppCompatCustomView")
internal class CodeView(context: Context, private val look: CodeLook, editable: Boolean) : EditText(context) {
    var edited: (String) -> Unit = {}

    /** The text as last given or told, the same string as long as it is the same text. */
    private var shown: String? = null

    /** Laying out a text of megabytes takes seconds and all the memory there is: the field has a part
     * of it, and this is what comes before and after, with how many lines come before. */
    private var head = ""
    private var tail = ""
    private var before = 0
    private var taking = false

    /** Where the field is to be scrolled to once its new part is laid out, until it is drawn there. */
    private var arrive: (() -> Int)? = null
    private var flung = 0
    private var wrong: Set<Int> = emptySet()
    private var place: CodePlace? = null

    /** Where each line begins. */
    private var lines = IntArray(1)
    private val dp = resources.displayMetrics.density
    private val numbers = Paint(Paint.ANTI_ALIAS_FLAG).apply { textAlign = Paint.Align.RIGHT; typeface = Typeface.MONOSPACE }
    private val mark = Paint()
    private val scroller = OverScroller(context)
    private val flings = GestureDetector(context, object : GestureDetector.SimpleOnGestureListener() {
        override fun onFling(e1: MotionEvent?, e2: MotionEvent, velocityX: Float, velocityY: Float): Boolean {
            flung = 0
            scroller.fling(0, scrollY, 0, -velocityY.toInt(), 0, 0, Int.MIN_VALUE, Int.MAX_VALUE)
            postInvalidateOnAnimation()
            return false
        }
    })

    init {
        // The text can be longer than what the system keeps of a page.
        isSaveEnabled = false
        importantForAutofill = IMPORTANT_FOR_AUTOFILL_NO
        background = null
        gravity = Gravity.TOP or Gravity.START
        if (editable) {
            inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_FLAG_MULTI_LINE or InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS
            imeOptions = EditorInfo.IME_FLAG_NO_EXTRACT_UI or EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING
        } else {
            keyListener = null
            setTextIsSelectable(true)
        }
        typeface = Typeface.MONOSPACE
        textSize = 13f
        setLineSpacing(3 * dp, 1f)
        setTextColor(look.text)
        highlightColor = look.chosen
        textCursorDrawable = GradientDrawable().apply { setColor(look.accent); setSize((2 * dp).toInt(), 0) }
        listOf(textSelectHandle, textSelectHandleLeft, textSelectHandleRight).forEach { it?.mutate()?.setTint(look.accent) }
        numbers.textSize = textSize * 0.85f
        numbers.color = look.quiet
        mark.color = look.line
        pad()
    }

    fun show(text: String, wrong: Set<Int>, place: CodePlace?) {
        if (text != shown) {
            val at = minOf(head.length + (layout?.let { it.getLineStart(it.getLineForVertical(scrollY)) } ?: 0), text.length)
            shown = text
            take(at)
        }
        if (wrong != this.wrong) {
            this.wrong = wrong
            invalidate()
        }
        if (place != null && place !== this.place) {
            this.place = place
            // Not before it is on the page.
            doOnPreDraw { requestFocus() }
            val at = ConfigText.offset(text, place.line, place.column)
            take(at)
            setSelection(at - head.length)
            // With what is before it in sight.
            go { layout.getLineTop(layout.getLineForOffset(at - head.length)) - height / 3 }
        }
    }

    /** Puts the part around [at] into the field, unless it has all of the text. */
    private fun take(at: Int) {
        val text = shown.orEmpty()
        val whole = text.length <= PART
        var from = if (whole) 0 else (at - PART / 2).coerceIn(0, text.length - PART)
        var to = if (whole) text.length else from + PART
        // From one line's beginning to another's end, where they are not longer than that.
        if (from > 0) text.indexOf('\n', from).let { if (it in from..from + PART / 8) from = it + 1 }
        if (to < text.length) text.lastIndexOf('\n', to).let { if (it > to - PART / 8) to = it }
        head = text.substring(0, from)
        tail = text.substring(to)
        before = head.count { it == '\n' }
        taking = true
        setText(text.substring(from, to))
        taking = false
    }

    /** Near the end of its part the field takes the next one, what is in sight staying where it is. */
    private fun follow() {
        val layout = layout ?: return
        if (arrive != null || (head.isEmpty() || scrollY > height) && (tail.isEmpty() || reach() - scrollY > height)) return
        val row = layout.getLineForVertical(scrollY)
        val at = head.length + layout.getLineStart(row)
        val rest = scrollY - layout.getLineTop(row)
        val from = scrollY
        val (start, end) = head.length + selectionStart to head.length + selectionEnd
        take(at)
        // The cursor goes along when it would be left behind.
        val part = 0..length()
        if (start - head.length in part && end - head.length in part) setSelection(start - head.length, end - head.length) else setSelection(at - head.length)
        val was = flung
        go { (getLayout().let { it.getLineTop(it.getLineForOffset(at - head.length)) } + rest).also { flung = was + it - from } }
    }

    private fun go(to: () -> Int) {
        arrive = to
        doOnPreDraw { onPreDraw() }
        invalidate()
    }

    /** The system's field scrolls to the cursor here, wherever that is. */
    override fun onPreDraw(): Boolean {
        val draws = super.onPreDraw()
        if (layout != null && height > 0) arrive?.let { scrollTo(0, it().coerceIn(0, reach())) }
        return draws
    }

    override fun onScrollChanged(horiz: Int, vert: Int, oldHoriz: Int, oldVert: Int) {
        super.onScrollChanged(horiz, vert, oldHoriz, oldVert)
        @Suppress("SENSELESS_COMPARISON")
        if (numbers != null && (head.isNotEmpty() || tail.isNotEmpty())) post(::follow)
    }

    /** How far down it scrolls. */
    private fun reach(): Int = ((layout?.height ?: 0) + totalPaddingTop + totalPaddingBottom - height).coerceAtLeast(0)

    /** Room for the numbers. */
    private fun pad() {
        val digits = maxOf(2, (before + lines.size + tail.length / 16).toString().length)
        val left = (numbers.measureText("0") * digits + 20 * dp).toInt()
        if (left != paddingLeft) setPadding(left, (6 * dp).toInt(), (12 * dp).toInt(), (6 * dp).toInt())
    }

    override fun onTextChanged(text: CharSequence, start: Int, lengthBefore: Int, lengthAfter: Int) {
        super.onTextChanged(text, start, lengthBefore, lengthAfter)
        // The first is from the constructor above.
        @Suppress("SENSELESS_COMPARISON")
        if (numbers == null) return
        val now = text.toString()
        lines = starts(now)
        pad()
        quiet(start, start + lengthAfter)
        if (taking) return
        val whole = if (head.isEmpty() && tail.isEmpty()) now else head + now + tail
        if (whole == shown) return
        shown = whole
        edited(whole)
        // Much was pasted.
        if (now.length > 2 * PART) post {
            val at = head.length + selectionEnd
            take(at)
            setSelection(at - head.length)
        }
    }

    private fun starts(text: String): IntArray {
        var found = IntArray(64)
        var n = 1
        var at = text.indexOf('\n')
        while (at >= 0) {
            if (n == found.size) found = found.copyOf(n * 2)
            found[n++] = at + 1
            at = text.indexOf('\n', at + 1)
        }
        return found.copyOf(n)
    }

    /** The line, from 0, that [offset] is in. */
    private fun lineAt(offset: Int): Int = lines.binarySearch(offset).let { if (it >= 0) it else -it - 2 }

    /** Comments step back, in the lines from [start] to [end]. */
    private fun quiet(start: Int, end: Int) {
        val text: Editable = editableText ?: return
        for (i in lineAt(start)..lineAt(end)) {
            val from = lines[i]
            val to = if (i + 1 < lines.size) lines[i + 1] - 1 else text.length
            text.getSpans(from, to, Comment::class.java).forEach(text::removeSpan)
            var at = from
            while (at < to && (text[at] == ' ' || text[at] == '\t')) at++
            if (at + 1 < to && text[at] == '/' && text[at + 1] == '/') text.setSpan(Comment(look.quiet), from, to, Spanned.SPAN_EXCLUSIVE_EXCLUSIVE)
        }
    }

    private class Comment(color: Int) : ForegroundColorSpan(color)

    override fun onDraw(canvas: Canvas) {
        val layout = layout
        if (layout != null) {
            if (height > 0) arrive = null
            val right = paddingLeft - 10 * dp
            canvas.save()
            // As the text is.
            canvas.clipRect(0, scrollY + totalPaddingTop, width, scrollY + height - totalPaddingBottom)
            val last = layout.getLineForVertical(scrollY + height)
            for (row in layout.getLineForVertical(scrollY - totalPaddingTop)..last) {
                val offset = layout.getLineStart(row)
                val line = lineAt(offset)
                val number = before + line + 1
                val bad = number in wrong
                if (bad) canvas.drawRect(0f, (totalPaddingTop + layout.getLineTop(row)).toFloat(), width.toFloat(), (totalPaddingTop + layout.getLineBottom(row)).toFloat(), mark)
                if (offset != lines[line] || offset == 0 && !head.endsWith('\n') && head.isNotEmpty()) continue
                numbers.color = if (bad) look.number else look.quiet
                canvas.drawText("$number", right, (totalPaddingTop + layout.getLineBaseline(row)).toFloat(), numbers)
            }
            canvas.restore()
        }
        super.onDraw(canvas)
    }

    // The system's field follows the finger but stops with it.
    @SuppressLint("ClickableViewAccessibility")
    override fun onTouchEvent(event: MotionEvent): Boolean {
        if (event.actionMasked == MotionEvent.ACTION_DOWN) scroller.forceFinished(true)
        flings.onTouchEvent(event)
        return super.onTouchEvent(event)
    }

    override fun computeScroll() {
        super.computeScroll()
        if (!scroller.computeScrollOffset()) return
        scrollTo(0, (scroller.currY + flung).coerceIn(0, reach()))
        postInvalidateOnAnimation()
    }

    /** The keyboard came up: what is typed at stays in sight. */
    override fun onSizeChanged(w: Int, h: Int, oldw: Int, oldh: Int) {
        super.onSizeChanged(w, h, oldw, oldh)
        if (h < oldh && isFocused) post { bringPointIntoView(selectionEnd) }
    }

    private companion object {
        /** Characters the field has at most. */
        const val PART = 160_000
    }
}
