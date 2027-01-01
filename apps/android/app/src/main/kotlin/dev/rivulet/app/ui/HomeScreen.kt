package dev.rivulet.app.ui

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.ExitTransition
import androidx.compose.animation.animateContentSize
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.EaseOut
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.MutableTransitionState
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.rounded.KeyboardArrowRight
import androidx.compose.material.icons.outlined.ErrorOutline
import androidx.compose.material.icons.outlined.Link
import androidx.compose.material.icons.outlined.PieChart
import androidx.compose.material.icons.outlined.PowerSettingsNew
import androidx.compose.material.icons.rounded.ArrowDownward
import androidx.compose.material.icons.rounded.ArrowUpward
import androidx.compose.material.icons.rounded.Check
import androidx.compose.material.icons.rounded.ExpandMore
import androidx.compose.material.icons.rounded.PlayArrow
import androidx.compose.material.icons.rounded.Stop
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.layout.Layout
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.dp
import dev.rivulet.app.logic.Format
import dev.rivulet.app.logic.HomeData
import dev.rivulet.app.logic.HomeReadings
import dev.rivulet.app.logic.Labels
import dev.rivulet.app.logic.LinkPoint
import dev.rivulet.app.logic.Phrase
import dev.rivulet.app.logic.Traffic
import dev.rivulet.app.logic.TrafficRange
import dev.rivulet.app.model.HomeModel
import dev.rivulet.app.model.KernelController
import dev.rivulet.app.model.KernelStore
import dev.rivulet.app.model.ReadingsModel
import dev.rivulet.app.model.RulesModel
import dev.rivulet.app.model.RunState
import dev.rivulet.app.vpn.VpnLink
import dev.rivulet.app.vpn.ownMemory
import dev.rivulet.control.TextTable
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull

internal val HomeInset = 16.dp

/** What is left of setting up: no configuration yet, or a guide begun and left before its end. */
class HomeSetUp(val configured: Boolean = true, val unfinished: Boolean = false, val open: () -> Unit = {})

/**
 * The iPhone's home page: a header that stays, with the mode and, always in the same place, the
 * button to start or stop the VPN; under it the traffic, today and the connections, then panels
 * for the network, the nodes and the services used most, each opening its object. All on one wash
 * of colour that stays while the page scrolls. Without a running kernel, why.
 */
@Composable
fun HomeScreen(
    store: KernelStore,
    controller: KernelController,
    link: VpnLink,
    model: HomeModel,
    figures: ReadingsModel,
    contentPadding: PaddingValues,
    onStart: () -> Unit = controller::start,
    vpn: Boolean? = null,
    setUp: HomeSetUp = HomeSetUp(),
    /** What holds now, or the way to the last hour, on the header; it keeps its place there. */
    pill: @Composable () -> Unit = {},
    /** The rules in use, by which a site is sent another way. */
    rules: RulesModel? = null,
    open: (HomeTarget) -> Unit = {},
) {
    DisposableEffect(model) {
        model.attach()
        onDispose { model.detach() }
    }
    // The panels read the insight figures, every few seconds while the page shows.
    DisposableEffect(figures) {
        figures.attach()
        onDispose { figures.detach() }
    }
    // Times relative to now ("5 分钟前", the uptime) move on once a minute without traffic.
    var now by remember { mutableLongStateOf(System.currentTimeMillis()) }
    LaunchedEffect(Unit) {
        while (true) {
            delay(30_000)
            now = System.currentTimeMillis()
        }
    }
    val state = RunState.of(store, controller, now)
    val input = figures.input()
    val readings = remember(input) { HomeReadings.of(input) }
    val running = state == RunState.Running
    // While the page waits for its figures, what stood there goes on.
    var before by remember { mutableStateOf<RunState>(RunState.Unknown) }
    LaunchedEffect(state) { if (!running) before = state }
    if (!running && state != RunState.Unknown && state != RunState.Stopping) LaunchedEffect(controller.wanted) {
        model.left()
        if (!controller.wanted) store.loadStopped()
    }
    val entrance = rememberEntrance(running, model) { store.loaded && store.runtime != null && figures.loaded && link.memory != null }
    Box(Modifier.fillMaxSize()) {
        Scaffold(
            containerColor = Color.Transparent, contentWindowInsets = WindowInsets(0),
            topBar = {
                Header(
                    store, controller, state, onStart.takeIf { setUp.configured }, vpn, entrance, cold = before == RunState.Unknown,
                    Modifier.washBar(Wash.Home, fades = true).noticeBar(Wash.Home).clearOfSides().padding(top = contentPadding.calculateTopPadding()).padding(horizontal = BarGutter, vertical = 6.dp), pill,
                )
            },
        ) { header ->
            val padding = PaddingValues(top = header.calculateTopPadding(), bottom = contentPadding.calculateBottomPadding() + 12.dp)
            AnimatedVisibility(!running || entrance.waits, enter = fadeIn(tween(FADE_MS)), exit = ExitTransition.None) {
                NotRunning(if (running) before else state, setUp, store.profileName, { open(HomeTarget.Configurations) }, Modifier.graphicsLayer { alpha = if (running) entrance.left() else 1f }.clearOfSides().padding(padding))
            }
            if (running) LazyColumn(Modifier.fillMaxSize().clearOfSides(), contentPadding = padding) {
                if (setUp.unfinished) item("setup") {
                    FormSection(Modifier.entering(entrance, 0).padding(horizontal = HomeInset, vertical = 8.dp)) { FormRow(onClick = setUp.open) { Text(SET_UP, Modifier.weight(1f), style = MaterialTheme.typography.bodyLarge, color = Data.colors.t1); Chevron() } }
                }
                item("traffic") { Box(Modifier.entering(entrance, 0)) { LiveTraffic(model) } }
                input.unavailable?.let { why ->
                    item("unavailable") { Text(why, Modifier.entering(entrance, 1).padding(horizontal = BarGutter).padding(top = 8.dp), style = MaterialTheme.typography.bodyMedium, color = Data.colors.t2) }
                }
                item("totals") { Box(Modifier.entering(entrance, 1)) { Totals(model, now) { open(HomeTarget.Connections) } } }
                item("network") { Box(Modifier.entering(entrance, 2)) { NetworkPanel(store, input, link, store.startedAtMs, now, open) } }
                item("nodes") { Box(Modifier.entering(entrance, 3)) { if (readings.direct) DirectPanel(input) else NodesPanel(readings, open) } }
                if (input.services != null) item("services") { Box(Modifier.entering(entrance, 4)) { ServicesPanel(readings, input.info?.network?.id, rules, open) } }
            }
        }
    }
}

/** The page's name over whether the VPN runs, and the buttons that change it. */
@Composable
private fun Header(
    store: KernelStore, controller: KernelController, state: RunState, onStart: (() -> Unit)?, vpn: Boolean?, entrance: HomeEntrance,
    /** Nothing of it was shown before: it comes with the page. */
    cold: Boolean, modifier: Modifier, pill: @Composable () -> Unit,
) {
    val colors = Data.colors
    val running = state == RunState.Running
    val modes = store.modes
    val current = store.runtime?.mode
    // A running kernel can have no VPN interface. The sample and external kernels
    // have no Android service phase, so do not infer interception from the socket.
    val detail = if (running) when (vpn) {
        true -> tr(S.vpn_connected)
        false -> tr(S.phone_traffic_bypasses_the_vpn)
        null -> state.title
    } else if (state == RunState.Unknown && controller.wanted) "" else null
    val late = if (running && cold) Modifier.entering(entrance, 0) else Modifier
    BoxWithConstraints(modifier.fillMaxWidth()) {
        // Give custom modes and large text a row of their own.
        val separate = running && modes.size > 1 && ((current?.let(Labels::mode)?.length ?: 0) > 4 || maxWidth < 300.dp * LocalDensity.current.fontScale)
        val actions = @Composable {
            Row(Modifier.entering(entrance, 0), horizontalArrangement = Arrangement.spacedBy(4.dp), verticalAlignment = Alignment.CenterVertically) {
                pill()
                if (modes.size > 1) ModePicker(modes, current, store::setMode, Modifier.weight(1f, fill = false))
            }
        }
        Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Row(Modifier.fillMaxWidth().heightIn(min = BarRow), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                Column(Modifier.weight(1f).animateContentSize(tween(FADE_MS))) {
                    Text(Page.Home.title, Modifier.semantics { heading() }, style = MaterialTheme.typography.titleLarge, maxLines = 1)
                    if (detail != null) Text(detail, late, style = MaterialTheme.typography.labelMedium.copy(fontWeight = FontWeight.Normal), color = colors.homeCaption, maxLines = 1)
                }
                if (!running) pill() else if (!separate) actions()
                when {
                    running || state is RunState.Starting || state is RunState.Failed && controller.wanted -> Box(late) { SwitchButton(true, controller::stop) }
                    onStart != null && state != RunState.Unknown -> SwitchButton(false, onStart)
                }
            }
            if (separate) actions()
        }
    }
}

private val SET_UP: String get() = tr(S.resume_setup)

/** In place of the figures: that the VPN is off or on its way, and why, with the configuration it
 * goes by; or the way to go on setting up. What is above the title keeps its place in every state. */
@Composable
private fun NotRunning(state: RunState, setUp: HomeSetUp, profile: String?, openConfigurations: () -> Unit, modifier: Modifier) {
    val colors = Data.colors
    val why = when (state) {
        RunState.Running, RunState.Unknown, RunState.Stopping -> null
        is RunState.Starting -> state.why.takeUnless { it == state.title }
        is RunState.Stopped -> state.lost
        is RunState.Failed -> state.why
    }
    BoxWithConstraints(modifier.fillMaxSize()) {
        Column(
            Modifier.fillMaxWidth().verticalScroll(rememberScrollState()).heightIn(min = maxHeight).padding(horizontal = 32.dp),
            horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(12.dp, Alignment.CenterVertically),
        ) {
            Box(Modifier.size(52.dp), contentAlignment = Alignment.Center) {
                when {
                    !setUp.configured -> Icon(Icons.Outlined.PowerSettingsNew, contentDescription = null, tint = colors.t3, modifier = Modifier.size(52.dp))
                    state == RunState.Unknown -> Late { CircularProgressIndicator(Modifier.size(40.dp), strokeWidth = 3.dp) }
                    state is RunState.Starting || state == RunState.Stopping -> CircularProgressIndicator(Modifier.size(40.dp), strokeWidth = 3.dp)
                    state is RunState.Failed -> Icon(Icons.Outlined.ErrorOutline, contentDescription = null, tint = colors.danger, modifier = Modifier.size(52.dp))
                }
            }
            if (state != RunState.Unknown || !setUp.configured) Text(if (!setUp.configured) if (setUp.unfinished) tr(S.setup_incomplete) else tr(S.no_configuration_yet) else if (state is RunState.Stopped) if (state.lost != null) tr(S.last_connection_dropped_unexpectedly) else tr(S.vpn_disconnected) else state.title, style = MaterialTheme.typography.titleLarge, textAlign = TextAlign.Center)
            if (setUp.configured && !why.isNullOrBlank()) {
                Explained((state as? RunState.Failed)?.detail, center = true) { Text(why, style = MaterialTheme.typography.bodyMedium, color = if (state is RunState.Failed) colors.danger else colors.homeCaption, textAlign = TextAlign.Center) }
            }
            if (!setUp.configured) PrimaryButton(if (setUp.unfinished) SET_UP else tr(S.import_configuration), Modifier.padding(top = 12.dp), onClick = setUp.open)
            else if (state != RunState.Unknown) {
                // Read in a moment: the row has its place until then.
                Box(Modifier.heightIn(min = 48.dp)) { if (profile != null) ProfileLine(profile, openConfigurations) }
                if (setUp.unfinished && state !is RunState.Starting && state != RunState.Stopping) QuietButton(setUp.open, Modifier.heightIn(min = 48.dp)) { Text(SET_UP) }
            }
        }
    }
}

/** The configuration the VPN starts with. */
@Composable
private fun ProfileLine(name: String, onClick: () -> Unit) {
    Row(
        Modifier.clip(ControlShape).clickable(role = Role.Button, onClick = onClick).heightIn(min = 48.dp).padding(horizontal = 12.dp),
        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Text(tr(S.start_configuration), style = MaterialTheme.typography.bodyMedium, color = Data.colors.homeCaption, maxLines = 1)
        Text(name, Modifier.weight(1f, fill = false), style = MaterialTheme.typography.bodyLarge, color = Data.colors.t1, maxLines = 1, overflow = TextOverflow.MiddleEllipsis)
        Chevron()
    }
}

/** [content] of a wait that is mostly too short for it to be shown. */
@Composable
private fun Late(content: @Composable () -> Unit) {
    val late = remember { MutableTransitionState(false) }
    LaunchedEffect(Unit) {
        delay(LATE_MS)
        late.targetState = true
    }
    AnimatedVisibility(late, enter = fadeIn(tween(FADE_MS)), exit = ExitTransition.None) { content() }
}

internal const val LATE_MS = 500L

/** 停止 and 启动 are as large as each other, in one place. */
@Composable
private fun SwitchButton(on: Boolean, onClick: () -> Unit) {
    CapsuleButton(onClick, prominent = !on) {
        Icon(if (on) Icons.Rounded.Stop else Icons.Rounded.PlayArrow, contentDescription = null, modifier = Modifier.size(18.dp))
        Text(if (on) tr(S.stop) else tr(S.start))
    }
}

private const val FADE_MS = 180

/** How the parts of the page come in: one after another from the top, each rising a little. */
internal class HomeEntrance(private val model: HomeModel, private val ms: Animatable<Float, *>) {
    /** Runs once the page has its figures, or has waited long enough for them. */
    suspend fun run(ready: () -> Boolean) {
        withTimeoutOrNull(PATIENCE_MS) { snapshotFlow(ready).first { it } }
        ms.snapTo(0f)
        model.entered = true
        ms.animateTo(TOTAL_MS, tween(TOTAL_MS.toInt(), easing = LinearEasing))
    }

    /** How far the [at]th part has come in. */
    fun done(at: Int): Float = if (model.entered) arrived(ms.value, at) else 0f

    /** Whether what stood in the middle is still there. */
    val waits: Boolean by derivedStateOf { !model.entered || ms.value < LEAVE_MS }

    /** How much of it is left. */
    fun left(): Float = if (model.entered) leaving(ms.value) else 1f

    companion object {
        const val PATIENCE_MS = 3_000L

        /** What stood in the middle is gone before the first part shows. */
        const val LEAVE_MS = 100f
        const val PART_MS = 160f
        const val NEXT_MS = 35f
        const val TOTAL_MS = LEAVE_MS + PART_MS + 4 * NEXT_MS

        // One clock for both, so a slow frame cannot show the one over the other.
        fun leaving(ms: Float): Float = (1 - ms / LEAVE_MS).coerceIn(0f, 1f)

        fun arrived(ms: Float, at: Int): Float = EaseOut.transform(((ms - LEAVE_MS - at * NEXT_MS) / PART_MS).coerceIn(0f, 1f))
    }
}

/** The [at]th part of the page, fading in and rising a little on its turn. */
private fun Modifier.entering(entrance: HomeEntrance, at: Int): Modifier = graphicsLayer {
    val done = entrance.done(at)
    alpha = done
    translationY = (1 - done) * 8.dp.toPx()
}

/** The page comes in when the app is opened and when the VPN has come up; a page returned to is there. */
@Composable
private fun rememberEntrance(running: Boolean, model: HomeModel, ready: () -> Boolean): HomeEntrance {
    val entrance = remember(model) { HomeEntrance(model, Animatable(HomeEntrance.TOTAL_MS)) }
    if (running) LaunchedEffect(entrance) { if (!model.entered) entrance.run { model.loaded && ready() } }
    return entrance
}

/** Only the current mode is abbreviated. The menu always shows the complete names. */
@Composable
private fun ModePicker(modes: List<String>, current: String?, select: (String) -> Unit, modifier: Modifier) {
    var expanded by remember { mutableStateOf(false) }
    Box(modifier) {
        Row(
            Modifier.clip(ControlShape)
                .clickable(onClickLabel = tr(S.switch_mode)) { expanded = true }
                .heightIn(min = 48.dp).padding(horizontal = 6.dp),
            verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(2.dp),
        ) {
            Text(
                current?.let(Labels::mode) ?: tr(S.mode), Modifier.weight(1f, fill = false),
                maxLines = 1, overflow = TextOverflow.MiddleEllipsis, style = MaterialTheme.typography.labelLarge, color = Data.colors.t1,
            )
            Icon(Icons.Rounded.ExpandMore, contentDescription = null, tint = Data.colors.t2, modifier = Modifier.size(18.dp))
        }
        Menu(expanded, onDismissRequest = { expanded = false }) {
            modes.forEach { mode ->
                DropdownMenuItem(
                    text = { Text(Labels.mode(mode)) },
                    modifier = Modifier.semantics { selected = mode == current },
                    trailingIcon = { if (mode == current) Icon(Icons.Rounded.Check, contentDescription = null, tint = Data.colors.accentText) },
                    onClick = { expanded = false; select(mode) },
                )
            }
        }
    }
}

/**
 * 下载 and 上传 beside the range, then the bars. Holding a bar shows its rates in place of the
 * current ones; a tap on the rates shows the fastest second of the range under them.
 */
@Composable
private fun LiveTraffic(model: HomeModel) {
    val range = model.range
    // Read the tick so the numbers follow every second.
    @Suppress("UNUSED_VARIABLE")
    val tick = model.tick
    val nowMs = System.currentTimeMillis()
    // By the second: the newest slot is the last finished second.
    val latest = if (range == TrafficRange.Minute) model.store.secondsEndMs ?: (nowMs - 1000) else nowMs
    val slots = Traffic.slots(model.rates(range, nowMs), range, latest)
    var selected by remember(range) { mutableStateOf<Int?>(null) }
    var peaks by remember { mutableStateOf(false) }
    val held = selected?.let(slots::getOrNull)
    // Nothing until the kernel has told of its first second.
    val point = held ?: model.store.current().takeIf { model.store.seconds.isNotEmpty() }
    val average = held != null && range != TrafficRange.Minute
    val (peakDown, peakUp) = model.peak(range, nowMs)
    val known = slots.any { it != null }
    val still = selected != null
    val downLabel = tr(if (average) S.average_download else S.download_label)
    val upLabel = tr(if (average) S.average_upload else S.upload_label)
    val down = @Composable { modifier: Modifier -> Rate(point?.down, peakDown.takeIf { known }, peaks, downLabel, still, modifier) }
    val up = @Composable { modifier: Modifier -> Rate(point?.up, peakUp.takeIf { known }, peaks, upLabel, still, modifier) }
    val picker = @Composable { Segments(TrafficRange.entries, range, { it.label }, compact = true) { model.range = it } }
    Column(Modifier.padding(horizontal = BarGutter).padding(top = 14.dp)) {
        BoxWithConstraints(
            Modifier.fillMaxWidth().clickable(interactionSource = null, indication = null, onClickLabel = if (peaks) tr(S.hide_peak) else tr(S.show_peak)) { peaks = !peaks },
        ) {
            val scale = LocalDensity.current.fontScale
            val narrow = maxWidth < 240.dp * scale
            // The range stands over the end of the upload's column, as on the iPhone; large text
            // and narrow screens put it on a line of its own.
            if (maxWidth >= 346.dp * scale) {
                val column = RateColumn * scale
                Column {
                    Row(Modifier.heightIn(min = 34.dp), verticalAlignment = Alignment.CenterVertically) {
                        RateLabel(true, downLabel, Modifier.width(column))
                        RateLabel(false, upLabel, Modifier.weight(1f))
                        picker()
                    }
                    Row {
                        down(Modifier.width(column))
                        up(Modifier.weight(1f))
                    }
                }
            } else {
                Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
                    picker()
                    if (narrow) {
                        Column { RateLabel(true, downLabel); down(Modifier) }
                        Column { RateLabel(false, upLabel); up(Modifier) }
                    } else Row {
                        Column(Modifier.weight(1f)) { RateLabel(true, downLabel); down(Modifier) }
                        Column(Modifier.weight(1f)) { RateLabel(false, upLabel); up(Modifier) }
                    }
                }
            }
        }
        TrafficBars(slots, range, selected, { selected = it }, Modifier.padding(top = 14.dp))
    }
}

/** The download's figures and the space to the upload's. */
private val RateColumn = 130.dp

@Composable
private fun RateLabel(download: Boolean, label: String, modifier: Modifier = Modifier) {
    val color = if (download) Data.colors.downText else Data.colors.upText
    Row(modifier.clearAndSetSemantics {}, verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(4.dp)) {
        Icon(if (download) Icons.Rounded.ArrowDownward else Icons.Rounded.ArrowUpward, contentDescription = null, tint = color, modifier = Modifier.size(16.dp))
        Text(label, style = MaterialTheme.typography.labelLarge, color = color, maxLines = 1)
    }
}

/** Today's traffic and the open connections, a line each on one panel. */
@Composable
private fun Totals(model: HomeModel, now: Long, openConnections: () -> Unit) {
    var today by remember { mutableStateOf(false) }
    val stats = model.stats
    val (down, up) = model.today(now)
    val known = model.quarters.isNotEmpty()
    fun bytes(v: Long) = Format.bytes(v).replace(' ', '\u00a0')
    Panel {
        Spacer(Modifier.height(4.dp))
        TotalLine(Icons.Outlined.PieChart, tr(S.traffic_today), if (known) Format.bytes(down + up) else "—", if (known) listOf("↓\u00a0${bytes(down)}  ↑\u00a0${bytes(up)}") else emptyList()) { today = true }
        TotalLine(
            Icons.Outlined.Link, tr(S.active_connections), stats?.let(HomeData::active)?.toString() ?: "—",
            stats?.let { HomeData.activeCaption(it.outbounds, model.store.flowRoles(), HomeData.active(it)) }.orEmpty(), openConnections,
        )
    }
    if (today) TodaySheet(model, now) { today = false }
}

/** A total and what it is made of, [details] in full and then shorter: the first that fits beside it,
 * else on a line of its own. */
@Composable
private fun TotalLine(icon: ImageVector, title: String, value: String, details: List<String>, onClick: () -> Unit) {
    val colors = Data.colors
    Layout({
        Row(verticalAlignment = Alignment.CenterVertically) {
            // Where the titles of the panels under it begin.
            Icon(icon, contentDescription = null, Modifier.size(PanelIcon), tint = colors.homeCaption)
            Text(title, Modifier.padding(start = 9.dp, end = 9.dp), style = MaterialTheme.typography.bodyMedium, color = colors.t2)
            UnitText(value, MaterialTheme.typography.titleMedium.copy(fontWeight = FontWeight.Medium))
            Icon(Icons.AutoMirrored.Rounded.KeyboardArrowRight, null, Modifier.size(18.dp), tint = colors.t4)
        }
        details.forEach { Text(it, style = MaterialTheme.typography.bodySmall.tabular, color = colors.homeCaption) }
    }, Modifier.fillMaxWidth().clickable(onClick = onClick).padding(horizontal = HomeInset, vertical = 4.dp)) { parts, constraints ->
        val width = constraints.maxWidth
        val total = parts.first().measure(Constraints(maxWidth = width))
        val texts = parts.drop(1)
        val room = width - total.width - 8.dp.roundToPx()
        val start = (PanelIcon + 9.dp).roundToPx()
        val beside = texts.firstOrNull { it.maxIntrinsicWidth(Constraints.Infinity) <= room }?.measure(Constraints())
        val under = if (beside == null) (texts.firstOrNull { it.maxIntrinsicWidth(Constraints.Infinity) <= width - start } ?: texts.lastOrNull())?.measure(Constraints(maxWidth = width - start)) else null
        val line = maxOf(total.height, beside?.height ?: 0)
        val content = line + (under?.height ?: 0)
        val height = maxOf(content, 36.dp.roundToPx())
        layout(width, height) {
            val top = (height - content) / 2
            total.placeRelative(0, top + (line - total.height) / 2)
            beside?.placeRelative(width - beside.width, top + (line - beside.height) / 2)
            under?.placeRelative(start, top + line)
        }
    }
}

/** Where today's traffic went. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun TodaySheet(model: HomeModel, now: Long, close: () -> Unit) {
    val (down, up) = model.today(now)
    val split = model.todayDestinations(now)
    val sheet = rememberSheet()
    val scope = rememberCoroutineScope()
    Sheet(close, sheet) {
        Column(Modifier.fillMaxWidth().padding(start = 24.dp, end = 24.dp, bottom = 16.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
            Text(tr(S.traffic_today), Modifier.semantics { heading() }, style = MaterialTheme.typography.titleMedium)
            SheetValue(tr(S.download_label), Format.bytes(down))
            SheetValue(tr(S.upload_label), Format.bytes(up))
            if (split.total > 0) {
                Hairline()
                listOf(tr(S.proxy) to split.proxy, Phrase.direct to split.direct, tr(S.mesh) to split.mesh, tr(S.unclassified) to split.unknown).filter { it.second > 0 }.forEach { (name, bytes) ->
                    SheetValue(name, Format.bytes(bytes) + "   " + HomeData.percent(bytes, split.total))
                }
            }
            TextButton(onClick = { model.range = TrafficRange.Day; scope.launch { sheet.hide(); close() } }, Modifier.align(Alignment.End)) { Text(tr(S.view_traffic_for_the_day)) }
        }
    }
}

internal val RUNTIME get() = TextTable.word.getValue("state_store.runtime_state")

internal const val WEIGH_EVERY_MS = 5_000L

/** The kernel's memory and that of these pages, each in a process of its own (the macOS App's `RuntimeDetails`). */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun RuntimeSheet(link: VpnLink, startedAtMs: Long?, now: Long, close: () -> Unit) {
    var pages: Long? by remember { mutableStateOf(null) }
    WhileShown { again(WEIGH_EVERY_MS) { pages = withContext(Dispatchers.IO) { ownMemory() } } }
    Sheet(close) {
        Column(Modifier.fillMaxWidth().padding(start = 24.dp, end = 24.dp, bottom = 32.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
            Text(RUNTIME, Modifier.semantics { heading() }, style = MaterialTheme.typography.titleMedium)
            startedAtMs?.let { SheetValue(tr(S.uptime), HomeData.uptime(it, now)) }
            SheetValue(tr(S.resident_memory), link.memory?.let(Format::bytes) ?: "—")
            SheetValue(tr(S.app_memory), pages?.let(Format::bytes) ?: "—")
        }
    }
}

@Composable
internal fun SheetValue(title: String, value: String) = SheetLine(title) { Text(value, style = MaterialTheme.typography.bodyMedium.tabular) }

@Composable
internal fun SheetLine(title: String, value: @Composable () -> Unit) {
    Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween, verticalAlignment = Alignment.CenterVertically) {
        Text(title, style = MaterialTheme.typography.bodyMedium, color = Data.colors.t2)
        value()
    }
}

/** Where the home page sends the user. */
sealed interface HomeTarget {
    /** How a node or a site is doing. */
    data class Object(val point: LinkPoint) : HomeTarget

    /** The day of a network, of all of them when null, with what the kernel noticed. */
    data class Discoveries(val network: String? = null) : HomeTarget

    /** What the sites moved on a network, all of them. */
    data class Sites(val network: String?) : HomeTarget

    /** Which configuration there is, and others. */
    data object Configurations : HomeTarget

    /** The connections in the insight page. */
    data object Connections : HomeTarget

    /** Every node. */
    data object Nodes : HomeTarget
}
