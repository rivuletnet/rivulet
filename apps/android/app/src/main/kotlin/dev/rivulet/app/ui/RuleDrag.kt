package dev.rivulet.app.ui

import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.awaitLongPressOrCancellation
import androidx.compose.foundation.gestures.scrollBy
import androidx.compose.foundation.lazy.LazyListItemInfo
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.runtime.snapshots.Snapshot
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Modifier
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.changedToUpIgnoreConsumed
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.input.pointer.positionChangeIgnoreConsumed
import dev.rivulet.app.logic.RuleLayout
import kotlin.math.abs
import kotlin.math.min
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.Job
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.transformLatest
import kotlinx.coroutines.launch

/**
 * A rule carried to another place of the list: a long press picks it up, and it follows the finger
 * over the list, whose rows make room where it would go and draw their cards as they would be then.
 * Let go, it glides into that room. The list is changed through [move], once. One that is moved
 * otherwise, as by taking that back, goes the same way by itself ([showing]).
 */
@Stable
internal class RuleDrag(private val list: LazyListState, private val scope: CoroutineScope, private val move: () -> (Int, RuleLayout.Place) -> Unit) {
    private class Held(
        val from: Int, val key: String, val before: RuleLayout, val height: Int,
        /** This near to where it was it is there again: a neighbour is passed at its middle. */
        val near: Float,
    )

    private var held: Held? by mutableStateOf(null)
    private var place: RuleLayout.Place? by mutableStateOf(null)

    /** Where its top was when it was taken, as the list has scrolled since. */
    private var home = 0f

    /** On its way, under the finger or by itself. */
    var carried by mutableStateOf(false)
        private set

    /** Where its top is, from the top of the list. */
    var y by mutableFloatStateOf(0f)
        private set
    private var job: Job? = null

    /** How far it is lifted off the list. */
    val lift = Animatable(0f)

    /** A finger is on a row that can be carried: what a long press does then is told by [holds]. */
    var touched = false
        private set

    /** The list as it was shown last, and the rule that was moved last. */
    private var seen: RuleLayout? = null
    private var last: Int? = null

    /** On its way by itself to where the list has it now. */
    private class Flight(val up: Boolean, val next: RuleLayout, val to: RuleLayout.Place?)

    private var flight: Flight? by mutableStateOf(null)

    /** The row that is above the others; its own place in the list is empty meanwhile. */
    val key: String? get() = held?.key

    /** The rules as they would be: null when nothing is carried. */
    val layout: RuleLayout? get() = held?.takeIf { carried }?.let { h -> place?.let { h.before.moving(h.from, it) } ?: h.before }

    /** What picks up the row [key] of the rule at [at] by a long press. Let go without having moved,
     * it was [still]. */
    @Composable
    fun holds(key: String, at: Int, layout: RuleLayout, still: () -> Unit): Modifier {
        val now by rememberUpdatedState(Triple(at, layout, still))
        return Modifier.pointerInput(key) {
            awaitEachGesture {
                val down = awaitFirstDown(requireUnconsumed = false)
                touched = true
                var held = false
                var moved = 0f
                var far = 0f
                var done = false
                try {
                    awaitLongPressOrCancellation(down.id) ?: return@awaitEachGesture
                    held = take(key, now.first, now.second)
                    while (true) {
                        val first = awaitPointerEvent(PointerEventPass.Initial).changes.firstOrNull { it.id == down.id } ?: break
                        if (first.changedToUpIgnoreConsumed()) {
                            // Taken away by the system it goes up too, and nobody can use that.
                            done = !first.isConsumed
                            break
                        }
                        val change = awaitPointerEvent().changes.firstOrNull { it.id == down.id } ?: break
                        val by = change.positionChangeIgnoreConsumed().y
                        moved += by
                        far = maxOf(far, abs(moved))
                        change.consume()
                        if (held) carry(by)
                    }
                } finally {
                    touched = false
                    val went = far > viewConfiguration.touchSlop
                    if (held) letGo(done && went)
                    if (done && !went) now.third()
                }
            }
        }
    }

    /** The rules as the list shows them when they are [now]: while one is on its way, as they are
     * with it there. Told [now] every time, it sees when a rule went elsewhere;
     * with [some] of the rules only, that is not shown. */
    fun showing(now: RuleLayout, some: Boolean = false): RuleLayout {
        if (some) return now.also { seen = null }
        val was = seen
        seen = now
        if (was != null && was !== now && held == null) Snapshot.withoutReadObservation { send(was, now) }
        return layout ?: now
    }

    /** Sends the rule on its way that alone went elsewhere, unless neither place is in sight. */
    private fun send(was: RuleLayout, now: RuleLayout) {
        // As if brought back to where it is now: it finds the title it was alone under there.
        val back = now.moved(was, last)
        val forth = if (back == null) was.moved(now, last) ?: return else null
        val before = if (back == null) was else now
        val from = (back ?: forth)!!.first
        val rule = before.ids[from]
        val key = before.row(from) ?: return
        val order = now.rows.map { it.id }
        val up = was.rows.indexOfFirst { it.id == key }.let { i -> order.indexOf(key) < i || i < 0 }
        val item = item(key)
        val info = list.layoutInfo
        val height = item?.size ?: info.visibleItemsInfo.firstOrNull { (it.key as? String)?.startsWith("rule") == true }?.size ?: return
        val away = if (up) info.viewportEndOffset - info.viewportStartOffset else -height
        val to = goal(key, height, order, up)
        if (item == null && to == null) return
        held = Held(from, key, before, height, near = height / 2f)
        place = back?.second
        y = item?.let { top(it) }?.toFloat() ?: away.toFloat()
        // It is where it was once it is back.
        home = if (back != null) to ?: Float.NaN else y
        carried = true
        last = rule
        flight = Flight(up, now, forth?.second)
    }

    /** About where the top of the row [key] will be among [order], told from the rows that make
     * room for it; null when that is out of sight. */
    private fun goal(key: String, height: Int, order: List<String>, up: Boolean): Float? {
        val rows = list.layoutInfo.visibleItemsInfo
        val at = order.indexOf(key)
        val beside = (if (up) order.drop(at + 1) else order.take(at).asReversed()).firstOrNull() ?: return null
        val item = rows.firstOrNull { same(it.key as? String ?: "", beside) } ?: return null
        return (if (up) top(item) else top(item) + item.size - height).toFloat()
    }

    /** Takes the rule sent by [showing] over the list. */
    @OptIn(ExperimentalCoroutinesApi::class)
    @Composable
    internal fun Fly() {
        val f = flight
        LaunchedEffect(f) {
            if (f == null) return@LaunchedEffect
            job?.cancel()
            job = scope.launch {
                val h = held ?: return@launch
                launch { lift.animateTo(1f, tween(130)) }
                val away = list.layoutInfo.let { if (f.up) -h.height else it.viewportEndOffset - it.viewportStartOffset }.toFloat()
                val end = goal(h.key, h.height, f.next.rows.map { it.id }, f.up) ?: away
                val glide = Animatable(y)
                // Titles come and go on the way: once the list has its room, that is where it goes.
                snapshotFlow { item(h.key)?.takeIf { layout?.rows == f.next.rows }?.let(::top) }.distinctUntilChanged().transformLatest { room ->
                    glide.animateTo(room?.toFloat() ?: end, spring(stiffness = 320f, visibilityThreshold = 0.5f)) {
                        y = value
                        settle()
                    }
                    if (room == null) put(f.to)
                    if (room != null || item(h.key) == null) emit(Unit)
                }.first()
                flight = null
                land(h)
            }
        }
    }

    private fun item(key: String?): LazyListItemInfo? = list.layoutInfo.visibleItemsInfo.firstOrNull { it.key == key }

    private fun top(item: LazyListItemInfo): Int = item.offset - list.layoutInfo.viewportStartOffset

    private fun take(key: String, at: Int, layout: RuleLayout): Boolean {
        val item = item(key) ?: return false
        job?.cancel()
        flight = null
        val beside = list.layoutInfo.visibleItemsInfo.filter { abs(it.index - item.index) == 1 }
        held = Held(at, key, layout, item.size, near = (beside.minOfOrNull { it.size } ?: item.size) / 2f)
        place = null
        carried = true
        y = top(item).toFloat()
        home = y
        job = scope.launch {
            launch { lift.animateTo(1f, tween(180)) }
            // At an edge the list goes on under it.
            while (true) {
                withFrameNanos {}
                val h = held ?: break
                val info = list.layoutInfo
                val end = info.viewportEndOffset - info.viewportStartOffset - info.afterContentPadding
                val over = maxOf(0f, y + h.height - end) + min(0f, y - info.beforeContentPadding)
                if (over != 0f) home -= list.scrollBy((over / 4).coerceIn(-STEP, STEP))
                settle()
            }
        }
        return true
    }

    private fun carry(by: Float) {
        y += by
        settle()
    }

    /** Puts it past the furthest row whose middle it is over. Where it was is told by itself: the
     * title of a rule that was alone is not there to pass until the rule is back. */
    private fun settle() {
        val h = held ?: return
        val me = item(h.key) ?: return
        val now = layout ?: return
        val rows = list.layoutInfo.visibleItemsInfo
        // The list shows a change a frame later.
        val shown = rows.mapNotNullTo(LinkedHashSet()) { it.key as? String }
        val ids = now.rows.map { it.id }
        if (ids.filter(shown::contains) != shown.filter(ids.toHashSet()::contains)) return
        if (abs(y - home) < h.near) return if (place == null) Unit else put(null)
        val down = y > top(me)
        val passed = if (down) rows.filter { it.index > me.index && y + h.height > top(it) + it.size / 2f } else rows.filter { it.index < me.index && y < top(it) + it.size / 2f }.asReversed()
        for (row in passed.asReversed()) {
            // The list may show it as it is now; where it goes is told from how it was.
            val at = (row.key as? String)?.let { key -> h.before.rows.indexOfFirst { same(it.id, key) } }?.takeIf { it >= 0 } ?: continue
            val next = h.before.place(h.from, if (down) at + 1 else at)
            val then = next?.let { h.before.moving(h.from, it) } ?: h.before
            if (then.rows == now.rows) continue
            return put(next)
        }
    }

    private fun put(to: RuleLayout.Place?) {
        place = to
        // The list would else follow its first row.
        list.requestScrollToItem(list.firstVisibleItemIndex, list.firstVisibleItemScrollOffset)
    }

    private fun letGo(done: Boolean) {
        val h = held ?: return
        job?.cancel()
        val to = place.takeIf { done }
        if (to != null) {
            last = h.before.ids[h.from]
            move()(h.from, to)
        }
        job = scope.launch { land(h) }
    }

    /** Down into its room, once the list has it where it stays. */
    private suspend fun land(h: Held) {
        carried = false
        withFrameNanos {}
        withFrameNanos {}
        coroutineScope {
            launch { lift.animateTo(0f, tween(180)) }
            item(h.key)?.let { Animatable(y).animateTo(top(it).toFloat(), spring(stiffness = 700f, visibilityThreshold = 0.5f)) { y = value } }
        }
        if (held === h) held = null
    }

    private companion object {
        const val STEP = 18f

        /** The same line of the list: one between rules is another with a comment more or less. */
        fun same(a: String, b: String) = a == b || a.startsWith("seam") && a.split(' ').take(2) == b.split(' ').take(2)
    }
}

@Composable
internal fun rememberRuleDrag(list: LazyListState, move: (from: Int, to: RuleLayout.Place) -> Unit): RuleDrag {
    val scope = rememberCoroutineScope()
    val now by rememberUpdatedState(move)
    return remember(list) { RuleDrag(list, scope) { now } }.also { it.Fly() }
}
