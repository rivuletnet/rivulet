package dev.rivulet.app.ui

import androidx.compose.foundation.interaction.DragInteraction
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.MutableState
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.Saver
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Modifier
import androidx.compose.ui.MotionDurationScale
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.pointerInput
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.flow.drop
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import kotlin.math.abs
import kotlin.math.exp

/**
 * Where a list stays that changes while it is read. At its start, where what is new comes in, it
 * [follows] that, gliding. Anywhere else the rows in sight stay where they are, whatever comes or
 * goes around them, also while the page is away. Nothing moves under a finger.
 *
 * The rows are the first items of [list], keyed by the keys given to [Keep]. The list is made of the
 * same value, not of the state it came from: that it would read before its place is known.
 */
@Stable
class ListPlace internal constructor(val list: LazyListState, private val kept: List<Pair<String, Int>>, follow: MutableState<Boolean>) {
    /** Whether the list goes along with what is new. A drag that ends elsewhere stops that, back at the start it goes on. */
    var follows by follow

    private var pressed by mutableStateOf(false)
    private var gliding = false
    private var rows: List<String>? = null
    private var of: Any? = null

    /** At the start with no finger on it: what is in sight may change places. */
    val resting: Boolean get() = follows && !pressed && !list.isScrollInProgress

    /** For the list: knows of a finger before it moves. */
    val touch: Modifier = Modifier.pointerInput(this) {
        awaitPointerEventScope { while (true) pressed = awaitPointerEvent(PointerEventPass.Initial).changes.any { it.pressed } }
    }

    /** The rows in sight from the first on, each with how far below the start it is. */
    internal fun sight(): List<Pair<String, Int>> = list.layoutInfo.visibleItemsInfo
        .filter { it.index >= list.firstVisibleItemIndex }.mapNotNull { i -> (i.key as? String)?.let { it to i.offset } }.ifEmpty { kept }

    /**
     * The list has [rows] now. When they are [of] something else than before, it starts over; when
     * they [change] places rather than come in, the start stays in sight as it is. [near] finds the
     * one next to a row that is gone, when all that were in sight are.
     */
    @Composable
    fun Keep(rows: List<String>, of: Any? = null, change: Boolean = false, near: (String) -> Int? = { null }) {
        SideEffect { settle(rows, of, change, near) }
        LaunchedEffect(this) { watch() }
        LaunchedEffect(this) { glide() }
    }

    private fun settle(now: List<String>, of: Any?, change: Boolean, near: (String) -> Int?) {
        val before = rows
        val another = before != null && of != this.of
        if (now.isEmpty() && !another || now === before && !another) return
        rows = now
        this.of = of
        if (another) {
            follows = true
            return list.requestScrollToItem(0)
        }
        if (follows) {
            if (change && before != null && before.firstOrNull() != now.first()) list.requestScrollToItem(0)
            return
        }
        val sight = sight()
        val stays = sight.firstOrNull { it.first in now }
        val at = stays?.let { now.indexOf(it.first) } ?: sight.firstOrNull()?.let { near(it.first) } ?: return
        // The list finds its first row by itself when that did not go far.
        if (before != null && stays == sight.first() && abs(at - list.firstVisibleItemIndex) < NEAR) return
        list.requestScrollToItem(at, -(stays?.second ?: 0))
        if (before == null && at == 0 && stays?.second == 0) follows = true
    }

    private suspend fun watch() {
        var own = false
        coroutineScope {
            launch { list.interactionSource.interactions.collect { if (it is DragInteraction.Start) own = false } }
            snapshotFlow { list.isScrollInProgress }.drop(1).collect { if (it) own = gliding else if (!own) follows = !list.canScrollBackward }
        }
    }

    private suspend fun glide() {
        while (true) {
            snapshotFlow { resting && list.canScrollBackward }.first { it }
            gliding = true
            try {
                val still = currentCoroutineContext()[MotionDurationScale]?.scaleFactor == 0f
                if (still) list.scrollToItem(0) else if (left() > list.layoutInfo.viewportSize.height * 1.5f) list.scrollToItem(list.layoutInfo.visibleItemsInfo.size)
                list.scroll {
                    var last = withFrameNanos { it }
                    // Never quite the same number at a time, so what comes in meanwhile does not halt it.
                    while (follows && !pressed && list.canScrollBackward) withFrameNanos { now ->
                        scrollBy(-maxOf(1f, left() * (1 - exp((last - now) / GLIDE_NS))))
                        last = now
                    }
                }
            } catch (_: CancellationException) {
                // A finger took over, or the page is left.
                currentCoroutineContext().ensureActive()
            } finally {
                gliding = false
            }
        }
    }

    /** How far the start is, as well as can be told. */
    private fun left(): Float {
        val seen = list.layoutInfo.visibleItemsInfo
        val above = list.firstVisibleItemIndex
        return list.firstVisibleItemScrollOffset + if (above == 0 || seen.isEmpty()) 0f else above * seen.sumOf { it.size } / seen.size.toFloat()
    }

    internal companion object {
        /** How far a row can move for the list to find it. */
        const val NEAR = 50

        /** In which time about two thirds of the way are done. */
        const val GLIDE_NS = 90_000_000f
    }
}

/** A list's place, kept while its page is away. It begins at the start, and there it follows; [follow]
 * is where that is kept, when others say so too. */
@Composable
fun rememberListPlace(list: LazyListState = rememberLazyListState(), follow: MutableState<Boolean>? = null): ListPlace = rememberSaveable(
    list, follow,
    saver = Saver(
        save = { p -> ArrayList(p.sight().map { (key, at) -> "$at $key" }) },
        restore = { saved: ArrayList<String> -> ListPlace(list, saved.map { it.substringAfter(' ') to it.substringBefore(' ').toInt() }, follow ?: mutableStateOf(saved.isEmpty())) },
    ),
) { ListPlace(list, emptyList(), follow ?: mutableStateOf(true)) }
