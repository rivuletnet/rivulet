package dev.rivulet.app.ui

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import androidx.annotation.Keep
import androidx.compose.animation.AnimatedContentTransitionScope
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.EnterTransition
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.FastOutLinearInEasing
import androidx.compose.animation.core.LinearOutSlowInEasing
import androidx.compose.animation.core.VectorConverter
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.slideInHorizontally
import androidx.compose.animation.slideOutHorizontally
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.ime
import androidx.compose.foundation.layout.imeAnimationTarget
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.foundation.layout.only
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Snackbar
import androidx.compose.material3.SnackbarDuration
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.SnackbarResult
import androidx.compose.material3.SnackbarVisuals
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.layout.layout
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalAccessibilityManager
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.dismiss
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.viewmodel.compose.viewModel
import androidx.navigation.NavBackStackEntry
import androidx.navigation.NavDestination.Companion.hasRoute
import androidx.navigation.NavGraph.Companion.findStartDestination
import androidx.navigation.NavHostController
import androidx.navigation.compose.NavHost
import androidx.navigation.compose.composable
import androidx.navigation.compose.currentBackStackEntryAsState
import androidx.navigation.compose.rememberNavController
import androidx.navigation.toRoute
import com.kyant.backdrop.Backdrop
import com.kyant.backdrop.backdrops.layerBackdrop
import com.kyant.backdrop.backdrops.rememberCombinedBackdrop
import com.kyant.backdrop.backdrops.rememberLayerBackdrop
import dev.rivulet.app.RivuletApplication
import dev.rivulet.app.logic.Catalog
import dev.rivulet.app.logic.ConfigText
import dev.rivulet.app.logic.HomeNotice
import dev.rivulet.app.logic.InsightConnections
import dev.rivulet.app.logic.Labels
import dev.rivulet.app.logic.LastHour
import dev.rivulet.app.logic.LinkKey
import dev.rivulet.app.logic.LinkPoint
import dev.rivulet.app.logic.LinkTrace
import dev.rivulet.app.logic.Links
import dev.rivulet.app.logic.Phrase
import dev.rivulet.app.logic.to
import dev.rivulet.app.model.ConfigImport
import dev.rivulet.app.model.InsightMode
import dev.rivulet.app.model.KernelStore
import dev.rivulet.app.model.RulesModel
import dev.rivulet.app.model.RunState
import dev.rivulet.app.system.Background
import dev.rivulet.app.vpn.VpnState
import dev.rivulet.control.ConclusionObjectKind
import dev.rivulet.control.FlowOrigin
import dev.rivulet.control.FlowOriginKind
import dev.rivulet.control.SiteKey
import dev.rivulet.control.TimelineEntry
import kotlin.math.roundToInt
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.async
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.flow.dropWhile
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import kotlinx.serialization.Serializable

/** The pages behind the bottom bar, in the Apple apps' order; the rest are in "更多". Kept by
 * name: navigation finds the enum in routes by its class name, which R8 would rename. */
@Keep
enum class Page(private val localized: () -> String, val icon: ImageVector) {
    Home({ tr(S.home) }, ObjectIcons.Home),
    Nodes({ Phrase.kind("node") }, ObjectIcons.Node),
    Insight({ tr(S.insights) }, ObjectIcons.Insight),
    Rules({ Phrase.rule }, ObjectIcons.Rule),
    More({ tr(S.more) }, RivuletIcons.More);

    val title: String get() = localized()
}

/** The pages listed in "更多", each opening over it. */
enum class MorePage(private val localized: () -> String, val icon: ImageVector) {
    Config({ tr(S.configuration) }, ObjectIcons.Profile),
    Devices({ tr(S.paired_devices) }, ObjectIcons.Devices),
    Diagnose({ tr(S.diagnostics) }, ObjectIcons.Diagnose),
    Logs({ tr(S.logs) }, ObjectIcons.Log),
    Settings({ tr(S.settings) }, ObjectIcons.Settings);

    val title: String get() = localized()
}

// One route per page: the bottom bar's single-top navigation tells pages apart by route.
@Serializable data object HomeRoute : Route

@Serializable data object NodesRoute : Route

@Serializable data class RulesRoute(val sets: Boolean = false) : Route

@Serializable data object InsightRoute : Route

@Serializable data object MoreRoute : Route

val Page.route: Route
    get() = when (this) {
        Page.Home -> HomeRoute
        Page.Nodes -> NodesRoute
        Page.Rules -> RulesRoute()
        Page.Insight -> InsightRoute
        Page.More -> MoreRoute
    }

@Serializable data object SettingsRoute : Route

@Serializable data object DiagnoseRoute : Route

@Serializable data object LogsRoute : Route

@Serializable data object ConfigRoute : Route

/** The paired devices. */
@Serializable data object DevicesRoute : Route

/** A paired device, by its `id`. */
@Serializable data class DeviceRoute(val id: String) : Route

/** A configuration's page, in use or not; with a [version] opened on what that changed, with [asked]
 * at the version an event of the last hour made ([PageModels.asked]). */
@Serializable data class ProfileRoute(val name: String, val version: Long? = null, val asked: Boolean = false) : Route

/** A configuration's text: the one in use when [name] is null. */
@Serializable data class ConfigTextRoute(val name: String? = null) : Route

/** Giving the configuration [name] to someone; [profile] is the same where it does not run. */
@Serializable data class ShareRoute(val name: String, val profile: String? = null) : Route

/** The nodes and the rules of a configuration that is not in use. Pages of their own, as the ones
 * of the bottom bar are about the one in use; the pages they lead to take the name along. */
@Serializable data class ProfileNodesRoute(val profile: String) : Route

@Serializable data class ProfileRulesRoute(val profile: String, val sets: Boolean = false) : Route

val MorePage.route: Route
    get() = when (this) {
        MorePage.Config -> ConfigRoute
        MorePage.Devices -> DevicesRoute
        MorePage.Diagnose -> DiagnoseRoute
        MorePage.Logs -> LogsRoute
        MorePage.Settings -> SettingsRoute
    }

@Serializable data object GuideRoute : Route

@Serializable data object LicensesRoute : Route
@Serializable data class LicenseRoute(val group: String) : Route

/** What keeps the VPN on with the screen off. */
@Serializable data object KeepAliveRoute : Route
@Serializable data object NotificationsRoute : Route

/** An endpoint's page, by its name; its type picks the page. */
@Serializable data class EndpointRoute(val name: String) : Route

/** An endpoint's form: the endpoint [name], or a new one of [type] when [name] is null. */
@Serializable data class EndpointFormRoute(
    val name: String? = null,
    val type: String,
    /** A new Tailscale endpoint on one's own control server. */
    val ownServer: Boolean = false,
    /** The one added here to a followed configuration that has no effect. */
    val leftOut: Boolean = false,
) : Route

/** Setting up Tailscale, until its login is done. */
@Serializable data object TailscaleSetupRoute : Route

/** A device of a Tailscale endpoint, by its `id`. */
@Serializable data class PeerRoute(val endpoint: String, val id: String) : Route

/** A peer of a WireGuard endpoint, by its public key. */
@Serializable data class WireGuardPeerRoute(val endpoint: String, val key: String) : Route

/** Where one destination goes from now on; what is edited is in the rules model. */
@Serializable data class RuleEditRoute(val profile: String? = null) : Route

/** A rule, a comment or a rule set, or a new one: what the rules model has open. */
@Serializable data class RuleRoute(val profile: String? = null) : Route

/** The apps of a condition of the rule being edited, by the condition's id. */
@Serializable data class RuleAppsRoute(val row: Long, val profile: String? = null) : Route

/** The apps that enter the VPN. */
@Serializable data object VpnAppsRoute : Route

/** The node editor: an existing tag, or a new node (of [nodeType], or like [template]) or group
 * (of [groupType] when given). */
@Serializable data class NodeRoute(
    val tag: String? = null,
    val group: Boolean = false,
    val groupType: String? = null,
    val nodeType: String? = null,
    val template: String? = null,
    val profile: String? = null,
) : Route

/** A page of members: a group's (`group`), a node source's (`source`), those of the provider
 * followed as a whole (`provider`) or every node (`all`), with [mark] tinted for a moment. */
@Serializable data class MembersRoute(val kind: String, val tag: String? = null, val mark: String? = null, val profile: String? = null) : Route {
    constructor(scope: NodeScope, mark: String?, profile: String? = null) : this(
        when (scope) {
            is NodeScope.Group -> "group"
            is NodeScope.Source -> "source"
            NodeScope.Provider -> "provider"
            NodeScope.All -> "all"
        },
        when (scope) {
            is NodeScope.Group -> scope.tag
            is NodeScope.Source -> scope.tag
            NodeScope.Provider, NodeScope.All -> null
        },
        mark,
        profile,
    )

    val scope: NodeScope
        get() = when (kind) {
            "group" -> NodeScope.Group(tag.orEmpty())
            "source" -> NodeScope.Source(tag.orEmpty())
            "provider" -> NodeScope.Provider
            else -> NodeScope.All
        }
}

/** A node source's screen; the source is in the sources model. */
@Serializable data class SourceRoute(val profile: String? = null) : Route

@Composable
fun AppShell(
    app: RivuletApplication,
    startPage: Page = Page.Home,
    /** A page of "更多" to open over it at launch (debug builds, for screenshots). */
    startMore: MorePage? = null,
    /** An endpoint's page to open at launch (debug builds, for screenshots). */
    startEndpoint: String? = null,
    onStart: () -> Unit = app.controller::start,
    xiaomi: Boolean = Background.isXiaomi,
    nav: NavHostController = rememberNavController(),
) {
    // The import page opens over wherever the user is.
    ImportHost(app)
    PairHost(app)
    OfferHost(app.nearby)
    // A page and its detail screen share one model (the editor works on the list the page
    // shows); kept across configuration changes.
    val models = viewModel<PageModels>()
    // A failed action (switching a node, sending a file) is told at the bottom of whatever is shown.
    val snackbar = androidx.compose.runtime.remember { SnackbarHostState() }
    val error = app.store.actionError
    // The pages over everything hide what is told at the bottom.
    val covered = app.importing != null || app.pairing != null
    LaunchedEffect(error, covered) {
        if (error != null && !covered) {
            snackbar.showSnackbar(error, withDismissAction = true, duration = SnackbarDuration.Long)
            if (app.store.actionError == error) app.store.actionError = null
        }
    }
    val saved = app.nearby.saved
    LaunchedEffect(saved, covered) {
        if (saved == null || covered) return@LaunchedEffect
        models.config.load()
        val answer = snackbar.showSnackbar(tr(S.saved_as, saved), actionLabel = tr(S.use), duration = SnackbarDuration.Long)
        if (answer == SnackbarResult.ActionPerformed) models.leaving { models.config.switchTo(saved) }
        if (app.nearby.saved == saved) app.nearby.saved = null
    }
    val sent = models.rules.sent
    LaunchedEffect(sent) {
        if (sent == null) return@LaunchedEffect
        val said = sent.said { shortName(Labels.outbound(it), app.store.summary.subscriptions) }
        if (sent.duration == null) snackbar.showSnackbar(said, duration = SnackbarDuration.Short)
        else if (snackbar.showSnackbar(said, actionLabel = tr(S.undo), duration = SnackbarDuration.Long) == SnackbarResult.ActionPerformed) models.rules.sendBack(sent.site, sent.rule)
        models.rules.sent = null
    }
    val told = models.told
    LaunchedEffect(told) {
        if (told == null) return@LaunchedEffect
        val undo = told.undo
        val name = told.profile ?: app.store.profileName
        val open = if (name == null || told.version == null) null else ({ models.leaving { nav.open(ProfileRoute(name, told.version)) { launchSingleTop = true } } })
        val answer = snackbar.showSnackbar(ToldOf(told.text, told.action.takeIf { undo != null }, if (undo == null) SnackbarDuration.Short else SnackbarDuration.Long, open))
        if (answer == SnackbarResult.ActionPerformed) undo?.invoke()
        if (models.told === told) models.told = null
    }
    val ready = remember(app.store.configVersion, app.store.status.isOpen, app.lastImport) { app.configured }
    val offline = when {
        !stopped(app) -> null
        !ready -> Offline(tr(S.no_configuration_yet), tr(S.import_configuration)) { nav.open(GuideRoute) { launchSingleTop = true } }
        models.config.failure != null -> Offline(tr(S.this_configuration_can_t_be_used), tr(S.open_configuration)) { nav.open(models.config.using?.let { ProfileRoute(it) } ?: ConfigRoute) { launchSingleTop = true } }
        else -> Offline(tr(S.vpn_disconnected), tr(S.start), onStart)
    }
    CompositionLocalProvider(LocalSnackbar provides snackbar, LocalOffline provides offline, LocalPages provides models) { Pages(app, nav, startPage, models, onStart, xiaomi) }
    // The first use opens with the guide, over the home page that leaving it leads to.
    LaunchedEffect(Unit) { if (!app.settings.onboarded && !nav.inGuide()) nav.open(GuideRoute) { launchSingleTop = true } }
    val top by nav.currentBackStackEntryAsState()
    val imported = app.lastImport
    LaunchedEffect(imported) {
        // The guide goes on with it itself.
        if (imported == null || nav.inGuide()) return@LaunchedEffect
        app.lastImport = null
        showImported(imported, app, models, nav, snackbar)
    }
    var openedAtLaunch by rememberSaveable { mutableStateOf(false) }
    LaunchedEffect(startMore, startEndpoint) {
        if ((startMore != null || startEndpoint != null) && !openedAtLaunch) {
            openedAtLaunch = true
            startMore?.let { nav.open(it.route) }
            startEndpoint?.let { nav.open(EndpointRoute(it)) }
        }
    }
    // Kept with the pages when the system ends the app, gone once the user closed it.
    var kept by rememberSaveable { mutableStateOf(false) }
    LaunchedEffect(Unit) {
        if (!kept) models.tailscaleSetup.closed()
        kept = true
    }
    LaunchedEffect(app.store.tailscale, app.store.configPath, app.store.summary) { models.tailscaleSetup.settle() }
    val showing = app.showing
    LaunchedEffect(showing) {
        showing?.let { showInsight(it, models, nav) }
        // Cleared only once done: clearing the key first would cancel this effect.
        app.showing = null
    }
    val scope = rememberCoroutineScope()
    val opening = app.opening
    LaunchedEffect(opening) {
        if (opening != null) {
            app.opening = null
            openTarget(opening, models, nav, scope)
        }
    }
}

/** Whether the guide is open, also under a page it led to. */
internal fun NavHostController.inGuide(): Boolean = runCatching { getBackStackEntry<GuideRoute>() }.isSuccess

/** Says how an import went, on the page of the configuration it made. */
private fun showImported(result: ConfigImport.Result, app: RivuletApplication, models: PageModels, nav: NavHostController, snackbar: SnackbarHostState) {
    app.scope.launch {
        val said = when (result) {
            is ConfigImport.Result.Imported -> {
                models.config.load()
                // The only one has 配置 as its page.
                if (result.nodes == 0) {
                    if (models.config.profiles.size > 1) nav.open(ProfileRoute(result.name)) { launchSingleTop = true }
                    else nav.open(ConfigRoute) { launchSingleTop = true }
                }
                when {
                    result.existing != null -> Phrase.message(if (result.nodes > 0) "source_exists" else "profile_exists", "name" to result.existing)
                    !result.vpn -> tr(S.imported, result.name, NOT_TAKEN)
                    result.nodes > 0 -> Phrase.message("nodes_added", "count" to "${result.nodes}", "name" to result.name)
                    result.from != null -> tr(S.following, result.name)
                    else -> Phrase.message("imported_using", "name" to result.name)
                }
            }
            is ConfigImport.Result.Invalid -> tr(S.couldn_t_import, result.name, result.reason)
        }
        val made = result as? ConfigImport.Result.Imported
        val before = made?.replaced
        val answer = whileUsed(made?.name?.takeIf { made.vpn && made.nodes == 0 }, { app.store.profileName }) {
            if (before == null) snackbar.showSnackbar(said, duration = SnackbarDuration.Short)
            else snackbar.showSnackbar(said, actionLabel = Phrase.message("use_again", "name" to before), duration = SnackbarDuration.Long)
        }
        if (before != null && answer == SnackbarResult.ActionPerformed) models.leaving { models.config.switchTo(before) }
    }
}

/** What [say] shows of the configuration [name] being in use goes as soon as [using] is no longer
 * that one, having been it. */
internal suspend fun <T> whileUsed(name: String?, using: () -> String?, say: suspend () -> T): T? = coroutineScope {
    val shown = async { say() }
    val watch = if (name == null) null else launch {
        snapshotFlow(using).dropWhile { it != name }.first { it != name }
        shown.cancel()
    }
    try {
        shown.await()
    } catch (e: CancellationException) {
        ensureActive()
        null
    } finally {
        watch?.cancel()
    }
}

/** Debug: the page of the insight a screenshot asks for, over the page it is opened from. */
private suspend fun showInsight(page: String, models: PageModels, nav: NavHostController) {
    val insight = models.insight
    val name = page.substringAfter(':', "")
    val list = page == "links" || page.startsWith("link:")
    nav.openInsight(models, if (list) InsightMode.Links else InsightMode.Discoveries)
    when (page.substringBefore(':')) {
        "link" -> for (i in 0 until 100) {
            val row = insight.flows.rows.firstOrNull { it.id == name.toLong() }
            if (row != null) {
                insight.links.open(LinkTrace(row, insight.naming))
                return nav.open(LinkRoute(0))
            }
            kotlinx.coroutines.delay(100)
        }
        "problem" -> nav.open(ProblemRoute(name.toLong()))
        "exit" -> nav.open(SubjectRoute(LinkPoint(LinkKey.exit(name), Labels.outbound(name))))
        "site" -> nav.open(SubjectRoute(LinkPoint.site(SiteKey(key = name))))
        "app" -> nav.open(SubjectRoute(LinkPoint.origin(FlowOrigin(key = name, kind = FlowOriginKind.App), insight.appName)))
        "problems" -> nav.open(ProblemsRoute)
        "sites" -> nav.open(MoversRoute(LinkKey.Axis.Site.name))
        "apps" -> nav.open(MoversRoute(LinkKey.Axis.Source.name))
        "report" -> nav.open(ReportRoute)
    }
}

/** Where a notification opens: a group on the nodes page, a node, network or service on the
 * insight page, the rules page, an endpoint, a node source, the configuration, a paired device. */
private fun openTarget(target: dev.rivulet.app.logic.Notices.Target, models: PageModels, nav: NavHostController, scope: CoroutineScope) = models.leaving {
    when (target) {
        is dev.rivulet.app.logic.Notices.Target.Group -> {
            models.nodeFocus = target.name
            nav.openTab(Page.Nodes)
        }
        is dev.rivulet.app.logic.Notices.Target.Node -> openProblem(ConclusionObjectKind.Node, target.tag, models, nav, scope)
        is dev.rivulet.app.logic.Notices.Target.Network -> openProblem(ConclusionObjectKind.Network, target.id, models, nav, scope)
        is dev.rivulet.app.logic.Notices.Target.Service -> openProblem(ConclusionObjectKind.Site, target.name, models, nav, scope)
        dev.rivulet.app.logic.Notices.Target.RuleSets -> nav.openTab(Page.Rules)
        is dev.rivulet.app.logic.Notices.Target.Endpoint -> nav.open(EndpointRoute(target.name))
        // One of another device's configuration cannot be taken out here: its page.
        is dev.rivulet.app.logic.Notices.Target.RemoveEndpoint -> if (!models.endpoints.askRemoval(target.name)) nav.open(EndpointRoute(target.name))
        is dev.rivulet.app.logic.Notices.Target.Source -> {
            nav.openTab(Page.Nodes)
            models.sources.open(target.name, fresh = true)
            nav.open(SourceRoute())
        }
        dev.rivulet.app.logic.Notices.Target.Config -> nav.open(ConfigRoute)
        is dev.rivulet.app.logic.Notices.Target.Device -> nav.open(DeviceRoute(target.id))
        // Over the pages, not one of them.
        dev.rivulet.app.logic.Notices.Target.Update -> {}
    }
}

/** Opens what an event of the last hour is about, over the page shown. */
private fun openEvent(entry: TimelineEntry, app: RivuletApplication, models: PageModels, nav: NavHostController, scope: CoroutineScope) {
    val place = LastHour.place(entry) { app.store.summary.roles[it] == Catalog.Role.Direct }
    if (place is LastHour.Place.Object) return openTarget(place.target, models, nav, scope)
    models.leaving {
        when (place) {
            is LastHour.Place.Object -> Unit
            is LastHour.Place.App -> nav.open(SubjectRoute(LinkPoint.origin(FlowOrigin(key = place.key, kind = FlowOriginKind.App), models.insight.appName)))
            LastHour.Place.Versions -> scope.launch {
                val from = nav.currentBackStackEntry?.id
                val asked = models.lastHour.version(entry)
                // Whoever has gone elsewhere in the meantime stays there.
                if (nav.currentBackStackEntry?.id != from) return@launch
                models.asked = asked
                // Only shown: what is in use stays so.
                val name = asked.profile ?: return@launch nav.open(ConfigRoute)
                val again = nav.currentDestination?.hasRoute(ProfileRoute::class) == true
                nav.open(ProfileRoute(name, asked = true)) { if (again) popUpTo<ProfileRoute> { inclusive = true } }
            }
            LastHour.Place.Connections -> nav.openConnections(models)
            LastHour.Place.Home -> {
                nav.openTab(Page.Home)
                nav.popBackStack(HomeRoute, inclusive = false)
            }
            LastHour.Place.Logs -> nav.open(LogsRoute) { launchSingleTop = true }
        }
    }
}

/** The connections open now, over every network. */
private fun NavHostController.openConnections(models: PageModels) {
    models.insight.links.clear()
    models.insight.links.status = InsightConnections.Show.Active
    models.insight.everywhere = true
    openInsight(models, InsightMode.Links)
}

/** Opens what the kernel told of: its problem, the one that runs or the latest; without one, how
 * the node or the site is doing, or the network's day. */
private fun openProblem(kind: ConclusionObjectKind, name: String, models: PageModels, nav: NavHostController, scope: CoroutineScope) {
    val insight = models.insight
    nav.openDiscoveries(models)
    scope.launch {
        val problem = insight.discovery.latest(kind, name)
        // Whoever has gone elsewhere in the meantime stays there.
        if (insight.mode == InsightMode.Discoveries && nav.currentDestination?.hasRoute(InsightRoute::class) == true) when {
            problem != null -> nav.open(ProblemRoute(problem.id))
            kind == ConclusionObjectKind.Node -> nav.open(SubjectRoute(LinkPoint(LinkKey.exit(name), Labels.outbound(name))))
            kind == ConclusionObjectKind.Site -> nav.open(SubjectRoute(insight.discovery.named(LinkPoint.site(SiteKey(key = name)))))
            else -> insight.discovery.show(name)
        }
    }
}

internal val LocalSnackbar = staticCompositionLocalOf { SnackbarHostState() }

/** How high the bar at the bottom of each screen stands, by the screen's place in the stack: what is
 * told at the bottom goes over that of the one on top. */
internal class BottomBars {
    val heights = mutableStateMapOf<Any, Int>()
}

private val LocalBottomBars = staticCompositionLocalOf { BottomBars() }

/** For a bar at the bottom of a screen that is on its way out: nothing makes room for it. */
internal val LocalBarLeaves = staticCompositionLocalOf<(Boolean) -> Unit> { {} }

@Composable
private fun Pages(
    app: RivuletApplication,
    nav: NavHostController,
    startPage: Page,
    models: PageModels,
    onStart: () -> Unit,
    xiaomi: Boolean,
) {
    // Screens open and leave through rememberOpen and rememberBack (Back.kt): each acts only
    // while its screen is on top.
    // The bottom bar floats over every screen, as on the iPhone: screens open, go back and
    // switch under it, and it marks the tab whose stack is shown. The guide, with the pages
    // it leads to, has the whole screen, and the keyboard takes the bar's place.
    val scope = rememberCoroutineScope()
    val top by nav.currentBackStackEntryAsState()
    val guided = remember(top) { nav.inGuide() }
    // Already as it goes: the bar is under it by the time it has gone.
    val bar = !guided && WindowInsets.imeAnimationTarget.getBottom(LocalDensity.current) == 0
    val bars = remember { BottomBars() }
    val backdrop = rememberLayerBackdrop()
    val store = app.store
    val pending = store.managed?.takeIf { it.pending != null }?.let { tr(S.downloading_for_the_first_time, ConfigText.provider(it)) }
    val held = if (!store.status.isOpen) emptyList() else remember(store.conclusions, store.info?.network?.id, store.localNetwork?.note, pending) {
        HomeNotice.of(store.conclusions, store.info?.network?.id, listOfNotNull(store.localNetwork?.note), pending, store::networkName)
    }
    // Known whether or not the VPN is on.
    val notices = held + listOfNotNull(app.updates.notice.takeIf { !guided })
    CompositionLocalProvider(LocalTabBarSpace provides if (guided) WindowInsets(0) else tabBarRoom(), LocalBottomBars provides bars, LocalNotices provides models.notices) { Box(Modifier.fillMaxSize().background(Data.colors.page)) {
        NavHost(
            nav, startDestination = startPage.route,
            // The page colour behind every screen: going back, the screen underneath fades in over
            // it (the window's own background is the same colour, see `res/values*/themes.xml`).
            modifier = Modifier.fillMaxSize().layerBackdrop(backdrop).background(Data.colors.page).imePadding(),
            // A screen opened from a page slides in from the right and, going back, slides out to
            // the right, under the finger during the predictive back gesture. Navigation's default
            // shrinks the page toward the middle of the screen, which reads as the app being
            // closed. Switching between bottom tabs fades, also when the switch starts on a screen
            // opened from a page (the configuration page's counts) or lands on one (a tab whose
            // screen was kept): a screen slides in only over the page it was opened from.
            enterTransition = { if (isTabSwitch(nav, forward = true)) fadeIn(tween(TAB_FADE)) else slideInHorizontally { it } },
            exitTransition = { if (isTabSwitch(nav, forward = true)) fadeOut(tween(TAB_FADE)) else slideOutHorizontally { -it / 4 } + fadeOut() },
            popEnterTransition = { if (isTabSwitch(nav, forward = false)) fadeIn(tween(TAB_FADE)) else slideInHorizontally { -it / 4 } + fadeIn() },
            popExitTransition = { if (isTabSwitch(nav, forward = false)) fadeOut(tween(TAB_FADE)) else slideOutHorizontally { it } },
            // The gesture has transitions of its own, by default the same shrinking: the same slide.
            predictivePopEnterTransition = { if (isTabSwitch(nav, forward = false)) fadeIn(tween(TAB_FADE)) else slideInHorizontally { -it / 4 } + fadeIn() },
            predictivePopExitTransition = { if (isTabSwitch(nav, forward = false)) fadeOut(tween(TAB_FADE)) else slideOutHorizontally { it } },
        ) {
            composable<HomeRoute> {
                val open = rememberOpen(nav)
                HomeScaffold { padding ->
                    val vpn = (app.link.state?.phase as? VpnState.Phase.Running)?.vpn
                    val configured = remember(app.store.configVersion, app.store.status.isOpen) { app.configured }
                    HomeScreen(
                        app.store, app.controller, app.link, models.home, models.readings, padding, onStart, vpn,
                        setUp = HomeSetUp(configured, unfinished = !app.settings.guideDone && (configured || app.guide.begun)) { open(GuideRoute) },
                        pill = { NoticePill(models.notices, notices, models.lastHour::show.takeIf { app.store.status.isOpen }) }, rules = models.rules,
                    ) { t ->
                        when (t) {
                            is HomeTarget.Object -> open(SubjectRoute(t.point))
                            is HomeTarget.Discoveries -> nav.openDiscoveries(models, t.network)
                            is HomeTarget.Sites -> {
                                models.insight.discovery.show(t.network)
                                open(MoversRoute(LinkKey.Axis.Site.name))
                            }
                            // Home counts them over every network.
                            HomeTarget.Connections -> nav.openConnections(models)
                            HomeTarget.Nodes -> nav.openTab(Page.Nodes)
                            HomeTarget.Configurations -> open(ConfigRoute)
                        }
                    }
                }
            }
            composable<NodesRoute> {
                val open = rememberOpen(nav)
                val profile = profileInUse(app, models)
                val pages = profilePages(models, profile)
                val go = { t: NodeTarget -> open(nodeRoute(t, models, profile)) }
                PageScaffold(Page.Nodes, actions = { NodesActions(pages.store, addNodes = { app.openAdding(pages.store) }, open = go) }, wash = Wash.Page) { padding ->
                    NodesScreen(pages.store, pages.sources, padding, focus = models.nodeFocus, focused = { models.nodeFocus = null }, addNodes = { app.openAdding(pages.store) }, open = go)
                }
            }
            composable<ProfileNodesRoute> { e ->
                val profile = e.toRoute<ProfileNodesRoute>().profile
                val pages = profilePages(models, profile)
                val open = rememberOpen(nav)
                val go = { t: NodeTarget -> open(nodeRoute(t, models, profile)) }
                SubScaffold(Page.Nodes.title, nav, actions = { NodesActions(pages.store, addNodes = { app.openAdding(pages.store) }, open = go) }, wash = Wash.Page, about = pages.store) { padding -> NodesScreen(pages.store, pages.sources, padding, addNodes = { app.openAdding(pages.store) }, open = go) }
            }
            composable<MembersRoute> { e ->
                val r = e.toRoute<MembersRoute>()
                val open = rememberOpen(nav)
                val store = profilePages(models, r.profile).store
                NodeMembersScreen(store, viewModel { NodeEditor(store) }.model, r.scope, r.mark, nav, openTarget = { openTarget(it, models, nav, scope) }) { t -> open(nodeRoute(t, models, r.profile)) }
            }
            composable<SourceRoute> { e ->
                // With its state gone (the process ended in the background), back to the list.
                val sources = profilePages(models, e.toRoute<SourceRoute>().profile).sources
                val source = sources.source
                if (source == null) {
                    val back = rememberBack(nav)
                    LaunchedEffect(Unit) { back.go() }
                } else {
                    SourceScreen(sources, source, nav)
                }
            }
            composable<ConfigRoute> {
                ConfigScreen(models, app, nav, rememberConfigPages(models, nav))
            }
            composable<DevicesRoute> {
                val open = rememberOpen(nav)
                SubScaffold(MorePage.Devices.title, nav, wash = Wash.Page) { padding -> DevicesScreen(models.links, app, padding) { open(DeviceRoute(it)) } }
            }
            composable<DeviceRoute> { e -> DeviceScreen(models.links, app, e.toRoute<DeviceRoute>().id, nav) }
            composable<ProfileRoute> { entry ->
                val r = entry.toRoute<ProfileRoute>()
                ProfileScreen(models, app, r.name, nav, rememberConfigPages(models, nav), version = r.version, asked = remember { models.asked?.takeIf { r.asked && it.profile == r.name } })
            }
            composable<ConfigTextRoute> { entry -> ConfigTextScreen(profilePages(models, entry.toRoute<ConfigTextRoute>().name).text, nav) }
            composable<ShareRoute> { entry ->
                val r = entry.toRoute<ShareRoute>()
                ShareProfileScreen(app, profilePages(models, r.profile).config, r.name, nav)
            }
            composable<RulesRoute> { entry ->
                val open = rememberOpen(nav)
                val profile = profileInUse(app, models)
                RulesPage(profilePages(models, profile).rules, entry.toRoute<RulesRoute>().sets, { open(RuleRoute(profile)) }) { actions, controls, content -> PageScaffold(Page.Rules, actions, Wash.Page, controls, content) }
            }
            composable<ProfileRulesRoute> { e ->
                val r = e.toRoute<ProfileRulesRoute>()
                val rules = profilePages(models, r.profile).rules
                val open = rememberOpen(nav)
                RulesPage(rules, r.sets, { open(RuleRoute(r.profile)) }) { actions, controls, content -> SubScaffold(Page.Rules.title, nav, actions = actions, wash = Wash.Page, about = rules.store, controls = controls, content = content) }
            }
            composable<RuleRoute> { e ->
                val profile = e.toRoute<RuleRoute>().profile
                val open = rememberOpen(nav)
                RulePage(profilePages(models, profile).rules, models, nav, pickApps = { open(RuleAppsRoute(it, profile)) }) { row ->
                    val trace = LinkTrace(row, models.insight.naming)
                    models.insight.links.narrow(listOfNotNull(trace.point(LinkKey.Axis.Rule), LinkPoint.site(row.to)))
                    nav.openInsight(models, InsightMode.Links)
                }
            }
            composable<RuleEditRoute> { e -> RuleEditScreen(profilePages(models, e.toRoute<RuleEditRoute>().profile).rules, nav) }
            composable<RuleAppsRoute> { e -> e.toRoute<RuleAppsRoute>().let { r -> RuleAppsScreen(profilePages(models, r.profile).rules, r.row, nav) } }
            composable<VpnAppsRoute> { VpnAppsScreen(models.vpnApps, app.store.deviceError, app.store.deviceBusy, nav) }
            composable<InsightRoute> { InsightPage(models, nav) }
            insightPages(models, nav)
            composable<MoreRoute> {
                val open = rememberOpen(nav)
                PageScaffold(Page.More, wash = Wash.Page) { padding ->
                    MoreScreen(app.store, padding) { t ->
                        when (t) {
                            is MoreTarget.Page -> open(t.page.route)
                            is MoreTarget.Endpoint -> open(if (t.name == models.tailscaleSetup.pending) TailscaleSetupRoute else EndpointRoute(t.name))
                            is MoreTarget.Add ->
                                if (!app.configured) {
                                    // Nothing to add it to: where one is brought in.
                                    app.store.actionError = tr(S.no_configuration_yet)
                                    open(MorePage.Config.route)
                                } else if (t.addition == dev.rivulet.app.logic.EndpointAddition.Tailscale) {
                                    open(TailscaleSetupRoute)
                                } else {
                                    open(EndpointFormRoute(type = t.addition.type, ownServer = t.addition == dev.rivulet.app.logic.EndpointAddition.TailscaleOwnServer))
                                }
                        }
                    }
                }
            }
            composable<EndpointRoute> { e ->
                val name = e.toRoute<EndpointRoute>().name
                val open = rememberOpen(nav)
                val component = models.endpoints.component(name)
                val settings = { component?.let { open(EndpointFormRoute(name, it.type)) } ?: Unit }
                // The other device's, in a followed configuration.
                val from = app.store.follow?.source?.takeIf { !app.store.editable(name) }
                SubScaffold(name, nav, wash = Wash.Page, under = from?.let { Links.followed(it.deviceName) }) { padding ->
                    when (component?.type) {
                        dev.rivulet.app.logic.EndpointKind.TAILSCALE -> TailscaleScreen(models.tailscale, name, padding, onStart, settings) { open(PeerRoute(name, it.id)) }
                        dev.rivulet.app.logic.EndpointKind.WIREGUARD -> WireGuardScreen(models.endpoints, name, padding, settings) { open(WireGuardPeerRoute(name, it)) }
                        // Gone from the configuration, or a type without a page: back to the list.
                        else -> {
                            val back = rememberBack(nav)
                            if (app.store.summary.components.isNotEmpty()) LaunchedEffect(Unit) { back.go() }
                            Centered(padding, name)
                        }
                    }
                }
            }
            composable<TailscaleSetupRoute> {
                TailscaleSetupScreen(app, models, nav, onStart) { name -> nav.open(EndpointRoute(name)) { popUpTo<TailscaleSetupRoute> { inclusive = true } } }
            }
            composable<EndpointFormRoute> { e ->
                val r = e.toRoute<EndpointFormRoute>()
                val back = rememberBack(nav)
                EndpointFormScreen(models.endpoints, r, nav, removed = { back.go() }) { name ->
                    if (r.name == null) {
                        if (r.type == dev.rivulet.app.logic.EndpointKind.TAILSCALE) models.tailscale.added(name)
                        // A new endpoint: its page in place of the form.
                        nav.open(EndpointRoute(name)) { popUpTo<EndpointFormRoute> { inclusive = true } }
                    } else {
                        back.go()
                    }
                }
            }
            composable<PeerRoute> { e ->
                val r = e.toRoute<PeerRoute>()
                PeerScreen(models.tailscale, r.endpoint, r.id, nav)
            }
            composable<WireGuardPeerRoute> { e ->
                val r = e.toRoute<WireGuardPeerRoute>()
                WireGuardPeerScreen(models.endpoints, r.endpoint, r.key, nav)
            }
            composable<DiagnoseRoute> { SubScaffold(tr(S.diagnostics), nav) { padding -> DiagnoseScreen(models.diagnose, padding) } }
            composable<LogsRoute> {
                val open = rememberOpen(nav)
                SubScaffold(tr(S.logs), nav, fades = false, actions = { LogsActions(models.logs) }) { padding ->
                    LogsScreen(models.logs, padding) { link -> openLink(link, app, models, nav, scope, open) }
                }
            }
            composable<SettingsRoute> {
                val open = rememberOpen(nav)
                SubScaffold(tr(S.settings), nav, wash = Wash.Page) { padding -> SettingsScreen(app, models.vpnApps, padding, xiaomi, openApps = { open(VpnAppsRoute) }, openKeepAlive = { open(KeepAliveRoute) }, openNotifications = { open(NotificationsRoute) }, openLicenses = { open(LicensesRoute) }) { open(GuideRoute) } }
            }
            composable<NodeRoute> { e ->
                val r = e.toRoute<NodeRoute>()
                val target = r.tag?.let { NodeTarget.Existing(it) } ?: r.template?.let { NodeTarget.Like(it) }
                    ?: if (r.group) NodeTarget.NewGroup(r.groupType) else NodeTarget.NewNode(r.nodeType)
                val store = profilePages(models, r.profile).store
                NodeEditScreen(viewModel { NodeEditor(store) }, target, nav)
            }
            composable<LicensesRoute> { SubScaffold(Phrase.message("open_source_licenses"), nav, wash = Wash.Page) { LicenseScreen(it) { group -> nav.open(LicenseRoute(group)) } } }
            composable<LicenseRoute> { e ->
                val group = e.toRoute<LicenseRoute>().group
                SubScaffold(group, nav, wash = Wash.Page) { padding -> LicenseDetail(group, padding) }
            }
            composable<KeepAliveRoute> { SubScaffold(KEEP_ALIVE, nav, wash = Wash.Page) { padding -> KeepAliveScreen(app.settings, xiaomi, padding) } }
            composable<NotificationsRoute> { SubScaffold(tr(S.notifications), nav, wash = Wash.Page) { padding -> NotificationsScreen(app, padding) } }
            // Over the home page at once at the first launch.
            composable<GuideRoute>(enterTransition = { if (app.settings.onboarded) fadeIn(tween(TAB_FADE)) else EnterTransition.None }) {
                val back = rememberBack(nav)
                val open = rememberOpen(nav)
                GuideScreen(
                    app, models, xiaomi, onStart,
                    GuidePages(
                        keepAlive = { open(KeepAliveRoute) },
                        tailscale = {
                            val there = app.store.summary.types.entries.firstOrNull { it.value == dev.rivulet.app.logic.EndpointKind.TAILSCALE }?.key
                            open(if (there == null || there == models.tailscaleSetup.pending) TailscaleSetupRoute else EndpointRoute(there))
                        },
                        leave = { back.go() },
                    ),
                )
            }
        }
        // Until the guide is up, not the page under it.
        if (!app.settings.onboarded && !guided) Box(Modifier.fillMaxSize().background(Data.colors.page))
        AnimatedVisibility(bar, Modifier.align(Alignment.BottomCenter), enter = fadeIn(), exit = fadeOut(tween(TAB_FADE / 2))) {
            Box(contentAlignment = Alignment.BottomCenter) {
                // The glass shows the page as the shade leaves it.
                val shade = rememberLayerBackdrop()
                TabBarShade(Modifier.layerBackdrop(shade))
                TabBar(nav, top, startPage, app.store, rememberCombinedBackdrop(backdrop, shade), models::leaving) { if (nav.currentDestination?.hasRoute<TailscaleSetupRoute>() == true) models.tailscaleSetup.leave() }
            }
        }
        Told(top?.id?.let(bars.heights::get) ?: 0, guided, Modifier.align(Alignment.BottomCenter))
        // The first change to a provider's configuration, wherever it is made.
        store.takeoverRequest?.let { r ->
            ConfirmSheet(Phrase.message("customize_title"), tr(S.edit), message = r.consequence, onDismiss = { r.answer(false) }) { r.answer(true) }
        }
        models.endpoints.removing?.let { r -> RemovalDialog(r, { models.endpoints.removing = null }) }
        UpdateSheet(app.updates) {
            // A page that asks about its changes first is not left under it.
            app.updates.close()
            models.leaving {
                app.updates.show()
                app.updates.install()
            }
        }
        LastHourSheet(models.lastHour, app.store, notices) { openEvent(it, app, models, nav, scope) }
        NoticeLayer(
            app.store, models.notices, notices, app.usedSinceMs,
            open = { if (it == dev.rivulet.app.logic.Notices.Target.Update) app.updates.show() else openTarget(it, models, nav, scope) },
            history = models.lastHour::show.takeIf { store.status.isOpen }, told = app.updates::told, screen = top?.id ?: "",
        )
    } }
}

/** What was done, whose page [open] leads to: a tap on what it says goes there. */
private class ToldOf(override val message: String, override val actionLabel: String?, override val duration: SnackbarDuration, val open: (() -> Unit)?) : SnackbarVisuals {
    override val withDismissAction get() = false
}

/** What is told at the bottom, over whatever is shown: once for the whole app, so that it stays while
 * screens come and go. It stands where it will be, over the tabs, the keyboard or a screen's own
 * [bar], and not where these are on their way. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun Told(bar: Int, guided: Boolean, modifier: Modifier) {
    val density = LocalDensity.current
    val state = LocalSnackbar.current
    val keyboard = WindowInsets.imeAnimationTarget.getBottom(density)
    val system = WindowInsets.navigationBars.getBottom(density) + if (guided) 0 else with(density) { tabBarSpace().roundToPx() }
    val place = maxOf(keyboard, system) + (bar - system).coerceAtLeast(0)
    val at = remember { Animatable(place, Int.VectorConverter) }
    val told = state.currentSnackbarData
    // It comes up from the edge of the screen and goes there again, never half there itself.
    val up = remember { Animatable(0f) }
    var shown by remember { mutableStateOf(told) }
    val manager = LocalAccessibilityManager.current
    LaunchedEffect(told) {
        if (told == null) {
            up.animateTo(0f, tween(TOLD_MS, easing = FastOutLinearInEasing))
            shown = null
            return@LaunchedEffect
        }
        shown = told
        launch { up.animateTo(1f, tween(TOLD_MS, easing = LinearOutSlowInEasing)) }
        val ms = when (told.visuals.duration) {
            SnackbarDuration.Indefinite -> return@LaunchedEffect
            SnackbarDuration.Long -> 10_000L
            SnackbarDuration.Short -> 4_000L
        }
        delay(manager?.calculateRecommendedTimeoutMillis(ms, containsIcons = true, containsText = true, containsControls = told.visuals.actionLabel != null) ?: ms)
        told.dismiss()
    }
    // One that only now comes up goes to its place, not to where that was.
    LaunchedEffect(place) { if (up.value == 1f || told == null && up.value > 0f) at.animateTo(place, tween(TAB_FADE)) else at.snapTo(place) }
    shown?.let { it ->
        Box(
            modifier.clearOfSides().layout { measurable, constraints ->
                val bar = measurable.measure(constraints)
                layout(bar.width, bar.height) { bar.place(0, ((bar.height + at.value) * (1 - up.value)).roundToInt() - at.value) }
            }.then(if (it === told) Modifier.semantics { liveRegion = LiveRegionMode.Polite; dismiss { it.dismiss(); true } } else Modifier.clearAndSetSemantics {}),
        ) {
            val open = (it.visuals as? ToldOf)?.open
            Snackbar(it, if (open == null) Modifier else Modifier.clickable(remember { MutableInteractionSource() }, indication = null, onClickLabel = tr(S.version_history), role = Role.Button) { it.dismiss(); open() })
        }
    }
}

private const val TOLD_MS = 220
private const val TAB_FADE = 200

/** The models of a page about the configuration in use, or about [profile], which is read here:
 * nothing else tells of one that is not in use. */
@Composable
private fun profilePages(models: PageModels, profile: String?): ProfilePages {
    val pages = remember(models, profile) { models.pages(profile) }
    val store = pages.store
    val live = models.config.store
    if (profile != null) {
        LaunchedEffect(live.configVersion, live.status.isOpen) { models.config.load() }
        LaunchedEffect(store.configVersion, live.status.isOpen) {
            store.loadConfig()
            store.loadSubscriptions()
        }
    }
    return pages
}

/** The configuration in use, for a page that shows it from its file while no kernel runs; null
 * while one runs, is on its way, or there is none that can be read. */
@Composable
private fun profileInUse(app: RivuletApplication, models: PageModels): String? {
    ProfilesLoad(models)
    return models.config.using?.takeIf { stopped(app) && models.config.failure == null }
}

/** Whether no kernel runs and none is on its way. */
@Composable
private fun stopped(app: RivuletApplication): Boolean = RunState.of(app.store, app.controller).let { it is RunState.Stopped || it is RunState.Failed }

/** Where the pages about configurations lead. */
@Composable
private fun rememberConfigPages(models: PageModels, nav: NavHostController): ConfigPages {
    val show = rememberOpen(nav)
    return remember(show) {
        object : ConfigPages {
            override fun profile(name: String) = nav.open(ProfileRoute(name)) { launchSingleTop = true }

            override fun renamed(name: String) = nav.open(ProfileRoute(name)) { popUpTo<ProfileRoute> { inclusive = true } }

            override fun open(route: Route) = show(route)

            override fun openTarget(target: NodeTarget, profile: String?) = show(nodeRoute(target, models, profile))
        }
    }
}

/** Where a nodes page's target opens, of the configuration in use or of [profile]; a node source's
 * screen shows the source the sources model holds. */
private fun nodeRoute(t: NodeTarget, models: PageModels, profile: String? = null): Route = when (t) {
    is NodeTarget.Existing -> NodeRoute(tag = t.tag, profile = profile)
    is NodeTarget.NewNode -> NodeRoute(nodeType = t.type, profile = profile)
    is NodeTarget.Like -> NodeRoute(template = t.template, profile = profile)
    is NodeTarget.NewGroup -> NodeRoute(group = true, groupType = t.type, profile = profile)
    is NodeTarget.Source -> {
        models.pages(profile).sources.open(t.tag, t.tab, fresh = true)
        SourceRoute(profile)
    }
    is NodeTarget.Clean -> {
        models.pages(profile).sources.cleanNode(t.tag, t.rename)
        SourceRoute(profile)
    }
    is NodeTarget.Members -> MembersRoute(t.scope, t.mark, profile)
}

/**
 * Whether a transition switches bottom tabs. Going back, that is from one page of the bar to
 * another (a screen always goes back to what it was opened over). Going forward, only
 * [openTab] reaches a page of the bar, and it also switches when the screen shown is not
 * opened over the one left: the tab's own stack came back with a screen on top, or the screen
 * left was popped with its tab.
 */
private fun AnimatedContentTransitionScope<NavBackStackEntry>.isTabSwitch(nav: NavHostController, forward: Boolean): Boolean {
    if (initialState.isTab() && targetState.isTab()) return true
    if (!forward) return false
    if (targetState.isTab()) return true
    // The screen shown is on top; what it was opened over is right under it.
    if (nav.currentBackStackEntry?.id != targetState.id) return false
    return nav.previousBackStackEntry?.id != initialState.id
}

private fun NavBackStackEntry.isTab(): Boolean = Page.entries.any { destination.hasRoute(it.route::class) }

/** What every page stands in: the bar with the way back and the actions over the content. */
@Composable
internal fun BarScaffold(
    title: @Composable () -> Unit,
    back: BarBack? = null,
    actions: @Composable androidx.compose.foundation.layout.RowScope.() -> Unit = {},
    wash: Wash = Wash.Bar,
    /** Whether the content scrolls under the bar; not when controls of its own stay there. */
    fades: Boolean = true,
    /** Controls under the bar, which leave as far as [shown] says while it keeps their room. */
    under: (@Composable () -> Unit)? = null,
    shown: () -> Float = { 1f },
    bottomBar: @Composable () -> Unit = {},
    content: @Composable (PaddingValues) -> Unit,
) {
    Scaffold(
        modifier = Modifier.wash(wash),
        containerColor = Color.Transparent,
        topBar = { PageBar(title, wash, back, fades, actions, under, shown) },
        bottomBar = { Standing(bottomBar) },
        contentWindowInsets = aboveTabBar(),
        content = { padding -> Sides(padding, content) },
    )
}

/** A screen's bar at the bottom, with its height told to [BottomBars] until it leaves. */
@Composable
private fun Standing(bar: @Composable () -> Unit) {
    val bars = LocalBottomBars.current
    val screen = (LocalLifecycleOwner.current as? NavBackStackEntry)?.id ?: return bar()
    var height by remember { mutableIntStateOf(0) }
    var leaves by remember { mutableStateOf(false) }
    val now = if (leaves) 0 else height
    DisposableEffect(bars, screen, now) {
        if (now > 0) bars.heights[screen] = now
        onDispose { bars.heights -= screen }
    }
    val room = aboveTabBar()
    CompositionLocalProvider(LocalBarLeaves provides { leaves = it }) {
        Box(
            Modifier.layout { measurable, constraints ->
                val it = measurable.measure(constraints)
                // With no bar there the page still keeps clear of the tabs.
                layout(it.width, if (it.height == 0) room.getBottom(this) else it.height) { it.place(0, 0) }
            }.onSizeChanged { height = it.height },
        ) { bar() }
    }
}

/** A page of the bottom bar: its title and actions, and its [controls] under them. */
@Composable
private fun PageScaffold(
    page: Page, actions: @Composable androidx.compose.foundation.layout.RowScope.() -> Unit = {}, wash: Wash = Wash.Bar, controls: (@Composable () -> Unit)? = null,
    content: @Composable (PaddingValues) -> Unit,
) = BarScaffold({ Text(page.title, maxLines = 1) }, actions = actions, wash = wash, under = controls, content = content)

/** The rules under [scaffold]'s bar, whose buttons go with what is shown: the rules or, opened at
 * them, the rule [sets]. */
@Composable
private fun RulesPage(
    model: RulesModel, sets: Boolean, page: () -> Unit,
    scaffold: @Composable (actions: @Composable androidx.compose.foundation.layout.RowScope.() -> Unit, controls: @Composable () -> Unit, content: @Composable (PaddingValues) -> Unit) -> Unit,
) {
    var showSets by rememberSaveable(sets) { mutableStateOf(sets) }
    val show = { it: Boolean -> showSets = it }
    scaffold({ RulesActions(model, showSets, page) }, { RulesControls(model, showSets, show) }) { padding -> RulesScreen(model, padding, showSets, show, page) }
}

/** The home page has a header of its own, over its own colour, and clears the sides itself. */
@Composable
private fun HomeScaffold(content: @Composable (PaddingValues) -> Unit) = Scaffold(
    modifier = Modifier.wash(Wash.Home), containerColor = Color.Transparent, contentWindowInsets = aboveTabBar(), content = content,
)

/** A page's content clear of the sides, which leaves it the bars above and below to keep clear of. */
@Composable
private fun Sides(padding: PaddingValues, content: @Composable (PaddingValues) -> Unit) {
    Box(Modifier.fillMaxSize().clearOfSides()) {
        content(PaddingValues(top = padding.calculateTopPadding(), bottom = padding.calculateBottomPadding()))
    }
}

/** A screen opened from a page (settings, details): a title and the way back. */
@Composable
fun SubScaffold(
    title: String,
    nav: NavHostController,
    /** The arrow's action; leaving the screen unless given (an editor asks first). */
    onBack: (() -> Unit)? = null,
    actions: @Composable androidx.compose.foundation.layout.RowScope.() -> Unit = {},
    bottomBar: @Composable () -> Unit = {},
    wash: Wash = Wash.Bar,
    /** Whether the content scrolls under the bar; not when controls of its own stay there. */
    fades: Boolean = true,
    /** The configuration the page is about: named under the title when it is not the one that runs. */
    about: KernelStore? = null,
    /** A line under the title. */
    under: String? = about?.about,
    /** What stays under the bar, over the content. */
    controls: (@Composable () -> Unit)? = null,
    content: @Composable (PaddingValues) -> Unit,
) {
    val back = rememberBack(nav)
    BarScaffold({
        Column {
            Text(title, maxLines = 1, overflow = TextOverflow.MiddleEllipsis)
            if (under != null) {
                val ended = about?.ended
                Text(
                    ended ?: under, maxLines = 1, overflow = TextOverflow.MiddleEllipsis,
                    style = MaterialTheme.typography.labelMedium.copy(fontWeight = FontWeight.Normal), color = if (ended != null) Data.colors.danger else Data.colors.t3,
                )
            }
        }
    }, BarBack(onBack ?: back::go), actions, wash, fades, controls, bottomBar = bottomBar, content = content)
}

/** Shows a part of the insight page, also over a detail a restored tab still has on top. */
private fun NavHostController.openInsight(models: PageModels, mode: InsightMode) {
    models.insight.mode = mode
    openTab(Page.Insight)
    popBackStack(InsightRoute, inclusive = false)
}

/** 发现, of one network or of all. */
private fun NavHostController.openDiscoveries(models: PageModels, network: String? = null) {
    models.insight.discovery.show(network)
    openInsight(models, InsightMode.Discoveries)
}

/** Where an object a log line names opens: a node on the insight page, a group on the nodes
 * page, a service or the network on the insight page, a rule set on the rules page, a Tailscale
 * device on its own screen. */
private fun openLink(link: dev.rivulet.app.logic.LogEvent.Link, app: RivuletApplication, models: PageModels, nav: NavHostController, scope: CoroutineScope, open: (Route) -> Unit) {
    when (link) {
        is dev.rivulet.app.logic.LogEvent.Link.Outbound ->
            if (app.store.summary.roles[link.name] == dev.rivulet.app.logic.Catalog.Role.Group) {
                models.nodeFocus = link.name
                nav.openTab(Page.Nodes)
            } else {
                openProblem(ConclusionObjectKind.Node, link.name, models, nav, scope)
            }
        is dev.rivulet.app.logic.LogEvent.Link.Service -> openProblem(ConclusionObjectKind.Site, link.name, models, nav, scope)
        is dev.rivulet.app.logic.LogEvent.Link.Network -> openProblem(ConclusionObjectKind.Network, link.id, models, nav, scope)
        is dev.rivulet.app.logic.LogEvent.Link.RuleSet -> nav.openTab(Page.Rules)
        is dev.rivulet.app.logic.LogEvent.Link.Peer -> {
            val (endpoint, id) = models.tailscale.find(link.name) ?: return
            open(PeerRoute(endpoint, id))
        }
    }
}

/** The bottom tabs, over every screen. The tab marked is the one whose stack is shown; tapping
 * it again goes back to its page, [leaving] the screen on top. [ask] goes on at once, or once a
 * screen with unsaved changes has its answer. "更多" carries a dot while a page in it waits for the user
 * (Tailscale to log in or be approved). */
@Composable
private fun TabBar(nav: NavHostController, top: NavBackStackEntry?, startPage: Page, store: KernelStore, backdrop: Backdrop, ask: (() -> Unit) -> Unit, leaving: () -> Unit) {
    // The stack holds the start page and at most one other tab ([openTab] pops to the start):
    // that other tab, or the start page.
    val current = remember(top) {
        top?.let {
            val held = Page.entries.filter { p -> runCatching { nav.getBackStackEntry(p.route) }.isSuccess }
            held.firstOrNull { p -> !nav.graph.findStartDestination().hasRoute(p.route::class) } ?: held.firstOrNull()
        }
    }
    GlassTabBar(
        tabs = Page.entries.map { GlassTab(it.title, it.icon, badge = it == Page.More && store.endpointsNeedUser) },
        selected = (current ?: startPage).ordinal, backdrop = backdrop,
    ) { i ->
        val p = Page.entries[i]
        ask {
            if (p == current) {
                leaving()
                nav.popBackStack(p.route, inclusive = false)
            } else {
                nav.openTab(p)
            }
        }
    }
}

/** Switches to a bottom tab, keeping each tab's own stack. */
fun NavHostController.openTab(p: Page) {
    navigate(p.route) {
        popUpTo(graph.findStartDestination().id) { saveState = true }
        launchSingleTop = true
        restoreState = true
    }
}
