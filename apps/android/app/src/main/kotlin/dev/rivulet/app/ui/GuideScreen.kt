package dev.rivulet.app.ui

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.NotificationsActive
import androidx.compose.material.icons.outlined.ScreenLockPortrait
import androidx.compose.material.icons.outlined.ToggleOn
import androidx.compose.material.icons.rounded.Check
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import dev.rivulet.app.RivuletApplication
import dev.rivulet.app.logic.Catalog
import dev.rivulet.app.logic.ConfigText
import dev.rivulet.app.logic.EndpointAddition
import dev.rivulet.app.logic.Labels
import dev.rivulet.app.logic.NodeMarks
import dev.rivulet.app.logic.Phrase
import dev.rivulet.app.logic.loggedIn
import dev.rivulet.app.model.GuideModel
import dev.rivulet.app.model.ImportModel
import dev.rivulet.app.model.KernelStore
import dev.rivulet.app.model.RunState
import dev.rivulet.app.vpn.RivuletTile
import dev.rivulet.app.vpn.VpnState
import dev.rivulet.control.TailscaleState
import kotlinx.coroutines.delay

/** Where the guide leads. */
internal class GuidePages(val keepAlive: () -> Unit, val tailscale: () -> Unit, val leave: () -> Unit)

/**
 * The first use, a screen a step: where the configuration comes from, connecting, and what to do
 * next. The main button is at the bottom, over the keyboard; the way back is a step back.
 */
@Composable
internal fun GuideScreen(app: RivuletApplication, models: PageModels, xiaomi: Boolean, onStart: () -> Unit, go: GuidePages) {
    val guide = app.guide
    val source = guide.source
    val store = app.store
    LaunchedEffect(guide) { guide.begin() }
    if (guide.step == GuideModel.Step.Import) Seen(app.nearby, source)
    // The system may end the app while the address is copied in another one.
    var typed by rememberSaveable { mutableStateOf("") }
    LaunchedEffect(guide) { source.restore(typed) }
    LaunchedEffect(source.input) { typed = source.input.take(TYPED_LIMIT) }
    LaunchedEffect(app.lastImport) {
        if (app.lastImport != null) {
            app.lastImport = null
            guide.imported()
        }
    }
    LaunchedEffect(guide.step, store.configVersion, store.status.isOpen) {
        if (guide.step == GuideModel.Step.Connect && source.preview == null) {
            store.loadStopped()
            models.config.load()
        }
    }
    // A start that nobody answers ends by the clock.
    var now by remember { mutableLongStateOf(System.currentTimeMillis()) }
    LaunchedEffect(guide.connecting) {
        while (guide.connecting) {
            now = System.currentTimeMillis()
            delay(1_000)
        }
    }
    val state = RunState.of(store, app.controller, now)
    val vpn = (app.link.state?.phase as? VpnState.Phase.Running)?.vpn
    LaunchedEffect(state, vpn, guide.connecting, source.keeping) { guide.observe(state, vpn) }
    val running = state == RunState.Running
    val later = {
        guide.later()
        go.leave()
    }
    val back = { if (!guide.back()) later() }
    BackHandler { back() }
    val last = guide.step == GuideModel.Step.Use
    BarScaffold(
        { Steps(guide.step) },
        BarBack { back() }.takeIf { guide.step != GuideModel.Step.Import },
        actions = { if (!last || !running) TextButton(onClick = later) { Text(tr(S.later)) } },
        wash = Wash.Page,
        bottomBar = {
            when (guide.step) {
                GuideModel.Step.Import -> ReadButton(source, guide::next)
                GuideModel.Step.Connect -> {
                    val failed = state is RunState.Failed || source.error != null || guide.idle
                    BottomAction(if (running && (source.preview == null || source.done != null)) tr(S.continue_action) else if (failed) Phrase.button("retry_managed") else tr(S.start), busy = guide.connecting, cancel = guide::cancel, wash = Wash.Page) { guide.connect(onStart) }
                }
                GuideModel.Step.Use ->
                    if (running) BottomAction(tr(S.go_to_home), wash = Wash.Page) {
                        guide.finish()
                        go.leave()
                    } else BottomAction(Phrase.button("retry_managed"), busy = guide.connecting || state is RunState.Starting, cancel = guide::cancel, wash = Wash.Page) { guide.connect(onStart) }
            }
        },
    ) { padding ->
        // Every step starts at its top.
        key(guide.step) {
            Column(
                Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(formPadding(padding, top = 16.dp)),
                verticalArrangement = Arrangement.spacedBy(16.dp),
            ) {
                Text(
                    when (guide.step) {
                        GuideModel.Step.Import -> tr(S.where_would_you_like_to_start)
                        GuideModel.Step.Connect -> tr(S.connect_to_the_network)
                        GuideModel.Step.Use -> if (running) tr(S.connected) else if (state is RunState.Starting) tr(S.connecting) else tr(S.not_connected)
                    },
                    Modifier.padding(horizontal = 4.dp, vertical = 4.dp).semantics { heading() }, style = MaterialTheme.typography.headlineMedium.copy(fontWeight = FontWeight.SemiBold), color = Data.colors.t1,
                )
                when (guide.step) {
                    GuideModel.Step.Import -> ImportForm(source, follow = { app.openPairing(follow = true) }) { Receiving(app) }
                    GuideModel.Step.Connect -> {
                        if (source.preview != null) ImportReview(source) else Kept(models)
                        StartProblem(state.takeUnless { guide.connecting }, guide.idle)
                    }
                    GuideModel.Step.Use -> {
                        StartProblem(state.takeUnless { guide.connecting }, false)
                        if (running) Using(app, models, guide, xiaomi, go)
                    }
                }
            }
        }
    }
}

private const val TYPED_LIMIT = 8_000

/** Three short bars, as far as [step] in the accent colour. */
@Composable
private fun Steps(step: GuideModel.Step) {
    val all = GuideModel.Step.entries
    Row(
        Modifier.clearAndSetSemantics { contentDescription = tr(S.step_of, step.ordinal + 1, all.size) },
        horizontalArrangement = Arrangement.spacedBy(6.dp), verticalAlignment = Alignment.CenterVertically,
    ) {
        all.forEach { Box(Modifier.size(width = 28.dp, height = 4.dp).clip(CircleShape).background(if (it <= step) Data.colors.accent else Data.colors.t4.copy(alpha = 0.35f))) }
    }
}

/** Why it is not connected. */
@Composable
private fun StartProblem(state: RunState?, idle: Boolean) {
    if (idle) ErrorLine(ImportModel.Problem(NOT_TAKEN))
    else (state as? RunState.Failed)?.let { ErrorLine(ImportModel.Problem(it.why, it.detail)) }
}

/** Of a configuration without a tun inbound. */
internal val NOT_TAKEN: String get() = tr(S.phone_traffic_won_t_use_this_configuration)

/** The configuration there already is. */
@Composable
private fun Kept(models: PageModels) {
    val model = models.config
    val name = model.using ?: return CircularProgressIndicator(Modifier.padding(4.dp).size(24.dp), strokeWidth = 2.dp)
    val info = model.profiles.firstOrNull { it.name == name }
    val c = ConfigText.contents(model.effective, model.store.catalog) { model.store.nodesOf(it).size }
    ReviewCard(
        ObjectIcons.profile(info),
        name, contentsLine(null, c.nodes, c.sources, c.rules).takeIf { model.loaded },
    )
}

/** Which node each group uses and how it does, then what else there is to set. */
@Composable
private fun Using(app: RivuletApplication, models: PageModels, guide: GuideModel, xiaomi: Boolean, go: GuidePages) {
    val store = app.store
    val groups = store.groups
    var all by rememberSaveable { mutableStateOf(false) }
    var choosing by rememberSaveable { mutableStateOf<String?>(null) }
    val shown = if (all || groups.size <= GROUPS) groups else groups.take(GROUPS - 1)
    val test = { store.test(shown.map(store::node).distinct()) }
    LaunchedEffect(groups.isNotEmpty()) {
        if (groups.isNotEmpty() && !guide.tested) {
            guide.tested = true
            test()
        }
    }
    if (groups.isNotEmpty()) {
        FormSection(headerTrailing = { TextButton(onClick = test, enabled = store.testing.isEmpty()) { Text(Phrase.test) } }, header = Phrase.kind("node")) {
            shown.forEachIndexed { i, group ->
                if (i > 0) FormDivider()
                GroupLine(store, group) { choosing = group }
            }
            if (shown.size < groups.size) {
                FormDivider()
                FormRow(onClick = { all = true }) { Text(tr(S.all_groups, groups.size), style = MaterialTheme.typography.bodyLarge, color = Data.colors.accentText) }
            }
        }
    }
    val keep = rememberKeepAlive(app.settings, xiaomi)
    val notices = rememberNotificationAsk(app.settings)
    // Set up once this device is on the tailnet; one never logged in to is not there yet.
    val waiting = store.tailscale.firstOrNull { it.state != TailscaleState.Running && it.loggedIn == true }
    FormSection(header = Phrase.message("guide_more")) {
        NextRow(KEEP_ALIVE, Icons.Outlined.ScreenLockPortrait, keep.done, warn = tr(S.not_set_up), go.keepAlive)
        FormDivider(IconTextStart)
        NextRow(Phrase.message("notify_problems"), Icons.Outlined.NotificationsActive, notices.allowed, onClick = notices.ask)
        if (RivuletTile.canAsk) {
            FormDivider(IconTextStart)
            val context = LocalContext.current
            NextRow(QUICK_SWITCH, Icons.Outlined.ToggleOn, app.link.state?.tileAdded == true) { RivuletTile.ask(context, app.link) }
        }
        FormDivider(IconTextStart)
        NextRow("Tailscale", ObjectIcons.Tailscale, store.tailscale.any { it.state == TailscaleState.Running }, warn = waiting?.let { Labels.tailscaleState(it.state) }, onClick = go.tailscale)
    }
    choosing?.takeIf { it in groups }?.let { GroupSheet(store, it) { choosing = null } }
}

/** Android's quick settings, pulled down over any app. */
internal val QUICK_SWITCH: String get() = tr(S.add_to_quick_settings)

/** More groups than these wait behind a row. */
private const val GROUPS = 6

@Composable
private fun GroupLine(store: KernelStore, group: String, onClick: () -> Unit) {
    val node = store.node(group)
    val role = store.summary.roles[node]
    FormRow(onClick = onClick) {
        Text(group, Modifier.weight(0.8f), style = MaterialTheme.typography.bodyLarge, color = Data.colors.t3, maxLines = 1, overflow = TextOverflow.MiddleEllipsis)
        Text(
            Labels.outbound(node), Modifier.weight(1f), style = MaterialTheme.typography.bodyLarge, color = Data.colors.t1, maxLines = 1, overflow = TextOverflow.MiddleEllipsis,
            textAlign = androidx.compose.ui.text.style.TextAlign.End,
        )
        if (role != Catalog.Role.Direct && role != Catalog.Role.Block) LatencyLabel(store.latency(node), node in store.testing)
        Chevron()
    }
}

/** The nodes of [group], the fastest first; a tap changes to one where the group lets the user choose. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun GroupSheet(store: KernelStore, group: String, close: () -> Unit) {
    val manual = store.isManual(group)
    val chosen = store.selected(group)
    val members = store.arrange(store.members(group), "", NodeMarks.Order.Latency)
    LaunchedEffect(group) { if (members.any { store.latency(it) == null }) store.test(listOf(group)) }
    Sheet(close) {
        Row(Modifier.fillMaxWidth().padding(start = 24.dp, end = 12.dp), verticalAlignment = Alignment.CenterVertically) {
            Text(group, Modifier.weight(1f).semantics { heading() }, style = MaterialTheme.typography.titleLarge, maxLines = 1, overflow = TextOverflow.MiddleEllipsis)
            TextButton(onClick = { store.test(listOf(group)) }, enabled = store.testing.isEmpty()) { Text(Phrase.test) }
        }
        LazyColumn(Modifier.fillMaxWidth().navigationBarsPadding()) {
            items(members, key = { it }) { m ->
                val choose = {
                    store.select(group, m)
                    close()
                }
                FormRow(Modifier.semantics { selected = m == chosen }, onClick = choose.takeIf { manual }) {
                    Box(Modifier.width(24.dp)) { if (m == chosen) Icon(Icons.Rounded.Check, contentDescription = null, tint = Data.colors.accentText, modifier = Modifier.size(20.dp)) }
                    Text(Labels.outbound(store.memberName(m)), Modifier.weight(1f), style = MaterialTheme.typography.bodyLarge, color = Data.colors.t1, maxLines = 1, overflow = TextOverflow.MiddleEllipsis)
                    LatencyLabel(store.latency(m), m in store.testing)
                }
            }
        }
    }
}

/** Something else to set: checked in its place once it is. */
@Composable
private fun NextRow(title: String, icon: ImageVector, done: Boolean, warn: String? = null, onClick: () -> Unit) {
    FormRow(Modifier.heightIn(min = 56.dp), onClick = onClick) {
        Icon(icon, contentDescription = null, tint = Data.colors.accent, modifier = Modifier.size(24.dp))
        Text(title, Modifier.weight(1f).padding(start = 8.dp), style = MaterialTheme.typography.bodyLarge, color = Data.colors.t1)
        if (done) Done()
        else {
            if (warn != null) Text(warn, style = MaterialTheme.typography.bodyMedium, color = Data.colors.reject)
            Chevron()
        }
    }
}
