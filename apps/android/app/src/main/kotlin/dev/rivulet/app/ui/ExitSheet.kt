package dev.rivulet.app.ui

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.Check
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import dev.rivulet.app.logic.Labels
import dev.rivulet.app.model.KernelStore
import kotlinx.coroutines.launch

/** Where connections can be sent, by kind: groups, what else the configuration has, and the nodes
 * of each subscription. One tap chooses. What is no outbound but among them, [label] calls. [whole]: as high as they need at once. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun ExitSheet(store: KernelStore, title: String, choices: List<Pair<String, List<String>>>, current: String?, dismiss: () -> Unit, label: (String) -> String = Labels::outbound, whole: Boolean = false, choose: (String) -> Unit) {
    // As they were when the sheet opened, so that nothing moves under the finger.
    val all = remember { choices }
    var query by remember { mutableStateOf("") }
    val shown = query.trim().let { q -> all.map { (part, tags) -> part to tags.filter { q.isEmpty() || label(it).contains(q, ignoreCase = true) } }.filter { it.second.isNotEmpty() } }
    val colors = Data.colors
    val state = rememberSheet(whole)
    val scope = rememberCoroutineScope()
    var chosen by remember { mutableStateOf<String?>(null) }
    Sheet({ if (chosen == null) dismiss() }, state, colors.card) {
        Column(Modifier.padding(horizontal = PageInset).padding(bottom = 6.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
            Text(title, style = MaterialTheme.typography.titleLarge, color = colors.t1, maxLines = 1, overflow = TextOverflow.MiddleEllipsis)
            if (all.sumOf { it.second.size } > SEARCHED) FindField(query, prompt = tr(S.search_outbounds)) { query = it }
        }
        LazyColumn(Modifier.fillMaxWidth().heightIn(min = 320.dp)) {
            for ((part, tags) in shown) {
                item(key = "part:$part") { SheetLabel(part) }
                val source = store.summary.subscriptions.filter { it == part }
                items(tags, key = { it }) { tag ->
                    val on = tag == (chosen ?: current)
                    Row(
                        Modifier.fillMaxWidth().clickable(enabled = chosen == null) {
                            // What it is chosen for has it before the sheet has left.
                            chosen = tag
                            choose(tag)
                            scope.launch { state.hide() }.invokeOnCompletion { dismiss() }
                        }.semantics { selected = on }.heightIn(min = 50.dp).padding(horizontal = PageInset, vertical = 6.dp),
                        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp),
                    ) {
                        Text(
                            shortName(label(tag), source), Modifier.weight(1f), style = MaterialTheme.typography.bodyLarge,
                            color = if (on) colors.accentText else colors.t1, maxLines = 1, overflow = TextOverflow.MiddleEllipsis,
                        )
                        store.selected(tag)?.let { Text(shortName(Labels.outbound(it), store.summary.subscriptions), Modifier.weight(1f), textAlign = TextAlign.End, style = MaterialTheme.typography.bodyMedium, color = colors.t3, maxLines = 1, overflow = TextOverflow.MiddleEllipsis) }
                            ?: store.latency(tag)?.let { LatencyLabel(it) }
                        if (on) Icon(Icons.Outlined.Check, contentDescription = null, Modifier.size(18.dp), tint = colors.accentText)
                    }
                }
            }
            if (shown.isEmpty()) item(key = "none") {
                Text(tr(S.no_results), Modifier.padding(horizontal = PageInset, vertical = 24.dp), style = MaterialTheme.typography.bodyMedium, color = colors.t3)
            }
        }
    }
}

/** With how many choices a search is of use. */
private const val SEARCHED = 12
