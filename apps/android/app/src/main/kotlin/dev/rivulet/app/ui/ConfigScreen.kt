package dev.rivulet.app.ui

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.SizeTransform
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.LinearOutSlowInEasing
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.slideOutVertically
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.relocation.BringIntoViewRequester
import androidx.compose.foundation.relocation.bringIntoViewRequester
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.outlined.InsertDriveFile
import androidx.compose.material.icons.automirrored.outlined.Notes
import androidx.compose.material.icons.automirrored.outlined.OpenInNew
import androidx.compose.material.icons.outlined.CheckCircle
import androidx.compose.material.icons.outlined.ContentCopy
import androidx.compose.material.icons.outlined.Delete
import androidx.compose.material.icons.outlined.Devices
import androidx.compose.material.icons.outlined.Download
import androidx.compose.material.icons.outlined.Edit
import androidx.compose.material.icons.outlined.EditNote
import androidx.compose.material.icons.outlined.MoreVert
import androidx.compose.material.icons.outlined.Share
import androidx.compose.material.icons.outlined.Timer
import androidx.compose.material.icons.outlined.Warning
import androidx.compose.material.icons.rounded.Add
import androidx.compose.material.icons.rounded.Check
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TextField
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.layout.layout
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.TextRange
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.TextFieldValue
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.LifecycleResumeEffect
import androidx.navigation.NavHostController
import dev.rivulet.app.RivuletApplication
import dev.rivulet.app.logic.cachedDownload
import dev.rivulet.app.logic.ConfigText
import dev.rivulet.app.logic.Format
import dev.rivulet.app.logic.ImportPlan
import dev.rivulet.app.logic.Links
import dev.rivulet.app.logic.LogEvent
import dev.rivulet.app.logic.Phrase
import dev.rivulet.app.logic.Profile
import dev.rivulet.app.logic.changedMs
import dev.rivulet.app.model.AskedVersion
import dev.rivulet.app.model.ConfigImport
import dev.rivulet.app.model.ConfigModel
import dev.rivulet.app.model.KernelStore
import dev.rivulet.app.model.SourcesModel
import dev.rivulet.app.model.provider
import dev.rivulet.control.FollowAdded
import dev.rivulet.control.FollowLeftOutCause
import dev.rivulet.control.FollowState
import dev.rivulet.control.FollowStatus
import dev.rivulet.control.HistoryEntry
import dev.rivulet.control.Overlay
import dev.rivulet.control.ProfileInfo
import dev.rivulet.control.array
import dev.rivulet.control.get
import kotlinx.coroutines.flow.filterNotNull
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import kotlinx.coroutines.withTimeoutOrNull

/** What a name dialog makes. */
sealed interface ProfileNaming {
    data object Blank : ProfileNaming

    data class Copy(val from: String) : ProfileNaming

    data class Rename(val old: String) : ProfileNaming
}

/** What a configuration's menu, or adding one, asks before it is done. */
private class ProfileAsk {
    var naming: ProfileNaming? by mutableStateOf(null)
    var using: String? by mutableStateOf(null)
    var usingShown = false
    var deleting: String? by mutableStateOf(null)
    var stopping: String? by mutableStateOf(null)
}

/** The questions of [ask]; [named] gets the name of what was made or renamed, [deleted] follows a
 * configuration's end. */
@Composable
private fun ProfileAsks(ask: ProfileAsk, models: PageModels, named: (ProfileNaming, String) -> Unit, deleted: () -> Unit = {}) {
    val model = models.config
    ask.naming?.let { n -> NameDialog(model, n, done = { named(n, it) }) { ask.naming = null } }
    ask.using?.let { name ->
        ConfirmSheet(tr(S.confirm_use, name), tr(S.use), message = tr(S.temporary_changes_will_be_cleared, model.store.overlayCount), onDismiss = { ask.using = null }) { model.switchTo(name, ask.usingShown) }
    }
    ask.deleting?.let { name ->
        ConfirmSheet(tr(S.delete, name), tr(S.delete_action), danger = true, onDismiss = { ask.deleting = null }) { model.delete(name, deleted) }
    }
    ask.stopping?.let { name ->
        ConfirmSheet(tr(S.stop_following_and_keep, name), tr(S.stop_following), onDismiss = { ask.stopping = null }) { model.store.stopFollowing(name) }
    }
}

/** Puts [name] to use; asks first when that ends temporary modifications. With [shown] the button on
 * its page says how that goes. */
private fun ProfileAsk.use(name: String, model: ConfigModel, shown: Boolean = false) {
    usingShown = shown
    if (model.store.status.isOpen && model.store.overlayCount > 0) using = name else model.switchTo(name, shown)
}

/** What can be done with the configuration [p], from its row or its page. */
@Composable
private fun ProfileMenu(p: ProfileInfo, model: ConfigModel, ask: ProfileAsk, use: Boolean, close: () -> Unit) {
    if (use && p.name != model.current) MenuItem(tr(S.use), Icons.Outlined.CheckCircle, enabled = !model.busy) { close(); ask.use(p.name, model) }
    MenuItem(tr(S.rename), Icons.Outlined.Edit, enabled = !model.busy) { close(); ask.naming = ProfileNaming.Rename(p.name) }
    MenuItem(tr(S.duplicate), Icons.Outlined.ContentCopy, enabled = !model.busy) { close(); ask.naming = ProfileNaming.Copy(p.name) }
    if (p.follows != null && model.store.status.isOpen) MenuItem(tr(S.stop_following_more), ObjectIcons.Devices) { close(); ask.stopping = p.name }
    MenuItem(tr(S.delete_more), Icons.Outlined.Delete, enabled = !model.busy && !p.current, danger = true, note = tr(S.in_use).takeIf { p.current }) { close(); ask.deleting = p.name }
}

/** 「+」: bringing a configuration in, an empty one, one of another device. */
@Composable
private fun AddProfile(app: RivuletApplication, ask: ProfileAsk) {
    var open by remember { mutableStateOf(false) }
    Box {
        IconButton(onClick = { open = true }) { Icon(Icons.Rounded.Add, contentDescription = tr(S.add_configuration)) }
        Menu(expanded = open, onDismissRequest = { open = false }) {
            MenuItem(tr(S.import_menu), Icons.Outlined.Download) { open = false; app.openImport() }
            MenuItem(tr(S.blank_configuration), Icons.AutoMirrored.Outlined.InsertDriveFile) { open = false; ask.naming = ProfileNaming.Blank }
            MenuItem(Phrase.message("guide_follow") + "…", ObjectIcons.Devices) { open = false; app.openPairing(follow = true) }
        }
    }
}

/** Keeps what the pages about configurations show up to date, whether or not the kernel runs. */
@Composable
internal fun ProfilesLoad(models: PageModels) {
    val store = models.config.store
    LaunchedEffect(store.configVersion, store.status.isOpen) { models.loadConfigurations() }
}

/**
 * "配置" in 更多: this phone's configurations, a row each, which opens its page. The only one
 * opens at once, as there is nothing to choose; without any, the ways to bring one in.
 */
@Composable
fun ConfigScreen(models: PageModels, app: RivuletApplication, nav: NavHostController, go: ConfigPages) {
    val model = models.config
    ProfilesLoad(models)
    val only = model.profiles.singleOrNull()
    if (only != null) return ProfileScreen(models, app, only.name, nav, go, alone = true)
    LaunchedEffect(model.profiles) { model.loadFailures() }
    val ask = remember { ProfileAsk() }
    SubScaffold(MorePage.Config.title, nav, actions = { if (!model.none) AddProfile(app, ask) }) { padding ->
        when {
            model.none -> Unavailable(tr(S.no_configuration), ObjectIcons.Profile, Modifier.padding(padding)) {
                Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                    Button(onClick = { app.openImport() }) { Text(tr(S.import_action)) }
                    QuietButton(onClick = { app.openPairing(follow = true) }) { Text(Phrase.message("guide_follow")) }
                }
            }
            model.profiles.isEmpty() -> Waiting(model, padding)
            else -> LazyColumn(Modifier.fillMaxSize(), contentPadding = formPadding(padding)) {
                item(key = "profiles") {
                    FormSection {
                        model.profiles.forEachIndexed { i, p ->
                            if (i > 0) FormDivider(ProfileTextStart)
                            ProfileRow(p, model.store.follow, p.name == model.current, problem(p, model), cached(p, model), open = { go.profile(p.name) }) { close -> ProfileMenu(p, model, ask, use = true, close) }
                        }
                    }
                }
            }
        }
    }
    ProfileAsks(ask, models, named = { n, name -> if (n !is ProfileNaming.Rename) go.profile(name) })
}

/** Where the pages about configurations lead. */
interface ConfigPages {
    fun profile(name: String)

    /** In place of the page of the configuration that had another name. */
    fun renamed(name: String)

    fun open(route: Route)

    /** Of the configuration in use, or of [profile]. */
    fun openTarget(target: NodeTarget, profile: String? = null)
}

private val ProfileTextStart = 62.dp

private fun cached(p: ProfileInfo, model: ConfigModel): String? {
    val failure = if (p.current) model.store.managed?.failure else model.failures[p.name]
    return cachedDownload(failure?.code, p.updatedAtMs, System.currentTimeMillis())
}

/** What is wrong with the configuration [p], for its row; null when nothing is. */
private fun problem(p: ProfileInfo, model: ConfigModel): String? {
    val now = System.currentTimeMillis()
    val failure = if (p.current) model.store.managed?.failure else model.failures[p.name]
    return when {
        failure != null && cached(p, model) == null -> ConfigText.managedFailure(failure, now)
        p.current && model.store.follow?.let { !Links.quiet(it.state) } == true -> model.store.follow?.let(Links::problem)?.text
        p.current && model.loaded && model.runningFromMemory -> tr(S.file_differs_from_active_configuration)
        p.current && model.loaded && model.changedOutside -> tr(S.file_changes_not_applied)
        p.current && !model.loaded -> model.failure
        else -> null
    }
}

/** `订阅`, `自定义`, `跟随 · 书房的 Mac`. */
private fun profileKind(p: ProfileInfo): String =
    p.follows?.let { Links.followed(it.deviceName) } ?: Phrase.message(if (p.source != null) "profile_provider" else "profile_own")

/** `订阅 · 2 小时前`, `自定义 · 昨天`, `跟随 · 书房的 Mac · 3 小时前`. */
private fun profileLine(p: ProfileInfo, follow: FollowStatus?): String =
    listOfNotNull(profileKind(p), p.changedMs(follow)?.let { Format.ago(it, System.currentTimeMillis()) }).joinToString(" · ")

/** A configuration in the list: whose it is and how current, or what is wrong; a check on the one
 * in use; the menu, also on a long press. */
@Composable
private fun ProfileRow(p: ProfileInfo, follow: FollowStatus?, current: Boolean, problem: String?, cached: String?, open: () -> Unit, menu: @Composable (close: () -> Unit) -> Unit) {
    val colors = Data.colors
    var more by remember { mutableStateOf(false) }
    Row(
        Modifier.fillMaxWidth().heightIn(min = 68.dp).combinedClickable(onLongClick = { more = true }, onLongClickLabel = tr(S.more), onClick = open).padding(start = FormInset, end = 4.dp, top = 10.dp, bottom = 10.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Icon(ObjectIcons.profile(p), contentDescription = null, tint = if (current) colors.accent else colors.t3, modifier = Modifier.size(24.dp))
        Spacer(Modifier.width(ProfileTextStart - FormInset - 24.dp))
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(3.dp)) {
            Text(p.name, style = MaterialTheme.typography.bodyLarge.copy(fontWeight = FontWeight.Medium), color = colors.t1, maxLines = 1, overflow = TextOverflow.MiddleEllipsis)
            Text(problem ?: cached ?: profileLine(p, follow), style = MaterialTheme.typography.bodyMedium.tabular, color = if (problem != null) colors.reject else colors.t3, maxLines = if (problem != null || cached != null) 2 else 1, overflow = TextOverflow.Ellipsis)
        }
        if (current) Icon(Icons.Rounded.Check, contentDescription = tr(S.active), tint = colors.accentText, modifier = Modifier.padding(start = 8.dp).size(22.dp))
        Box {
            IconButton(onClick = { more = true }) { Icon(Icons.Outlined.MoreVert, contentDescription = tr(S.more_actions_for, p.name), tint = colors.t3) }
            Menu(expanded = more, onDismissRequest = { more = false }) { menu { more = false } }
        }
    }
}

/** Until it is read, or why it cannot be. */
@Composable
internal fun Waiting(model: ConfigModel, padding: PaddingValues, openText: () -> Unit = {}) {
    val scope = rememberCoroutineScope()
    Box(Modifier.fillMaxSize().padding(padding).padding(horizontal = 32.dp), contentAlignment = Alignment.Center) {
        var again by remember { mutableStateOf(false) }
        val failure = model.failure?.takeUnless { again } ?: return@Box CircularProgressIndicator()
        if (model.fileText != null && model.wrong.isNotEmpty()) return@Box Column(horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(20.dp)) {
            Text(tr(S.this_configuration_can_t_be_used), style = MaterialTheme.typography.titleLarge, color = Data.colors.t1)
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) { model.wrong.take(3).forEach { ProblemLine(it) } }
            PrimaryButton(tr(S.open_source_text), onClick = openText)
        }
        Column(horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(12.dp)) {
            Text(failure, style = MaterialTheme.typography.bodyLarge, color = Data.colors.t2, textAlign = TextAlign.Center)
            QuietButton(onClick = {
                again = true
                scope.launch { try { model.load() } finally { again = false } }
            }) { Text(Phrase.button("retry_managed")) }
        }
    }
}

/**
 * A configuration's page, the same for the one in use and any other: where it comes from, what it
 * holds, its temporary modifications and its recent versions; 使用这份配置 at the bottom of one
 * that is not in use. [alone] is the only one there is, where another is added from here. Whoever
 * asks for a [version] comes to what it changed, from an event ([asked]) to its place among the others.
 */
@Composable
fun ProfileScreen(models: PageModels, app: RivuletApplication, name: String, nav: NavHostController, go: ConfigPages, alone: Boolean = false, version: Long? = null, asked: AskedVersion? = null) {
    val list = models.config
    if (!alone) ProfilesLoad(models)
    val info = list.profiles.firstOrNull { it.name == name }
    val used = list.using == name
    // Which it is shows once the configurations are read. While nothing runs the one in use is
    // read and changed as any other.
    val known = list.profiles.isNotEmpty() || list.none
    val runs = used && list.store.status.isOpen
    val pages = if (known && !runs) models.pages(name) else models.pages(null)
    val model = pages.config
    val store = pages.store
    // Being put to use it stays as it is, until the page is of the one in use.
    if (!store.runs && list.switching != name) LaunchedEffect(store, store.configVersion, list.store.status.isOpen) {
        store.loadConfig()
        store.loadSubscriptions()
        model.load()
    }
    val ask = remember { ProfileAsk() }
    var handingBack by remember { mutableStateOf(false) }
    val back = rememberBack(nav)
    val context = androidx.compose.ui.platform.LocalContext.current
    SubScaffold(
        name, nav,
        under = info?.let { "${profileKind(it)} · ${if (used) tr(S.active) else Phrase.message("profile_unused")}" },
        actions = {
            if (alone) AddProfile(app, ask)
            if (info != null) {
                var open by remember { mutableStateOf(false) }
                Box {
                    IconButton(onClick = { open = true }) { Icon(Icons.Outlined.MoreVert, contentDescription = tr(S.more)) }
                    Menu(expanded = open, onDismissRequest = { open = false }) {
                        val close = { open = false }
                        // Nothing to make one's own before the first download.
                        if (store.managed?.pending == null && store.managed != null) MenuItem(Phrase.message("customize"), Icons.Outlined.EditNote, enabled = !store.managedBusy) { close(); store.customize() }
                        else if (store.managed == null && info.provider != null) MenuItem(Phrase.message("follow_again"), ObjectIcons.Subscription, enabled = !store.managedBusy) { close(); handingBack = true }
                        if (model.fileText != null) MenuItem(tr(S.source_text), Icons.AutoMirrored.Outlined.Notes) { close(); go.open(ConfigTextRoute(store.profile)) }
                        model.path?.let { path ->
                            MenuItem(tr(S.open_in_another_app), Icons.AutoMirrored.Outlined.OpenInNew) { close(); openConfig(context, path, model.followedText, android.content.Intent.ACTION_EDIT) }
                        }
                        if (model.fileText != null) MenuItem(tr(S.share), Icons.Outlined.Share) { close(); go.open(ShareRoute(name, store.profile)) }
                        Hairline()
                        ProfileMenu(info, list, ask, use = false, close)
                    }
                }
            }
        },
        bottomBar = {
            UseAction(list, name, offered = info != null && !used) { ask.use(name, list, shown = true) }
        },
    ) { padding ->
        val ended = store.ended?.takeIf { info == null && list.loaded }
        when {
            ended != null -> Unavailable(ended, ObjectIcons.Profile, Modifier.padding(padding))
            !model.loaded -> Waiting(model, padding) { go.open(ConfigTextRoute(store.profile)) }
            else -> ProfileContents(model, name, store, list.store.takeIf { used }, info, padding, go, version, asked) { ask.stopping = name }
        }
        // Another app may have edited the file meanwhile.
        val scope = rememberCoroutineScope()
        if (runs) LifecycleResumeEffect(model.path) {
            val job = scope.launch { model.checkDisk() }
            onPauseOrDispose { job.cancel() }
        }
    }
    if (handingBack) ConfirmSheet(Phrase.message("follow_again_title"), tr(S.revert), danger = true, message = Phrase.message("follow_again_drops"), onDismiss = { handingBack = false }) { store.handBack() }
    ProfileAsks(
        ask, models,
        named = { n, to -> if (n !is ProfileNaming.Rename) go.profile(to) else if (!alone) go.renamed(to) },
        deleted = back::go,
    )
}

/** 使用这份配置, while that is [offered]. Pressed, it stays where it is and shows the switch under way,
 * then that it is done, and slides off; when it fails it is back, under why. */
@Composable
private fun UseAction(list: ConfigModel, name: String, offered: Boolean, use: () -> Unit) {
    val switched = list.switched?.takeIf { it.name == name }
    val done = switched != null && switched.why == null
    DisposableEffect(list, name) { onDispose { list.forgetSwitched() } }
    val going = list.switching == name
    val there by animateFloatAsState(if (offered || going || done) 1f else 0f, tween(280), label = "use")
    if (there == 0f) return
    val colors = Data.colors
    // Leaving, it is still what it was at last.
    val state = if (going) Use.Going else if (offered && !done) Use.Offered else Use.Done
    val why = remember { arrayOf("") }
    switched?.why?.let { why[0] = it }
    // The room over the tab bar stays, so what is above only comes down as far as the button was high.
    Box(Modifier.fillMaxWidth().washBottom(Wash.Bar) { there }.windowInsetsPadding(aboveTabBar().only(WindowInsetsSides.Horizontal + WindowInsetsSides.Bottom))) {
        Column(
            Modifier.fillMaxWidth().layout { measurable, constraints ->
                val it = measurable.measure(constraints)
                layout(it.width, (it.height * there).toInt()) { it.placeWithLayer(0, 0) { alpha = there } }
            }.padding(horizontal = FormMargin, vertical = 12.dp),
        ) {
            AnimatedVisibility(switched?.why != null) {
                Text(
                    why[0], Modifier.fillMaxWidth().padding(start = 8.dp, end = 8.dp, bottom = 10.dp).semantics { liveRegion = LiveRegionMode.Polite },
                    style = MaterialTheme.typography.bodyMedium, color = colors.danger, textAlign = TextAlign.Center,
                )
            }
            CapsuleButton(
                use, Modifier.fillMaxWidth().heightIn(min = 52.dp).semantics { if (state == Use.Going) stateDescription = tr(S.working) },
                prominent = true, enabled = state == Use.Offered && !list.busy, dimmed = state == Use.Offered && list.busy && switched == null,
            ) {
                // One line pushes the other out, so that one of them can be read at any time.
                AnimatedContent(
                    state,
                    transitionSpec = {
                        slideInVertically(tween(USE_MS, easing = LinearOutSlowInEasing)) { it } + fadeIn(tween(USE_MS / 2, easing = LinearEasing)) togetherWith
                            slideOutVertically(tween(USE_MS, easing = LinearOutSlowInEasing)) { -it } + fadeOut(tween(USE_MS / 2, USE_MS / 5)) using null
                    },
                    contentAlignment = Alignment.Center, label = "use",
                ) { now ->
                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically) {
                        when (now) {
                            Use.Going -> CircularProgressIndicator(Modifier.size(20.dp), color = colors.onAccent, strokeWidth = 2.dp)
                            Use.Done -> Icon(Icons.Rounded.Check, contentDescription = null, Modifier.size(22.dp))
                            Use.Offered -> Unit
                        }
                        Text(now.title, style = MaterialTheme.typography.titleMedium, maxLines = 1)
                    }
                }
            }
        }
    }
}

private const val USE_MS = 220
private const val VERSION_MS = 5_000L

/** How many versions a configuration's page lists, and with all of them shown. */
private const val FEW = 4
private const val MANY = 30

private enum class Use(private val localized: () -> String) {
    Offered({ tr(S.use_this_configuration) }), Going({ tr(S.switching) }), Done({ tr(S.active) });

    val title: String get() = localized()
}

/** The page's main button, at the bottom where the thumb is, over the tab bar. */
@Composable
internal fun BottomAction(title: String, busy: Boolean = false, enabled: Boolean = true, cancel: (() -> Unit)? = null, wash: Wash = Wash.Bar, onClick: () -> Unit) {
    Box(Modifier.fillMaxWidth().washBottom(wash).windowInsetsPadding(aboveTabBar().only(WindowInsetsSides.Horizontal + WindowInsetsSides.Bottom)).padding(horizontal = FormMargin, vertical = 12.dp)) {
        PrimaryButton(title, Modifier.fillMaxWidth(), busy, enabled, cancel, onClick)
    }
}

/** The one button that goes on; while [busy] it shows so, and stops it when there is a [cancel]. */
@Composable
internal fun PrimaryButton(
    title: String, modifier: Modifier = Modifier, busy: Boolean = false, enabled: Boolean = true, cancel: (() -> Unit)? = null, onClick: () -> Unit,
) {
    CapsuleButton(
        if (busy && cancel != null) cancel else onClick, modifier.heightIn(min = 52.dp).semantics { if (busy) stateDescription = tr(S.working) },
        prominent = true, enabled = if (busy) cancel != null else enabled,
    ) {
        if (busy) CircularProgressIndicator(Modifier.size(20.dp), color = Data.colors.onAccent, strokeWidth = 2.dp)
        Text(if (busy && cancel != null) tr(S.cancel) else title, style = MaterialTheme.typography.titleMedium, maxLines = 1)
    }
}

/** [live] is the store of the one in use, which says how it follows another device's. */
@Composable
private fun ProfileContents(model: ConfigModel, name: String, store: KernelStore, live: KernelStore?, info: ProfileInfo?, padding: PaddingValues, go: ConfigPages, version: Long?, event: AskedVersion?, stopFollowing: () -> Unit) {
    var rollingBack by remember(model.generation) { mutableStateOf<HistoryEntry?>(null) }
    var detail by remember { mutableStateOf<ConfigText.Listed?>(null) }
    val history = ConfigText.listed(model.history, model.version, event?.entry)
    // All of them from the start when the one asked for is further down.
    var opened: Boolean? by remember { mutableStateOf(null) }
    val allHistory = opened ?: (history.indexOfFirst { it.marked } >= FEW)
    val list = rememberLazyListState()
    var asked by rememberSaveable { mutableStateOf(version) }
    LaunchedEffect(model) {
        val at = asked ?: return@LaunchedEffect
        // Just made, it is read with the page.
        val made = withTimeoutOrNull(VERSION_MS) { snapshotFlow { ConfigText.version(model.history, at) }.filterNotNull().first() }
        asked = null
        // The versions are the last on the page.
        list.scrollToItem((list.layoutInfo.totalItemsCount - 1).coerceAtLeast(0))
        detail = made?.let { ConfigText.Listed(it, current = it.generation == model.version) }
    }
    val marked = remember { BringIntoViewRequester() }
    var led by rememberSaveable { mutableStateOf(event != null) }
    if (led) LaunchedEffect(model) {
        list.scrollToItem(snapshotFlow { list.layoutInfo.totalItemsCount }.first { it > 0 } - 1)
        withFrameNanos {}
        if (event?.entry != null) marked.bringIntoView()
        led = false
    }
    LazyColumn(Modifier.fillMaxSize(), list, contentPadding = formPadding(padding), verticalArrangement = Arrangement.spacedBy(20.dp)) {
        if (store.runs && store.status.isOpen && model.needsFile) item(key = "outside") { OutsideChangeCard(model) }
        val follow = live?.follow
        val follows = info?.follows
        if (follow != null) {
            item(key = "follow") { FollowSection(live, follow, { go.openTarget(it) }, go::open, stopFollowing) }
        } else if (follows != null) {
            item(key = "follow") { FormSection { FormValueRow(tr(S.follow), Links.source(follows.deviceName, follows.profile, name)) } }
        }
        store.managed?.let { m -> item(key = "managed") { ManagedCard(store, m) } }
        val sources = if (store.managed != null || follow != null || follows != null) emptyList()
        else model.effective["subscriptions"].array.orEmpty().mapNotNull(Profile::name).filterNot(store::localSource)
        if (sources.isNotEmpty()) item(key = "sources") { SourcesCard(store, sources) { go.openTarget(it, store.profile) } }
        item(key = "contents") {
            ContentsCard(ConfigText.contents(model.effective, store.catalog, store.provider?.name) { store.nodesOf(it).size }, store.profile, go::open)
        }
        if (model.overlays.isNotEmpty() && store.runs && store.status.isOpen) {
            item(key = "overlays") {
                Section(Phrase.word("state_store.overlays")) { model.overlays.forEach { o -> OverlayRow(o) { model.revoke(o) } } }
            }
        }
        if (history.isNotEmpty()) {
            item(key = "history") {
                Section(tr(S.version_history), Modifier.animateItem()) {
                    AnimatedContent(
                        history, contentKey = { it.map { v -> v.entry.generation to v.entry.source } }, label = "history",
                        transitionSpec = { fadeIn(tween(220)) togetherWith fadeOut(tween(220)) using SizeTransform { _, _ -> tween(220) } },
                    ) { versions ->
                        Column {
                            val most = maxOf(MANY, versions.indexOfFirst { it.marked } + 1)
                            versions.take(if (allHistory) most else FEW).forEach { v ->
                                HistoryRow(v, if (v.marked) Modifier.bringIntoViewRequester(marked) else Modifier) { detail = v }
                            }
                            if (versions.size > FEW) {
                                TextButton(onClick = { opened = !allHistory }) { Text(if (allHistory) tr(S.collapse) else tr(S.show_all, minOf(versions.size, most))) }
                            }
                        }
                    }
                }
            }
        }
    }
    detail?.let { v ->
        HistorySheet(v, onDismiss = { detail = null }) { detail = null; rollingBack = v.entry }
    }
    rollingBack?.let { h ->
        val message = if (live != null) tr(S.the_configuration_file_will_also_revert_to) else tr(S.only_will_revert_the_active_configuration_won, name)
        ConfirmSheet(tr(S.restore_this_version), tr(S.roll_back), message = message, onDismiss = { rollingBack = null }) { model.rollback(h.generation) }
    }
}

/** Asks from the bottom of the screen: what is about to happen, the button that does it, 取消. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun ConfirmSheet(title: String, action: String, danger: Boolean = false, message: String? = null, onDismiss: () -> Unit, confirm: () -> Unit) {
    val state = rememberSheet(whole = true)
    val scope = rememberCoroutineScope()
    fun close(then: () -> Unit) {
        scope.launch { state.hide() }.invokeOnCompletion { then(); onDismiss() }
    }
    Sheet(onDismiss, state) {
        Column(
            Modifier.fillMaxWidth().verticalScroll(rememberScrollState()).navigationBarsPadding().padding(start = 24.dp, end = 24.dp, bottom = 16.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Text(title, style = MaterialTheme.typography.titleLarge, color = Data.colors.t1)
            message?.let { Text(it, style = MaterialTheme.typography.bodyLarge, color = Data.colors.t2) }
            Spacer(Modifier.height(4.dp))
            if (danger) QuietButton({ close(confirm) }, Modifier.fillMaxWidth().heightIn(min = 52.dp)) {
                Text(action, style = MaterialTheme.typography.titleMedium, color = Data.colors.danger)
            } else PrimaryButton(action, Modifier.fillMaxWidth()) { close(confirm) }
            TextButton(onClick = { close {} }, Modifier.fillMaxWidth().heightIn(min = 48.dp)) { Text(tr(S.cancel)) }
        }
    }
}

/** Hands the configuration file to another app, read-write for editing. Of a configuration that
 * follows another device it is the [whole], which is only to read. */
private fun openConfig(context: android.content.Context, path: String, whole: String?, action: String) {
    if (whole != null && action == android.content.Intent.ACTION_EDIT) return openConfig(context, path, whole, android.content.Intent.ACTION_VIEW)
    val file = if (whole == null) java.io.File(path) else {
        val shared = java.io.File(context.cacheDir, "shared").apply { deleteRecursively(); mkdirs() }
        shared.resolve(java.io.File(path).name).apply { writeText(whole) }
    }
    val uri = androidx.core.content.FileProvider.getUriForFile(context, "${context.packageName}.files", file)
    val intent = android.content.Intent(action).addFlags(android.content.Intent.FLAG_GRANT_READ_URI_PERMISSION)
    when (action) {
        android.content.Intent.ACTION_EDIT -> intent.setDataAndType(uri, "text/plain").addFlags(android.content.Intent.FLAG_GRANT_WRITE_URI_PERMISSION)
        else -> intent.setDataAndType(uri, "text/plain")
    }
    val chooser = android.content.Intent.createChooser(intent, tr(S.open_configuration_file))
    if (!dev.rivulet.app.system.Background.open(context, listOf(chooser)) && action == android.content.Intent.ACTION_EDIT) {
        openConfig(context, path, whole, android.content.Intent.ACTION_VIEW)
    }
}

/** The file was changed outside the app and not applied yet: what applying it would do. */
@Composable
private fun OutsideChangeCard(model: ConfigModel) {
    val scope = rememberCoroutineScope()
    RaisedCard(Modifier.fillMaxWidth()) {
        Row(Modifier.padding(start = 16.dp, end = 12.dp, top = 12.dp, bottom = 12.dp), verticalAlignment = Alignment.CenterVertically) {
            Icon(Icons.Outlined.EditNote, contentDescription = null, tint = Data.colors.temporary)
            Spacer(Modifier.width(12.dp))
            Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                Text(if (model.runningFromMemory) tr(S.this_version_is_active_only_until_restart) else tr(S.external_file_changes_not_applied), style = MaterialTheme.typography.titleSmall)
                val e = model.outsidePlanError
                val p = model.outsidePlan
                when {
                    e != null -> Caption(tr(S.can_t_apply, e), color = Data.colors.danger, maxLines = 3)
                    p != null -> {
                        Caption(ConfigText.changes(p.diff), maxLines = 2)
                        if (p.affectedFlows > 0) Caption(tr(S.affected_connections, p.affectedFlows))
                    }
                    else -> Caption(tr(S.checking))
                }
            }
            Spacer(Modifier.width(8.dp))
            if (model.outsidePlanError != null) {
                TextButton(onClick = { scope.launch { model.load() } }) { Text(tr(S.retry_reading)) }
            } else {
                Button(onClick = model::applyOutside, enabled = !model.busy && model.outsidePlan != null) {
                    Text(if (model.runningFromMemory) tr(S.reapply_file) else tr(S.apply_file))
                }
            }
        }
    }
}

@Composable
internal fun Confirm(title: String, action: String, danger: Boolean = false, message: String? = null, onDismiss: () -> Unit, confirm: () -> Unit) {
    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text(title) },
        text = message?.let { { Text(it) } },
        confirmButton = { TextButton(onClick = confirm) { Text(action, color = if (danger) Data.colors.danger else MaterialTheme.colorScheme.primary) } },
        dismissButton = { TextButton(onClick = onDismiss) { Text(tr(S.cancel)) } },
    )
}

/** The other device's configuration this one follows: which, how current, why the newest is not
 * in use, what was added here and has no effect, which opens to be changed; 检查 and 停止跟随. */
@Composable
fun FollowSection(store: KernelStore, f: FollowStatus, open: (NodeTarget) -> Unit, openPage: (Route) -> Unit, stop: () -> Unit) {
    val now = System.currentTimeMillis()
    Section(tr(S.follow), trailing = { Icon(ObjectIcons.Devices, contentDescription = null, tint = Data.colors.accent, modifier = Modifier.size(18.dp)) }) {
        Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Figure(tr(S.source), Links.source(f.source.deviceName, f.source.profile, f.name))
            f.version?.let { v -> Figure(tr(S.updated), (v.modifiedAtMs ?: v.receivedAtMs).let { "${Format.minuteClock(it)} · ${Format.ago(it, now)}" }) }
            f.checkedAtMs?.let { Figure(tr(S.checked), Format.ago(it, now)) }
            Links.problem(f)?.let { p ->
                val color = if (Links.quiet(f.state)) MaterialTheme.colorScheme.onSurfaceVariant else Data.colors.reject
                Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                    if (f.state == FollowState.Waiting) CircularProgressIndicator(Modifier.size(14.dp), strokeWidth = 2.dp, color = color)
                    else Icon(Icons.Outlined.Warning, contentDescription = null, tint = color, modifier = Modifier.size(16.dp))
                    Text(p.text, color = color, style = MaterialTheme.typography.bodyMedium)
                }
                p.next?.let { NextStep(it, Modifier.padding(start = 22.dp)) }
            }
            val left = f.leftOut.orEmpty()
            if (left.isNotEmpty()) {
                Hairline()
                Text(tr(S.not_applied, left.size), style = MaterialTheme.typography.bodyMedium, color = Data.colors.temporary)
                left.forEach { l ->
                    Column(
                        Modifier.fillMaxWidth().clickable {
                            when (l.kind) {
                                FollowAdded.Node -> open(NodeTarget.Existing(l.name))
                                FollowAdded.Endpoint -> openPage(EndpointFormRoute(l.name, store.addedEndpointType(l.name), leftOut = l.cause != FollowLeftOutCause.GroupGone))
                                else -> open(NodeTarget.Source(l.name, SourcesModel.Tab.Settings))
                            }
                        },
                    ) {
                        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                            Text(l.name, style = MaterialTheme.typography.bodyMedium, maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f, fill = false))
                            Caption(
                                when (l.kind) {
                                    FollowAdded.Node -> Phrase.kind("node")
                                    FollowAdded.Endpoint -> Phrase.kind("endpoint")
                                    else -> tr(S.node_sources)
                                },
                                modifier = Modifier.align(Alignment.CenterVertically))
                        }
                        Caption(Links.leftOut(l), maxLines = 2)
                    }
                }
            }
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                QuietButton(onClick = store::updateFollow, enabled = !store.followBusy) { Text(tr(S.check)) }
                if (store.followBusy) CircularProgressIndicator(Modifier.size(18.dp), strokeWidth = 2.dp)
                Spacer(Modifier.weight(1f))
                TextButton(onClick = stop, enabled = !store.followBusy) { Text(tr(S.stop_following_more)) }
            }
        }
    }
}

/** A single destination opens immediately. Several groups, sources or endpoints
 * offer their exact names instead of picking one on the user's behalf. */
internal data class ConfigTile(val icon: ImageVector, val label: String, val count: Int, val choices: List<Pair<String, Route>>)

/** What the rows open: of the configuration in use the tabs that are about it, of another
 * ([profile]) pages of its own. */
internal fun configTiles(c: ConfigText.Contents, profile: String? = null): List<ConfigTile> = listOf(
    ConfigTile(ObjectIcons.Subscription, tr(S.node_sources), c.sources, listOfNotNull(c.provider?.let { it to MembersRoute(NodeScope.Provider, null, profile) }) + c.sourceNames.map { it to MembersRoute(NodeScope.Source(it), null, profile) }),
    ConfigTile(ObjectIcons.Node, Phrase.kind("node"), c.nodes, listOf(tr(S.all_nodes) to if (profile == null) NodesRoute else ProfileNodesRoute(profile))),
    ConfigTile(ObjectIcons.Group, tr(S.group), c.groups, c.groupNames.map { it to MembersRoute(NodeScope.Group(it), null, profile) }),
    ConfigTile(ObjectIcons.Rule, Phrase.rule, c.rules, listOf(Phrase.rule to if (profile == null) RulesRoute() else ProfileRulesRoute(profile))),
    ConfigTile(ObjectIcons.RuleSet, Phrase.kind("rule_set"), c.ruleSets, listOf(Phrase.kind("rule_set") to if (profile == null) RulesRoute(sets = true) else ProfileRulesRoute(profile, sets = true))),
    ConfigTile(ObjectIcons.Dns, tr(S.dns_servers), c.dnsServers, emptyList()),
    // The endpoints of one that is not in use are only in its text.
    ConfigTile(ObjectIcons.Endpoint, Phrase.kind("endpoint"), c.endpoints, if (profile == null) c.endpointNames.map { it to EndpointRoute(it) } else if (c.endpoints > 0) listOf(profile to ConfigTextRoute(profile)) else emptyList()),
)

/** What a configuration holds: a row each with the names where there are a few, and how many. */
@Composable
fun ContentsCard(c: ConfigText.Contents, profile: String?, openPage: (Route) -> Unit) {
    val colors = Data.colors
    FormSection(header = tr(S.content)) {
        configTiles(c, profile).forEachIndexed { i, (icon, label, n, choices) ->
            var choosing by remember(c, label) { mutableStateOf(false) }
            val click: (() -> Unit)? = when {
                choices.isEmpty() -> null
                choices.size == 1 -> { { openPage(choices.first().second) } }
                else -> { { choosing = true } }
            }
            val names = when (label) {
                tr(S.node_sources) -> listOfNotNull(c.provider) + c.sourceNames
                tr(S.group) -> c.groupNames
                Phrase.kind("endpoint") -> c.endpointNames
                else -> emptyList()
            }
            if (i > 0) FormDivider(ConfigTextStart)
            Box {
                FormRow(onClick = click, minHeight = 48.dp, vertical = 8.dp) {
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        ConfigRowIcon(icon, on = n > 0)
                        Text(label, style = MaterialTheme.typography.bodyLarge, color = colors.t1, maxLines = 1)
                    }
                    Text(names.joinToString(Format.listSeparator), Modifier.weight(1f), style = MaterialTheme.typography.bodyMedium, color = colors.t3, textAlign = TextAlign.End, maxLines = 1, overflow = TextOverflow.Ellipsis)
                    Text("$n", style = MaterialTheme.typography.bodyLarge.tabular, color = if (n == 0) colors.t4 else colors.t1)
                    if (click != null) Chevron() else Spacer(Modifier.width(20.dp))
                }
                if (choosing) {
                    Menu(expanded = true, onDismissRequest = { choosing = false }) {
                        choices.forEach { (name, route) ->
                            DropdownMenuItem(text = { Text(name) }, onClick = { choosing = false; openPage(route) })
                        }
                    }
                }
            }
        }
    }
}

/** A temporary modification: what, when, until when; 撤销. */
@Composable
private fun OverlayRow(o: Overlay, revoke: () -> Unit) {
    val now = System.currentTimeMillis()
    Row(verticalAlignment = Alignment.CenterVertically) {
        Icon(Icons.Outlined.Timer, contentDescription = null, tint = Data.colors.temporary)
        Spacer(Modifier.width(12.dp))
        Column(Modifier.weight(1f)) {
            Text(o.note ?: tr(S.temporary_change, o.id), maxLines = 1, overflow = TextOverflow.Ellipsis)
            Caption(listOfNotNull(Format.ago(o.createdAtMs, now), LogEvent.who(o.actor, o.account), o.expiresAtMs?.let { tr(S.reverts, Format.until(it, now)) } ?: tr(S.until_undone)).joinToString(" · "))
        }
        TextButton(onClick = revoke) { Text(tr(S.undo)) }
    }
}

/** A version: when, how it came about and who made it, what it changed; a tap shows all of it. */
@Composable
private fun HistoryRow(v: ConfigText.Listed, modifier: Modifier = Modifier, open: () -> Unit) {
    val now = System.currentTimeMillis()
    val h = v.entry
    val colors = Data.colors
    val mark = if (v.marked) modifier.semantics { selected = true }.drawBehind {
        val out = 8.dp.toPx()
        drawRoundRect(colors.accent.copy(alpha = if (colors.dark) 0.24f else 0.14f), Offset(-out, 0f), Size(size.width + 2 * out, size.height), CornerRadius(10.dp.toPx()))
    } else modifier
    Row(mark.fillMaxWidth().clickable(onClick = open).padding(vertical = 6.dp)) {
        Text(Format.ago(h.appliedAtMs, now), style = MaterialTheme.typography.bodySmall.tabular, color = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.width(72.dp))
        Column(Modifier.weight(1f)) {
            Row(horizontalArrangement = Arrangement.spacedBy(6.dp), verticalAlignment = Alignment.Bottom) {
                Text(ConfigText.source(h.source), style = MaterialTheme.typography.bodyMedium, fontWeight = FontWeight.Medium)
                ConfigText.who(h)?.let { Caption(it) }
            }
            ConfigText.changes(h)?.let { Caption(it) }
        }
        if (v.current) Text(tr(S.current), style = MaterialTheme.typography.labelLarge, color = colors.accent)
    }
}

/** A version in full, without its number, which is not that of what runs: when, how and by whom, every change; 回到这一版. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun HistorySheet(v: ConfigText.Listed, onDismiss: () -> Unit, rollback: () -> Unit) {
    val now = System.currentTimeMillis()
    val h = v.entry
    Sheet(onDismiss) {
        Column(Modifier.fillMaxWidth().padding(start = 24.dp, end = 24.dp, bottom = 24.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text(ConfigText.source(h.source), style = MaterialTheme.typography.titleLarge, modifier = Modifier.weight(1f))
                if (v.current) Text(tr(S.current), style = MaterialTheme.typography.labelLarge, color = Data.colors.accent)
            }
            Figure(tr(S.time), "${Format.minuteClock(h.appliedAtMs)} · ${Format.ago(h.appliedAtMs, now)}")
            ConfigText.who(h)?.let { Figure(tr(S.initiator), it) }
            h.profile?.let { Figure(tr(S.configuration), it) }
            val changes = ConfigText.changeLines(h)
            if (changes.isNotEmpty()) {
                Hairline()
                Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                    changes.forEach { Text(it, style = MaterialTheme.typography.bodyMedium) }
                }
            }
            if (!v.current && v.kept) {
                Button(onClick = rollback, modifier = Modifier.fillMaxWidth()) { Text(tr(S.restore_version_action)) }
            }
        }
    }
}

/** Names a new configuration, or renames one; [done] gets the name once it is so. */
@Composable
private fun NameDialog(model: ConfigModel, naming: ProfileNaming, done: (String) -> Unit, close: () -> Unit) {
    var field by remember {
        val start = when (naming) {
            is ProfileNaming.Rename -> naming.old
            is ProfileNaming.Copy -> ImportPlan.profileName(tr(S.copy_jsonc, naming.from), model.profiles.map { it.name }.toSet())
            else -> ""
        }
        mutableStateOf(TextFieldValue(start, TextRange(start.length)))
    }
    val name = field.text
    val focus = remember { FocusRequester() }
    LaunchedEffect(Unit) { focus.requestFocus() }
    val taken = model.profiles.map { it.name }.toSet()
    val ok = ImportPlan.validProfileName(name) && name.trim() !in taken
    AlertDialog(
        onDismissRequest = close,
        title = {
            Text(
                when (naming) {
                    ProfileNaming.Blank -> tr(S.new_blank_configuration)
                    is ProfileNaming.Copy -> tr(S.duplicate_named, naming.from)
                    is ProfileNaming.Rename -> tr(S.rename_named, naming.old)
                },
            )
        },
        text = {
            TextField(
                field, { field = it }, Modifier.fillMaxWidth().focusRequester(focus), label = { Text(tr(S.name)) }, isError = name.isNotEmpty() && !ok && name != (naming as? ProfileNaming.Rename)?.old,
                singleLine = true, shape = ControlShape, colors = fieldColors(),
            )
        },
        confirmButton = {
            TextButton(enabled = ok, onClick = {
                val n = name.trim()
                when (naming) {
                    ProfileNaming.Blank -> model.createBlank(n) { done(n) }
                    is ProfileNaming.Copy -> model.copy(n, naming.from) { done(n) }
                    is ProfileNaming.Rename -> model.rename(naming.old, n) { done(n) }
                }
                close()
            }) { Text(tr(S.ok)) }
        },
        dismissButton = { TextButton(onClick = close) { Text(tr(S.cancel)) } },
    )
}

/** `日常 · 临时 2`: the configuration in use and its temporary modifications, for 更多. */
fun configSummary(store: KernelStore): String? {
    if (!store.status.isOpen) return store.profileName
    if (store.waits) return null
    val parts = listOfNotNull(
        store.info?.profile?.name ?: ConfigImport.DEFAULT,
        store.overlayCount.takeIf { it > 0 }?.let { tr(S.temporary, it) },
    )
    return parts.joinToString(" · ")
}
