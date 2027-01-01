package dev.rivulet.app.ui

import dev.rivulet.app.Language
import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.ContentCopy
import androidx.compose.material.icons.outlined.Info
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.LocalContentColor
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.navigation.NavHostController
import dev.rivulet.app.logic.Format
import dev.rivulet.app.logic.Labels
import dev.rivulet.app.logic.LinkKey
import dev.rivulet.app.logic.LinkPoint
import dev.rivulet.app.logic.Phrase
import dev.rivulet.app.logic.SubjectFact
import dev.rivulet.app.logic.SubjectLive
import dev.rivulet.app.logic.SubjectStatus
import dev.rivulet.app.logic.isSlow
import dev.rivulet.app.logic.said
import dev.rivulet.app.logic.title
import dev.rivulet.app.model.InsightModel
import dev.rivulet.app.model.KernelStore
import dev.rivulet.app.model.SubjectReport
import dev.rivulet.app.model.SubjectReport.Answer
import dev.rivulet.app.model.SubjectSite
import dev.rivulet.control.InsightCondition
import dev.rivulet.control.InsightLeg
import dev.rivulet.control.InsightSiteDetail

/** How an app, a site or an outbound is doing, and what can be done about it. */
@Composable
internal fun SubjectPage(ways: InsightWays, point: LinkPoint, nav: NavHostController) {
    val model = ways.insight
    val store = model.store
    Reading(model)
    val question = SubjectReport.Question(point.id, model.network)
    WhileShown(question) { model.subjects.follow(question) }
    LaunchedEffect(store.info?.generation, store.configVersion) { model.subjects.readOverlays() }
    val now = rememberNow()
    val period = model.links.period
    val live = remember(model.flows.rows, now, question, period) { model.live(point.id, model.frame(now), period) }
    val answer = model.subjects.answer(question)?.going(live)?.tested(ways.diagnose)
    val named = answer?.named(point) ?: point
    val context = LocalContext.current
    SubScaffold(axisTitle(point.id.axis), nav, actions = {
        MoreMenu(tr(S.actions)) { close ->
            PinItem(model, named, close)
            MenuItem(tr(S.copy_name), Icons.Outlined.ContentCopy) { close(); copy(context, tr(S.name_label), named.title) }
        }
    }) { padding ->
        if (answer == null && !store.status.isOpen) return@SubScaffold Asleep(padding)
        // Half of what it says is of the kernel's answer, half of the connections.
        if (store.status.isOpen && (store.waits || !model.flows.loaded || answer == null && !model.subjects.empty(question))) return@SubScaffold Loading(true, padding)
        ReadingPage(padding, top = 14.dp) {
            item(key = "head") {
                Column(Modifier.inset(), verticalArrangement = Arrangement.spacedBy(16.dp)) {
                    PageHead(named.title, { LinkIdentity(named, 44.dp) }) { model.status(answer, live, now)?.let { Status(ways, point, it) } }
                    when (answer) {
                        is Answer.Site -> Actions { SiteActions(ways, answer.detail, live, now) }
                        is Answer.Exit -> Actions { ExitActions(ways, answer) }
                        else -> Unit
                    }
                }
            }
            item(key = "facts") { Facts(model.facts(answer, live), Modifier.inset().padding(top = PartGap)) }
            when (answer) {
                null -> Unit
                is Answer.Site -> {
                    item(key = "middle") { Column(Modifier.inset().padding(top = PartGap)) { SiteMiddle(answer.detail, live) } }
                    outbounds(ways, answer.detail, live)
                }
                is Answer.Exit -> {
                    item(key = "middle") { Column(Modifier.inset().padding(top = PartGap)) { ExitMiddle(model, answer) } }
                    sites(ways, answer, live)
                }
                is Answer.App -> {
                    if (answer.hours.isNotEmpty()) item(key = "middle") { Box(Modifier.inset().padding(top = PartGap)) { AppHours(answer.hours) } }
                    sites(ways, answer, live)
                }
            }
            item(key = "links") { LinksRow(live.total.toLong()) { ways.connections(named) } }
        }
    }
}

/** How it stands, leading to what is behind that. */
@Composable
private fun Status(ways: InsightWays, point: LinkPoint, status: SubjectStatus) {
    val problem = status.problem
    val open = if (problem != null) ({ ways.show(problem) }) else if (status.failed) ({ ways.connections(point, failed = true) }) else null
    Row(
        (if (open == null) Modifier else Modifier.clickable(role = Role.Button, onClick = open)).heightIn(min = if (open == null) 0.dp else 32.dp),
        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(3.dp),
    ) {
        Text(status.text, Modifier.weight(1f, fill = false), style = MaterialTheme.typography.bodyMedium.tabular, color = Data.colors.of(status.tone), maxLines = 2)
        if (open != null) Chevron()
    }
}

@Composable
private fun Facts(facts: List<SubjectFact>, modifier: Modifier) {
    val colors = Data.colors
    val style = MaterialTheme.typography.bodyMedium.tabular
    FactGrid(
        facts.map { fact ->
            fact.name to @Composable {
                when (val value = fact.value) {
                    is SubjectFact.Value.Text -> Text(value.text, style = style, color = colors.t1, maxLines = 2)
                    is SubjectFact.Value.Latency -> Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        Milliseconds(value.now, Modifier.alignByBaseline(), weight = FontWeight.SemiBold)
                        value.usual?.let { Text(tr(S.usually) + dev.rivulet.app.logic.FlowFacts.ms(it).text, Modifier.alignByBaseline(), style = style, color = colors.t3, maxLines = 1) }
                    }
                    is SubjectFact.Value.Moved -> if (value.perSecond) Both(Format.rate(value.down.toDouble()), Format.rate(value.up.toDouble())) else Both(Format.bytes(value.down), Format.bytes(value.up))
                }
            }
        },
        modifier,
    )
}

// MARK: How it is doing

@Composable
private fun TooFew() = Text(tr(S.too_few_samples), style = MaterialTheme.typography.bodyMedium, color = Data.colors.t3)

/** Where the time to a site goes, and which of its hosts are in trouble. */
@Composable
private fun SiteMiddle(detail: InsightSiteDetail, live: SubjectLive) {
    if (live.fails) return TroubledHosts(live.troubled, marked = live.trouble != null)
    PartTitle(tr(S.time_to_open, detail.usage.site.run { name ?: key }))
    val way = detail.outbounds.firstOrNull()
    if (way?.response?.nowMs != null && !way.segments.isNullOrEmpty()) WayTimes(way, detail.slowIn) else TooFew()
    if (live.troubled.isNotEmpty()) TroubledHosts(live.troubled, marked = live.trouble != null, Modifier.padding(top = PartGap))
}

@Composable
private fun ExitMiddle(model: InsightModel, answer: Answer.Exit) {
    PartTitle(if (answer.use.direct == true) tr(S.connection_latency) else InsightLeg.Node.title)
    val curve = answer.curve?.takeIf { c -> c.points.any { it.medianMs != null } } ?: return TooFew()
    val problem = model.discovery.running(answer.use.problem)
    val end = curve.points.last().let { it.startMs + it.durationMs }
    val first = curve.points.first().startMs
    // A stretch that began an hour ago would be a sliver of the day.
    val from = problem?.let { maxOf(first, it.startedMs - maxOf(45 * 60_000L, end - it.startedMs)) } ?: first
    MeasureCurve(curve, from, maxOf(from + 1, end), problem?.let { it.startedMs until maxOf(it.startedMs + 1, it.lastMs) }, live = true, Modifier.height(170.dp))
}

/** The site through each outbound: the current one, then those it could take, which a tap has it
 * take. What is known of one is behind the end of its row. */
private fun LazyListScope.outbounds(ways: InsightWays, detail: InsightSiteDetail, live: SubjectLive) {
    val outbounds = detail.outbounds
    val rules = ways.rules
    val exits = if (rules.sends) rules.exits else emptyList()
    val there = exits.flatMap { it.second }.toSet()
    fun send(to: String) = rules.send(detail.usage.site, to, detail.domains, live.latest)
    val scale = meterScale(outbounds.map { it.response })
    item(key = "exits") { PartTitle(tr(S.by_outbound_label), Modifier.inset().padding(top = PartGap)) }
    itemsIndexed(outbounds, key = { _, way -> "exit." + way.outbound }) { i, way ->
        val current = way.current == true
        val name = Labels.outbound(way.outbound)
        val look = { ways.choose(LinkPoint(LinkKey.exit(way.outbound), name)) }
        val away = !current && way.outbound in there
        PartLine(if (away) ({ send(way.outbound) }) else look, last = i == outbounds.lastIndex && there.isEmpty(), label = if (away) tr(S.route_via_label) else null) {
            Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                SideBySide(Modifier.fillMaxWidth(), {
                    RowName(name, strong = current)
                    if (current) Text(tr(S.currently_using), style = MaterialTheme.typography.bodySmall, color = Data.colors.t3, maxLines = 1)
                    else if (way.condition != InsightCondition.Fine) ConditionMark(way.condition, LinkKey.Axis.Exit)
                }) { Milliseconds(way.response.nowMs, style = MaterialTheme.typography.bodyLarge) }
                if (way.response.nowMs != null) MeasureMeter(way.response, scale, slow = detail.isSlow(way))
            }
            // In every row, for the bars to be of one scale.
            if (there.isNotEmpty()) IconButton(onClick = look, Modifier.offset(x = 14.dp)) { Icon(Icons.Outlined.Info, contentDescription = tr(S.view, name), Modifier.size(20.dp), tint = Data.colors.t3) }
        }
    }
    if (there.isNotEmpty()) item(key = "exits.other") {
        var choosing by rememberSaveable { mutableStateOf(false) }
        PartLine({ choosing = true }, last = true) {
            Text(tr(S.choose_another_outbound), Modifier.weight(1f), style = MaterialTheme.typography.bodyLarge, color = Data.colors.accentText)
        }
        if (choosing) ExitSheet(ways.insight.store, tr(S.route_via_label), exits, outbounds.firstOrNull { it.current == true }?.outbound, { choosing = false }, choose = ::send)
    }
}

/** The sites an app went to or that went through an outbound. */
private fun LazyListScope.sites(ways: InsightWays, answer: Answer, live: SubjectLive) {
    val rows = SubjectSite.of(answer, live)
    item(key = "sites") { PartTitle(SubjectSite.title(answer), Modifier.inset().padding(top = PartGap)) }
    if (rows.isEmpty()) item(key = "none") { PartEmpty(tr(S.no_records)) }
    itemsIndexed(rows, key = { _, r -> "site." + r.site.key }) { i, row ->
        NameRow(ways, LinkPoint.site(row.site), last = i == rows.lastIndex) {
            Row(horizontalArrangement = Arrangement.spacedBy(10.dp), verticalAlignment = Alignment.CenterVertically) {
                val live = row.live
                if (live != null && row.condition == InsightCondition.Fine) TroubledMark(live.troubled) else if (row.condition != InsightCondition.Fine) Quiet(row.condition.said(LinkKey.Axis.Site), Data.colors.of(row.condition))
                Quiet(row.bytes?.let(Format::bytes) ?: row.time?.let { dev.rivulet.app.logic.FlowFacts.ms(it).text } ?: "—")
            }
        }
    }
}

// MARK: What can be done

@Composable
private fun SiteActions(ways: InsightWays, detail: InsightSiteDetail, live: SubjectLive, now: Long) {
    val model = ways.insight
    val store = model.store
    val report = model.subjects
    val current = detail.outbounds.firstOrNull { it.current == true }?.outbound
    CapsuleButton(onClick = { ways.examine(detail.testTarget.ifEmpty { detail.usage.site.key }) }) { Text(tr(S.test_action), maxLines = 1) }
    val rules = ways.rules
    val site = detail.usage.site
    val idle = rules.sending == null
    report.reroute(site, live)?.let { way ->
        val alone = way.alone(site)?.let { fitting(it) + " " }.orEmpty()
        CapsuleButton(onClick = { rules.sendBack(site.key, way.target) }, enabled = idle) { Text(alone + tr(S.switch_back), maxLines = 1) }
        if (rules.sends) CapsuleButton(onClick = { rules.keep(way.overlay, site) }, enabled = idle) { Text(Phrase.message("reroute_always"), maxLines = 1) }
        return Text(
            listOfNotNull(alone + tr(S.route_via_prefix) + shortName(Labels.outbound(way.to), store.summary.subscriptions), way.untilMs?.let { tr(S.clock_restore, Format.until(it, now)) }).joinToString(" · "),
            style = MaterialTheme.typography.bodyMedium.tabular, color = Data.colors.t3, maxLines = 2,
        )
    }
    report.standing.firstOrNull { it.group == detail.group }?.let { return SwitchGroup(model, it.group, from = it.to, to = it.from, back = true) }
    val way = report.better(detail, live.usesUDP) ?: return if (current != null) SwitchAway(ways, current) else Unit
    val to = Labels.outbound(way.outbound)
    val group = detail.group?.takeIf { store.isManual(it) && current != null && store.selected(it) == current }
    val whole = @Composable { if (group != null && current != null) SwitchGroup(model, group, from = current, to = way.outbound) }
    if (rules.sends) {
        SwitchTo(to) {
            CapsuleButton(onClick = { rules.send(site, way.outbound, detail.domains, live.latest) }, prominent = true, enabled = idle) {
                Text(tr(S.only_switch) + fitting(site.run { name ?: key }, 14), maxLines = 1)
            }
        }
        whole()
    } else if (group != null) {
        SwitchTo(to) { whole() }
    }
}

@Composable
private fun ExitActions(ways: InsightWays, answer: Answer.Exit) {
    val model = ways.insight
    val tag = answer.use.outbound
    val node = answer.use.direct != true
    if (node) TestNodes(model.store, if (model.discovery.trouble(tag) == null) listOf(tag) else model.subjects.candidates(besides = tag))
    SwitchAway(ways, tag)
    if (node) TestResult(model.store, tag)
}

/** `换到 hk-naive`, before the buttons that say for what. The first of them stays on its line. */
@Composable
private fun SwitchTo(name: String, first: @Composable () -> Unit) {
    val words = @Composable { Text(tr(S.switch_to) + fitting(name), Modifier.padding(start = 4.dp), style = MaterialTheme.typography.bodyMedium, color = Data.colors.t3, maxLines = 1) }
    if (veryLarge) Column(verticalArrangement = Arrangement.spacedBy(6.dp)) { words(); first() }
    else Row(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically) { words(); first() }
}

/** Changes all that goes through a group, or takes that back. */
@Composable
private fun SwitchGroup(model: InsightModel, group: String, from: String, to: String, back: Boolean = false) {
    val name = Labels.asGroup(group)
    val short = fitting(name, 14)
    val target = Labels.outbound(to)
    val said = tr(if (back) S.group_restore else S.group_switch, name, target)
    CapsuleButton(onClick = { model.subjects.switchGroup(group, from = from, to = to) }, Modifier.semantics { contentDescription = said }) {
        Text(if (back) tr(S.group_restore, short, fitting(target)) else (if (Language.locale.language != "zh" || short.first().code < 128) tr(S.switch_entire_group) else tr(S.switch_entire_group_compact)) + short, maxLines = 1)
    }
}

/** `测一下` for a node, along with those that could stand in for it when it is in trouble. */
@Composable
internal fun TestNodes(store: KernelStore, tags: List<String>) {
    val testing = store.testTargets(tags).any { it in store.testing }
    CapsuleButton(onClick = { store.test(tags) }, enabled = !testing && store.status.isOpen) {
        Box(Modifier.widthIn(min = 42.dp), contentAlignment = Alignment.Center) {
            Text(tr(S.test_action), if (testing) Modifier.clearAndSetSemantics {} else Modifier, color = LocalContentColor.current.copy(alpha = if (testing) 0f else 1f), maxLines = 1)
            if (testing) CircularProgressIndicator(Modifier.size(16.dp), color = LocalContentColor.current, strokeWidth = 2.dp)
        }
    }
}

/** What a test since the page opened found. Last of the actions, so that none moves for it. */
@Composable
internal fun TestResult(store: KernelStore, tag: String) {
    val opened = rememberSaveable(tag) { mutableLongStateOf(System.currentTimeMillis()) }
    val result = store.latency(tag) ?: return
    if (result.testedAtMs >= opened.longValue && tag !in store.testing) LatencyLabel(result)
}

/** `换到 hk-naive [换整个代理组]` for a node in trouble, for the groups that use it; and the way
 * back once it was done here. */
@Composable
internal fun SwitchAway(ways: InsightWays, from: String) {
    val model = ways.insight
    val report = model.subjects
    val discovery = model.discovery
    report.standing.filter { it.from == from || it.to == from }.forEach { SwitchGroup(model, it.group, from = it.to, to = it.from, back = true) }
    val trouble = discovery.trouble(from) ?: return
    val measured = discovery.measured(besides = from)
    val conditions = discovery.conditions
    report.groups(using = from).take(2)
        .mapNotNull { group -> report.better(from, group, conditions, measured, trouble.startedMs)?.let { it to group } }
        .groupBy({ it.first }, { it.second })
        .forEach { (to, groups) ->
            SwitchTo(Labels.outbound(to)) { SwitchGroup(model, groups.first(), from = from, to = to) }
            groups.drop(1).forEach { SwitchGroup(model, it, from = from, to = to) }
        }
}
