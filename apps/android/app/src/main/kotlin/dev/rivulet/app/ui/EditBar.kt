package dev.rivulet.app.ui

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.Crossfade
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.ime
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.Schedule
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.layout.layout
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalSoftwareKeyboardController
import androidx.compose.ui.platform.LocalWindowInfo
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import dev.rivulet.app.logic.Duration
import dev.rivulet.app.logic.Phrase
import kotlin.math.roundToInt
import kotlinx.coroutines.delay

/** What the bar under something being edited says and does at a time. */
internal class EditActions(
    val shows: Boolean,
    val ready: Boolean,
    val save: () -> Unit,
    val title: String = tr(S.save),
    val discard: (() -> Unit)? = null,
    /** Whether the page is still there after [discard], as it was. */
    val stays: Boolean = true,
    /** Applies it for a while instead. */
    val apply: ((Duration) -> Unit)? = null,
    /** Writes it for good, where the button is only for a while. */
    val always: (() -> Unit)? = null,
    val message: String? = null,
    val busy: Boolean = false,
) {
    companion object {
        val None = EditActions(shows = false, ready = false, save = {})
    }
}

/** On the button when a change can only be for a while. */
internal val HOUR get() = tr(S.temporary, Duration.Hour.label)

/** How long the bar takes to come up or go. */
internal const val BAR_MS = 220

private const val RESTORED_MS = 1_300L

/** 不保存 and 保存 at the bottom of every page that edits something: they come up once something is
 * changed, over the keyboard or the tab bar, and after giving the change up say for a moment that it
 * is as it was. The page's own colour is behind them, its [wash]; [over] stands above the buttons. */
@Composable
internal fun EditBar(now: EditActions, wash: Wash = Wash.Page, over: @Composable ColumnScope.() -> Unit = {}) {
    var given by remember { mutableStateOf(false) }
    if (given) LaunchedEffect(Unit) { delay(RESTORED_MS); given = false }
    val restored = given && !now.shows
    val shows = now.shows || restored
    // On its side a phone's keyboard leaves room for the bar or for what is typed: the bar waits.
    val density = LocalDensity.current
    val keyboard = WindowInsets.ime
    val height = LocalWindowInfo.current.containerSize.height
    val cramped by remember(density, keyboard, height) { derivedStateOf { keyboard.getBottom(density).let { it > 0 && height - it < with(density) { 280.dp.roundToPx() } } } }
    val there by animateFloatAsState(if (shows && !cramped) 1f else 0f, tween(BAR_MS), label = "bar")
    // On its way out it is what it was at last.
    val last = remember { arrayOf(now) }
    if (now.shows) last[0] = now
    val back = remember { arrayOf(false) }
    if (shows) back[0] = restored
    // What is told once it is saved takes its place at once.
    val leaves = LocalBarLeaves.current
    val gone = !shows || now.busy
    SideEffect { leaves(gone) }
    if (there == 0f) return
    val it = last[0]
    val colors = Data.colors
    val room = aboveTabBar()
    // It comes up from behind the edge over the tabs and goes down there again as it is: nothing of
    // the page shows through it, nor it through the tabs.
    Box(Modifier.fillMaxWidth().washBottom(wash).windowInsetsPadding(room.only(WindowInsetsSides.Horizontal + WindowInsetsSides.Bottom)).clipToBounds()) {
        Column(
            Modifier.fillMaxWidth().layout { measurable, constraints ->
                val bar = measurable.measure(constraints)
                layout(bar.width, (bar.height * there).roundToInt()) { bar.place(0, 0) }
            }.padding(horizontal = FormMargin, vertical = 10.dp),
        ) {
            over()
            val message = it.message.takeIf { !back[0] }
            val said = remember { arrayOf("") }
            message?.let { m -> said[0] = m }
            AnimatedVisibility(message != null) {
                Text(
                    said[0], Modifier.fillMaxWidth().padding(bottom = 8.dp).semantics { liveRegion = LiveRegionMode.Polite },
                    style = MaterialTheme.typography.bodySmall, color = colors.t3, maxLines = 3, overflow = TextOverflow.Ellipsis, textAlign = TextAlign.Center,
                )
            }
            Crossfade(back[0], animationSpec = tween(160), label = "restored") { asItWas ->
                if (asItWas) Box(Modifier.fillMaxWidth().heightIn(min = 48.dp), contentAlignment = Alignment.Center) {
                    Text(tr(S.restored), Modifier.semantics { liveRegion = LiveRegionMode.Polite }, style = MaterialTheme.typography.bodyLarge, color = colors.t3)
                } else Buttons(it, enabled = now.shows && !now.busy) { if (it.stays) given = true }
            }
        }
    }
}

@Composable
private fun Buttons(a: EditActions, enabled: Boolean, gaveUp: () -> Unit) {
    val colors = Data.colors
    Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(10.dp), verticalAlignment = Alignment.CenterVertically) {
        val size = Modifier.heightIn(min = 48.dp)
        a.discard?.let { discard -> CapsuleButton({ discard(); gaveUp() }, size, enabled = enabled, dimmed = a.busy) { Text(tr(S.don_t_save), maxLines = 1) } }
        Spacer(Modifier.weight(1f))
        if (a.apply != null || a.always != null) {
            var open by remember { mutableStateOf(false) }
            Box {
                Box(
                    Modifier.alpha(if (a.ready && !a.busy) 1f else 0.5f).clip(CircleShape).background(colors.control)
                        .clickable(enabled && a.ready, role = Role.Button) { open = true }.size(48.dp),
                    contentAlignment = Alignment.Center,
                ) { Icon(Icons.Outlined.Schedule, contentDescription = tr(S.duration), Modifier.size(22.dp), tint = colors.t1) }
                Menu(expanded = open, onDismissRequest = { open = false }) {
                    a.apply?.let { apply -> Duration.entries.forEach { d -> MenuItem(tr(S.apply_for, d.label)) { open = false; apply(d) } } }
                    a.always?.let { always -> MenuItem(Phrase.message("reroute_always")) { open = false; always() } }
                }
            }
        }
        val keyboard = LocalSoftwareKeyboardController.current
        CapsuleButton(
            // Whatever is told then stands where the keyboard was.
            { keyboard?.hide(); a.save() }, size.semantics { if (a.busy) stateDescription = tr(S.working) }, prominent = true, enabled = enabled && a.ready, dimmed = !a.ready && !a.busy,
        ) {
            if (a.busy) CircularProgressIndicator(Modifier.size(18.dp), color = colors.onAccent, strokeWidth = 2.dp)
            Text(a.title, maxLines = 1)
        }
    }
}
