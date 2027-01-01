package dev.rivulet.app.ui

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import androidx.activity.compose.BackHandler
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.outlined.AltRoute
import androidx.compose.material.icons.automirrored.outlined.Sort
import androidx.compose.material.icons.outlined.Apps
import androidx.compose.material.icons.outlined.Cancel
import androidx.compose.material.icons.outlined.Check
import androidx.compose.material.icons.outlined.Close
import androidx.compose.material.icons.outlined.ContentCopy
import androidx.compose.material.icons.outlined.FilterList
import androidx.compose.material.icons.outlined.KeyboardArrowDown
import androidx.compose.material.icons.outlined.MoreHoriz
import androidx.compose.material.icons.outlined.Pause
import androidx.compose.material.icons.outlined.PlayArrow
import androidx.compose.material.icons.outlined.PushPin
import androidx.compose.material.icons.outlined.Schedule
import androidx.compose.material.icons.outlined.Search
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.snapshotFlow
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.input.nestedscroll.NestedScrollConnection
import androidx.compose.ui.input.nestedscroll.NestedScrollSource
import androidx.compose.ui.input.nestedscroll.nestedScroll
import androidx.compose.ui.layout.Layout
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.dp
import androidx.navigation.NavHostController
import dev.rivulet.app.logic.FlowFacts
import dev.rivulet.app.logic.FlowRecord
import dev.rivulet.app.logic.FlowRow
import dev.rivulet.app.logic.fallback
import dev.rivulet.app.logic.Format
import dev.rivulet.app.logic.InsightConnections
import dev.rivulet.app.logic.InsightConnections.Show
import dev.rivulet.app.logic.LinkKey
import dev.rivulet.app.logic.LinkOrder
import dev.rivulet.app.logic.LinkPoint
import dev.rivulet.app.logic.LinkTrace
import dev.rivulet.app.logic.Phrase
import dev.rivulet.app.logic.during
import dev.rivulet.app.logic.own
import dev.rivulet.app.logic.times
import dev.rivulet.app.model.InsightMode
import dev.rivulet.app.model.InsightModel
import dev.rivulet.app.model.KernelStore
import dev.rivulet.app.model.LinkChoice
import dev.rivulet.app.model.LinkInvestigation
import dev.rivulet.app.model.LinkPool
import dev.rivulet.app.model.SubjectReport
import dev.rivulet.app.model.words
import dev.rivulet.control.FlowOriginKind
import dev.rivulet.control.InsightCondition
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.first

/** What a chooser narrows by, as the pages call it. */
internal fun axisTitle(axis: LinkKey.Axis): String = when (axis) {
    LinkKey.Axis.Source -> Phrase.kind("app")
    LinkKey.Axis.Site -> Phrase.kind("site")
    else -> tr(S.outbound)
}

/** The connections: what each moves now stands in one column at the right. The controls above
 * them leave when the list is read down, and come back when it is pulled up. [title] is there on
 * the tab's own page; without it the list is over another page. */
@Composable
internal fun LinksPage(ways: InsightWays, state: LinkInvestigation, number: Long, nav: NavHostController, title: (@Composable () -> Unit)? = null, ofProblem: Boolean = false) {
    val model = ways.insight
    val flows = model.flows
    Reading(model)
    val now = rememberNow()
    val naming = remember(model.store.flowGeneration, model.store.flowRoles(), flows.rulesGeneration, model.discovery.problems) { model.naming }
    val frame = state.paused ?: remember(flows.rows, flows.unavailable, flows.omitted, model.network, now) { model.frame(now) }
    val pool = remember(frame, naming, state.narrowing) { state.pool(frame, naming, flows::speed) }
    val place = rememberListPlace()
    if (state.order.live) {
        val latest by rememberUpdatedState(frame to naming)
        LaunchedEffect(state.narrowing) {
            while (true) {
                // Below its top the list is being read, and its rows keep their places.
                snapshotFlow { place.resting }.first { it }
                state.settle(latest.first, latest.second, flows::speed)
                delay(LinkInvestigation.REST_MS)
            }
        }
    }
    var searching by rememberSaveable { mutableStateOf(false) }
    val endSearch = { searching = false; state.search = "" }
    BackHandler(searching, endSearch)
    var controls by rememberSaveable(state.narrowing, model.everywhere) { mutableStateOf(true) }
    val shown by animateFloatAsState(if (controls) 1f else 0f, tween(200), label = "controls")
    val back = rememberBack(nav)
    val awake = model.store.status.isOpen || state.paused != null
    val waiting = ofProblem && state.evidence == null
    BarScaffold(
        title = {
            when {
                searching -> FindField(state.search, prompt = tr(S.search_connections), focused = true) { state.search = it }
                title != null -> title()
                else -> Column {
                    Text(InsightMode.Links.title, maxLines = 1)
                    state.evidence?.let { Text(it, style = MaterialTheme.typography.bodySmall.tabular, color = Data.colors.t3, maxLines = 1, overflow = TextOverflow.MiddleEllipsis) }
                }
            }
        },
        back = if (title != null && !searching) null else BarBack(if (searching) endSearch else back::go),
        actions = {
            if (awake && !searching) IconButton(onClick = { searching = true }) { Icon(Icons.Outlined.Search, contentDescription = tr(S.search_connections)) }
            if (awake && !ofProblem) ListOptions(model, state, frame)
        },
        under = if (awake) ({ LinkControls(ways, state, frame, pool, model.namesApps, over = title == null, waiting) }) else null,
        shown = { shown },
    ) { padding ->
        if (!awake) return@BarScaffold Asleep(padding)
        LinkRows(ways, state, number, frame, pool, place, padding, waiting) { controls = it }
    }
}

// MARK: The bar

private enum class Option { Order, Network, Period }

/** The order, what the list covers, and holding it still. */
@Composable
private fun ListOptions(model: InsightModel, state: LinkInvestigation, frame: LinkInvestigation.Frame) {
    MoreMenu(tr(S.show)) { close ->
        var option: Option? by remember { mutableStateOf(null) }
        when (option) {
            null -> {
                MenuWay(tr(S.sort), state.order.title, Icons.AutoMirrored.Outlined.Sort) { option = Option.Order }
                if (state.paused == null) {
                    MenuWay(Phrase.kind("network"), if (model.everywhere) tr(S.all_networks) else currentNetwork(model.store), networkIcon(model.store.info?.network?.kind)) { option = Option.Network }
                    MenuWay(tr(S.period), period(state.period), Icons.Outlined.Schedule) { option = Option.Period }
                }
                MenuItem(if (state.paused == null) tr(S.pause_updates) else tr(S.back_to_live), if (state.paused == null) Icons.Outlined.Pause else Icons.Outlined.PlayArrow) {
                    state.paused = if (state.paused == null) frame else null
                    close()
                }
            }
            Option.Order -> MenuChoices(LinkOrder.entries, state.order, { it.title }) { state.order = it; close() }
            Option.Network -> MenuChoices(listOf(false, true), model.everywhere, { if (it) tr(S.all_networks) else currentNetwork(model.store) }) { model.everywhere = it; close() }
            Option.Period -> MenuChoices(LinkInvestigation.Period.entries, state.period, ::period) { state.period = it; close() }
        }
    }
}

private fun period(p: LinkInvestigation.Period) = tr(S.last_min, p.minutes)

private fun currentNetwork(store: KernelStore): String = store.info?.network?.id?.let(store::networkName) ?: tr(S.current_network)

/** The button with the rest of a page's actions. */
@Composable
internal fun MoreMenu(label: String, content: @Composable ColumnScope.(close: () -> Unit) -> Unit) {
    var open by remember { mutableStateOf(false) }
    Box {
        IconButton(onClick = { open = true }) { Icon(Icons.Outlined.MoreHoriz, contentDescription = label) }
        Menu(expanded = open, onDismissRequest = { open = false }) { content { open = false } }
    }
}

/** A line of a menu that leads to its choices, with the one in effect. */
@Composable
private fun MenuWay(title: String, value: String, icon: androidx.compose.ui.graphics.vector.ImageVector, open: () -> Unit) = DropdownMenuItem(
    text = {
        Column {
            Text(title)
            Text(value, Modifier.widthIn(max = 180.dp), style = MaterialTheme.typography.bodySmall, color = Data.colors.t3, maxLines = 1, overflow = TextOverflow.MiddleEllipsis)
        }
    },
    leadingIcon = { Icon(icon, contentDescription = null) }, trailingIcon = { Chevron() }, onClick = open,
)

@Composable
internal fun <T> MenuChoices(options: List<T>, selected: T, title: (T) -> String, select: (T) -> Unit) = options.forEach { option ->
    DropdownMenuItem(
        text = { Text(title(option), Modifier.widthIn(max = 220.dp), maxLines = 1, overflow = TextOverflow.MiddleEllipsis) }, modifier = Modifier.semantics { this.selected = option == selected },
        leadingIcon = { if (option == selected) Icon(Icons.Outlined.Check, null, tint = Data.colors.accentText) else Spacer(Modifier.size(24.dp)) }, onClick = { select(option) },
    )
}

// MARK: Above the list

/** Which connections, and of what; beside it what they move in all, over the column where each
 * says its own. */
@Composable
private fun LinkControls(ways: InsightWays, state: LinkInvestigation, frame: LinkInvestigation.Frame, pool: LinkPool, namesApps: Boolean, over: Boolean, waiting: Boolean) {
    val model = ways.insight
    val focus = LocalFocusManager.current
    val counted = !waiting && model.flows.known(state)
    var choosing: LinkKey.Axis? by remember { mutableStateOf(null) }
    // Which app a connection is of is only known where the kernel can tell.
    val apps = namesApps || state.filters.any { it.id.axis == LinkKey.Axis.Source }
    Column(Modifier.fillMaxWidth().clearOfSides().padding(horizontal = PageInset).padding(top = 2.dp, bottom = 8.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        BoxWithConstraints(Modifier.fillMaxWidth()) {
            val width = maxWidth
            Row(Modifier.horizontalScroll(rememberScrollState())) {
                val narrow = width < 360.dp * LocalDensity.current.fontScale
                Segments(
                    Show.entries, state.status, { it.title }, Modifier.widthIn(min = width),
                    count = if (counted) ({ pool.count(it).toLong() }) else null, alarm = { it == Show.Failed && pool.troubled },
                    compact = narrow, height = 32.dp, labelInset = if (narrow) 5.dp else 12.dp,
                ) { focus.clearFocus(); state.status = it }
            }
        }
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
            Row(Modifier.weight(1f).horizontalScroll(rememberScrollState()), horizontalArrangement = Arrangement.spacedBy(7.dp)) {
                (if (apps) listOf(LinkKey.Axis.Source) else emptyList()).plus(listOf(LinkKey.Axis.Site, LinkKey.Axis.Exit)).forEach { axis ->
                    AxisChip(axis, state.filters.firstOrNull { it.id.axis == axis }, { focus.clearFocus(); choosing = axis }) { state.choose(axis, null) }
                }
            }
            if (counted && state.evidence == null) Moving(state, pool)
        }
        val subject = state.filters.singleOrNull()?.takeIf { it.id.axis == LinkKey.Axis.Source || it.id.axis == LinkKey.Axis.Site || it.id.axis == LinkKey.Axis.Exit && it.id != LinkKey.blocked }
        if (subject != null && !over) SubjectLine(ways, state, frame, subject)
    }
    choosing?.let { SubjectChooser(model, state, frame, it) { choosing = null } }
}

@Composable
private fun AxisChip(axis: LinkKey.Axis, point: LinkPoint?, choose: () -> Unit, clear: () -> Unit) {
    val colors = Data.colors
    val ink = if (point == null) colors.t1 else colors.accentText
    val style = MaterialTheme.typography.labelLarge
    val name = axisTitle(axis)
    Row(
        Modifier.clip(RoundedCornerShape(10.dp)).background(if (point == null) colors.fill else colors.accent.copy(alpha = 0.16f)).heightIn(min = 36.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Row(
            Modifier.clickable(role = Role.Button, onClick = choose).heightIn(min = 36.dp).padding(start = 11.dp, end = if (point == null) 7.dp else 3.dp)
                .semantics(mergeDescendants = true) { if (point != null) contentDescription = name + " " + point.title },
            verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(5.dp),
        ) {
            if (point == null) {
                Text(name, style = style, color = ink, maxLines = 1)
                Icon(Icons.Outlined.KeyboardArrowDown, contentDescription = null, Modifier.size(16.dp), tint = colors.t3)
            } else {
                if (axis != LinkKey.Axis.Exit) LinkIdentity(point, 18.dp)
                Text(point.title, Modifier.widthIn(max = 150.dp), style = style, color = ink, maxLines = 1, overflow = TextOverflow.MiddleEllipsis)
            }
        }
        if (point != null) Box(Modifier.clickable(role = Role.Button, onClick = clear).heightIn(min = 36.dp).padding(horizontal = 8.dp), contentAlignment = Alignment.Center) {
            Icon(Icons.Outlined.Close, contentDescription = tr(S.remove_prefix) + point.title, Modifier.size(16.dp), tint = ink)
        }
    }
}

/** What the active ones move now; when the list is held, since when, and the way on. */
@Composable
private fun Moving(state: LinkInvestigation, pool: LinkPool) {
    val held = state.paused
    if (held == null) {
        Column(horizontalAlignment = Alignment.End) {
            RateFigure(up = false, pool.down, MaterialTheme.typography.labelMedium)
            RateFigure(up = true, pool.up, MaterialTheme.typography.labelMedium)
        }
        return
    }
    Row(
        Modifier.clip(CircleShape).clickable(onClickLabel = tr(S.back_to_live), role = Role.Button) { state.paused = null }.heightIn(min = 36.dp).padding(horizontal = 6.dp),
        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(4.dp),
    ) {
        Icon(Icons.Outlined.Pause, contentDescription = null, Modifier.size(16.dp), tint = Data.colors.accentText)
        Text(Format.clock(held.end), style = MaterialTheme.typography.bodySmall.tabular, color = Data.colors.accentText, maxLines = 1)
    }
}

/** `↓ 1.4 MB/s` in its direction's colour. */
@Composable
private fun RateFigure(up: Boolean, rate: Long, style: androidx.compose.ui.text.TextStyle) {
    val colors = Data.colors
    val said = (if (up) Phrase.upload else Phrase.download) + " " + Format.rate(rate.toDouble())
    Text(
        (if (up) "↑ " else "↓ ") + if (rate == 0L) "0" else Format.rate(rate.toDouble()), Modifier.semantics { contentDescription = said }, style = style.tabular,
        color = if (rate == 0L) colors.t4 else if (up) colors.upText else colors.downText, maxLines = 1,
    )
}

/** How the one the list is narrowed to is doing, and the way to all that is known of it. */
@Composable
private fun SubjectLine(ways: InsightWays, state: LinkInvestigation, frame: LinkInvestigation.Frame, point: LinkPoint) {
    val model = ways.insight
    val question = SubjectReport.Question(point.id, model.network)
    LaunchedEffect(question) { model.subjects.follow(question) }
    val live = remember(frame, point.id, state.period) { model.live(point.id, frame, state.period) }
    val status = model.status(model.subjects.answer(question)?.going(live), live, frame.end)
    Row(
        Modifier.fillMaxWidth().clip(RoundedCornerShape(10.dp)).clickable(role = Role.Button) { ways.choose(point) }.heightIn(min = 40.dp),
        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Row(Modifier.weight(1f), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            Text(point.title, Modifier.weight(1f, fill = false).alignByBaseline(), style = MaterialTheme.typography.labelLarge, color = Data.colors.t1, maxLines = 1, overflow = TextOverflow.MiddleEllipsis)
            status?.let { Text(it.text, Modifier.alignByBaseline(), style = MaterialTheme.typography.bodyMedium.tabular, color = Data.colors.of(it.tone), maxLines = 1) }
        }
        Chevron()
    }
}

// MARK: The list

/** Bundles hold no other keys of a lazy list. */
private val FlowRecord.key: String get() = "$generation.$id.$startedMs.$rejected"

@Composable
private fun LinkRows(
    ways: InsightWays, state: LinkInvestigation, number: Long, frame: LinkInvestigation.Frame, pool: LinkPool, place: ListPlace, padding: PaddingValues,
    waiting: Boolean, controls: (Boolean) -> Unit,
) {
    val rows = pool.visible
    val list = place.list
    val density = LocalDensity.current
    val focus = LocalFocusManager.current
    place.Keep(remember(rows) { rows.map { it.id.key } }, of = state.narrowing, change = state.order.live)
    val show by rememberUpdatedState(controls)
    val away = remember(density) {
        object : NestedScrollConnection {
            var moved = 0f
            override fun onPostScroll(consumed: Offset, available: Offset, source: NestedScrollSource): Offset {
                val step = -consumed.y
                if (step == 0f) return Offset.Zero
                if (step > 0) focus.clearFocus()
                moved = if (moved > 0 == step > 0) moved + step else step
                with(density) { if (moved > 28.dp.toPx()) show(false) else if (moved < -36.dp.toPx() || !list.canScrollBackward) show(true) }
                return Offset.Zero
            }
        }
    }
    LazyColumn(Modifier.fillMaxSize().nestedScroll(away).then(place.touch), list, contentPadding = PaddingValues(top = padding.calculateTopPadding(), bottom = padding.calculateBottomPadding())) {
        items(rows, key = { it.id.key }, contentType = { 0 }) { trace -> LinkRow(ways, state, trace, Modifier.animateItem(fadeInSpec = null, fadeOutSpec = null)) { ways.inspect(trace, state, number) } }
        if (rows.isEmpty()) item(key = "empty") { EmptyList(ways, state, frame, waiting) } else if (state.evidence == null) item(key = "end") { ListEnd(ways.insight, state) }
    }
}

/** What the list covers, where it ends. */
@Composable
private fun ListEnd(model: InsightModel, state: LinkInvestigation) {
    val style = MaterialTheme.typography.bodySmall.tabular
    Column(Modifier.fillMaxWidth().padding(vertical = 22.dp, horizontal = PageInset), horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(4.dp)) {
        Text((if (model.everywhere) tr(S.all_networks) else currentNetwork(model.store)) + " · " + period(state.period), style = style, color = Data.colors.t3)
        (model.flows.unavailable ?: model.flows.omitted.takeIf { it > 0 }?.let { tr(S.not_loaded, it) })?.let { Text(it, style = style, color = Data.colors.reject) }
    }
}

@Composable
private fun EmptyList(ways: InsightWays, state: LinkInvestigation, frame: LinkInvestigation.Frame, waiting: Boolean) {
    val model = ways.insight
    val flows = model.flows
    Column(Modifier.fillMaxWidth().padding(vertical = 56.dp, horizontal = PageInset), horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(6.dp)) {
        if (waiting || !flows.known(state)) return@Column CircularProgressIndicator(Modifier.size(24.dp), strokeWidth = 2.dp)
        Text(
            flows.unavailable ?: if (state.restricted) tr(S.no_matching_connections) else tr(S.no_connections_in_this_period), style = MaterialTheme.typography.bodyMedium,
            color = if (flows.unavailable == null) Data.colors.t3 else Data.colors.reject,
        )
        LinkInvestigation.host(state.search)?.let { host -> TextButton(onClick = { ways.examine(host) }) { Text(tr(S.test, host), maxLines = 1, overflow = TextOverflow.MiddleEllipsis) } }
        val others = model.others(state, frame.end)
        if (others > 0) TextButton(onClick = { model.everywhere = true }) { Text(tr(S.all_networks_count, others)) }
        if (state.restricted) TextButton(onClick = state::clear) { Text(tr(S.clear_filters)) }
    }
}

/** Who connected where, how it went, and what it moves now. */
@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun LinkRow(ways: InsightWays, state: LinkInvestigation, trace: LinkTrace, modifier: Modifier = Modifier, open: () -> Unit) {
    var menu by remember { mutableStateOf(false) }
    val known = trace.row.origin?.let { it.kind != FlowOriginKind.System || it.key != "unknown" } == true
    val large = veryLarge
    Box(modifier) {
        Row(
            Modifier.combinedClickable(onLongClickLabel = tr(S.connection_actions), onLongClick = { menu = true }, onClick = open).padding(horizontal = PageInset).partRow(39.dp).fillMaxWidth().heightIn(min = 60.dp).padding(vertical = 8.dp),
            verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(11.dp),
        ) {
            LinkIdentity(if (known) trace.source else trace.site, RowIconSize)
            if (large) Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                LinkWords(trace, state.order, known, large = true)
                LinkFigure(trace, state.order, Alignment.Start)
            } else {
                Box(Modifier.weight(1f)) { LinkWords(trace, state.order, known, large = false) }
                LinkFigure(trace, state.order, Alignment.End)
            }
        }
        Menu(expanded = menu, onDismissRequest = { menu = false }, offset = RowMenuOffset) {
            LinkActions(ways, state, trace, narrow = { state.follow(it, trace) }) { menu = false }
        }
    }
}

/** The host over `微信 · tokyo-naive · 437 ms · 05:28:14`: the rule in place of the way out for
 * one refused. */
@Composable
private fun LinkWords(trace: LinkTrace, order: LinkOrder, app: Boolean, large: Boolean) {
    val colors = Data.colors
    val row = trace.row
    val time = Format.clock(if (order == LinkOrder.Ended) row.endedMs ?: row.startedMs else row.startedMs)
    val first = if (trace.status == Show.Failed) null else row.timing?.firstDownloadMs?.let { FlowFacts.ms(it).text }
    val way = if (trace.status == Show.Rejected) trace.rule.title.takeIf { it != "—" } ?: row.ending.orEmpty() else trace.exit.title
    val parts = listOfNotNull(trace.source.title.takeIf { app }, way, first.takeIf { !large }, time)
    Column(verticalArrangement = Arrangement.spacedBy(3.dp)) {
        Text(
            trace.host.title, style = MaterialTheme.typography.bodyLarge, color = colors.t1, maxLines = if (large) 2 else 1,
            overflow = if (large) TextOverflow.Ellipsis else TextOverflow.MiddleEllipsis,
        )
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
            val tint = when (trace.status) {
                Show.Active -> colors.ok
                Show.Failed -> if (trace.trouble == null) colors.t3 else colors.danger
                Show.Rejected -> colors.reject
                Show.All -> colors.t4
            }
            Box(Modifier.size(7.dp).background(tint, CircleShape).semantics { contentDescription = if (trace.status == Show.All) tr(S.ended) else trace.status.title })
            WholeParts(parts, large)
        }
    }
}

/** Parts one after another; what no longer fits is left out whole, from the end. Where the text is
 * very large each has a line. */
@Composable
private fun WholeParts(parts: List<String>, lines: Boolean) {
    val style = MaterialTheme.typography.bodySmall.tabular
    if (lines) return Text(parts.joinToString("\n"), style = style, color = Data.colors.t3)
    Layout(content = {
        parts.forEachIndexed { i, part -> Text(if (i == 0) part else " · $part", style = style, color = Data.colors.t3, maxLines = 1, overflow = TextOverflow.Ellipsis) }
    }) { measurables, constraints ->
        var left = constraints.maxWidth
        val placed = measurables.mapIndexedNotNull { i, m ->
            // The first two always stand, the second as far as it goes.
            if (i > 1 && m.maxIntrinsicWidth(Constraints.Infinity) > left) left = 0
            if (left <= 0) null else m.measure(Constraints(maxWidth = left)).also { left -= it.width }
        }
        val line = TextLine(placed)
        layout(placed.sumOf { it.width }, line.height) {
            var x = 0
            placed.forEach { it.placeRelative(x, line.y(it)); x += it.width }
        }
    }
}

@Composable
private fun LinkFigure(trace: LinkTrace, order: LinkOrder, side: Alignment.Horizontal) {
    val colors = Data.colors
    val row = trace.row
    val style = MaterialTheme.typography.bodyMedium
    when {
        row.fellBack -> Text(row.fallback, style = style.tabular, color = colors.t3, maxLines = 1)
        trace.status == Show.Rejected -> Text(tr(S.blocked), style = style, color = colors.reject, maxLines = 1)
        trace.status == Show.Failed -> Text("${FlowFacts.failureWords(row, trace.direct)} ${row.times}".trim(), style = style.tabular, color = if (trace.trouble == null) colors.t2 else colors.danger, maxLines = 1)
        order == LinkOrder.Bytes -> Text(Format.bytes(row.downloaded + row.uploaded), style = style.tabular, color = colors.t2, maxLines = 1)
        trace.status != Show.Active -> Unit
        // Only what moves is written out; one that rests leaves a faint mark.
        row.downRate == 0L && row.upRate == 0L -> Text("0", style = MaterialTheme.typography.bodySmall.tabular, color = colors.t4)
        else -> Column(horizontalAlignment = side, verticalArrangement = Arrangement.spacedBy(2.dp)) {
            for ((up, rate) in listOf(false to row.downRate, true to row.upRate)) {
                if (rate > 0) RateFigure(up, rate, style.copy(fontWeight = if (rate >= 1 shl 20) FontWeight.SemiBold else FontWeight.Normal))
            }
        }
    }
}

/** What can be done to one connection, in its row's menu and on its page. */
@Composable
internal fun ColumnScope.LinkActions(ways: InsightWays, state: LinkInvestigation, trace: LinkTrace, narrow: (LinkPoint) -> Unit, close: () -> Unit) {
    val context = LocalContext.current
    val flows = ways.insight.flows
    val row = trace.row
    var related by remember { mutableStateOf(false) }
    if (related) {
        trace.path.drop(1).forEach { point -> MenuItem(point.title, axisIcon(point.id.axis)) { close(); narrow(point) } }
        return
    }
    DropdownMenuItem({ Text(tr(S.related_connections_only)) }, leadingIcon = { Icon(Icons.Outlined.FilterList, null) }, trailingIcon = { Chevron() }, onClick = { related = true })
    MenuItem(tr(S.copy_destination), Icons.Outlined.ContentCopy) { close(); copy(context, tr(S.destination), row.targetAddress) }
    if (!flows.store.followed) {
        if (row.kind != FlowRow.Kind.Rejected) MenuItem(tr(S.change_route), Icons.AutoMirrored.Outlined.AltRoute) { close(); ways.reroute(row) }
        row.application?.let { app -> MenuItem(tr(S.create_rule_for_this_app), Icons.Outlined.Apps) { close(); ways.rule(app, row) } }
    }
    if (state.paused == null && flows.canClose(row)) MenuItem(tr(S.close_connection), Icons.Outlined.Cancel, danger = true) { close(); flows.close(row) }
}

// MARK: Choosing

/** The apps, sites or outbounds of the connections listed. One tap narrows the list to it. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun SubjectChooser(model: InsightModel, state: LinkInvestigation, now: LinkInvestigation.Frame, axis: LinkKey.Axis, dismiss: () -> Unit) {
    // As they were when the sheet opened, so that nothing moves under the finger.
    val naming = remember { model.naming }
    val all = remember { state.choices(axis, now, naming) }
    val pins = model.pins
    val pinned = remember(pins) {
        val from = now.end - state.period.minutes * 60_000L
        val traces = now.rows.filter { state.evidence != null || it.during(from, now.end) }.map { LinkTrace(it, naming) }
        pins.associate { pin -> pin.id to traces.count { pin.id in it && (pin.id.own || !it.row.own) } }
    }
    var query by remember { mutableStateOf("") }
    val rows = query.trim().let { q -> if (q.isEmpty()) all else all.filter { it.point.title.contains(q, ignoreCase = true) } }
    val chosen = state.filters.firstOrNull { it.id.axis == axis }
    Sheet(dismiss, color = Data.colors.card) {
        Column(Modifier.padding(horizontal = PageInset).padding(bottom = 6.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
            Text(axisTitle(axis), style = MaterialTheme.typography.titleLarge, color = Data.colors.t1)
            FindField(query, prompt = tr(S.search_by, axisTitle(axis))) { query = it }
        }
        LazyColumn(Modifier.fillMaxWidth().heightIn(min = 320.dp)) {
            if (pins.isNotEmpty() && query.isBlank()) {
                item(key = "pins") { SheetLabel(tr(S.pin)) }
                items(pins, key = { "pin:${it.id.axis}:${it.id.name}:${it.id.kind}" }) { pin ->
                    ChooserRow(model, pin.title, pin, pinned[pin.id] ?: 0, on = state.filters.singleOrNull()?.id == pin.id) { state.follow(pin); dismiss() }
                }
                item(key = "rest") { SheetLabel(axisTitle(axis)) }
            }
            if (query.isBlank()) item(key = "all") { ChooserRow(model, tr(S.all), null, all.sumOf { if (it.point.id.own && state.evidence == null) 0 else it.count }, on = chosen == null) { state.choose(axis, null); dismiss() } }
            items(rows, key = { "${it.point.id.name}:${it.point.id.kind}" }) { choice ->
                ChooserRow(
                    model, choice.point.title, choice.point, choice.count, choice, hosts = state.status != Show.Failed,
                    on = chosen?.id == choice.point.id,
                ) { state.choose(axis, choice.point); dismiss() }
            }
            if (rows.isEmpty() && query.isNotBlank()) item(key = "none") {
                Text(tr(S.no_results), Modifier.padding(horizontal = PageInset, vertical = 24.dp), style = MaterialTheme.typography.bodyMedium, color = Data.colors.t3)
            }
        }
    }
}

@Composable
internal fun SheetLabel(text: String) =
    Text(text, Modifier.padding(horizontal = PageInset).padding(top = 12.dp, bottom = 4.dp), style = MaterialTheme.typography.labelLarge, color = Data.colors.t3)

@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun ChooserRow(
    model: InsightModel, title: String, point: LinkPoint?, count: Int, choice: LinkChoice? = null, hosts: Boolean = false, on: Boolean, choose: () -> Unit,
) {
    val colors = Data.colors
    var menu by remember { mutableStateOf(false) }
    Box {
        Row(
            Modifier.fillMaxWidth().combinedClickable(onLongClick = { menu = point != null }, onClick = choose).semantics { selected = on }.heightIn(min = 50.dp).padding(horizontal = PageInset, vertical = 6.dp),
            verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            if (point != null) LinkIdentity(point, 26.dp) else Spacer(Modifier.size(26.dp))
            Text(title, Modifier.weight(1f), style = MaterialTheme.typography.bodyLarge, color = if (on) colors.accentText else colors.t1, maxLines = 1, overflow = TextOverflow.MiddleEllipsis)
            val trouble = choice?.trouble
            if (trouble != null) ConditionMark(trouble.condition, model.store.words(trouble.problem).title)
            else if (hosts && !choice?.troubled.isNullOrEmpty()) TroubledMark(choice.troubled)
            Text("$count", style = MaterialTheme.typography.bodyMedium.tabular, color = colors.t3, maxLines = 1)
            if (on) Icon(Icons.Outlined.Check, contentDescription = null, Modifier.size(18.dp), tint = colors.accentText)
        }
        if (point != null) Menu(expanded = menu, onDismissRequest = { menu = false }, offset = RowMenuOffset) { PinItem(model, point) { menu = false } }
    }
}

/** Keeps something at the top of the choosers. */
@Composable
internal fun PinItem(model: InsightModel, point: LinkPoint, close: () -> Unit) =
    MenuItem(if (model.pinned(point)) tr(S.unpin) else tr(S.pin), Icons.Outlined.PushPin) { close(); model.togglePin(point) }
