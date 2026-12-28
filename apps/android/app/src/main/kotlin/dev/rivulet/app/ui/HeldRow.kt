package dev.rivulet.app.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.detectDragGestures
import androidx.compose.foundation.gestures.scrollBy
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.unit.dp
import androidx.compose.ui.zIndex
import dev.rivulet.app.logic.moved
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch

/** A row of a list moved by its handle: it follows the finger and the others make room; the
 * list itself changes once it is let go. The rows are the first items of [list]. */
class HeldRow internal constructor(private val list: LazyListState, private val scope: CoroutineScope, private val move: () -> (Int, Int) -> Unit) {
    private var from by mutableIntStateOf(-1)
    private var to by mutableIntStateOf(-1)
    private var count = 0

    /** How far it is from its place. */
    private var offset by mutableFloatStateOf(0f)
    private var scrolling: Job? = null

    /** [rows] with the one held where it would go. */
    fun <T> arrange(rows: List<T>): List<T> {
        count = rows.size
        return if (from in rows.indices && to in rows.indices) rows.moved(from, to) else rows
    }

    /** For the place of the row at [index] as arranged: that of the one held is above the others. */
    fun slot(index: Int): Modifier = if (holds(index)) Modifier.zIndex(1f) else Modifier

    /** For what stands there; the one held goes with the finger, on [color]. */
    fun row(index: Int, color: Color): Modifier =
        if (holds(index)) Modifier.graphicsLayer { translationY = offset }.shadow(6.dp, ControlShape, clip = true).background(color) else Modifier

    private fun holds(index: Int) = from >= 0 && index == to

    /** What takes hold of the row [key], which is at [index] of the list. */
    @Composable
    fun handle(key: String, index: () -> Int): Modifier {
        val at by rememberUpdatedState(index)
        return Modifier.pointerInput(key) {
            detectDragGestures(
                onDragStart = { hold(at()) }, onDragEnd = { letGo(true) }, onDragCancel = { letGo(false) },
            ) { change, by ->
                change.consume()
                offset += by.y
                settle()
            }
        }
    }

    private fun hold(index: Int) {
        from = index
        to = index
        offset = 0f
        // At an edge the list goes on under it.
        scrolling = scope.launch {
            while (true) {
                withFrameNanos {}
                val row = place(to) ?: continue
                val over = maxOf(0f, row.offset + row.size + offset - list.layoutInfo.viewportEndOffset) + minOf(0f, row.offset + offset - list.layoutInfo.viewportStartOffset)
                if (over != 0f) {
                    offset += list.scrollBy(over.coerceIn(-STEP, STEP))
                    settle()
                }
            }
        }
    }

    private fun letGo(done: Boolean) {
        scrolling?.cancel()
        if (done && from != to) move()(from, to)
        from = -1
        to = -1
    }

    private fun place(index: Int) = list.layoutInfo.visibleItemsInfo.firstOrNull { it.index == index }

    /** Changes places with the row it is more than half over. */
    private fun settle() {
        val next = if (offset > 0) to + 1 else to - 1
        val size = place(next)?.size ?: return
        if (next !in 0 until count || kotlin.math.abs(offset) <= size / 2f) return
        offset -= if (next > to) size else -size
        to = next
        // The list would else follow its first row.
        list.requestScrollToItem(list.firstVisibleItemIndex, list.firstVisibleItemScrollOffset)
    }

    private companion object {
        const val STEP = 14f
    }
}

@Composable
fun rememberHeldRow(list: LazyListState, move: (from: Int, to: Int) -> Unit): HeldRow {
    val scope = rememberCoroutineScope()
    val now by rememberUpdatedState(move)
    return remember(list) { HeldRow(list, scope) { now } }
}
