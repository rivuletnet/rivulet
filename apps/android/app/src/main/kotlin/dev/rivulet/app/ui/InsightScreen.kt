package dev.rivulet.app.ui

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import androidx.compose.foundation.background
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.sizeIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.navigation.NavGraphBuilder
import androidx.navigation.NavHostController
import androidx.navigation.compose.composable
import androidx.navigation.toRoute
import dev.rivulet.app.logic.FlowRow
import dev.rivulet.app.logic.InsightConnections
import dev.rivulet.app.logic.LinkKey
import dev.rivulet.app.logic.LinkPoint
import dev.rivulet.app.logic.LinkTrace
import dev.rivulet.app.model.DiagnoseModel
import dev.rivulet.app.model.InsightMode
import dev.rivulet.app.model.InsightModel
import dev.rivulet.app.model.KernelStore
import dev.rivulet.app.model.LinkInvestigation
import dev.rivulet.app.model.ReadingsModel
import dev.rivulet.app.model.RulesModel
import dev.rivulet.app.model.words
import dev.rivulet.control.InsightProblem
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.launch
import kotlinx.serialization.Serializable

/** Every problem that is kept. */
@Serializable data object ProblemsRoute : Route

@Serializable data class ProblemRoute(val id: Long) : Route

/** The apps, or the sites, by what they moved: [axis] is a [LinkKey.Axis] by its name. */
@Serializable data class MoversRoute(val axis: String) : Route

/** An app, a site or an outbound. */
@Serializable data class SubjectRoute(val axis: String = "", val key: String = "", val kind: String = "", val title: String = "") : Route {
    constructor(p: LinkPoint) : this(p.id.axis.name, p.id.name, p.id.kind, p.title)

    val point: LinkPoint get() = LinkPoint(LinkKey(LinkKey.Axis.valueOf(axis), key, kind), title)
}

/** The connections of [of], or of [problem], over the page about it. */
@Serializable data class LinksRoute(val number: Long, val axis: String = "", val key: String = "", val kind: String = "", val title: String = "", val failed: Boolean = false, val problem: Long = 0) : Route {
    constructor(number: Long, of: LinkPoint, failed: Boolean) : this(number, of.id.axis.name, of.id.name, of.id.kind, of.title, failed)

    val of: LinkPoint? get() = if (axis.isEmpty()) null else LinkPoint(LinkKey(LinkKey.Axis.valueOf(axis), key, kind), title)
}

/** The connection that the list [number] has open. */
@Serializable data class LinkRoute(val number: Long) : Route

/** What the kernel puts together to be sent to someone who helps. */
@Serializable data object ReportRoute : Route

/** The ways between the insight's pages. A page that is open already is gone back to. */
internal class InsightWays(
    private val models: PageModels, private val nav: NavHostController, private val scope: CoroutineScope, private val open: (Route) -> Unit,
) {
    val insight: InsightModel get() = models.insight
    val readings: ReadingsModel get() = models.readings

    private fun go(route: Route) {
        val there = runCatching { nav.getBackStackEntry(route) }.getOrNull()
        if (there == null) open(route) else if (there.id != nav.currentBackStackEntry?.id) nav.popBackStack(route, inclusive = false)
    }

    /** What is known of an app, a site or an outbound. */
    fun choose(point: LinkPoint) {
        if (point.id != LinkKey.blocked) go(SubjectRoute(insight.discovery.named(point)))
    }

    fun show(problem: InsightProblem) = go(ProblemRoute(problem.id))

    fun problems() = open(ProblemsRoute)

    fun movers(axis: LinkKey.Axis) = open(MoversRoute(axis.name))

    fun report() = open(ReportRoute)

    /** The connections of what a page is about, apart from the list of 连接 and its conditions. */
    fun connections(point: LinkPoint, failed: Boolean = false) = open(LinksRoute(insight.listNumber(), point, failed))

    /** The connections of a problem, one by one, as far as they are kept. */
    fun connections(problem: InsightProblem) = open(LinksRoute(insight.listNumber(), problem = problem.id))

    /** A connection of a list, in full. */
    fun inspect(trace: LinkTrace, state: LinkInvestigation, number: Long) {
        state.open(trace)
        open(LinkRoute(number))
    }

    /** The last test of whether a destination works. */
    val diagnose: DiagnoseModel get() = models.diagnose

    /** Tests whether a destination works now. */
    fun examine(target: String) {
        models.diagnose.target = target
        models.diagnose.run()
        open(DiagnoseRoute)
    }

    /** The rules in use, by which a site is sent another way. */
    val rules: RulesModel get() = models.rules

    /** Sends a connection's destination elsewhere from now on. */
    fun reroute(row: FlowRow) = models.rules.beginReroute(row) { open(RuleEditRoute()) }

    /** A rule for the app a connection is of. */
    fun rule(app: String, row: FlowRow) = models.rules.beginForApp(app, row) { open(RuleRoute()) }

    /** Gets a problem's connections into the list opened for them. */
    fun fill(state: LinkInvestigation, id: Long) {
        scope.launch {
            val problem = insight.discovery.problem(id) ?: return@launch
            runCatching { insight.discovery.connections(problem) }
                .onSuccess { state.showEvidence(insight.store.words(problem).run { title + " " + full(System.currentTimeMillis()) }, it) }
                .onFailure { insight.store.actionError = tr(S.couldn_t_read_connections, KernelStore.message(it)) }
        }
    }
}

@Composable
private fun rememberWays(models: PageModels, nav: NavHostController): InsightWays {
    val open = rememberOpen(nav)
    val scope = rememberCoroutineScope()
    return remember(models, nav, open, scope) { InsightWays(models, nav, scope, open) }
}

/** Keeps what a page shows read while it is on screen: the connections where it has any, and
 * with [all] what only 发现 needs. */
@Composable
internal fun Reading(model: InsightModel, connections: Boolean = true, all: Boolean = false) {
    DisposableEffect(model, connections, all) {
        model.attach(all)
        if (connections) model.flows.attach()
        onDispose {
            if (connections) model.flows.detach()
            model.detach(all)
        }
    }
    if (connections) LaunchedEffect(model.store.configVersion) { model.flows.loadRules() }
}

internal fun NavGraphBuilder.insightPages(models: PageModels, nav: NavHostController) {
    composable<ProblemsRoute> { ProblemsPage(rememberWays(models, nav), nav) }
    composable<ProblemRoute> { ProblemPage(rememberWays(models, nav), it.toRoute<ProblemRoute>().id, nav) }
    composable<MoversRoute> { MoversPage(rememberWays(models, nav), LinkKey.Axis.valueOf(it.toRoute<MoversRoute>().axis), nav) }
    composable<SubjectRoute> { SubjectPage(rememberWays(models, nav), it.toRoute<SubjectRoute>().point, nav) }
    composable<LinksRoute> { e ->
        val route = e.toRoute<LinksRoute>()
        val ways = rememberWays(models, nav)
        val state = models.insight.list(route.number) {
            follow(route.of)
            if (route.failed) status = InsightConnections.Show.Failed
        }
        if (route.problem != 0L) LaunchedEffect(state) { if (state.evidence == null) ways.fill(state, route.problem) }
        LinksPage(ways, state, route.number, nav, ofProblem = route.problem != 0L)
    }
    composable<LinkRoute> { e ->
        val number = e.toRoute<LinkRoute>().number
        LinkPage(rememberWays(models, nav), models.insight.list(number), nav)
    }
    composable<ReportRoute> { SubScaffold(tr(S.diagnostic_report), nav) { padding -> InsightReport(models.insight.store, padding) } }
}

/** The insight tab: 连接 is about who, 发现 about when. A name leads to its own page from either. */
@Composable
internal fun InsightPage(models: PageModels, nav: NavHostController) {
    val ways = rememberWays(models, nav)
    val modes = @Composable { ModeSwitch(models.insight) }
    when (models.insight.mode) {
        InsightMode.Links -> LinksPage(ways, models.insight.links, 0, nav, title = modes)
        InsightMode.Discoveries -> DiscoveriesPage(ways, title = modes)
    }
}

/** 连接 or 发现, with how many problems there are now. */
@Composable
private fun ModeSwitch(model: InsightModel) {
    BoxWithConstraints {
        val narrow = maxWidth < 228.dp * LocalDensity.current.fontScale
        Segments(
            InsightMode.entries, model.mode, { it.title }, Modifier.horizontalScroll(rememberScrollState()),
            height = BarControl - 6.dp, compact = narrow, labelInset = if (narrow) 3.dp else 12.dp,
            badge = {
                val count = if (it == InsightMode.Discoveries) model.discovery.pressing else 0
                if (count > 0) Box(
                    Modifier.background(Data.colors.reject, CircleShape).sizeIn(minWidth = 18.dp, minHeight = 18.dp).padding(horizontal = 4.dp)
                        .clearAndSetSemantics { contentDescription = tr(S.ongoing_issues, count) },
                    contentAlignment = Alignment.Center,
                ) { Text("$count", style = MaterialTheme.typography.labelSmall.copy(fontWeight = FontWeight.SemiBold).tabular, color = Data.colors.page, maxLines = 1) }
            },
        ) { model.mode = it }
    }
}

/** In place of a page whose kernel does not run; its title stays. */
@Composable
internal fun Asleep(padding: PaddingValues) = NotRunning(Page.Insight.icon, Modifier.padding(padding))
