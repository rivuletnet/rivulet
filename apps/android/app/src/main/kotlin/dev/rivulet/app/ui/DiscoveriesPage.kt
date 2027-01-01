package dev.rivulet.app.ui

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.FindInPage
import androidx.compose.material.icons.rounded.ArrowDownward
import androidx.compose.material.icons.rounded.ArrowUpward
import androidx.compose.material.icons.rounded.Close
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.navigation.NavHostController
import dev.rivulet.app.logic.Format
import dev.rivulet.app.logic.Labels
import dev.rivulet.app.logic.LinkKey
import dev.rivulet.app.logic.LinkPoint
import dev.rivulet.app.logic.Phrase
import dev.rivulet.app.logic.ProblemDay
import dev.rivulet.app.logic.ProblemTone
import dev.rivulet.app.logic.ProblemWords
import dev.rivulet.app.logic.tone
import dev.rivulet.app.model.DiscoveryReport
import dev.rivulet.app.model.KernelStore
import dev.rivulet.app.model.words
import dev.rivulet.control.InsightBar
import dev.rivulet.control.InsightProblem
import dev.rivulet.control.TextTable

/** How many problems, and how many that moved the most, stand under the chart. */
private const val PROBLEMS = 3
private const val MOVERS = 5

/** The traffic over time, large, with the stretches that had a problem. Below it the problems and
 * what moved the most, or what one bar is made of. */
@Composable
internal fun DiscoveriesPage(ways: InsightWays, title: @Composable () -> Unit) {
    val model = ways.insight
    val report = model.discovery
    val store = model.store
    Reading(model, connections = false, all = true)
    val narrow = LocalConfiguration.current.screenWidthDp < 600
    LaunchedEffect(narrow) { report.narrow = narrow }
    LaunchedEffect(report.question, store.status.isOpen) { report.refresh(showing = true) }
    // A time in the chosen bar: the bars move on, the time stays.
    var picked: Long? by rememberSaveable(report.span, report.network) { mutableStateOf(null) }
    val bar = picked?.let { at -> report.overview?.bars?.firstOrNull { at in it.startMs until it.startMs + it.durationMs } }
    val now = rememberNow(MINUTE)
    val awake = store.status.isOpen || report.overview != null
    BarScaffold(title, actions = {
        if (awake) MoreMenu(tr(S.show)) { close ->
            NetworkChoices(store, report.network) { report.show(it); close() }
            Hairline()
            MenuItem(tr(S.diagnostic_report), Icons.Outlined.FindInPage) { close(); ways.report() }
        }
    }) { padding ->
        if (!awake) return@BarScaffold Asleep(padding)
        ReadingPage(padding) {
            item(key = "head") { Box(Modifier.inset()) { DayHeader(report, bar, now) { picked = null } } }
            item(key = "plot") { DayPlot(store, report, bar?.startMs, Modifier.inset().padding(top = 6.dp).height(206.dp), open = ways::show) { picked = it } }
            item(key = "axis") { DayAxis(report, Modifier.inset()) }
            if (bar != null) barParts(ways, report, bar, now) else dayParts(ways, report, now)
        }
    }
}

@Composable
private fun NetworkChoices(store: KernelStore, selected: String?, select: (String?) -> Unit) {
    val current = store.info?.network?.id
    val others = store.networks.keys.filter { it != current }.sortedBy { store.networkName(it) ?: it }
    MenuChoices(listOf(null) + listOfNotNull(current) + others, selected, { id -> if (id == null) tr(S.all_networks) else store.networkName(id) ?: id }, select)
}

/** How much moved, and over what: the whole span, or the one bar chosen, which a tap gives up. */
@Composable
private fun DayHeader(report: DiscoveryReport, bar: InsightBar?, now: Long, unpick: () -> Unit) {
    val figures = @Composable {
        BigBytes(up = false, bar?.downloadedBytes ?: report.overview?.downloadedBytes)
        BigBytes(up = true, bar?.uploadedBytes ?: report.overview?.uploadedBytes)
    }
    val span = @Composable {
        // As high whatever stands in it: the chart must not move from under the finger on it.
        Box(Modifier.heightIn(min = 48.dp), contentAlignment = Alignment.CenterStart) {
            if (bar == null) Segments(DiscoveryReport.Span.entries, report.span, { it.title }) { report.span = it } else Chosen(barTime(bar, now), unpick)
        }
    }
    BoxWithConstraints(Modifier.fillMaxWidth()) {
        // One arrangement for each size of text and page, whatever is chosen.
        val scale = LocalDensity.current.fontScale
        when {
            scale <= 1.16f && maxWidth >= 340.dp -> Row(verticalAlignment = Alignment.Top) {
                Row(horizontalArrangement = Arrangement.spacedBy(16.dp)) { figures() }
                Spacer(Modifier.weight(1f))
                span()
            }
            else -> Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                span()
                if (veryLarge) figures() else Row(horizontalArrangement = Arrangement.spacedBy(24.dp)) { figures() }
            }
        }
    }
}

@Composable
private fun Chosen(time: String, unpick: () -> Unit) {
    val colors = Data.colors
    Row(
        Modifier.clip(CircleShape).background(colors.accent).clickable(onClickLabel = tr(S.deselect), role = Role.Button, onClick = unpick).heightIn(min = 38.dp).padding(start = 13.dp, end = 10.dp),
        horizontalArrangement = Arrangement.spacedBy(5.dp), verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(time, style = MaterialTheme.typography.bodySmall.copy(fontWeight = FontWeight.SemiBold).tabular, color = colors.onAccent, maxLines = 1)
        Icon(Icons.Rounded.Close, contentDescription = null, Modifier.size(15.dp), tint = colors.onAccent)
    }
}

/** `21:00–21:30`, with its day when that is not today's: `昨天`, `20日`. */
private fun barTime(bar: InsightBar, now: Long): String {
    val day = when (val day = ProblemWords.day(bar.startMs, now)) {
        tr(S.today) -> ""
        else -> day.substringAfter('月') + " "
    }
    return day + Format.hourMinute(bar.startMs) + "–" + Format.hourMinute(bar.startMs + bar.durationMs)
}

/** How much moved one way, large. */
@Composable
private fun BigBytes(up: Boolean, bytes: Long?) {
    val colors = Data.colors
    val tint = if (up) colors.upText else colors.downText
    val (number, unit) = bytes?.let { Format.split(it.toDouble()) } ?: ("—" to "")
    Column(Modifier.semantics(mergeDescendants = true) {}) {
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(4.dp)) {
            Icon(if (up) Icons.Rounded.ArrowUpward else Icons.Rounded.ArrowDownward, contentDescription = null, Modifier.size(14.dp), tint = tint)
            Text(if (up) Phrase.upload else Phrase.download, style = MaterialTheme.typography.labelLarge, color = tint, maxLines = 1)
        }
        Row {
            Text(number, Modifier.alignByBaseline(), style = MaterialTheme.typography.headlineMedium.copy(fontSize = 27.sp, fontWeight = FontWeight.Medium).tabular, color = colors.t1, maxLines = 1)
            Text(unit, Modifier.alignByBaseline().padding(start = 5.dp), style = MaterialTheme.typography.bodyMedium, color = colors.homeCaption, maxLines = 1)
        }
    }
}

/** Which outbounds carried a bar, and the problems that fell into it. */
private fun LazyListScope.barParts(ways: InsightWays, report: DiscoveryReport, bar: InsightBar, now: Long) {
    val store = ways.insight.store
    val problems = report.problems(during = bar).filter { it.tone != ProblemTone.Note }
    val outbounds = bar.outbounds.orEmpty()
    if (problems.isNotEmpty()) {
        item(key = "problems") { PartTitle(tr(S.issues), Modifier.inset().padding(top = 14.dp)) }
        problems(ways, problems, now)
    }
    item(key = "exits") { PartTitle(tr(S.outbound), Modifier.inset().padding(top = 14.dp)) }
    if (outbounds.isEmpty()) item(key = "none") { PartEmpty(tr(S.no_traffic)) }
    itemsIndexed(outbounds, key = { _, way -> "exit." + way.outbound }) { i, way ->
        val name = Labels.outbound(way.outbound)
        PartLine({ ways.choose(LinkPoint(LinkKey.exit(way.outbound), name)) }, last = i == outbounds.lastIndex) {
            SideBySide(Modifier.weight(1f), { RowName(name) }) {
                Row(horizontalArrangement = Arrangement.spacedBy(14.dp)) {
                    Moved(up = false, Format.bytes(way.downloadedBytes))
                    Moved(up = true, Format.bytes(way.uploadedBytes))
                }
            }
        }
    }
}

/** The latest problems, and what moved the most. */
private fun LazyListScope.dayParts(ways: InsightWays, report: DiscoveryReport, now: Long) {
    if (!report.ready) return
    if (report.loaded) {
        val (noted, felt) = report.listed.partition { it.tone == ProblemTone.Note }
        item(key = "problems") { PartTitle(tr(S.issues), Modifier.inset().padding(top = 14.dp), more = tr(S.all_count, felt.size).takeIf { felt.size > PROBLEMS }, open = ways::problems) }
        if (felt.isEmpty()) item(key = "fine") { PartEmpty(tr(S.no_issues)) }
        problems(ways, felt.take(PROBLEMS), now)
        // Nothing to feel or do about: not among those that are something.
        if (noted.isNotEmpty()) item(key = "noted") {
            PartLine(ways::problems, last = true) {
                Text(TextTable.level.getValue("handled"), Modifier.weight(1f), style = MaterialTheme.typography.bodyMedium, color = Data.colors.t3)
                Text("${noted.size}", style = MaterialTheme.typography.bodyMedium.tabular, color = Data.colors.t3)
                Chevron()
            }
        }
    }
    if (report.overview == null) return
    if (report.namesApps) movers(ways, report, LinkKey.Axis.Source)
    movers(ways, report, LinkKey.Axis.Site)
}

private fun LazyListScope.problems(ways: InsightWays, problems: List<InsightProblem>, now: Long, dated: Boolean = true) =
    itemsIndexed(problems, key = { _, p -> "problem.${p.id}" }) { i, p -> ProblemRow(ways, p, now, dated, last = i == problems.lastIndex) }

private fun LazyListScope.movers(ways: InsightWays, report: DiscoveryReport, axis: LinkKey.Axis) {
    val rows = report.movers(axis)
    val shown = rows.take(MOVERS)
    item(key = axis.name) { PartTitle(moversTitle(axis), Modifier.inset().padding(top = 20.dp), more = tr(S.all).takeIf { rows.size > MOVERS }) { ways.movers(axis) } }
    if (rows.isEmpty()) item(key = "no" + axis.name) { PartEmpty(tr(S.no_records)) }
    itemsIndexed(shown, key = { _, m -> m.key }) { i, m -> MoverRow(ways, m, rows.first().total, last = i == shown.lastIndex) }
}

private fun moversTitle(axis: LinkKey.Axis) = if (axis == LinkKey.Axis.Source) tr(S.top_apps_by_traffic) else tr(S.top_sites_by_traffic)

private val DiscoveryReport.Mover.key: String get() = point.id.run { "$axis.$kind.$name" }

@Composable
private fun ProblemRow(ways: InsightWays, problem: InsightProblem, now: Long, dated: Boolean, last: Boolean) {
    val words = ways.insight.store.words(problem)
    PartLine({ ways.show(problem) }, line = 38.dp, last, height = 56.dp) {
        Box(Modifier.width(26.dp), contentAlignment = Alignment.Center) { ProblemMark(problem) }
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
            Row { RowName(words.title) }
            Text(listOfNotNull(words.done, if (dated) words.full(now) else words.`when`(now)).joinToString(" · "), style = MaterialTheme.typography.bodySmall.tabular, color = Data.colors.t3, maxLines = if (veryLarge) 2 else 1)
        }
        Chevron()
    }
}

@Composable
private fun MoverRow(ways: InsightWays, item: DiscoveryReport.Mover, most: Long, last: Boolean) {
    val colors = Data.colors
    PartLine({ ways.choose(item.point) }, line = 40.dp, last, height = 56.dp) {
        LinkIdentity(item.point, RowIconSize)
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(5.dp)) {
            SideBySide(Modifier.fillMaxWidth(), {
                RowName(item.point.title)
                item.note?.let { Text(item.said.orEmpty(), style = MaterialTheme.typography.bodySmall, color = colors.of(it), maxLines = 1) }
            }) { UnitText(Format.bytes(item.total), MaterialTheme.typography.bodyLarge.copy(fontWeight = FontWeight.Medium), unitColor = colors.t3) }
            Canvas(Modifier.fillMaxWidth().height(5.dp)) {
                fun part(bytes: Long) = maxOf(1.5.dp.toPx(), (size.width - 2.dp.toPx()) * bytes / maxOf(1, most))
                val round = CornerRadius(2.dp.toPx())
                val down = part(item.down)
                drawRoundRect(colors.downBar, size = Size(down, size.height), cornerRadius = round)
                drawRoundRect(colors.upBar, Offset(down + 2.dp.toPx(), 0f), Size(part(item.up), size.height), round)
            }
        }
    }
}

// MARK: All of them

/** A list with a field that narrows it. */
@Composable
private fun SearchPage(title: String, note: String?, prompt: String, nav: NavHostController, content: LazyListScope.(query: String) -> Unit) {
    var search by rememberSaveable { mutableStateOf("") }
    val back = rememberBack(nav)
    BarScaffold(
        title = {
            Column {
                Text(title, maxLines = 1, overflow = TextOverflow.Ellipsis)
                note?.let { Text(it, style = MaterialTheme.typography.bodySmall, color = Data.colors.t3, maxLines = 1) }
            }
        },
        back = BarBack(back::go),
        under = { Box(Modifier.clearOfSides().padding(horizontal = PageInset).padding(top = 2.dp, bottom = 8.dp)) { FindField(search, prompt = prompt) { search = it } } },
    ) { padding -> ReadingPage(padding, top = 0.dp) { content(search.trim()) } }
}

/** Every problem that is kept, those that hold now first and the others under their day. */
@Composable
internal fun ProblemsPage(ways: InsightWays, nav: NavHostController) {
    val model = ways.insight
    Reading(model, connections = false)
    val now = rememberNow(MINUTE)
    val listed = model.discovery.listed
    SearchPage(tr(S.issues), null, tr(S.search_issues), nav) { query ->
        if (!model.discovery.loaded) return@SearchPage
        val found = listed.filter { query.isEmpty() || model.store.words(it).title.contains(query, ignoreCase = true) }
        if (found.isEmpty()) item(key = "none") { PartEmpty(if (query.isEmpty()) tr(S.no_issues) else tr(S.no_matching_issues)) }
        for (day in ProblemDay.group(found, now)) {
            item(key = day.title) {
                Text(
                    day.title, Modifier.inset().padding(top = 18.dp, bottom = 2.dp).semantics { heading() },
                    style = MaterialTheme.typography.labelLarge, color = Data.colors.t3,
                )
            }
            problems(ways, day.problems, now, dated = day.dated)
        }
    }
}

/** All the apps, or all the sites, by what they moved. */
@Composable
internal fun MoversPage(ways: InsightWays, axis: LinkKey.Axis, nav: NavHostController) {
    val report = ways.insight.discovery
    Reading(ways.insight, connections = false, all = true)
    val rows = report.movers(axis)
    SearchPage(moversTitle(axis), report.span.title, if (axis == LinkKey.Axis.Source) tr(S.search_apps) else tr(S.search_sites), nav) { query ->
        if (!report.ready) return@SearchPage
        val found = rows.filter { query.isEmpty() || it.point.title.contains(query, ignoreCase = true) || it.point.id.name.contains(query, ignoreCase = true) }
        if (found.isEmpty()) item(key = "none") { PartEmpty(if (query.isEmpty()) tr(S.no_records) else tr(S.no_results)) }
        itemsIndexed(found, key = { _, m -> m.key }) { i, m -> MoverRow(ways, m, rows.first().total, last = i == found.lastIndex) }
    }
}
