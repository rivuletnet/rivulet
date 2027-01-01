package dev.rivulet.app.ui

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.ContentCopy
import androidx.compose.material.icons.outlined.FactCheck
import androidx.compose.material.icons.outlined.FilterList
import androidx.compose.material.icons.outlined.Info
import androidx.compose.material.icons.outlined.UnfoldMore
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.dp
import androidx.navigation.NavHostController
import dev.rivulet.app.logic.Explanation
import dev.rivulet.app.logic.FlowFacts
import dev.rivulet.app.logic.FlowRow
import dev.rivulet.app.logic.InsightConnections.Show
import dev.rivulet.app.logic.LinkFacts
import dev.rivulet.app.logic.LinkKey
import dev.rivulet.app.logic.LinkPoint
import dev.rivulet.app.logic.LinkTrace
import dev.rivulet.app.logic.record
import dev.rivulet.app.model.InsightMode
import dev.rivulet.app.model.KernelStore
import dev.rivulet.app.model.LinkInvestigation

private enum class LinkSheet { Rule, Record }

/** The connection a list has open: what it took and what it cost, or two records of the same
 * target beside each other. */
@Composable
internal fun LinkPage(ways: InsightWays, state: LinkInvestigation, nav: NavHostController) {
    val model = ways.insight
    val flows = model.flows
    Reading(model)
    val back = rememberBack(nav)
    val opened = state.opened
    // Nothing is open once the process ended in the background: back to the list.
    if (opened == null) return LaunchedEffect(Unit) { back.go() }
    val naming = remember(model.store.flowGeneration, model.store.flowRoles(), flows.rulesGeneration, flows.pastRules, model.discovery.problems) { model.namingThen }
    val latest = flows.rows.firstOrNull { it.id == opened.row.id && it.record == opened.id }
    LaunchedEffect(latest, naming) { latest?.let { state.refresh(LinkTrace(it, naming)) } }
    LaunchedEffect(opened.id) { if (state.paused == null) flows.loadTiming(opened.row) }
    val other = state.other?.copy(naming = naming)
    val shown = other ?: opened.copy(naming = naming)
    LaunchedEffect(opened.id, other?.id, flows.rulesGeneration, model.store.connectionEpoch) {
        flows.recall(opened.row)
        other?.let { flows.recall(it.row) }
    }
    var sheet: LinkSheet? by remember { mutableStateOf(null) }
    val narrow = { point: LinkPoint -> state.follow(point, shown); back.go() }
    SubScaffold(InsightMode.Links.title, nav, actions = {
        MoreMenu(tr(S.connection_actions)) { close ->
            LinkActions(ways, state, shown, narrow, close)
            MenuItem(tr(S.check_rules), Icons.Outlined.FactCheck) { close(); sheet = LinkSheet.Rule }
            MenuItem(tr(S.full_record), Icons.Outlined.Info) { close(); sheet = LinkSheet.Record }
        }
    }) { padding ->
        val facts = remember(opened, other, naming) { LinkFacts(opened.copy(naming = naming), other, model.store::networkName) }
        ReadingPage(padding) {
            item(key = "head") { Box(Modifier.inset()) { Head(shown) } }
            item(key = "compare") {
                Row(Modifier.inset().padding(top = 12.dp).fillMaxWidth(), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                    if (other != null) {
                        Text(tr(S.compare_with, opened.row.id), Modifier.weight(1f), style = MaterialTheme.typography.bodyMedium.tabular, color = Data.colors.t2)
                        TextButton(onClick = { state.other = null }) { Text(tr(S.end_comparison)) }
                    } else {
                        val reply = remember(opened.id, flows.rows, state.paused) { LinkInvestigation.comparable(opened.row, state.paused?.rows ?: flows.rows) }
                        if (reply != null) QuietButton(onClick = { state.other = LinkTrace(reply, naming) }) { Text(tr(S.compare_same_destination)) }
                    }
                }
            }
            facts.sections.forEach { section ->
                item(key = section.title) { SectionTitle(section.title, opened, other) }
                section.fields.forEachIndexed { i, field ->
                    item(key = section.title + i) { FieldRow(ways, field, other != null, last = i == section.fields.lastIndex, narrow) }
                }
            }
        }
    }
    when (sheet) {
        null -> Unit
        LinkSheet.Rule -> RuleCheck(ways, shown) { sheet = null }
        LinkSheet.Record -> RecordSheet(ways, shown.row) { sheet = null }
    }
}

@Composable
private fun Head(trace: LinkTrace) {
    val colors = Data.colors
    val row = trace.row
    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
        SelectionContainer {
            Text(row.targetAddress, Modifier.semantics { heading() }, style = MaterialTheme.typography.titleLarge.copy(fontWeight = FontWeight.SemiBold), color = colors.t1)
        }
        val style = MaterialTheme.typography.bodyMedium.tabular
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
            if (trace.status == Show.Active) Box(Modifier.size(7.dp).background(colors.ok, CircleShape))
            val (words, ink) = when (trace.status) {
                Show.Failed -> FlowFacts.failureWords(row, trace.direct) to if (trace.trouble == null) colors.t2 else colors.danger
                Show.Rejected -> tr(S.blocked) to colors.reject
                Show.Active -> row.result to colors.t2
                Show.All -> (row.ending ?: tr(S.ended)) to colors.t3
            }
            androidx.compose.foundation.layout.FlowRow(Modifier.weight(1f, fill = false), horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                Text(words, style = style, color = ink)
                trace.slow?.let { Text(it, style = style, color = colors.reject) }
            }
            Protocol(row)
            Text("#${row.id}", style = style, color = colors.t3, maxLines = 1)
        }
        if (!row.fellBack && (trace.status == Show.Rejected || !row.endError.isNullOrEmpty())) {
            FlowFacts.raw(row)?.let { SelectionContainer { Text(it, style = style, color = colors.t2) } }
        }
    }
}

/** Transport is the fallback. A port number alone is not a protocol observation. */
@Composable
private fun Protocol(row: FlowRow) {
    val colors = Data.colors
    val label = (row.sniff?.protocol ?: row.network.raw).uppercase()
    val tint: Color = when (label) {
        "TLS" -> colors.upText
        "TCP", "HTTP" -> colors.downText
        "QUIC" -> colors.reject
        "UDP" -> colors.legLocal
        else -> colors.t3
    }
    Text(
        label, Modifier.background(tint.copy(alpha = 0.13f), RoundedCornerShape(4.dp)).padding(horizontal = 5.dp, vertical = 1.dp),
        style = MaterialTheme.typography.labelSmall, fontWeight = FontWeight.SemiBold, color = tint, maxLines = 1,
    )
}

/** A section's name, over the numbers of the two records when they are compared. */
@Composable
private fun SectionTitle(title: String, opened: LinkTrace, other: LinkTrace?) {
    Row(Modifier.inset().fillMaxWidth().padding(top = 22.dp, bottom = 4.dp), verticalAlignment = Alignment.Bottom) {
        Text(title, Modifier.weight(if (other == null) 1f else 0.34f).semantics { heading() }, style = MaterialTheme.typography.titleSmall.copy(fontWeight = FontWeight.SemiBold), color = Data.colors.t1)
        if (other != null) for (trace in listOf(opened, other)) {
            Text("#${trace.row.id}", Modifier.weight(0.33f), style = MaterialTheme.typography.bodySmall.tabular, color = Data.colors.t3, textAlign = TextAlign.End, maxLines = 1)
        }
    }
}

@Composable
private fun FieldRow(ways: InsightWays, field: LinkFacts.Field, compared: Boolean, last: Boolean, narrow: (LinkPoint) -> Unit) {
    val name = @Composable { modifier: Modifier -> Text(field.title, modifier, style = MaterialTheme.typography.bodyMedium, color = Data.colors.t3) }
    val frame = Modifier.inset().partRow(last = last).fillMaxWidth().heightIn(min = 44.dp).padding(vertical = 6.dp)
    when {
        veryLarge -> Column(frame, verticalArrangement = Arrangement.spacedBy(3.dp)) {
            name(Modifier)
            ValueCell(ways, field.value, field.address, compared, false, narrow)
            if (compared) ValueCell(ways, field.other, field.address, true, field.changed, narrow)
        }
        compared -> Row(frame, verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
            name(Modifier.weight(0.34f))
            Box(Modifier.weight(0.33f), contentAlignment = Alignment.CenterEnd) { ValueCell(ways, field.value, field.address, true, false, narrow) }
            Box(Modifier.weight(0.33f), contentAlignment = Alignment.CenterEnd) { ValueCell(ways, field.other, field.address, true, field.changed, narrow) }
        }
        else -> Row(frame, verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(16.dp)) {
            name(Modifier)
            Box(Modifier.weight(1f), contentAlignment = Alignment.CenterEnd) { ValueCell(ways, field.value, field.address, false, false, narrow) }
        }
    }
}

/** A value: an app, a site or an outbound leads to its page, another part to what shares it. */
@Composable
private fun ValueCell(ways: InsightWays, value: LinkFacts.Value?, address: Boolean, compared: Boolean, changed: Boolean, narrow: (LinkPoint) -> Unit) {
    val colors = Data.colors
    val style = MaterialTheme.typography.bodyMedium.copy(
        fontWeight = if (changed) FontWeight.Medium else FontWeight.Normal, textAlign = if (veryLarge) TextAlign.Start else TextAlign.End,
        fontFamily = if (address) FontFamily.Monospace else null,
    ).tabular
    val ink = if (changed) colors.accentText else colors.t1
    when (value) {
        null -> Text("—", style = style, color = colors.t4)
        is LinkFacts.Value.Text -> SelectionContainer { Text(value.text, style = style, color = ink) }
        is LinkFacts.Value.Point -> {
            val point = value.point
            val leads = point.id.axis == LinkKey.Axis.Source || point.id.axis == LinkKey.Axis.Site || point.id.axis == LinkKey.Axis.Exit && point.id != LinkKey.blocked
            var menu by remember { mutableStateOf(false) }
            Box {
                Row(
                    Modifier.clip(RoundedCornerShape(6.dp)).clickable(role = Role.Button) { if (leads) ways.choose(point) else menu = true }.heightIn(min = 32.dp),
                    verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(4.dp),
                ) {
                    Text(point.title, Modifier.weight(1f, fill = false), style = style, color = ink, maxLines = 3, overflow = TextOverflow.Ellipsis)
                    if (!compared) { if (leads) Chevron() else Icon(Icons.Outlined.UnfoldMore, contentDescription = null, Modifier.size(16.dp), tint = colors.t4) }
                }
                val context = LocalContext.current
                Menu(expanded = menu, onDismissRequest = { menu = false }) {
                    MenuItem(tr(S.related_connections_only), Icons.Outlined.FilterList) { menu = false; narrow(point) }
                    PinItem(ways.insight, point) { menu = false }
                    MenuItem(tr(S.copy_name), Icons.Outlined.ContentCopy) { menu = false; copy(context, tr(S.name_label), point.title) }
                }
            }
        }
    }
}

// MARK: Over the page

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun RecordSheet(ways: InsightWays, row: FlowRow, dismiss: () -> Unit) {
    val readings = ways.readings
    DisposableEffect(readings) {
        readings.attach()
        onDispose { readings.detach() }
    }
    Sheet(dismiss, color = Data.colors.card) {
        Column(Modifier.verticalScroll(rememberScrollState()).padding(bottom = 24.dp)) { FlowSheet(ways.insight.sheet(row, readings.outbounds), row) }
    }
}

/** The rule a connection took then, and what the configuration would do with it now. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun RuleCheck(ways: InsightWays, trace: LinkTrace, dismiss: () -> Unit) {
    val colors = Data.colors
    val model = ways.insight
    var answer: Result<Explanation>? by remember(trace.id) { mutableStateOf(null) }
    LaunchedEffect(trace.id) { answer = model.flows.explain(trace.row) }
    Sheet(dismiss, color = colors.card) {
        Column(Modifier.verticalScroll(rememberScrollState()).padding(horizontal = PageInset).padding(bottom = 24.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            val body = MaterialTheme.typography.bodyMedium
            Text(tr(S.rule_matched_then), style = MaterialTheme.typography.labelLarge, color = colors.t3)
            Text(trace.rule.title + " → " + trace.exit.title, style = MaterialTheme.typography.bodyLarge, color = colors.t1)
            Hairline(Modifier.padding(vertical = 6.dp))
            Text(tr(S.current_configuration_preview) + trace.host.title, style = MaterialTheme.typography.labelLarge, color = colors.t3)
            val now = answer ?: return@Column CircularProgressIndicator(Modifier.size(20.dp), strokeWidth = 2.dp)
            now.onFailure { Text(KernelStore.message(it), style = body, color = colors.danger) }
            now.onSuccess { e ->
                Text(
                    buildAnnotatedString {
                        e.matched?.let { withStyle(SpanStyle(color = colors.accentText)) { append(it.name) } }
                        outcome(model.store, e)?.let { if (e.matched != null) append(" → "); append(it) }
                    },
                    style = MaterialTheme.typography.bodyLarge, color = colors.t1,
                )
                Judged(e)
            }
        }
    }
}
