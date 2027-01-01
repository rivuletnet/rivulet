package dev.rivulet.app.ui

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.navigation.NavHostController
import dev.rivulet.app.logic.Format
import dev.rivulet.app.logic.Labels
import dev.rivulet.app.logic.LinkKey
import dev.rivulet.app.logic.LinkPoint
import dev.rivulet.app.logic.Phrase
import dev.rivulet.app.logic.ProblemWords
import dev.rivulet.app.logic.running
import dev.rivulet.app.logic.shownMeasures
import dev.rivulet.app.logic.sitesTitle
import dev.rivulet.app.logic.time
import dev.rivulet.app.logic.title
import dev.rivulet.app.model.InsightMode
import dev.rivulet.app.model.words
import dev.rivulet.control.ConclusionObjectKind
import dev.rivulet.control.InsightCondition
import dev.rivulet.control.InsightLeg
import dev.rivulet.control.InsightProblem

/** How far apart the parts of a page about one thing stand. */
internal val PartGap = 24.dp

/** One problem: what can be done about it, where it was slow or what failed, and what it did to
 * the sites. */
@Composable
internal fun ProblemPage(ways: InsightWays, id: Long, nav: NavHostController) {
    val model = ways.insight
    val store = model.store
    val report = model.discovery
    Reading(model, connections = false)
    var asked by remember(id) { mutableStateOf(false) }
    WhileShown(id, store.status.isOpen) {
        again(READ_EVERY_MS) {
            report.read(id)
            if (store.status.isOpen) asked = true
        }
    }
    LaunchedEffect(store.info?.generation, store.overlayCount) { model.subjects.readOverlays() }
    val back = rememberBack(nav)
    val lost = report.lost(id)
    LaunchedEffect(lost) { if (lost) back.go() }
    val now = rememberNow(MINUTE)
    SubScaffold(tr(S.issues), nav) { padding ->
        val problem = report.problem(id) ?: return@SubScaffold Loading(store.status.isOpen, padding)
        val detail = report.detail(id)
        // The curve and what can be done stand among what the list already knew, and come with it.
        if (store.status.isOpen && (store.waits || !asked && !(detail != null && report.loaded))) return@SubScaffold Loading(true, padding)
        val words = store.words(problem)
        ReadingPage(padding, top = 14.dp) {
            item(key = "head") {
                Column(Modifier.inset(), verticalArrangement = Arrangement.spacedBy(16.dp)) {
                    PageHead(words.headline, { ProblemIcon(problem, store.network(problem.`object`.name)?.kind, 40.dp) }) {
                        Text(words.full(now), style = MaterialTheme.typography.bodyMedium.tabular, color = Data.colors.t3)
                    }
                    if (problem.running && problem.`object`.kind == ConclusionObjectKind.Node) Actions {
                        TestNodes(store, model.subjects.candidates(besides = problem.`object`.name))
                        SwitchAway(ways, problem.`object`.name)
                        TestResult(store, problem.`object`.name)
                    }
                }
            }
            detail?.answer?.curve?.takeIf { c -> c.points.any { it.medianMs != null } }?.let { curve ->
                item(key = "curve") {
                    Column(Modifier.inset().padding(top = PartGap)) {
                        PartTitle(curve.leg.title)
                        val from = curve.points.first().startMs
                        val until = maxOf(from + 1, curve.points.last().let { it.startMs + it.durationMs })
                        MeasureCurve(curve, from, until, problem.startedMs until maxOf(problem.startedMs + 1, problem.lastMs), problem.running, Modifier.height(150.dp))
                    }
                }
            }
            measures(ways, problem)
            item(key = "facts") { Facts(problem, words, Modifier.inset().padding(top = PartGap)) }
            affected(ways, problem)
            val kept = detail?.kept ?: 0
            if (kept > 0) item(key = "links") { LinksRow(kept) { ways.connections(problem) } }
        }
    }
}

private const val READ_EVERY_MS = 15_000L

/** Until something is known: that it is being asked, or that there is no kernel to ask. */
@Composable
internal fun Loading(open: Boolean, padding: androidx.compose.foundation.layout.PaddingValues) {
    if (!open) return Asleep(padding)
    Box(Modifier.fillMaxWidth().padding(padding).padding(top = 56.dp), contentAlignment = Alignment.Center) { CircularProgressIndicator() }
}

/** What each part of the way took, against what it usually takes. */
private fun LazyListScope.measures(ways: InsightWays, problem: InsightProblem) {
    val measures = problem.shownMeasures
    val store = ways.insight.store
    val scale = meterScale(measures.map { it.time })
    itemsIndexed(measures, key = { i, _ -> "measure.$i" }) { i, measure ->
        val outbound = measure.outbound?.takeIf { measure.leg == InsightLeg.Node }
        val name = outbound?.let(Labels::outbound)
        Box(Modifier.padding(top = if (i == 0) PartGap - 9.dp else 0.dp)) {
            PartLine(outbound?.let { { ways.choose(LinkPoint(LinkKey.exit(it), Labels.outbound(it))) } }, last = i == measures.lastIndex) {
                Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                    SideBySide(Modifier.fillMaxWidth(), { RowName(name ?: measure.leg.title) }) {
                        Milliseconds(measure.nowMs, style = MaterialTheme.typography.bodyLarge, weight = FontWeight.SemiBold)
                    }
                    MeasureMeter(measure.time, scale, slow = measure.slow == true)
                }
            }
        }
    }
}

/** What is known besides the times, and what moved while it ran. */
@Composable
private fun Facts(problem: InsightProblem, words: ProblemWords, modifier: Modifier) {
    val style = MaterialTheme.typography.bodyMedium.tabular
    val rows = words.facts.map { fact ->
        fact.label to (@Composable { Text(fact.value, style = style, color = if (fact.bad) Data.colors.danger else Data.colors.t1, maxLines = 3, overflow = TextOverflow.Ellipsis) })
    }
    val moved = problem.downloadedBytes > 0 || problem.uploadedBytes > 0
    FactGrid(if (moved) rows + (Phrase.traffic to (@Composable { Both(Format.bytes(problem.downloadedBytes), Format.bytes(problem.uploadedBytes)) })) else rows, modifier)
}

/** What came and what went, side by side as far as they fit. */
@Composable
internal fun Both(down: String, up: String) = FlowRow(horizontalArrangement = Arrangement.spacedBy(16.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
    Moved(up = false, down, plain = true)
    Moved(up = true, up, plain = true)
}

/** The sites and the apps it was felt in. */
private fun LazyListScope.affected(ways: InsightWays, problem: InsightProblem) {
    val sites = problem.sites.orEmpty()
    val apps = problem.apps.orEmpty()
    if (sites.isEmpty() && apps.isEmpty()) item(key = "unfelt") { Box(Modifier.padding(top = PartGap - 10.dp)) { PartEmpty(tr(S.no_sites_affected)) } }
    if (sites.isNotEmpty()) {
        item(key = "sites") { PartTitle(problem.sitesTitle, Modifier.inset().padding(top = PartGap)) }
        itemsIndexed(sites, key = { _, s -> "site." + s.site.key }) { i, item ->
            NameRow(ways, LinkPoint.site(item.site), last = i == sites.lastIndex && problem.sitesTotal <= sites.size) {
                when (item.condition) {
                    InsightCondition.Failing -> Quiet(tr(S.failed_fraction, item.failed, item.flows), Data.colors.danger)
                    InsightCondition.Fine -> Unit
                    else -> Milliseconds(item.response.nowMs)
                }
            }
        }
        if (problem.sitesTotal > sites.size) item(key = "more") { PartEmpty(tr(S.more_count, problem.sitesTotal - sites.size)) }
    }
    if (apps.isNotEmpty()) {
        item(key = "apps") { PartTitle(tr(S.apps_online_at_the_time), Modifier.inset().padding(top = PartGap)) }
        itemsIndexed(apps, key = { _, a -> "app." + a.key }) { i, item ->
            NameRow(ways, ways.insight.discovery.origin(item), last = i == apps.lastIndex) { Quiet(Format.bytes(item.downloadedBytes + item.uploadedBytes)) }
        }
    }
}

// MARK: Parts of a page about one thing

/** What stands at the end of a row. */
@Composable
internal fun Quiet(text: String, color: androidx.compose.ui.graphics.Color = Data.colors.t3) =
    Text(text, style = MaterialTheme.typography.bodyMedium.tabular, color = color, maxLines = 1)

/** An app, a site or an outbound that leads to its page. */
@Composable
internal fun NameRow(ways: InsightWays, point: LinkPoint, last: Boolean, value: @Composable () -> Unit) {
    val icon = point.id.axis != LinkKey.Axis.Exit
    PartLine({ ways.choose(point) }, line = if (icon) 40.dp else 0.dp, last) {
        if (icon) LinkIdentity(point, RowIconSize)
        SideBySide(Modifier.weight(1f), { RowName(point.title) }, value)
    }
}

/** The way from a page about something to its connections. */
@Composable
internal fun LinksRow(count: Long, open: () -> Unit) {
    Column(Modifier.padding(top = PartGap)) {
        Hairline(Modifier.inset())
        PartLine(open, height = 52.dp) {
            Text(InsightMode.Links.title, Modifier.weight(1f), style = MaterialTheme.typography.bodyLarge, fontWeight = FontWeight.Medium, color = Data.colors.t1)
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                Quiet(tr(S.record_count, count))
                Chevron()
            }
        }
    }
}

/** The buttons of a page about something. */
@Composable
internal fun Actions(content: @Composable () -> Unit) = FlowRow(
    Modifier.heightIn(min = BarControl), horizontalArrangement = Arrangement.spacedBy(10.dp), verticalArrangement = Arrangement.spacedBy(10.dp),
    itemVerticalAlignment = Alignment.CenterVertically,
) { content() }
