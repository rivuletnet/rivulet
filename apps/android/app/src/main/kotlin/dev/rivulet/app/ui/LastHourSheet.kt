package dev.rivulet.app.ui

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import dev.rivulet.app.logic.ConclusionText
import dev.rivulet.app.logic.Conclusions
import dev.rivulet.app.logic.Format
import dev.rivulet.app.logic.HomeNotice
import dev.rivulet.app.logic.LastHour
import dev.rivulet.app.model.KernelStore
import dev.rivulet.app.model.LastHourModel
import dev.rivulet.control.ConclusionEnd
import dev.rivulet.control.TimelineEntry
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

/** The device's last hour, from the bottom of the screen: a tap on an event leads to what it is
 * about. What still holds is among the [notices]. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun LastHourSheet(model: LastHourModel, store: KernelStore, notices: List<HomeNotice>, open: (TimelineEntry) -> Unit) {
    if (!model.shown) return
    val state = rememberSheet()
    val scope = rememberCoroutineScope()
    val colors = Data.colors
    // What begins or ends is listed at once.
    LaunchedEffect(store.conclusions, store.status.isOpen) {
        while (true) {
            model.read()
            delay(AGAIN_MS)
        }
    }
    // One is enough: the sheet is on its way out.
    var chosen by remember { mutableStateOf(false) }
    Sheet(model::close, state, colors.card) {
        Text(
            tr(S.last_hour), Modifier.fillMaxWidth().padding(horizontal = PageInset).padding(bottom = 6.dp).semantics { heading() },
            style = MaterialTheme.typography.titleLarge, color = colors.t1,
        )
        val timeline = model.timeline
        if (timeline == null) {
            Box(Modifier.fillMaxWidth().navigationBarsPadding().padding(vertical = 48.dp), contentAlignment = Alignment.Center) {
                if (model.failed) Quiet(tr(S.events_temporarily_unavailable)) else CircularProgressIndicator(Modifier.size(24.dp), strokeWidth = 2.dp)
            }
            return@Sheet
        }
        val lines = remember(timeline, model.history, notices) {
            LastHour.lines(timeline, System.currentTimeMillis(), store.info?.network?.id, notices.mapTo(mutableSetOf()) { it.id }, model.history, store::networkName)
        }
        if (lines.isEmpty()) {
            Box(Modifier.fillMaxWidth().navigationBarsPadding().padding(vertical = 48.dp), contentAlignment = Alignment.Center) { Quiet(tr(S.no_events_in_the_last_hour)) }
            return@Sheet
        }
        LazyColumn(Modifier.fillMaxWidth().navigationBarsPadding().padding(bottom = 8.dp)) {
            itemsIndexed(lines) { i, line ->
                if (i > 0) Hairline(Modifier.padding(horizontal = PageInset))
                Event(line) {
                    if (chosen) return@Event
                    chosen = true
                    scope.launch { state.hide() }.invokeOnCompletion {
                        model.close()
                        open(line.entry)
                    }
                }
            }
        }
    }
}

@Composable
private fun Quiet(text: String) = Text(text, style = MaterialTheme.typography.bodyMedium, color = Data.colors.t3)

/** When it was or ended, what it was, and how long it held. */
@Composable
private fun Event(line: Conclusions.Recent, open: () -> Unit) {
    val colors = Data.colors
    val end = line.endMs
    Row(Modifier.fillMaxWidth().clickable(onClick = open).padding(horizontal = PageInset, vertical = 12.dp), horizontalArrangement = Arrangement.spacedBy(12.dp)) {
        Text(Format.minuteClock(end ?: line.startMs), Modifier.alignByBaseline(), style = MaterialTheme.typography.bodySmall.tabular, color = colors.t3)
        Column(Modifier.weight(1f).alignByBaseline(), verticalArrangement = Arrangement.spacedBy(3.dp)) {
            Text(line.text, style = MaterialTheme.typography.bodyMedium, color = colors.t1)
            line.detail?.let { Text(it, style = MaterialTheme.typography.bodySmall, color = colors.t3) }
            if (end != null && end >= line.startMs) {
                val minutes = (end - line.startMs) / 60_000
                Text(if (minutes == 0L) tr(S.lasted_less_than_min) else tr(S.lasted_min, minutes), style = MaterialTheme.typography.bodySmall.tabular, color = colors.t3)
            }
        }
        if (end != null) {
            Text(
                if (line.entry.ended == ConclusionEnd.Recovered) ConclusionText.end(ConclusionEnd.Recovered) else tr(S.ended),
                Modifier.alignByBaseline(), style = MaterialTheme.typography.bodySmall, color = colors.t3,
            )
        }
    }
}

private const val AGAIN_MS = 15_000L
