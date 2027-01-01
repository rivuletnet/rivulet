package dev.rivulet.app.ui

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.Delete
import androidx.compose.material.icons.outlined.Edit
import androidx.compose.material.icons.outlined.FilterAlt
import androidx.compose.material.icons.outlined.Refresh
import androidx.compose.material.icons.outlined.Speed
import androidx.compose.material.icons.rounded.Add
import androidx.compose.material.icons.rounded.Warning
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.DpOffset
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import dev.rivulet.app.logic.cachedDownload
import dev.rivulet.app.logic.Catalog
import dev.rivulet.app.logic.Cleaning
import dev.rivulet.app.logic.Format
import dev.rivulet.app.logic.Labels
import dev.rivulet.app.logic.Phrase
import dev.rivulet.app.logic.currentMs
import dev.rivulet.app.logic.failed
import dev.rivulet.app.logic.usingCache
import dev.rivulet.app.model.KernelStore
import dev.rivulet.app.model.SourcesModel
import dev.rivulet.app.model.inventory
import dev.rivulet.app.model.provider
import dev.rivulet.app.model.typeLabel
import dev.rivulet.control.RuleSetType
import dev.rivulet.control.SubscriptionStatus

/** What a page of members shows: a group's, a node source's, the nodes of the [Provider] the
 * configuration follows as a whole, or every node. */
sealed interface NodeScope {
    data class Group(val tag: String) : NodeScope

    data class Source(val tag: String) : NodeScope

    data object Provider : NodeScope

    data object All : NodeScope
}

internal val ADD_SOURCE: String get() = tr(S.add_subscription)

/** Where the nodes pages send the user. */
sealed interface NodeTarget {
    /** A node or group to edit. */
    data class Existing(val tag: String) : NodeTarget

    /** A new node, of [type] (the schema's first by default). */
    data class NewNode(val type: String? = null) : NodeTarget

    /** A new node with the settings of [template]. */
    data class Like(val template: String) : NodeTarget

    data class NewGroup(val type: String? = null) : NodeTarget

    /** A node source, on one of its tabs. */
    data class Source(val tag: String, val tab: SourcesModel.Tab = SourcesModel.Tab.Nodes) : NodeTarget

    /** A source's node, cleaned by a new step in its source: renamed, or dropped. */
    data class Clean(val tag: String, val rename: Boolean) : NodeTarget

    /** A page of members; [mark] is tinted for a moment. */
    data class Members(val scope: NodeScope, val mark: String? = null) : NodeTarget
}

/**
 * The nodes page, the Mac's left column: every node, the groups with the node each has chosen,
 * and the subscriptions with what is left of them; each opens its members as tiles. A long press
 * on a group or subscription offers what its page does.
 */
@Composable
fun NodesScreen(
    store: KernelStore,
    sourcesModel: SourcesModel,
    contentPadding: PaddingValues,
    /** A node or group to show (the home page's ranking, a log line, a notification): its
     * group's members open with it marked. */
    focus: String? = null,
    focused: () -> Unit = {},
    /** Opens the import that adds nodes to the configuration shown. */
    addNodes: () -> Unit,
    open: (NodeTarget) -> Unit,
) {
    val sources = listOfNotNull(NodeScope.Provider.takeIf { store.managed != null }) + store.summary.subscriptions.map(NodeScope::Source)
    // A node source's own group is the source's entry.
    val groups = store.ownGroups
    val total = store.inventory.all.size
    // Not a node without its group, nor the first groups without their nodes.
    val waits = store.waits || store.status.isOpen && store.runs && store.runtime == null
    LaunchedEffect(focus, waits) {
        val tag = focus?.takeUnless { waits } ?: return@LaunchedEffect
        focused()
        open(
            when {
                tag in groups -> NodeTarget.Members(NodeScope.Group(tag))
                else -> groups.firstOrNull { tag in store.members(it) }?.let { NodeTarget.Members(NodeScope.Group(it), mark = tag) }
                    ?: NodeTarget.Members(NodeScope.All, mark = tag)
            },
        )
    }
    if (!store.shows) {
        NotRunning(Page.Nodes.icon, Modifier.padding(contentPadding))
        return
    }
    if (waits) return Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) { CircularProgressIndicator(Modifier.size(20.dp), strokeWidth = 2.dp) }
    val editable = !store.catalog.isEmpty
    var deleting by remember { mutableStateOf<String?>(null) }
    deleting?.let { tag ->
        // What goes with it is in the file as it is now.
        val read by produceState(false, tag) { sourcesModel.load(); value = true }
        if (read) DeleteSourceDialog(sourcesModel, tag, { deleting = null }) { sourcesModel.deleteListed(tag) }
    }
    LazyColumn(Modifier.fillMaxSize(), contentPadding = formPadding(contentPadding)) {
        item(key = "all") {
            FormSection { FormValueRow(tr(S.all_nodes), "$total", onClick = { open(NodeTarget.Members(NodeScope.All)) }) }
        }
        formGap("groups-gap")
        item(key = "groups") {
            NodeSection(tr(S.groups), tr(S.new_group), groups.isEmpty(), editable && !store.followed, { open(NodeTarget.NewGroup()) }) {
                groups.forEachIndexed { i, g ->
                    if (i > 0) FormDivider()
                    Pressable(
                        menu = { close ->
                            if (!store.followed) MenuItem(tr(S.edit_group), Icons.Outlined.Edit) { close(); open(NodeTarget.Existing(g)) }
                            if (store.runs) MenuItem(Phrase.test, Icons.Outlined.Speed) { close(); store.test(listOf(g)) }
                        },
                    ) { press -> GroupRow(store, g, onClick = { open(NodeTarget.Members(NodeScope.Group(g))) }, onLongClick = press) }
                }
            }
        }
        formGap("sources-gap")
        item(key = "sources") {
            NodeSection(tr(S.subscription_sources), ADD_SOURCE, sources.isEmpty(), editable, addNodes) {
                sources.forEachIndexed { i, scope ->
                    val s = store.source(scope) ?: return@forEachIndexed
                    if (i > 0) FormDivider()
                    Pressable(
                        menu = { close ->
                            if (!s.local) MenuItem(tr(S.update), Icons.Outlined.Refresh) { close(); s.update() }
                            if (s.editable) MenuItem(tr(S.filters), Icons.Outlined.FilterAlt) { close(); open(NodeTarget.Source(s.name, SourcesModel.Tab.Cleaning)) }
                            if (s.editable) MenuItem(tr(S.edit_subscription_more), ObjectIcons.Settings) { close(); open(NodeTarget.Source(s.name, SourcesModel.Tab.Settings)) }
                            if (s.editable) MenuItem(tr(S.delete_this_source), Icons.Outlined.Delete, danger = true) { close(); deleting = s.name }
                        },
                    ) { press -> SourceRow(s, onClick = { open(NodeTarget.Members(scope)) }, onLongClick = press) }
                }
            }
        }
    }
}

/** A section with a way to add to it ([enabled]): beside its name, or in place of its rows while
 * there are none. */
@Composable
private fun NodeSection(title: String, action: String, empty: Boolean, enabled: Boolean, add: () -> Unit, rows: @Composable ColumnScope.() -> Unit) {
    val colors = Data.colors
    FormSection(
        header = title,
        headerTrailing = if (empty || !enabled) null else ({
            IconButton(onClick = add, Modifier.size(36.dp)) { Icon(Icons.Rounded.Add, contentDescription = action, tint = colors.t2, modifier = Modifier.size(22.dp)) }
        }),
    ) {
        if (empty && enabled) FormRow(onClick = add) { Text(action, style = MaterialTheme.typography.bodyLarge, color = colors.accentText) }
        else rows()
    }
}

/** A subscription read from a file here: there is nothing to fetch. */
fun KernelStore.localSource(tag: String): Boolean = subscription(tag)?.type == RuleSetType.Local

/** The top bar's menu for adding a source or a node. */
@Composable
fun RowScope.NodesActions(store: KernelStore, addNodes: () -> Unit, open: (NodeTarget) -> Unit) {
    var adding by remember { mutableStateOf(false) }
    Box {
        IconButton(onClick = { adding = true }, enabled = store.shows && !store.catalog.isEmpty) { Icon(Icons.Rounded.Add, contentDescription = tr(S.add_action)) }
        Menu(expanded = adding, onDismissRequest = { adding = false }) {
            DropdownMenuItem(text = { Text(ADD_SOURCE) }, onClick = { adding = false; addNodes() })
            Hairline()
            store.catalog.ofRole(Catalog.Role.Node).forEach { t ->
                DropdownMenuItem(text = { Text(t.title) }, onClick = { adding = false; open(NodeTarget.NewNode(t.type)) })
            }
        }
    }
}

/** A group in the list: its name, how many members it has, and the node it has chosen with that
 * node's latency. */
@Composable
private fun GroupRow(store: KernelStore, group: String, onClick: () -> Unit, onLongClick: () -> Unit) {
    val chosen = store.selected(group)
    val sources = store.summary.subscriptions
    fun name(tag: String) = shortName(Labels.outbound(store.memberName(tag)), sources)
    Entry(group, store.members(group).size, onClick, onLongClick) {
        Text(
            (chosen?.let(::name) ?: if (store.runs) "—" else store.typeLabel(group).orEmpty()) + store.udpMember(group)?.let { " · UDP " + name(it) }.orEmpty(),
            style = MaterialTheme.typography.bodyMedium, color = Data.colors.t3, maxLines = 1,
            overflow = TextOverflow.MiddleEllipsis, modifier = Modifier.weight(1f),
        )
        if (store.runs && chosen != null && store.summary.roles[chosen] != Catalog.Role.Block) {
            if (chosen in store.testing) CircularProgressIndicator(Modifier.size(12.dp), strokeWidth = 1.5.dp) else LatencyFigure(store.latency(chosen))
        }
    }
}

/** Where nodes come from: a subscription of the configuration, or the provider it follows as a
 * whole, which has nothing to change by itself. */
class NodeSource(
    val name: String,
    val status: SubscriptionStatus?,
    val count: Int,
    val updating: Boolean,
    /** Read from a file here: there is nothing to fetch. */
    val local: Boolean = false,
    val editable: Boolean = false,
    val update: () -> Unit,
) {
    /** `正在更新`, `更新失败`, `3 小时前更新` or `本地文件`. */
    val caption: String?
        get() = when {
            updating -> tr(S.updating)
            status?.usingCache == true -> status.cachedDownload(System.currentTimeMillis())
            status.failed -> tr(S.update_failed)
            status?.currentMs != null -> tr(S.updated_relative, Format.ago(status.currentMs!!, System.currentTimeMillis()))
            local -> tr(S.local_file)
            else -> null
        }
}

/** Null for what is no source, and for a provider that is not followed any more. */
fun KernelStore.source(scope: NodeScope): NodeSource? = when (scope) {
    is NodeScope.Source -> {
        val s = subscription(scope.tag)
        NodeSource(scope.tag, s, s?.nodes?.toInt() ?: nodesOf(scope.tag).size, scope.tag in sourceUpdating, localSource(scope.tag), editable(scope.tag)) { updateSource(scope.tag) }
    }
    NodeScope.Provider -> provider?.let { NodeSource(it.name, it, it.nodes.toInt(), managedBusy, update = ::updateManaged) }
    is NodeScope.Group, NodeScope.All -> null
}

/** A source in the list: its name and node count, and what is left of its quota or when it
 * changed. */
@Composable
private fun SourceRow(s: NodeSource, onClick: () -> Unit, onLongClick: () -> Unit) {
    val failed = s.status.failed && !s.updating
    Entry(s.name, s.count, onClick, onLongClick, warn = failed) {
        val left = Cleaning.allowance(s.status?.userinfo)?.first
        val caption = if (failed || s.status?.usingCache == true || left == null || s.updating) s.caption else tr(S.left, left)
        if (caption != null) Text(caption, style = MaterialTheme.typography.bodyMedium.tabular, color = if (failed) Data.colors.reject else Data.colors.t3, maxLines = 2)
    }
}

/** A name with its count, and a line under them. */
@Composable
private fun Entry(title: String, count: Int, onClick: () -> Unit, onLongClick: () -> Unit, warn: Boolean = false, detail: @Composable RowScope.() -> Unit) {
    val colors = Data.colors
    FormRow(onClick = onClick, onLongClick = onLongClick, vertical = 12.dp) {
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(3.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                Text(title, Modifier.weight(1000f, fill = false), style = MaterialTheme.typography.bodyLarge.copy(fontWeight = FontWeight.Medium), color = colors.t1, maxLines = 1, overflow = TextOverflow.MiddleEllipsis)
                if (warn) Icon(Icons.Rounded.Warning, contentDescription = null, tint = colors.reject, modifier = Modifier.size(15.dp))
                Text("$count", style = MaterialTheme.typography.bodyMedium.tabular, color = colors.t3)
            }
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp), content = detail)
        }
        Chevron()
    }
}

/** Used quota as a thin bar, the warning colour once it is nearly gone. */
@Composable
fun QuotaBar(used: Double, modifier: Modifier = Modifier) {
    Box(modifier.height(5.dp).clip(CircleShape).background(Data.colors.fill)) {
        Box(
            Modifier.fillMaxWidth(used.toFloat().coerceIn(0.03f, 1f)).height(5.dp).clip(CircleShape)
                .background(if (used > 0.9) Data.colors.reject else Data.colors.accent),
        )
    }
}

/** Nothing to list, in a word and a symbol (`ContentUnavailableView`). */
@Composable
fun Unavailable(title: String, icon: ImageVector, modifier: Modifier = Modifier, action: @Composable () -> Unit = {}) {
    Box(modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
        Column(horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(12.dp)) {
            Icon(icon, contentDescription = null, tint = Data.colors.t3, modifier = Modifier.size(44.dp))
            Text(title, style = MaterialTheme.typography.titleLarge.copy(fontSize = 22.sp, fontWeight = FontWeight.Bold), color = Data.colors.t1)
            action()
        }
    }
}

/** Why no kernel runs, and the button that leads on. */
class Offline(val title: String, val action: String, val go: () -> Unit)

/** Null while a kernel runs or is on its way. */
internal val LocalOffline = staticCompositionLocalOf<Offline?> { null }

/** In place of a page that only the running kernel can fill. */
@Composable
fun NotRunning(icon: ImageVector, modifier: Modifier = Modifier) {
    val offline = LocalOffline.current ?: return Box(modifier.fillMaxSize(), contentAlignment = Alignment.Center) { CircularProgressIndicator(Modifier.size(20.dp), strokeWidth = 2.dp) }
    Unavailable(offline.title, icon, modifier) { PrimaryButton(offline.action, Modifier.padding(top = 12.dp), onClick = offline.go) }
}

/** A row with a menu on a long press (`contextMenu`). */
@Composable
fun Pressable(menu: @Composable (close: () -> Unit) -> Unit, content: @Composable (press: () -> Unit) -> Unit) {
    var open by remember { mutableStateOf(false) }
    Box {
        content { open = true }
        Menu(expanded = open, onDismissRequest = { open = false }) { menu { open = false } }
    }
}

/** Keeps the menu of a row as wide as the screen off the screen's edge. */
internal val RowMenuOffset = DpOffset(16.dp, 0.dp)

@Composable
fun MenuItem(title: String, icon: ImageVector? = null, enabled: Boolean = true, danger: Boolean = false, note: String? = null, onClick: () -> Unit) {
    DropdownMenuItem(
        text = {
            Column {
                Text(title, color = if (danger && enabled) Data.colors.danger else Color.Unspecified)
                note?.let { Text(it, style = MaterialTheme.typography.bodySmall) }
            }
        },
        leadingIcon = icon?.let { { Icon(it, contentDescription = null, tint = if (!enabled) Data.colors.t4 else if (danger) Data.colors.danger else MaterialTheme.colorScheme.onSurfaceVariant) } },
        enabled = enabled, onClick = onClick,
    )
}

/** The member an automatic group carries UDP on, when not its TCP one. */
fun KernelStore.udpMember(group: String): String? {
    val g = groupStatus(group) ?: return null
    if (g.manual) return null
    return g.udp?.takeIf { it != g.tcp }
}

/** An automatic group's state in a few words: `UDP hk-2 · 3 分钟前探测 · 在用`; null for a group
 * the user chooses. */
fun KernelStore.autoState(group: String, now: Long): String? {
    val g = groupStatus(group) ?: return null
    if (g.manual) return null
    return listOfNotNull(
        g.udp?.takeIf { it != g.tcp }?.let { "UDP $it" },
        g.lastProbeMs?.let { tr(S.probed, Format.ago(it, now)) } ?: tr(S.not_probed_yet),
        if (g.inUse) tr(S.in_use_status) else tr(S.unused),
    ).joinToString(" · ")
}
