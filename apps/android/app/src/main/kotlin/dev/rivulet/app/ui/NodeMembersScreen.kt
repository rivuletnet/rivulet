package dev.rivulet.app.ui

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.GridItemSpan
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.CheckCircle
import androidx.compose.material.icons.outlined.ContentCopy
import androidx.compose.material.icons.outlined.ContentCut
import androidx.compose.material.icons.outlined.Delete
import androidx.compose.material.icons.outlined.Edit
import androidx.compose.material.icons.outlined.FilterAlt
import androidx.compose.material.icons.outlined.Info
import androidx.compose.material.icons.outlined.KeyboardArrowDown
import androidx.compose.material.icons.outlined.LibraryAdd
import androidx.compose.material.icons.outlined.Refresh
import androidx.compose.material.icons.outlined.RemoveCircleOutline
import androidx.compose.material.icons.outlined.Schedule
import androidx.compose.material.icons.outlined.Search
import androidx.compose.material.icons.outlined.Settings
import androidx.compose.material.icons.outlined.Speed
import androidx.compose.material.icons.rounded.Check
import androidx.compose.material.icons.rounded.CheckCircle
import androidx.compose.material.icons.rounded.MoreHoriz
import androidx.compose.material.icons.rounded.Warning
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.platform.LocalClipboardManager
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.navigation.NavHostController
import dev.rivulet.app.logic.Catalog
import dev.rivulet.app.logic.Cleaning
import dev.rivulet.app.logic.Conclusions
import dev.rivulet.app.logic.Labels
import dev.rivulet.app.logic.NodeInventory
import dev.rivulet.app.logic.NodeMarks
import dev.rivulet.app.logic.Notices
import dev.rivulet.app.logic.Phrase
import dev.rivulet.app.logic.SelectionWhy
import dev.rivulet.app.logic.failed
import dev.rivulet.app.logic.failure
import dev.rivulet.app.logic.label
import dev.rivulet.app.model.AppSettings
import dev.rivulet.app.model.KernelStore
import dev.rivulet.app.model.NodesModel
import dev.rivulet.app.model.SourcesModel
import dev.rivulet.app.model.insecure
import dev.rivulet.app.model.inventory
import dev.rivulet.app.model.provider
import dev.rivulet.app.model.providerNodes
import dev.rivulet.app.model.typeLabel
import dev.rivulet.control.ConnectionPolicy
import dev.rivulet.control.GroupKind
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

/**
 * What a group, a subscription or 全部节点 holds, as tiles (the Mac's `MemberCard`): in a group,
 * or a subscription that chooses, a tap switches to the member; among all the nodes, the group
 * most of the traffic goes through. A group that picks its own says how, and a node with nothing
 * to switch shows its menu, which a long press opens as well: editing is there.
 */
@Composable
fun NodeMembersScreen(
    store: KernelStore,
    /** For deleting a member, read when asked. */
    nodes: NodesModel,
    scope: NodeScope,
    mark: String?,
    nav: NavHostController,
    openTarget: (Notices.Target) -> Unit = {},
    open: (NodeTarget) -> Unit,
) {
    var search by rememberSaveable { mutableStateOf("") }
    var orderName by rememberSaveable { mutableStateOf(NodeMarks.Order.Config.name) }
    val order = NodeMarks.Order.valueOf(orderName)
    val (title, members, group) = when (scope) {
        is NodeScope.Group -> Triple(scope.tag, store.members(scope.tag), scope.tag)
        is NodeScope.Source -> Triple(scope.tag, store.nodesOf(scope.tag), scope.tag.takeIf { store.selected(it) != null })
        NodeScope.Provider -> Triple(store.provider?.name.orEmpty(), store.providerNodes, null)
        NodeScope.All -> Triple(tr(S.all_nodes), store.inventory.all, null)
    }
    var originName by rememberSaveable { mutableStateOf(NodeInventory.Origin.Any.name) }
    val byOrigin = scope == NodeScope.All && store.summary.subscriptions.isNotEmpty()
    val origin = if (byOrigin) NodeInventory.Origin.valueOf(originName) else NodeInventory.Origin.Any
    val shown = store.arrange(if (origin == NodeInventory.Origin.Any) members else store.inventory.of(origin), search, order)
    val filtered = search.isNotBlank() || origin != NodeInventory.Origin.Any
    val context = LocalContext.current
    val settings = remember { AppSettings(context) }
    val snackbar = LocalSnackbar.current
    val saying = rememberCoroutineScope()
    fun use(group: String, tag: String) {
        if (store.isManual(group)) return store.select(group, tag)
        val kind = store.groupStatus(group)?.kind ?: GroupKind.Urltest
        saying.launch {
            snackbar.currentSnackbarData?.dismiss()
            snackbar.showSnackbar(Phrase.message("group_picks_${kind.raw}", "group" to group))
        }
    }
    var deleting by remember { mutableStateOf<String?>(null) }
    // The member the page was opened for, tinted for a moment.
    var marked by remember { mutableStateOf(mark) }
    LaunchedEffect(mark) {
        if (mark != null) {
            delay(2500)
            marked = null
        }
    }
    SubScaffold(
        title, nav, wash = Wash.Page, about = store,
        actions = {
            // An empty request tests everything: under a filter, exactly what is shown.
            if (store.runs) IconButton(onClick = { store.test(if (group != null && !filtered) listOf(group) else shown) }, enabled = store.status.isOpen && shown.isNotEmpty()) {
                Icon(Icons.Outlined.Speed, contentDescription = Phrase.test)
            }
            var more by remember { mutableStateOf(false) }
            Box {
                IconButton(onClick = { more = true }) { Icon(Icons.Rounded.MoreHoriz, contentDescription = tr(S.more)) }
                Menu(expanded = more, onDismissRequest = { more = false }) {
                    NodeMarks.Order.entries.filter { store.runs || it != NodeMarks.Order.Latency }.forEach { o ->
                        DropdownMenuItem(
                            text = { Text(o.label) },
                            leadingIcon = { Box(Modifier.size(24.dp)) { if (o == order) Icon(Icons.Rounded.Check, contentDescription = null) } },
                            onClick = { more = false; orderName = o.name },
                        )
                    }
                    Hairline()
                    DropdownMenuItem(
                        text = { Text(tr(S.show_protocol)) },
                        leadingIcon = { Box(Modifier.size(24.dp)) { if (settings.nodeProtocols) Icon(Icons.Rounded.Check, contentDescription = null) } },
                        onClick = { more = false; settings.nodeProtocols = !settings.nodeProtocols },
                    )
                    when (scope) {
                        is NodeScope.Source -> {
                            Hairline()
                            MenuItem(tr(S.subscription_details), Icons.Outlined.Info) { more = false; open(NodeTarget.Source(scope.tag, SourcesModel.Tab.Nodes)) }
                            if (store.editable(scope.tag)) MenuItem(tr(S.filters), Icons.Outlined.FilterAlt) { more = false; open(NodeTarget.Source(scope.tag, SourcesModel.Tab.Cleaning)) }
                        }
                        is NodeScope.Group -> if (!store.followed) {
                            Hairline()
                            MenuItem(tr(S.edit_group), Icons.Outlined.Edit) { more = false; open(NodeTarget.Existing(scope.tag)) }
                        }
                        NodeScope.Provider, NodeScope.All -> Unit
                    }
                }
            }
        },
    ) { padding ->
        Column(Modifier.fillMaxSize().padding(top = padding.calculateTopPadding())) {
            FindField(search, Modifier.padding(horizontal = FormMargin, vertical = 6.dp), tr(S.search_nodes)) { search = it }
            Box(Modifier.weight(1f)) {
                LazyVerticalGrid(
                    columns = GridCells.Adaptive(160.dp * LocalDensity.current.fontScale.coerceAtLeast(1f)),
                    contentPadding = PaddingValues(start = 16.dp, end = 16.dp, top = 6.dp, bottom = padding.calculateBottomPadding() + 16.dp),
                    horizontalArrangement = Arrangement.spacedBy(8.dp), verticalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    item(span = { GridItemSpan(maxLineSpan) }, key = "subtitle") {
                        Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                            store.source(scope)?.let { s -> SourceSummary(store, s) { open(NodeTarget.Source(s.name, SourcesModel.Tab.Settings)) } }
                            Row(verticalAlignment = Alignment.CenterVertically) {
                                if (byOrigin) ChoiceMenu(NodeInventory.Origin.entries, origin, { it.label }) { originName = it.name }
                                Text(
                                    subtitle(store, scope, if (filtered) "${shown.size} / ${members.size}" else "${members.size}"), Modifier.padding(horizontal = 6.dp),
                                    style = MaterialTheme.typography.bodySmall.tabular, color = Data.colors.t3, maxLines = 2,
                                )
                            }
                            if (scope is NodeScope.Group) {
                                ConclusionDetails(Conclusions.aboutGroup(store.conclusions, scope.tag), store, openTarget, here = Notices.Target.Group(scope.tag))
                            }
                            // A manual group's member chosen before that is gone, and why the kernel chose another.
                            group?.let { g -> SelectionWhy.of(g, store.facts) }?.let { why ->
                                why.lost?.let { lost ->
                                    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                                        Icon(Icons.Rounded.Warning, contentDescription = null, tint = Data.colors.temporary, modifier = Modifier.size(14.dp))
                                        Text(tr(S.no_longer_present, store.memberName(lost), why.text), style = MaterialTheme.typography.bodySmall, color = Data.colors.temporary, maxLines = 1, overflow = TextOverflow.Ellipsis)
                                    }
                                }
                            }
                        }
                    }
                    items(shown, key = { it }) { tag ->
                        Pressable(menu = { close -> MemberMenu(store, tag, group, close, open) { deleting = it } }) { press ->
                            // The group a tap is for: only the configuration that starts has something chosen.
                            val target = if (store.picks) group ?: store.choice(tag) else null
                            MemberTile(
                                store, tag, target, chosen = store.chosen(tag, group), udp = group?.let { store.udpMember(it) } == tag,
                                marked = tag == marked, details = settings.nodeProtocols, everyNode = scope == NodeScope.All, press = press, use = { if (target != null) use(target, tag) else press() },
                            )
                        }
                    }
                }
                when {
                    members.isEmpty() && store.waits -> Unit
                    members.isEmpty() -> Unavailable(tr(S.no_members), ObjectIcons.Node)
                    shown.isEmpty() -> Unavailable(tr(S.no_matching_nodes), Icons.Outlined.Search) {
                        TextButton(onClick = { search = ""; originName = NodeInventory.Origin.Any.name }) { Text(tr(S.clear_filters)) }
                    }
                }
            }
        }
    }
    deleting?.let { tag ->
        LaunchedEffect(tag) { nodes.load() }
        if (nodes.loaded) DeleteDialog(nodes, tag) { deleting = null }
    }
}

/** `选择组 · 5 个`, with an automatic group's state; [count] is `shown / all` under a filter. */
private fun subtitle(store: KernelStore, scope: NodeScope, count: String): String = when (scope) {
    is NodeScope.Group -> listOfNotNull(
        tr(S.name_and_count, store.typeLabel(scope.tag) ?: store.groupStatus(scope.tag)?.kind?.raw?.let(store.catalog::label) ?: Phrase.kind("group"), count),
        if (store.runs) store.autoState(scope.tag, System.currentTimeMillis()) else null,
    ).joinToString(" · ")
    is NodeScope.Source, NodeScope.Provider, NodeScope.All -> tr(S.item_count, count)
}

/** A source above its nodes: what is left of it, until when, and how its last update went. */
@Composable
private fun SourceSummary(store: KernelStore, source: NodeSource, edit: () -> Unit) {
    val colors = Data.colors
    val s = source.status
    val quota = Cleaning.allowance(s?.userinfo)
    val caption = source.caption
    val small = MaterialTheme.typography.bodySmall.tabular
    // With large type the buttons go under it.
    FlowRow(
        Modifier.fillMaxWidth().padding(start = 4.dp, bottom = 6.dp),
        horizontalArrangement = Arrangement.SpaceBetween, itemVerticalAlignment = Alignment.CenterVertically,
    ) {
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
            SourceMark(quota?.second, source.local)
            Column(Modifier.weight(1f, fill = false), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                quota?.let { (left, _) -> Text(tr(S.left, left), style = MaterialTheme.typography.titleSmall.tabular, color = colors.t1, maxLines = 1) }
                Cleaning.expiry(s?.userinfo)?.let { Text(tr(S.expires, it), style = small, color = colors.t3, maxLines = 1) }
                if (caption != null) Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                    if (s.failed) Icon(Icons.Rounded.Warning, contentDescription = null, tint = colors.reject, modifier = Modifier.size(14.dp))
                    Text(if (s != null && s.failed) s.failure else caption, style = small, color = if (s.failed) colors.reject else colors.t3)
                }
            }
        }
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
            if (!source.local) {
                if (source.updating) CircularProgressIndicator(Modifier.padding(12.dp).size(18.dp), strokeWidth = 2.dp)
                else TextButton(onClick = source.update, enabled = store.shows) { Text(tr(S.update)) }
            }
            if (source.editable) TextButton(onClick = edit) { Text(tr(S.edit_subscription)) }
        }
    }
}

/** What is left as a ring; a plain disc for a subscription without a quota. */
@Composable
private fun SourceMark(left: Double?, local: Boolean) {
    val colors = Data.colors
    Box(
        Modifier.size(44.dp).drawBehind {
            drawCircle(colors.card)
            if (left != null) {
                val w = 3.dp.toPx()
                val box = Size(size.width - w, size.height - w)
                val at = Offset(w / 2, w / 2)
                drawArc(colors.line, 0f, 360f, false, at, box, style = Stroke(w))
                drawArc(if (left < 0.1) colors.reject else colors.accent, -90f, (360 * left).toFloat(), false, at, box, style = Stroke(w, cap = StrokeCap.Round))
            }
        },
        contentAlignment = Alignment.Center,
    ) { Icon(if (local) ObjectIcons.Profile else ObjectIcons.Subscription, contentDescription = null, tint = colors.accentText, modifier = Modifier.size(20.dp)) }
}

/**
 * One member as a tile: the name on the first line, what it is and its latency on the second, or
 * all on one line without [details]. A tap [use]s it; a tap on the latency tests just this one.
 * The one in use is tinted and checked.
 */
@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun MemberTile(
    store: KernelStore,
    tag: String,
    group: String?,
    chosen: Boolean,
    udp: Boolean,
    marked: Boolean,
    details: Boolean,
    /** Among all the nodes: say which subscription it is from. */
    everyNode: Boolean,
    press: () -> Unit,
    use: () -> Unit,
) {
    val colors = Data.colors
    val role = store.summary.roles[tag] ?: Catalog.Role.Node
    val sources = store.summary.subscriptions
    val source = store.sourceOf(tag)
    val inUse = chosen || udp
    val shape = ControlShape
    val tint by animateColorAsState(
        if (marked) colors.accent.copy(alpha = 0.3f) else if (inUse) colors.accent.copy(alpha = if (colors.dark) 0.24f else 0.14f) else Color.Transparent,
        tween(if (marked) 0 else 400), label = "tile",
    )
    val name: @Composable (Modifier) -> Unit = { modifier ->
        Text(
            shortName(tag, sources), modifier = modifier, maxLines = 1, overflow = TextOverflow.MiddleEllipsis,
            style = MaterialTheme.typography.bodyMedium.copy(fontWeight = if (inUse) FontWeight.SemiBold else FontWeight.Medium), color = colors.t1,
        )
        // Where TCP and UDP take different nodes, each says what it carries.
        val carries = if (udp) "UDP" else if (chosen && group?.let(store::udpMember) != null) "TCP" else null
        carries?.let { Text(it, style = MaterialTheme.typography.labelSmall, color = colors.accentText) }
    }
    val latency: @Composable () -> Unit = {
        if (store.runs && role != Catalog.Role.Block) Box(
            Modifier.clip(RoundedCornerShape(4.dp)).semantics { contentDescription = tr(S.test_latency, tag) }
                .clickable(enabled = store.status.isOpen && tag !in store.testing) { store.test(listOf(tag)) },
            contentAlignment = Alignment.CenterEnd,
        ) {
            if (tag in store.testing) CircularProgressIndicator(Modifier.size(12.dp), strokeWidth = 1.5.dp)
            else LatencyFigure(store.latency(tag))
        }
    }
    Column(
        Modifier.fillMaxWidth().clip(shape).background(colors.card).background(tint)
            .then(if (inUse) Modifier.border(1.dp, colors.accentText.copy(alpha = 0.55f), shape) else Modifier)
            .semantics { if (group != null) selected = inUse }
            .combinedClickable(onLongClick = press, onLongClickLabel = tr(S.more), onClick = use)
            .padding(horizontal = 12.dp, vertical = 10.dp),
        verticalArrangement = Arrangement.spacedBy(5.dp),
    ) {
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(5.dp)) {
            name(Modifier.weight(1f))
            if (!details) latency()
            if (inUse) Icon(Icons.Rounded.CheckCircle, contentDescription = null, Modifier.size(17.dp), tint = colors.accentText)
        }
        // Of one that does not run there may be nothing to say.
        val about = if (details) listOfNotNull(kind(store, tag, role), source.takeIf { everyNode }).joinToString(" · ") else ""
        if (details && (store.runs || about.isNotEmpty())) Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
            Text(
                about, Modifier.weight(1f),
                style = MaterialTheme.typography.bodySmall, color = colors.t3, maxLines = 1, overflow = TextOverflow.Ellipsis,
            )
            latency()
        }
        // Under it: beside the protocol and the latency there is no room for the words.
        if (details && store.insecure(tag)) Text(Phrase.word("insecure"), style = MaterialTheme.typography.bodySmall, color = colors.t3, maxLines = 1, overflow = TextOverflow.Ellipsis)
    }
}

/** `Naive`, `HTTPS`, `选择组 · company-naive`, `直连`; null when the configuration does not run and says nothing of it. */
private fun kind(store: KernelStore, tag: String, role: Catalog.Role): String? {
    val label = store.typeLabel(tag) ?: store.groupStatus(tag)?.kind?.raw?.let(store.catalog::label) ?: if (store.runs) tr(S.unknown_protocol) else return null
    if (role == Catalog.Role.Group) store.selected(tag)?.let { return "$label · " + shortName(Labels.outbound(it), store.summary.subscriptions) }
    return label
}

/** A source's node without the source's prefix: inside the source it says nothing. */
fun shortName(tag: String, sources: List<String>): String {
    for (s in sources) if (tag.startsWith("$s/")) return tag.removePrefix("$s/")
    return tag
}

/** What a long press on a member offers (the iPhone's context menu). */
@Composable
private fun MemberMenu(store: KernelStore, tag: String, group: String?, close: () -> Unit, open: (NodeTarget) -> Unit, delete: (String) -> Unit) {
    val sources = store.summary.subscriptions
    val role = store.summary.roles[tag]
    val clipboard = LocalClipboardManager.current
    val source = store.sourceOf(tag)
    val editable = store.editable(source ?: tag)
    when {
        tag in sources -> {
            MenuItem(tr(S.update), Icons.Outlined.Refresh) { close(); store.updateSource(tag) }
            if (editable) MenuItem(tr(S.filters), Icons.Outlined.FilterAlt) { close(); open(NodeTarget.Source(tag, SourcesModel.Tab.Cleaning)) }
        }
        // The other device's, in a followed configuration.
        !editable -> Unit
        source != null -> {
            MenuItem(tr(S.rename_more), Icons.Outlined.Edit) { close(); open(NodeTarget.Clean(tag, rename = true)) }
            MenuItem(tr(S.exclude_from_subscription), Icons.Outlined.RemoveCircleOutline) { close(); open(NodeTarget.Clean(tag, rename = false)) }
        }
        else -> {
            MenuItem(tr(S.edit_action), Icons.Outlined.Edit) { close(); open(NodeTarget.Existing(tag)) }
            if (role == Catalog.Role.Node) MenuItem(tr(S.use_as_template), Icons.Outlined.LibraryAdd) { close(); open(NodeTarget.Like(tag)) }
        }
    }
    // Switching with a say in what happens to the connections there are.
    if (store.runs && group != null && store.isManual(group) && store.selected(group) != tag) {
        Hairline()
        MenuItem(tr(S.switch_and_keep_connections), Icons.Outlined.CheckCircle) { close(); store.select(group, tag, ConnectionPolicy.Preserve) }
        MenuItem(tr(S.switch_and_let_connections_finish), Icons.Outlined.Schedule) { close(); store.select(group, tag, ConnectionPolicy.Drain) }
        MenuItem(tr(S.switch_and_disconnect_now), Icons.Outlined.ContentCut) { close(); store.select(group, tag, ConnectionPolicy.Disconnect) }
        Hairline()
    } else if (store.picks && (group == null || !store.runs)) store.ownGroups.filter { tag in store.members(it) && store.selected(it) != tag && store.isManual(it) }.forEach { g ->
        MenuItem(tr(S.use_this_node_in, g), Icons.Outlined.CheckCircle) { close(); store.select(g, tag) }
    }
    if (store.runs && role != Catalog.Role.Group && role != Catalog.Role.Block) {
        MenuItem(Phrase.test, Icons.Outlined.Speed) { close(); store.test(listOf(tag)) }
    }
    MenuItem(tr(S.copy_name), Icons.Outlined.ContentCopy) { close(); clipboard.setText(AnnotatedString(tag)) }
    if (tag !in sources && source == null && editable) {
        MenuItem(tr(S.delete_more), Icons.Outlined.Delete, danger = true) { close(); delete(tag) }
    }
}

/** The chosen one of a few, opening the rest. */
@Composable
private fun <T> ChoiceMenu(options: List<T>, selected: T, title: (T) -> String, select: (T) -> Unit) {
    var open by remember { mutableStateOf(false) }
    Box {
        Row(
            Modifier.clip(RoundedCornerShape(8.dp)).clickable(role = Role.Button) { open = true }.heightIn(min = 44.dp).padding(start = 6.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(title(selected), style = MaterialTheme.typography.bodySmall, color = Data.colors.t2, maxLines = 1)
            Icon(Icons.Outlined.KeyboardArrowDown, contentDescription = null, tint = Data.colors.t4, modifier = Modifier.size(16.dp))
        }
        Menu(expanded = open, onDismissRequest = { open = false }) { MenuChoices(options, selected, title) { open = false; select(it) } }
    }
}
