package dev.rivulet.app.ui

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.Close
import androidx.compose.material.icons.outlined.Info
import androidx.compose.material.icons.outlined.KeyboardArrowDown
import androidx.compose.material.icons.outlined.RemoveCircleOutline
import androidx.compose.material.icons.rounded.CheckCircle
import androidx.compose.material.icons.rounded.Error
import androidx.compose.material.icons.rounded.Warning
import androidx.compose.material3.Button
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import dev.rivulet.app.logic.DiagnoseEventGroup
import dev.rivulet.app.logic.DiagnoseRow
import dev.rivulet.app.logic.DiagnoseVerdict
import dev.rivulet.app.logic.Format
import dev.rivulet.app.logic.Labels
import dev.rivulet.app.logic.Phrase
import dev.rivulet.app.model.DiagnoseModel
import dev.rivulet.control.DiagnoseEvent
import dev.rivulet.control.DiagnoseNetwork

/**
 * Why a destination does or does not work (`diagnose.run`, the Apple apps' `DiagnosePage`): the
 * target and the transport above, the answer in one line and where the time went below, then the
 * five steps behind it (接管, DNS, 路由, 试连, 事件), each with its key value and time, and the
 * timeline.
 */
@Composable
fun DiagnoseScreen(model: DiagnoseModel, contentPadding: PaddingValues) {
    val d = model.result
    Column(Modifier.fillMaxSize().padding(top = contentPadding.calculateTopPadding())) {
        DiagnoseBar(model)
        if (d == null) {
            Box(Modifier.fillMaxSize().padding(bottom = contentPadding.calculateBottomPadding()), contentAlignment = Alignment.Center) {
                if (model.running) {
                    CircularProgressIndicator()
                } else {
                    Column(horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(12.dp)) {
                        Icon(ObjectIcons.Diagnose, contentDescription = null, tint = Data.colors.t4, modifier = Modifier.size(48.dp))
                        model.error?.let { Text(it, color = Data.colors.danger, style = MaterialTheme.typography.bodyMedium, modifier = Modifier.padding(horizontal = 32.dp)) }
                    }
                }
            }
            return@Column
        }
        val events = model.events
        // One that failed opens with the step that did.
        var stepped by remember(d) { mutableStateOf(model.verdict?.state == DiagnoseRow.State.Failed) }
        LazyColumn(
            Modifier.alpha(if (model.running) 0.5f else 1f),
            contentPadding = PaddingValues(start = 16.dp, end = 16.dp, top = 4.dp, bottom = contentPadding.calculateBottomPadding() + 16.dp),
            verticalArrangement = Arrangement.spacedBy(16.dp),
        ) {
            model.error?.let { e ->
                item(key = "error") {
                    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        Icon(Icons.Rounded.Error, contentDescription = null, tint = Data.colors.danger, modifier = Modifier.size(18.dp))
                        Text(e, color = Data.colors.danger, style = MaterialTheme.typography.bodyMedium)
                    }
                }
            }
            item(key = "verdict") {
                Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                    Row(Modifier.padding(horizontal = 4.dp), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        Text(d.target, style = MaterialTheme.typography.titleSmall, maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f, fill = false))
                        Caption(if (d.network == DiagnoseNetwork.Udp) "UDP" else "TCP")
                    }
                    model.verdict?.let { RaisedCard(Modifier.fillMaxWidth()) { Verdict(it) } }
                }
            }
            item(key = "steps") {
                RaisedCard(Modifier.fillMaxWidth()) {
                    val turn by animateFloatAsState(if (stepped) 180f else 0f, label = "chevron")
                    Row(
                        Modifier.fillMaxWidth().heightIn(min = 52.dp).clickable { stepped = !stepped }.padding(start = 16.dp, end = 12.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Text(tr(S.details), Modifier.weight(1f), style = MaterialTheme.typography.bodyLarge)
                        Icon(Icons.Outlined.KeyboardArrowDown, contentDescription = null, tint = Data.colors.t4, modifier = Modifier.size(20.dp).rotate(turn))
                    }
                    if (stepped) model.rows.forEach { row ->
                        Hairline(Modifier.padding(start = 44.dp))
                        // Keyed by the result, so a new run opens its own failed steps.
                        androidx.compose.runtime.key(d, row.step) { StepRow(row) }
                    }
                }
            }
            if (stepped && (events.isNotEmpty() || model.eventFilter.isNotEmpty())) {
                item(key = "timeline") { Timeline(model, events) }
            }
        }
    }
}

/** Whether the destination opens and what took the time, above the parts of the way. */
@Composable
private fun Verdict(verdict: DiagnoseVerdict) {
    val way = verdict.way
    Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(14.dp)) {
        Row(horizontalArrangement = Arrangement.spacedBy(10.dp)) {
            StepStateIcon(verdict.state)
            Text(verdict.text, style = MaterialTheme.typography.titleMedium.tabular, fontWeight = FontWeight.SemiBold)
        }
        if (way != null) {
            Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                Text(tr(S.outbound), style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
                Text(Labels.outbound(way.outbound), style = MaterialTheme.typography.bodyMedium)
            }
            if (way.segments.orEmpty().size > 1) WayTimes(way, slowIn = null)
        }
    }
}

/** The target, `TCP | UDP` and 运行. */
@Composable
private fun DiagnoseBar(model: DiagnoseModel) {
    Column(Modifier.padding(horizontal = 16.dp, vertical = 8.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
        Field(
            value = model.target, onValueChange = { model.target = it }, singleLine = true, modifier = Modifier.fillMaxWidth(),
            placeholder = { Text("example.com:443") },
            keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri, imeAction = ImeAction.Go, autoCorrectEnabled = false),
            keyboardActions = KeyboardActions(onGo = { if (model.canRun) model.run() }),
            trailingIcon = { if (model.target.isNotEmpty()) IconButton(onClick = { model.target = "" }) { Icon(Icons.Outlined.Close, contentDescription = tr(S.clear)) } },
        )
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
            Segments(listOf<DiagnoseNetwork>(DiagnoseNetwork.Tcp, DiagnoseNetwork.Udp), model.network, { if (it == DiagnoseNetwork.Udp) "UDP" else "TCP" }) { model.network = it }
            Spacer(Modifier.weight(1f))
            Button(onClick = model::run, enabled = model.canRun, modifier = Modifier.widthIn(min = 96.dp)) {
                if (model.running) {
                    CircularProgressIndicator(Modifier.size(18.dp), strokeWidth = 2.dp, color = MaterialTheme.colorScheme.onPrimary)
                } else {
                    Text(tr(S.run))
                }
            }
        }
    }
}

/** One step: state, name, key value, time; the details when expanded. A failed step opens with
 * its cause. */
@Composable
private fun StepRow(row: DiagnoseRow) {
    val colors = Data.colors
    var expanded by remember { mutableStateOf(row.state == DiagnoseRow.State.Failed) }
    val canExpand = row.details.isNotEmpty()
    val turn by animateFloatAsState(if (expanded) 180f else 0f, label = "chevron")
    Column {
        Row(
            Modifier.fillMaxWidth().heightIn(min = 52.dp)
                .then(if (canExpand) Modifier.clickable { expanded = !expanded } else Modifier)
                .padding(start = 14.dp, end = 12.dp, top = 10.dp, bottom = 10.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            StepStateIcon(row.state)
            Spacer(Modifier.width(12.dp))
            Text(row.step.title, style = MaterialTheme.typography.bodyLarge, fontWeight = FontWeight.Medium, modifier = Modifier.width(44.dp))
            Text(
                row.value, style = MaterialTheme.typography.bodyMedium.tabular, maxLines = 1, overflow = TextOverflow.MiddleEllipsis,
                color = if (row.state == DiagnoseRow.State.Failed) colors.danger else MaterialTheme.colorScheme.onSurfaceVariant,
                modifier = Modifier.weight(1f),
            )
            if (row.step != DiagnoseRow.Step.Events && row.state != DiagnoseRow.State.Skipped) {
                Spacer(Modifier.width(8.dp))
                Text(row.elapsed, style = MaterialTheme.typography.bodyMedium.tabular, color = MaterialTheme.colorScheme.onSurfaceVariant)
            }
            Box(Modifier.width(28.dp), contentAlignment = Alignment.CenterEnd) {
                if (canExpand) Icon(Icons.Outlined.KeyboardArrowDown, contentDescription = null, tint = colors.t4, modifier = Modifier.size(20.dp).rotate(turn))
            }
        }
        AnimatedVisibility(expanded && canExpand) {
            Column(Modifier.padding(start = 44.dp, end = 16.dp, bottom = 12.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                row.details.forEach { DetailLine(it) }
            }
        }
    }
}

/** A detail: label and value; the kernel's own words under it on a tap, when they say more. */
@Composable
private fun DetailLine(d: DiagnoseRow.Detail) {
    var open by remember { mutableStateOf(false) }
    Column(Modifier.then(if (d.help != null) Modifier.clickable { open = !open } else Modifier)) {
        Row(verticalAlignment = Alignment.Top) {
            Text(d.label, style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.width(72.dp))
            Text(d.value, style = MaterialTheme.typography.bodyMedium.tabular, modifier = Modifier.weight(1f))
            if (d.help != null) {
                Icon(Icons.Outlined.Info, contentDescription = null, tint = if (open) Data.colors.accent else Data.colors.t4, modifier = Modifier.padding(start = 6.dp).size(16.dp))
            }
        }
        AnimatedVisibility(open && d.help != null) {
            Caption(d.help.orEmpty(), maxLines = 6, modifier = Modifier.padding(start = 72.dp, top = 2.dp))
        }
    }
}

@Composable
private fun StepStateIcon(state: DiagnoseRow.State) {
    val colors = Data.colors
    val (icon: ImageVector, tint: Color, label: String) = when (state) {
        DiagnoseRow.State.Ok -> Triple(Icons.Rounded.CheckCircle, colors.ok, tr(S.passed))
        DiagnoseRow.State.Warning -> Triple(Icons.Rounded.Warning, colors.temporary, tr(S.warning))
        DiagnoseRow.State.Failed -> Triple(Icons.Rounded.Error, colors.danger, tr(S.failed))
        DiagnoseRow.State.Skipped -> Triple(Icons.Outlined.RemoveCircleOutline, colors.t4, tr(S.skip))
    }
    Icon(icon, contentDescription = label, tint = tint, modifier = Modifier.size(20.dp))
}

/** Related events, newest first, filtered by what they are about. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun Timeline(model: DiagnoseModel, events: List<DiagnoseEvent>) {
    val colors = Data.colors
    Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
        Text(Phrase.word("state_store.timeline"), style = MaterialTheme.typography.titleSmall, color = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.padding(horizontal = 4.dp))
        FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            model.eventGroups.forEach { g ->
                ToggleChip(selected = g in model.eventFilter, onClick = { model.toggle(g) }, label = { Text(g.title) })
            }
        }
        RaisedCard(Modifier.fillMaxWidth()) {
            if (events.isEmpty()) {
                Caption(tr(S.no_matching_events), modifier = Modifier.padding(16.dp))
            }
            events.forEachIndexed { i, e ->
                if (i > 0) Hairline(Modifier.padding(start = 16.dp))
                EventLine(e)
            }
        }
    }
}

@Composable
private fun EventLine(e: DiagnoseEvent) {
    val colors = Data.colors
    val problem = DiagnoseEventGroup.isProblem(e.kind)
    var open by remember { mutableStateOf(false) }
    val line = DiagnoseEventGroup.message(e)
    // The kernel's own words, on a tap (the Apple apps' tooltip); nearly every event has them,
    // so no mark says so.
    val more = e.message.takeIf { it != line && it.isNotBlank() }
    Column(
        Modifier.fillMaxWidth().then(if (more != null) Modifier.clickable { open = !open } else Modifier)
            .padding(horizontal = 16.dp, vertical = 10.dp),
        verticalArrangement = Arrangement.spacedBy(4.dp),
    ) {
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            Text(Format.clock(e.atMs), style = MaterialTheme.typography.bodySmall.tabular, color = MaterialTheme.colorScheme.onSurfaceVariant)
            Text(
                DiagnoseEventGroup.label(e.kind), style = MaterialTheme.typography.labelSmall,
                color = if (problem) colors.danger else colors.t3,
                modifier = Modifier.clip(CircleShape).background(if (problem) colors.danger.copy(alpha = 0.12f) else colors.fill).padding(horizontal = 7.dp, vertical = 2.dp),
            )
        }
        // A network change has no line of its own: the label says it.
        if (line.isNotEmpty()) {
            Text(line, style = MaterialTheme.typography.bodyMedium, color = if (problem) colors.danger else MaterialTheme.colorScheme.onSurface, maxLines = 3, overflow = TextOverflow.Ellipsis)
        }
        AnimatedVisibility(open && more != null) { Caption(more.orEmpty(), maxLines = 6) }
    }
}
