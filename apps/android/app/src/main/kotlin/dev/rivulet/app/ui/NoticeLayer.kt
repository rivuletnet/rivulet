package dev.rivulet.app.ui

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import dev.rivulet.app.quantity
import dev.rivulet.app.R
import androidx.activity.compose.BackHandler
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.SizeTransform
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.MutableTransitionState
import androidx.compose.animation.core.VisibilityThreshold
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.animateRect
import androidx.compose.animation.core.rememberTransition
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.scaleIn
import androidx.compose.animation.scaleOut
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.Orientation
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.gestures.draggable
import androidx.compose.foundation.gestures.rememberDraggableState
import androidx.compose.foundation.gestures.rememberScrollableState
import androidx.compose.foundation.gestures.scrollable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.displayCutout
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBars
import androidx.compose.foundation.layout.union
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.wrapContentSize
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.rounded.KeyboardArrowRight
import androidx.compose.material.icons.outlined.History
import androidx.compose.material.icons.rounded.ArrowCircleDown
import androidx.compose.material.icons.rounded.Close
import androidx.compose.material.icons.rounded.Error
import androidx.compose.material.icons.rounded.HourglassTop
import androidx.compose.material.icons.rounded.Warning
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawWithCache
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.BlendMode
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.CompositingStrategy
import androidx.compose.ui.graphics.Paint
import androidx.compose.ui.graphics.TransformOrigin
import androidx.compose.ui.graphics.compositeOver
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.withSaveLayer
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.boundsInRoot
import androidx.compose.ui.layout.layout
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.layout.positionInRoot
import androidx.compose.ui.platform.LocalAccessibilityManager
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import androidx.compose.ui.zIndex
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.navigation.NavBackStackEntry
import dev.rivulet.app.logic.Format
import dev.rivulet.app.logic.HomeNotice
import dev.rivulet.app.logic.NoticeArrivals
import dev.rivulet.app.logic.NoticeTone
import dev.rivulet.app.logic.Notices
import dev.rivulet.app.model.KernelStore
import kotlin.math.roundToInt
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

/** What the pages' bars, with the home page's pill, and the layer over the pages share. */
class NoticesState {
    /** The list is spread over the page. */
    var open by mutableStateOf(false)

    /** Floating and not in the pill yet, which does not count them. */
    internal var flying by mutableStateOf(emptySet<String>())

    /** Where the pill is in the window, while the page shown has one. */
    internal var dock: Rect? = null

    /** The bar of each screen, by the screen's place in the stack: the list begins below it. */
    internal val bars = mutableStateMapOf<Any, NoticeBar>()
    internal val arrivals = NoticeArrivals()
}

/** Where a screen's bar ends in the window, [less] above the bottom of its room, and its colour. */
internal class NoticeBar(val wash: Wash, private val less: () -> Float) {
    internal var room by mutableFloatStateOf(0f)
    val bottom get() = room - less()
}

internal val LocalNotices = staticCompositionLocalOf<NoticesState?> { null }

/** On the bar of a screen, drawn in [wash], which can end [less] above its own bottom. */
@Composable
internal fun Modifier.noticeBar(wash: Wash, less: () -> Float = { 0f }): Modifier {
    val state = LocalNotices.current ?: return this
    val screen = (LocalLifecycleOwner.current as? NavBackStackEntry)?.id ?: ""
    val now by rememberUpdatedState(less)
    val bar = remember(wash) { NoticeBar(wash) { now() } }
    DisposableEffect(state, screen) { onDispose { if (state.bars[screen] === bar) state.bars -= screen } }
    return onGloballyPositioned {
        bar.room = it.positionInRoot().y + it.size.height
        if (state.bars[screen] !== bar) state.bars[screen] = bar
    }
}

private enum class Spread { None, Docked, Out }

private enum class Spot { Above, Floating, Docked, Out, New }

private val CardHeight = 56.dp
private val CardGap = 8.dp
private val CardMaxWidth = 440.dp
private val Peek = 7.dp
private const val STAY_MS = 3200L

private val Motion = spring(0.78f, 186f, Rect.VisibilityThreshold)
private val Shrink = spring(0.9f, 224f, Rect.VisibilityThreshold)

/**
 * Over every page: a notice that arrives while the app is in use floats at the top, then shrinks
 * into the home page's [NoticePill]. They spread as a list below the bar of the [screen] shown,
 * each with what it is and what can be done about it, on the bar's own ground; the page below the
 * list stays in sight.
 * While the app is not in use the system's notifications tell instead
 * ([usedSinceMs] is null).
 */
@Composable
internal fun NoticeLayer(
    store: KernelStore, state: NoticesState, items: List<HomeNotice>, usedSinceMs: Long?, open: (Notices.Target) -> Unit,
    /** Null without a kernel that runs, which has no last hour to show. */
    history: (() -> Unit)?, told: () -> Unit = {}, screen: Any = "",
) {
    val scope = rememberCoroutineScope()
    val press = rememberPress(store, open)
    val haptics = LocalHapticFeedback.current
    val stay = LocalAccessibilityManager.current?.calculateRecommendedTimeoutMillis(STAY_MS, containsIcons = true, containsText = true, containsControls = true) ?: STAY_MS
    var spread by remember { mutableStateOf(Spread.None) }
    // How many of the list have left the pill: one after another.
    var out by remember { mutableStateOf(0) }
    val spots = remember { mutableStateMapOf<String, Spot>() }
    val heights = remember { mutableStateMapOf<String, Int>() }
    var dock by remember { mutableStateOf<Rect?>(null) }
    var bar by remember { mutableStateOf<Float?>(null) }
    var wash by remember { mutableStateOf(Wash.Page) }
    var held by remember { mutableStateOf(false) }
    val pull = remember { Animatable(0f) }
    var landing by remember { mutableStateOf<Job?>(null) }
    var turn by remember { mutableStateOf<Job?>(null) }
    var scroll by remember { mutableFloatStateOf(0f) }

    fun aim() {
        dock = state.dock
        bar = state.bars[screen]?.bottom
        state.bars[screen]?.let { wash = it.wash }
    }

    // The floating ones shrink into the pill, which counts them as they reach it.
    suspend fun land() {
        dock = state.dock
        spots.keys.toList().forEach { spots[it] = Spot.Docked }
        delay(260)
        state.flying = emptySet()
        delay(300)
        spots.clear()
        pull.snapTo(0f)
        held = false
    }

    val ids = items.map { it.id to it.sinceMs }
    // Those the app itself has to tell once.
    val untold = usedSinceMs != null && items.any { it.untold }
    LaunchedEffect(ids, untold) {
        val present = items.mapTo(mutableSetOf()) { it.id }
        spots.keys.toList().filter { it !in present }.forEach(spots::remove)
        state.flying = state.flying intersect present
        if (items.isEmpty()) state.open = false
        val fresh = state.arrivals.take(items, System.currentTimeMillis(), usedSinceMs)
        if (untold) told()
        if (fresh.isEmpty() || spread != Spread.None || state.open) return@LaunchedEffect
        aim()
        landing?.cancel()
        fresh.forEach { spots[it] = Spot.Above }
        state.flying += fresh
        landing = scope.launch {
            pull.snapTo(0f)
            delay(30)
            // The page may have been drawn after this layer.
            if (bar == null) aim()
            spots.keys.toList().forEach { spots[it] = Spot.Floating }
            delay(stay)
            while (held || pull.value != 0f) delay(200)
            land()
        }
    }
    LaunchedEffect(state.open) {
        if (state.open) {
            haptics.performHapticFeedback(HapticFeedbackType.ContextClick)
            landing?.cancel()
            turn?.cancel()
            scroll = 0f
            out = 0
            // The page may be drawn after this layer.
            for (i in 0 until 20) {
                aim()
                if (bar != null) break
                delay(20)
            }
            if (spread == Spread.None) spread = Spread.Docked
            delay(20)
            spread = Spread.Out
            state.flying = emptySet()
            spots.clear()
            pull.snapTo(0f)
            while (out <= items.size) {
                out++
                delay(28)
            }
            out = Int.MAX_VALUE
        } else if (spread != Spread.None) {
            // The page may have changed to one without a pill: they still go where it was.
            dock = state.dock ?: dock
            spread = Spread.Docked
            turn = scope.launch {
                delay(520)
                spread = Spread.None
                scroll = 0f
            }
        }
    }
    // Another page has come, by its bar: what is spread was over the one before.
    var over by remember { mutableStateOf(screen) }
    LaunchedEffect(screen) {
        if (over != screen && over != "") state.open = false
        over = screen
    }
    DisposableEffect(Unit) { onDispose { state.flying = emptySet() } }
    BackHandler(state.open) { state.open = false }

    fun act(run: () -> Unit) {
        state.open = false
        if (spots.isNotEmpty()) {
            landing?.cancel()
            landing = scope.launch { land() }
        }
        run()
    }

    val shown = if (spread == Spread.None) items.filter { it.id in spots } else items
    if (shown.isEmpty() && spread == Spread.None) return
    val density = LocalDensity.current
    val direction = LocalLayoutDirection.current
    val insets = WindowInsets.statusBars.union(WindowInsets.displayCutout)
    BoxWithConstraints(Modifier.fillMaxSize()) {
        val width = constraints.maxWidth.toFloat()
        with(density) {
            val side = maxOf(BarGutter.toPx(), insets.getLeft(this, direction).toFloat(), insets.getRight(this, direction).toFloat())
            val column = minOf(width - 2 * side, CardMaxWidth.toPx())
            val left = ((dock?.center?.x ?: (width / 2)) - column / 2).coerceIn(side, maxOf(side, width - side - column))
            // While they are spread the bar can still change under them, as with the window's size.
            val top = (if (state.open) state.bars[screen]?.bottom else null) ?: bar ?: (insets.getTop(this) + 8.dp.toPx())
            val room = constraints.maxHeight - top
            val gap = CardGap.toPx()
            fun height(id: String) = maxOf(heights[id]?.toFloat() ?: 0f, CardHeight.toPx())
            val tops = shown.runningFold(0f) { y, item -> y + height(item.id) + gap }
            val end = tops.last()
            val floating = shown.filter { it.id in spots }
            val front = floating.firstOrNull()?.let { height(it.id) } ?: CardHeight.toPx()
            val hour = if (history == null) 0f else 48.dp.toPx() + gap
            val most = maxOf(0f, end + hour + 4.dp.toPx() + WindowInsets.navigationBars.getBottom(this) - room)
            val reach by rememberUpdatedState(most)
            // Fewer or shorter ones: the list may now end higher.
            if (scroll > most) scroll = most

            val veil by animateFloatAsState(if (spread == Spread.Out) 1f else 0f, tween(if (spread == Spread.Out) 260 else 300), label = "veil")
            if (veil > 0f || spread == Spread.Out) {
                val long by animateFloatAsState(end + hour, spring(0.78f, 186f), label = "ground")
                Ground(wash, top, { top + long - scroll }) { veil }
            }

            val list = rememberScrollableState { by ->
                val to = (scroll - by).coerceIn(0f, reach)
                (scroll - to).also { scroll = to }
            }
            val spreads = if (spread == Spread.Out) {
                Modifier.pointerInput(Unit) { detectTapGestures { state.open = false } }.scrollable(list, Orientation.Vertical)
            } else Modifier
            Box(
                Modifier.offset { IntOffset(0, top.roundToInt()) }.fillMaxWidth().height(if (spread == Spread.Out) room.toDp() else front.toDp())
                    .then(if (scroll > 0f && spread == Spread.Out) Modifier.fadesAtTop() else Modifier).then(spreads),
            ) {
                fun place(spot: Spot, i: Int, depth: Int, height: Float): Rect {
                    fun at(x: Float, y: Float) = Rect(x, y, x + column, y + height)
                    return when (spot) {
                        Spot.Out, Spot.New -> at(left, tops[i])
                        Spot.Floating -> at(left, Peek.toPx() * depth).let { if (depth == 0) it else it.copy(bottom = it.top + front) }
                        Spot.Above -> at(left, -(top + height + 40.dp.toPx()))
                        // Without a pill on the page it leaves by the top.
                        Spot.Docked -> dock?.translate(0f, -top + scroll) ?: at(left, -(top + height + 40.dp.toPx()))
                    }
                }
                shown.forEachIndexed { i, item ->
                    key(item.id) {
                        val spot = when {
                            spread == Spread.Out && i < out -> Spot.Out
                            else -> spots[item.id] ?: Spot.Docked
                        }
                        // One that comes while the list is spread appears in its place.
                        val moving = remember { MutableTransitionState(if (spot == Spot.Out) Spot.New else spot) }
                        moving.targetState = spot
                        val depth = if (spot == Spot.Out) 0 else floating.indexOfFirst { it.id == item.id }.coerceIn(0, 3)
                        val transition = rememberTransition(moving, label = "notice")
                        val rect by transition.animateRect({ if (targetState == Spot.Docked) Shrink else Motion }, label = "rect") { place(it, i, depth, height(item.id)) }
                        val alpha by transition.animateFloat(
                            { if (targetState == Spot.Docked) tween(160, delayMillis = 200) else tween(120) }, label = "alpha",
                        ) { if (it == Spot.Out || it == Spot.Floating && depth <= 2) 1f else 0f }
                        val scale by transition.animateFloat({ spring(0.78f, 186f) }, label = "scale") {
                            when (it) {
                                Spot.New -> 0.92f
                                Spot.Floating -> 1f - 0.055f * depth
                                else -> 1f
                            }
                        }
                        val pushes = if (spot == Spot.Floating) {
                            Modifier.pointerInput(Unit) {
                                awaitEachGesture {
                                    awaitFirstDown(requireUnconsumed = false)
                                    held = true
                                    do { val event = awaitPointerEvent() } while (event.changes.any { it.pressed })
                                    held = false
                                }
                            }.draggable(
                                rememberDraggableState { by -> scope.launch { pull.snapTo((pull.value + by).coerceAtMost(0f)) } }, Orientation.Vertical,
                                onDragStopped = {
                                    // A push up puts it away early.
                                    if (pull.value < -18.dp.toPx()) {
                                        landing?.cancel()
                                        landing = scope.launch { land() }
                                    } else pull.animateTo(0f, spring(0.78f, 186f))
                                },
                            )
                        } else Modifier
                        NoticeCard(
                            item, column.toDp(), docked = spot == Spot.Docked, covered = depth > 0, live = spot == Spot.Floating && depth == 0,
                            enabled = { b ->
                                when (b) {
                                    is Notices.Button.RetryManaged -> store.status.isOpen && !store.managedBusy
                                    is Notices.Button.TemporaryDirect, is Notices.Button.StopAccess -> store.status.isOpen
                                    else -> true
                                }
                            },
                            tap = {
                                if (spread == Spread.None && floating.size > 1 || spread == Spread.None && item.target == null) state.open = true
                                else item.target?.let { act { open(it) } }
                            },
                            press = { b -> act { press(b) } },
                            measured = { heights[item.id] = it },
                            modifier = Modifier.zIndex(-i.toFloat())
                                .offset { IntOffset(rect.left.roundToInt(), (rect.top - scroll + if (spots[item.id] != null) pull.value else 0f).roundToInt()) }
                                .layout { measurable, _ ->
                                    val w = rect.width.roundToInt().coerceAtLeast(1)
                                    val h = rect.height.roundToInt().coerceAtLeast(1)
                                    val card = measurable.measure(Constraints.fixed(w, h))
                                    layout(w, h) { card.place(0, 0) }
                                }
                                .graphicsLayer {
                                    this.alpha = alpha
                                    scaleX = scale
                                    scaleY = scale
                                    transformOrigin = TransformOrigin(0.5f, 1f)
                                }
                                .then(pushes),
                        )
                    }
                }
                if (spread != Spread.None && history != null) {
                    val seen by animateFloatAsState(if (out > shown.size && spread == Spread.Out) 1f else 0f, tween(180), label = "hour")
                    Hour(Modifier.offset { IntOffset(left.roundToInt(), (end - scroll).roundToInt()) }.width(column.toDp()).graphicsLayer { alpha = seen }) { act(history) }
                }
            }
        }
    }
}

/** Behind the list the [wash] of the bar goes on from its bottom, [top], so that nothing of the page
 * is read between the notices, and fades below their end, [foot]; the page there is a little darker. */
@Composable
private fun Ground(wash: Wash, top: Float, foot: () -> Float, shown: () -> Float) {
    val colors = Data.colors
    val brush = rememberWash(wash)
    val dim = colors.shadow.copy(alpha = if (colors.dark) 0.4f else 0.2f)
    val layer = remember { Paint() }
    Box(
        Modifier.fillMaxSize().drawWithCache {
            val below = Brush.verticalGradient(listOf(Color.Transparent, dim), top, top + 28.dp.toPx())
            val fall = 120.dp.toPx()
            onDrawBehind {
                val alpha = shown()
                val end = foot().coerceIn(top, maxOf(top, size.height))
                drawRect(below, Offset(0f, top), Size(size.width, size.height - top), alpha = alpha)
                drawRect(brush, Offset(0f, top), Size(size.width, end - top), alpha = alpha)
                layer.alpha = alpha
                val strip = Size(size.width, fall)
                drawContext.canvas.withSaveLayer(Rect(Offset(0f, end), strip), layer) {
                    drawRect(brush, Offset(0f, end), strip)
                    drawRect(dusk(colors.shadow, end + fall, end), Offset(0f, end), strip, blendMode = BlendMode.DstIn)
                }
            }
        },
    )
}

/** From nothing at [clear] to all of [color] at [full], without an edge at either. */
private fun dusk(color: Color, clear: Float, full: Float) =
    Brush.verticalGradient(*Array(9) { i -> (i / 8f).let { it to color.copy(alpha = it * it * (3 - 2 * it)) } }, startY = clear, endY = full)

/** What scrolls out at the top goes under the bar as a page's rows do. */
@Composable
private fun Modifier.fadesAtTop(): Modifier {
    val solid = Data.colors.shadow
    return graphicsLayer {
        compositingStrategy = CompositingStrategy.Offscreen
        clip = true
    }.drawWithContent {
        drawContent()
        val strip = 10.dp.toPx()
        drawRect(dusk(solid, 0f, strip), size = Size(size.width, strip), blendMode = BlendMode.DstIn)
    }
}

/** The last hour, at the end of what holds now. */
@Composable
private fun Hour(modifier: Modifier, open: () -> Unit) {
    val colors = Data.colors
    Row(
        modifier.clip(CardShape).background(colors.card).clickable(role = Role.Button, onClick = open).heightIn(min = 48.dp).padding(start = 15.dp, end = 14.dp),
        horizontalArrangement = Arrangement.spacedBy(12.dp), verticalAlignment = Alignment.CenterVertically,
    ) {
        Icon(Icons.Outlined.History, contentDescription = null, Modifier.size(24.dp).padding(2.dp), tint = colors.t3)
        Text(tr(S.last_hour), Modifier.weight(1f), style = MaterialTheme.typography.bodyMedium, fontWeight = FontWeight.Medium, color = colors.t1)
        Icon(Icons.AutoMirrored.Rounded.KeyboardArrowRight, contentDescription = null, Modifier.size(18.dp), tint = colors.t3)
    }
}

/** What it is, in two lines, and the kernel's buttons beside it. Its page tells the rest. */
@Composable
private fun NoticeCard(
    item: HomeNotice, column: Dp,
    /** Drawn into the pill: only the symbol is left. */
    docked: Boolean,
    /** Behind another one: only its colour shows. */
    covered: Boolean,
    /** Read out as it comes. */
    live: Boolean,
    enabled: (Notices.Button) -> Boolean, tap: () -> Unit, press: (Notices.Button) -> Unit, measured: (Int) -> Unit, modifier: Modifier,
) {
    val colors = Data.colors
    val dark = colors.dark
    val tint by animateFloatAsState(if (covered) (if (dark) 0.3f else 0.34f) else if (dark) 0.17f else 0.13f, label = "tint")
    val words by animateFloatAsState(if (docked || covered) 0f else 1f, tween(120), label = "words")
    val symbol by animateFloatAsState(if (covered && !docked) 0f else 1f, tween(120), label = "symbol")
    val lead by animateFloatAsState(if (docked) 4f else 15f, spring(0.9f, 224f), label = "lead")
    val below = item.buttons.size > 1 || item.buttons.isNotEmpty() && LocalDensity.current.fontScale > 1.3f
    val fill = item.tone.fill(colors)
    val quiet = docked || covered
    Box(
        modifier.clip(CardShape).background(fill.copy(alpha = tint).compositeOver(colors.card)).border(Dp.Hairline, fill.copy(alpha = if (dark) 0.34f else 0.42f), CardShape)
            .then(if (quiet) Modifier.clearAndSetSemantics {} else Modifier),
    ) {
        Column(Modifier.wrapContentSize(Alignment.TopStart, unbounded = true).width(column).onSizeChanged { measured(it.height) }) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Row(
                    Modifier.weight(1f).clickable(enabled = !quiet, onClickLabel = if (item.target == null) null else tr(S.view_details), role = Role.Button, onClick = tap)
                        .then(if (live) Modifier.semantics { liveRegion = LiveRegionMode.Polite } else Modifier)
                        .heightIn(min = CardHeight).padding(end = 10.dp, top = 7.dp, bottom = 7.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Icon(
                        item.symbol, contentDescription = null,
                        Modifier.offset { IntOffset(lead.dp.roundToPx(), 0) }.size(24.dp).padding(1.5.dp).graphicsLayer { alpha = symbol }, tint = item.tone.color(colors),
                    )
                    Column(Modifier.weight(1f).padding(start = 27.dp).graphicsLayer { alpha = words }, verticalArrangement = Arrangement.spacedBy(1.dp)) {
                        Text(Format.keepParts(item.title), style = MaterialTheme.typography.titleSmall, color = colors.t1, maxLines = 2, overflow = TextOverflow.Ellipsis)
                        item.body?.takeIf { it.isNotEmpty() }?.let {
                            Text(Format.keepParts(it), style = MaterialTheme.typography.bodySmall.tabular, color = colors.t2, maxLines = 2, overflow = TextOverflow.Ellipsis)
                        }
                    }
                }
                if (!below) Actions(item.buttons, quiet, enabled, press, Modifier.padding(end = 10.dp).graphicsLayer { alpha = words })
            }
            if (below) Actions(item.buttons, quiet, enabled, press, Modifier.padding(start = 51.dp, bottom = 11.dp).graphicsLayer { alpha = words })
        }
    }
}

/** White on the notice's colour: a tinted one turns muddy over yellow. */
@Composable
private fun Actions(buttons: List<Notices.Button>, quiet: Boolean, enabled: (Notices.Button) -> Boolean, press: (Notices.Button) -> Unit, modifier: Modifier) {
    if (buttons.isEmpty()) return
    val colors = Data.colors
    val dark = colors.dark
    Row(modifier, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        buttons.forEach { b ->
            val on = enabled(b)
            Box(
                Modifier.clip(CircleShape).background(colors.onAccent.copy(alpha = if (dark) 0.15f else 1f))
                    .clickable(enabled = on && !quiet, role = Role.Button) { press(b) }.heightIn(min = 36.dp).padding(horizontal = 14.dp),
                contentAlignment = Alignment.Center,
            ) { Text(b.label, style = MaterialTheme.typography.bodySmall, fontWeight = FontWeight.SemiBold, color = if (on) colors.t1 else colors.t4, maxLines = 1) }
        }
    }
}

/** One symbol for each kind of notice, told apart by shape as well as colour. */
private val HomeNotice.symbol
    get() = if (looking) ObjectIcons.Looking else when (tone) {
        NoticeTone.Problem -> Icons.Rounded.Warning
        NoticeTone.Action -> Icons.Rounded.Error
        NoticeTone.Watch -> Icons.Rounded.HourglassTop
        NoticeTone.Update -> Icons.Rounded.ArrowCircleDown
    }

private fun NoticeTone.color(colors: Palette): Color = when (this) {
    NoticeTone.Problem -> colors.reject
    NoticeTone.Action -> colors.accent
    NoticeTone.Watch -> colors.temporary
    NoticeTone.Update -> colors.t2
}

private fun NoticeTone.fill(colors: Palette): Color = when (this) {
    NoticeTone.Watch -> colors.watchFill
    NoticeTone.Update -> colors.t3
    else -> color(colors)
}

/**
 * The header's clock, which opens the last hour. While something holds, a small capsule takes
 * its place: a symbol for each kind there is, the most urgent first and giving it its colour,
 * and how many there are. With neither it is only room, where one that arrives is headed.
 */
@Composable
internal fun NoticePill(state: NoticesState, all: List<HomeNotice>, history: (() -> Unit)?) {
    val colors = Data.colors
    val dark = colors.dark
    val items = all.filter { it.id !in state.flying }
    // Large type leaves the bar room for one.
    val marks = items.distinctBy { it.symbol }.sortedBy { it.tone }.let { if (LocalDensity.current.fontScale > 1.15f) it.take(1) else it }
    val bump = remember { Animatable(1f) }
    var count by remember { mutableStateOf(items.size) }
    LaunchedEffect(items.size) {
        val more = items.size > count
        count = items.size
        if (more) {
            bump.animateTo(1.14f, spring(1f, 1500f))
            bump.animateTo(1f, spring(0.5f, 247f))
        }
    }
    DisposableEffect(state) { onDispose { state.dock = null } }
    val touch = remember { MutableInteractionSource() }
    val pressed by touch.collectIsPressedAsState()
    Box(
        Modifier.graphicsLayer {
            scaleX = bump.value
            scaleY = bump.value
            alpha = if (pressed) 0.6f else 1f
        }.then(if (all.isEmpty() && history == null) Modifier else Modifier.clickable(touch, indication = null, role = Role.Button) {
            when {
                state.open -> state.open = false
                all.isEmpty() -> history?.invoke()
                else -> state.open = true
            }
        }.semantics { contentDescription = if (state.open) PUT_AWAY else if (items.isEmpty() && history != null) tr(S.last_hour) else quantity(R.plurals.alert_count, items.ifEmpty { all }.size) })
            .heightIn(min = BarControl).widthIn(min = BarControl),
        contentAlignment = Alignment.Center,
    ) {
        AnimatedContent(
            if (state.open) 0 else if (items.isNotEmpty()) 2 else if (history != null) 1 else 3, Modifier.onGloballyPositioned { state.dock = it.boundsInRoot() },
            transitionSpec = { FaceIn togetherWith FaceOut using SizeTransform(clip = false) },
            contentAlignment = Alignment.Center, label = "pill",
        ) { face ->
            when (face) {
                0 -> Cross()
                1 -> Box(Modifier.size(32.dp), contentAlignment = Alignment.Center) { Icon(Icons.Outlined.History, contentDescription = null, Modifier.size(22.dp), tint = colors.t1) }
                3 -> Spacer(Modifier.size(32.dp))
                else -> {
                    val fill by animateColorAsState((marks.firstOrNull()?.tone ?: NoticeTone.Watch).fill(colors), label = "pill")
                    Row(
                        Modifier.clip(CircleShape)
                            .background(fill.copy(alpha = if (dark) 0.2f else 0.15f).compositeOver(colors.card)).border(Dp.Hairline, fill.copy(alpha = if (dark) 0.38f else 0.46f), CircleShape)
                            .heightIn(min = 32.dp).padding(horizontal = 9.dp),
                        horizontalArrangement = Arrangement.spacedBy(2.dp), verticalAlignment = Alignment.CenterVertically,
                    ) {
                        marks.forEach { Icon(it.symbol, contentDescription = null, Modifier.size(17.dp), tint = it.tone.color(colors)) }
                        Text(
                            items.size.toString(), Modifier.padding(start = 2.dp).clearAndSetSemantics {}, style = MaterialTheme.typography.bodySmall.tabular,
                            fontWeight = FontWeight.SemiBold, color = colors.t1, maxLines = 1,
                        )
                    }
                }
            }
        }
    }
}

private val FaceIn = fadeIn(tween(160)) + scaleIn(spring(0.7f, 300f), 0.5f)
private val FaceOut = fadeOut(tween(100)) + scaleOut(tween(140), 0.5f)
private val PUT_AWAY: String get() = tr(S.collapse_alerts)

@Composable
private fun Cross() = Box(Modifier.size(32.dp), contentAlignment = Alignment.Center) { Icon(Icons.Rounded.Close, contentDescription = null, Modifier.size(20.dp), tint = Data.colors.t2) }

/** While the notices are spread, the way to put them away on a bar without [NoticePill], which is
 * the same there. */
@Composable
internal fun PutNoticesAway() {
    val state = LocalNotices.current ?: return
    AnimatedVisibility(state.open, enter = FaceIn, exit = FaceOut) {
        val touch = remember { MutableInteractionSource() }
        val pressed by touch.collectIsPressedAsState()
        Box(
            Modifier.size(BarControl).graphicsLayer { alpha = if (pressed) 0.6f else 1f }
                .clickable(touch, indication = null, role = Role.Button) { state.open = false }.semantics { contentDescription = PUT_AWAY },
            contentAlignment = Alignment.Center,
        ) { Cross() }
    }
}
