package dev.rivulet.app.ui

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.outlined.AltRoute
import androidx.compose.material.icons.rounded.Warning
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.layout.FirstBaseline
import androidx.compose.ui.layout.LastBaseline
import androidx.compose.ui.layout.Layout
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import dev.rivulet.app.logic.ConclusionText
import dev.rivulet.app.logic.Conclusions
import dev.rivulet.app.logic.Format
import dev.rivulet.app.logic.HomeData
import dev.rivulet.app.logic.HomeReadings
import dev.rivulet.app.logic.Insight
import dev.rivulet.app.logic.LinkKey
import dev.rivulet.app.logic.NetworkText
import dev.rivulet.app.logic.Phrase
import dev.rivulet.app.model.KernelStore
import dev.rivulet.app.model.RulesModel
import dev.rivulet.app.model.subtitle
import dev.rivulet.app.vpn.VpnLink
import dev.rivulet.control.ConclusionLevel
import dev.rivulet.control.ConclusionObjectKind
import dev.rivulet.control.InsightSubjectKind
import dev.rivulet.control.SiteKey

/** The network in use on a panel: its name and families, then direct connecting over what is usual,
 * with the kernel's memory and running time at the ends of these two lines. */
@Composable
internal fun NetworkPanel(store: KernelStore, input: Insight.Input, link: VpnLink, startedAtMs: Long?, now: Long, open: (HomeTarget) -> Unit) {
    val colors = Data.colors
    val network = remember(input) { Insight.network(input) }
    val id = input.info?.network?.id
    var runtime by remember { mutableStateOf(false) }
    WhileShown { again(WEIGH_EVERY_MS) { link.weigh() } }
    if (runtime) RuntimeSheet(link, startedAtMs, now) { runtime = false }
    var details by remember { mutableStateOf(false) }
    if (details) NetworkSheet(store, input, network, { details = false }) {
        details = false
        open(HomeTarget.Discoveries(id))
    }
    val problem = network.connectSlower || input.conclusions.any { Conclusions.isProblem(it) && it.`object`.kind == ConclusionObjectKind.Network && it.`object`.name == id }
    Panel {
        Column(
            Modifier.fillMaxWidth().clickable { details = true }
                .padding(horizontal = HomeInset, vertical = 12.dp),
            verticalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Icon(networkIcon(network.kind), contentDescription = null, Modifier.size(PanelIcon), tint = if (problem) colors.reject else colors.homeCaption)
                Spacer(Modifier.width(9.dp))
                Row(Modifier.weight(1f), verticalAlignment = Alignment.CenterVertically) {
                    Text(network.name ?: tr(S.unknown_network), Modifier.weight(1f, fill = false), style = MaterialTheme.typography.titleMedium, maxLines = 1, overflow = TextOverflow.MiddleEllipsis)
                    Chevron()
                }
                Spacer(Modifier.width(8.dp))
                FamilyMarks(network)
            }
            DirectAndRuntime({ DirectLatency(network) }, link.memory ?: 0, startedAtMs, now) { runtime = true }
        }
    }
}

@Composable
private fun FamilyMarks(network: Insight.NetworkSummary) = Row(horizontalArrangement = Arrangement.spacedBy(10.dp)) {
    if (network.ipv4 != Insight.Family.Unused) FamilyMark("IPv4", network.ipv4)
    if (network.ipv6 != Insight.Family.Unused) FamilyMark(if (network.ipv6 == Insight.Family.Handled) tr(S.ipv_bypassed) else "IPv6", network.ipv6)
}

/** The network in use (the iPhone's `OverviewNetworkDetails`): its whole name, to change by a tap,
 * what connecting directly takes on it, and what the kernel concluded about it. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun NetworkSheet(store: KernelStore, input: Insight.Input, network: Insight.NetworkSummary, close: () -> Unit, discoveries: () -> Unit) {
    val colors = Data.colors
    val id = input.info?.network?.id
    Sheet(close, rememberSheet(whole = true)) {
        Column(Modifier.fillMaxWidth().padding(horizontal = 24.dp).padding(bottom = 24.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
            Text(tr(S.current_network), Modifier.semantics { heading() }, style = MaterialTheme.typography.titleMedium)
            NetworkName(store, id, network.name ?: tr(S.unknown_network), MaterialTheme.typography.bodyLarge, maxLines = 3)
            id?.let(store::network)?.takeIf { NetworkText.userName(it) != null }?.let {
                Text(NetworkText.fallback(it), style = MaterialTheme.typography.bodyMedium, color = colors.t2)
            }
            if (network.ipv4 != Insight.Family.Unused || network.ipv6 != Insight.Family.Unused) SheetLine(tr(S.network_protocols)) { FamilyMarks(network) }
            DirectFigures(network)
            if (id != null) for (c in Conclusions.about(input.conclusions, ConclusionObjectKind.Network, id).filter { it.level != ConclusionLevel.RecordOnly }) {
                Text(
                    ConclusionText.headline(ConclusionText.said(c), store::networkName), style = MaterialTheme.typography.bodyMedium,
                    color = if (Conclusions.isProblem(c)) colors.reject else colors.t2,
                )
            }
            TextButton(discoveries, Modifier.align(Alignment.End)) { Text(tr(S.view_in_insights)) }
        }
    }
}

/** Each figure of the kernel's stands at the end of a line of [direct], on its baseline, when the type
 * leaves room, whatever the readings are now; else they are under it. A tap on either is for both. */
@Composable
private fun DirectAndRuntime(direct: @Composable () -> Unit, memoryBytes: Long, startedAtMs: Long?, now: Long, onClick: () -> Unit) {
    val memory = memoryBytes.takeIf { it > 0 }?.let { Format.bytes(it).replace(' ', '\u00a0') }
    val uptime = startedAtMs?.let { HomeData.uptime(it, now) }
    val touch: @Composable () -> Unit = {
        Box(
            Modifier.clip(ControlShape).clickable(onClickLabel = RUNTIME, onClick = onClick)
                .semantics { contentDescription = listOfNotNull(memory?.let { tr(S.memory, it) }, uptime?.let { tr(S.uptime_value, it) }).joinToString() },
        )
    }
    val figures: @Composable () -> Unit = {
        memory?.let { IconFigure(RivuletIcons.Memory, it) }
        uptime?.let { IconFigure(RivuletIcons.Clock, it) }
    }
    Layout(contents = listOf(direct, touch, figures), Modifier.fillMaxWidth()) { (first, second, third), constraints ->
        val width = constraints.maxWidth
        val loose = constraints.copy(minWidth = 0, minHeight = 0)
        val own = third.map { it.measure(loose) }
        val gap = 14.dp.roundToPx()
        val apart = 5.dp.roundToPx()
        val around = 6.dp.roundToPx()
        val wide = own.maxOfOrNull { it.width } ?: 0
        val left = width - gap - wide
        // Large type grows less the larger it is written: ten times what small type needs.
        val beside = left >= 13.8f * 10.sp.toPx()
        val a = first.first().measure(loose.copy(minWidth = if (beside) left else width, maxWidth = if (beside) left else width))
        val tops = mutableListOf<Int>()
        for ((i, p) in own.withIndex()) {
            val least = if (i == 0) 0 else tops[i - 1] + own[i - 1].height + apart
            tops += when {
                beside -> maxOf(least, a[if (i == 0) FirstBaseline else LastBaseline] - p[FirstBaseline])
                i == 0 -> a.height + 12.dp.roundToPx()
                else -> least
            }
        }
        val top = tops.firstOrNull() ?: 0
        val bottom = own.lastOrNull()?.let { tops.last() + it.height } ?: 0
        val box = second.first().measure(Constraints.fixed(if (own.isEmpty()) 0 else wide + 2 * around, if (own.isEmpty()) 0 else bottom - top + 2 * around))
        layout(width, maxOf(a.height, bottom)) {
            a.placeRelative(0, 0)
            box.placeRelative(if (beside) width - wide - around else -around, top - around)
            own.forEachIndexed { i, p -> p.placeRelative(if (beside) width - p.width else 0, tops[i]) }
        }
    }
}

/** `直连 23 ms` over its bar, with what is usual after it. */
@Composable
private fun DirectLatency(network: Insight.NetworkSummary) {
    val colors = Data.colors
    val measure = network.direct
    val tint = if (network.connectSlower) colors.reject else colors.legLocal
    val highest = maxOf(measure?.median ?: 0.0, measure?.reference ?: 0.0)
    Column(Modifier.semantics(mergeDescendants = true) {}, verticalArrangement = Arrangement.spacedBy(5.dp)) {
        Row {
            Text(Phrase.direct, Modifier.alignByBaseline(), style = MaterialTheme.typography.bodyMedium, color = colors.t2, maxLines = 1)
            Spacer(Modifier.width(8.dp))
            UnitText(
                measure?.let { Insight.ms(it.median) } ?: "—", MaterialTheme.typography.titleLarge.copy(fontWeight = FontWeight.Medium), Modifier.alignByBaseline(),
                color = if (network.connectSlower) colors.reject else colors.t1,
            )
        }
        if (measure != null) {
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                LatencyBar(measure, maxOf(100.0, Math.ceil(highest / 50) * 50), tint, Modifier.weight(1f, fill = false).widthIn(max = 104.dp).fillMaxWidth())
                measure.reference?.let {
                    Text(tr(S.usually) + Insight.ms(it), style = MaterialTheme.typography.labelMedium.copy(fontWeight = FontWeight.Normal).tabular, color = colors.homeCaption, maxLines = 1)
                }
            }
        }
    }
}

/** Everything goes direct: the network's own figures where the nodes would be. */
@Composable
internal fun DirectPanel(input: Insight.Input) {
    val network = remember(input) { Insight.network(input) }
    Panel {
        Column(Modifier.padding(horizontal = HomeInset, vertical = 14.dp), verticalArrangement = Arrangement.spacedBy(13.dp)) {
            Text(Phrase.direct, Modifier.semantics { heading() }, style = MaterialTheme.typography.titleMedium)
            DirectFigures(network)
        }
    }
}

/** What connecting directly takes, and how much goes that way. */
@Composable
private fun DirectFigures(network: Insight.NetworkSummary) {
    SheetValue(tr(S.direct_latency), network.direct?.let { Insight.ms(it.median) } ?: "—")
    network.direct?.reference?.let { SheetValue(tr(S.usual), Insight.ms(it)) }
    network.share?.let { SheetValue(tr(S.direct_traffic_share), HomeData.percent((it * 1000).toLong(), 1000)) }
    SheetValue(tr(S.direct_connections), "TCP ${network.tcpFlows}   UDP ${network.udpFlows}")
}

/** A median on a thin rail, with a tick where it usually is. */
@Composable
internal fun LatencyBar(measure: Insight.Measure?, limit: Double, color: Color, modifier: Modifier = Modifier) {
    val ink = Data.colors.t1
    Canvas(modifier.height(10.dp)) {
        measure ?: return@Canvas
        val h = 3.dp.toPx()
        val top = (size.height - h) / 2
        drawRoundRect(ink.copy(alpha = 0.115f), Offset(0f, top), Size(size.width, h), CornerRadius(h / 2))
        val used = (size.width * (measure.median / limit).toFloat()).coerceIn(2.5.dp.toPx(), size.width)
        drawRoundRect(color, Offset(0f, top), Size(used, h), CornerRadius(h / 2))
        measure.reference?.let { ref ->
            val w = 1.dp.toPx()
            val x = (size.width * (ref / limit).toFloat()).coerceIn(0f, size.width - w)
            drawRect(ink.copy(alpha = 0.68f), Offset(x, 0f), Size(w, size.height))
        }
    }
}

@Composable
internal fun NodesPanel(readings: HomeReadings, open: (HomeTarget) -> Unit) {
    val shown = readings.nodes.take(HomeReadings.SHOWN)
    Panel {
        PanelTitle(
            if (readings.global) tr(S.global_node) else Phrase.kind("node"), ObjectIcons.Node, metric = tr(S.round_trip).takeIf { shown.isNotEmpty() },
        ) { open(HomeTarget.Nodes) }
        if (shown.isEmpty()) Empty()
        Readings(shown, readings.limit, HomeInset, open = open)
    }
}

@Composable
internal fun ServicesPanel(readings: HomeReadings, network: String?, rules: RulesModel?, open: (HomeTarget) -> Unit) {
    var moving: HomeReadings.Entry? by remember { mutableStateOf(null) }
    if (rules != null) moving?.let { site ->
        ExitSheet(rules.store, site.title + tr(S.route_via), rules.exits, null, { moving = null }) { to -> rules.send(SiteKey(key = site.name, name = site.title), to) }
    }
    Panel {
        PanelTitle(tr(S.frequent_services), ObjectIcons.Site, readings.serviceCount, tr(S.first_byte).takeIf { readings.services.isNotEmpty() }) { open(HomeTarget.Sites(network)) }
        if (readings.services.isEmpty()) Empty()
        Readings(readings.services, readings.limit, HomeInset + ServiceIcon + 10.dp, move = if (rules?.sends == true) ({ moving = it }) else null, open)
    }
}

/** The icon before a panel's title. */
internal val PanelIcon = 20.dp

@Composable
internal fun Panel(content: @Composable ColumnScope.() -> Unit) {
    Column(Modifier.fillMaxWidth().padding(horizontal = BarGutter).padding(top = 12.dp).clip(CardShape).background(Data.colors.card).padding(bottom = 4.dp), content = content)
}

@Composable
private fun PanelTitle(title: String, icon: ImageVector, count: Int = 0, metric: String?, onClick: () -> Unit) {
    val colors = Data.colors
    Row(
        Modifier.fillMaxWidth().clickable(onClick = onClick).heightIn(min = 48.dp).padding(horizontal = HomeInset),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Icon(icon, contentDescription = null, Modifier.size(PanelIcon), tint = colors.homeCaption)
        Text(title, Modifier.padding(start = 9.dp).semantics { heading() }, style = MaterialTheme.typography.titleMedium)
        if (count > 0) Text("$count", Modifier.padding(start = 7.dp), style = MaterialTheme.typography.bodySmall.tabular, color = colors.homeCaption)
        Chevron()
        Spacer(Modifier.weight(1f))
        metric?.let { Text(it, style = MaterialTheme.typography.bodySmall, color = colors.homeCaption, maxLines = 1) }
    }
}

@Composable
private fun Empty() {
    Text(tr(S.no_records_yet), Modifier.padding(horizontal = HomeInset, vertical = 10.dp), style = MaterialTheme.typography.bodyMedium, color = Data.colors.homeCaption)
}

private val ServiceIcon = 26.dp

/** One under another, with a line between them from where their names start. */
@Composable
private fun Readings(entries: List<HomeReadings.Entry>, limit: Double, names: Dp, move: ((HomeReadings.Entry) -> Unit)? = null, open: (HomeTarget) -> Unit) {
    entries.forEachIndexed { i, entry ->
        if (i > 0) FormDivider(names)
        // What a finger is on stays with its object when the order changes.
        key(entry.point.id) { ReadingRow(entry, limit, move.takeIf { entry.siteKind == InsightSubjectKind.Domain }) { open(HomeTarget.Object(entry.point)) } }
    }
}

/** An object's name and way, its figure, and the bar on the scale both panels share. */
@Composable
private fun ReadingRow(entry: HomeReadings.Entry, limit: Double, move: ((HomeReadings.Entry) -> Unit)?, onClick: () -> Unit) {
    val colors = Data.colors
    val service = entry.point.id.axis == LinkKey.Axis.Site
    var menu by remember { mutableStateOf(false) }
    Box {
        Row(
            Modifier.fillMaxWidth().combinedClickable(onLongClick = if (move == null) null else ({ menu = true }), onLongClickLabel = if (move == null) null else tr(S.more), onClick = onClick)
                .heightIn(min = 52.dp).padding(horizontal = HomeInset, vertical = 5.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            if (service) {
                SiteIcon(entry.name.takeIf { entry.siteKind == InsightSubjectKind.Domain }, entry.title, ServiceIcon)
                Spacer(Modifier.width(10.dp))
            }
            Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(1.dp)) {
                Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(5.dp)) {
                    Text(entry.title, Modifier.weight(1f, fill = false), style = MaterialTheme.typography.bodyMedium, maxLines = 1, overflow = TextOverflow.MiddleEllipsis)
                    if (entry.flagged) Icon(Icons.Rounded.Warning, contentDescription = tr(S.issue_detected), Modifier.size(14.dp), tint = colors.reject)
                }
                if (entry.subtitle.isNotEmpty()) Text(entry.subtitle, style = MaterialTheme.typography.labelMedium.copy(fontWeight = FontWeight.Normal), color = colors.homeCaption, maxLines = 1, overflow = if (service) TextOverflow.MiddleEllipsis else TextOverflow.Ellipsis)
            }
            Spacer(Modifier.width(10.dp))
            Column(horizontalAlignment = Alignment.End) {
                val ink = if (entry.slower) colors.reject else if (entry.measure == null) colors.t4 else if (entry.tested) colors.homeCaption else colors.t1
                Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                    if (entry.tested) Text(Phrase.word("group_switch_reason.probe"), style = MaterialTheme.typography.labelMedium.copy(fontWeight = FontWeight.Normal), color = colors.homeCaption, maxLines = 1)
                    UnitText(
                        entry.measure?.let { Insight.ms(it.median) } ?: "—", MaterialTheme.typography.bodyMedium.copy(fontWeight = FontWeight.Medium),
                        color = ink, unitColor = if (entry.slower) ink else colors.homeCaption,
                    )
                }
                val usual = entry.measure?.reference
                if (entry.slower && usual != null) Text(tr(S.usually) + Insight.ms(usual), style = MaterialTheme.typography.labelMedium.copy(fontWeight = FontWeight.Normal).tabular, color = colors.homeCaption, maxLines = 1)
            }
            Spacer(Modifier.width(10.dp))
            LatencyBar(entry.bar, limit, if (entry.slower) colors.reject else colors.legNode, Modifier.width(58.dp))
        }
        if (move != null) Menu(menu, { menu = false }) { MenuItem(tr(S.route_via_more), Icons.AutoMirrored.Outlined.AltRoute) { menu = false; move(entry) } }
    }
}

/** Whether an address family gets through. */
@Composable
private fun FamilyMark(label: String, family: Insight.Family) {
    val colors = Data.colors
    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(5.dp)) {
        when (family) {
            Insight.Family.Ok -> StatusDot(colors.ok, Modifier.size(6.dp))
            is Insight.Family.Unreachable -> if (family.remembered) Box(Modifier.size(7.dp).border(1.5.dp, colors.reject, CircleShape)) else StatusDot(colors.reject, Modifier.size(6.dp))
            Insight.Family.Unused -> StatusDot(colors.t4.copy(alpha = 0.5f), Modifier.size(6.dp))
            Insight.Family.Handled -> StatusDot(colors.t3, Modifier.size(6.dp))
        }
        Text(
            label, style = MaterialTheme.typography.bodySmall, maxLines = 1,
            color = when (family) {
                is Insight.Family.Unreachable -> colors.reject
                Insight.Family.Ok -> colors.t2
                Insight.Family.Unused -> colors.t4
                Insight.Family.Handled -> colors.t2
            },
        )
    }
}
