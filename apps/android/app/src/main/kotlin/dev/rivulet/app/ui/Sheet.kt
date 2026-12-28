package dev.rivulet.app.ui

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.material3.BottomSheetDefaults
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.SheetState
import androidx.compose.material3.SheetValue
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.IntState
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.snapshotFlow
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.layout.layout
import androidx.compose.ui.layout.onSizeChanged
import kotlin.coroutines.cancellation.CancellationException
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.flow.first

/** What comes up from the bottom of the screen. Every sheet of the app is this one: Compose's own
 * gets stuck when its height changes while it moves (foundation 1.13 to 1.14.0-alpha03). Its height
 * does not depend on where it is ([steady]), and it recovers from what else changes it ([settles]). */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun Sheet(dismiss: () -> Unit, state: SheetState = rememberSheet(), color: Color = BottomSheetDefaults.ContainerColor, content: @Composable ColumnScope.() -> Unit) {
    val height = remember { mutableIntStateOf(0) }
    LaunchedEffect(state) { state.settles(height) }
    ModalBottomSheet(onDismissRequest = dismiss, modifier = Modifier.onSizeChanged { height.intValue = it.height }, sheetState = state, containerColor = color) {
        Column(Modifier.fillMaxWidth().steady(BottomSheetDefaults.modalWindowInsets), content = content)
    }
}

/**
 * A sheet makes room for the status bar only as it gets there, so one that is about as high as the
 * screen would grow over the last of its way up, and be put back at the top when pulled down by its
 * list. It takes that room from the start, below the edge of the screen: as high as it ends up.
 */
private fun Modifier.steady(insets: WindowInsets) = layout { measurable, constraints ->
    val content = measurable.measure(constraints)
    val room = constraints.maxHeight - content.height
    val height = if (constraints.hasBoundedHeight && room < insets.getTop(this)) constraints.maxHeight else content.height
    layout(content.width, height) { content.place(0, 0) }
}

/** [whole]: as high as it needs at once, not half the screen first. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun rememberSheet(whole: Boolean = false): SheetState = rememberModalBottomSheetState(skipPartiallyExpanded = whole)

/**
 * When the height changes while a sheet goes on from a flick, as with rows that come and go or the
 * keyboard, `AnchoredDraggableState.updateAnchors` notes where it is headed, and nothing takes that
 * back once it is there. A sheet that moves takes every touch, so that its list neither scrolls nor
 * can be tapped.
 *
 * One that says that it moves, stands still and keeps its [height] is sent to where it is, which ends
 * that. While the height changes it may stand still halfway, and goes on afterwards.
 */
@OptIn(ExperimentalMaterial3Api::class)
private suspend fun SheetState.settles(height: IntState) {
    while (true) {
        snapshotFlow { isAnimationRunning }.first { it }
        var at: Pair<Float, Int>? = null
        var still = 0
        while (isAnimationRunning && still < STILL_FRAMES) {
            withFrameNanos {}
            val now = requireOffset() to height.intValue
            still = if (now == at) still + 1 else 0
            at = now
        }
        if (!isAnimationRunning) continue
        try {
            when (currentValue) {
                SheetValue.Expanded -> expand()
                SheetValue.PartiallyExpanded -> partialExpand()
                SheetValue.Hidden -> Unit
            }
        } catch (_: CancellationException) {
            // A finger has it. It is looked at again.
            currentCoroutineContext().ensureActive()
        }
    }
}

private const val STILL_FRAMES = 6
