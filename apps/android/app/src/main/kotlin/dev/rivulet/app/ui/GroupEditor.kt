package dev.rivulet.app.ui

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import dev.rivulet.app.logic.Format
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.CheckBoxOutlineBlank
import androidx.compose.material.icons.outlined.DragHandle
import androidx.compose.material.icons.outlined.FilterList
import androidx.compose.material.icons.outlined.UnfoldMore
import androidx.compose.material.icons.rounded.CheckBox
import androidx.compose.material.icons.rounded.IndeterminateCheckBox
import androidx.compose.material.icons.rounded.RemoveCircle
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.input.nestedscroll.NestedScrollConnection
import androidx.compose.ui.input.nestedscroll.NestedScrollSource
import androidx.compose.ui.input.nestedscroll.nestedScroll
import androidx.compose.ui.state.ToggleableState
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import dev.rivulet.app.logic.Catalog
import dev.rivulet.app.logic.GroupFilter
import dev.rivulet.app.logic.GroupPick
import dev.rivulet.app.logic.GroupRow
import dev.rivulet.app.logic.GroupRows
import dev.rivulet.app.logic.JsonText
import dev.rivulet.app.logic.Labels
import dev.rivulet.app.logic.NamePattern
import dev.rivulet.app.logic.Phrase
import dev.rivulet.app.logic.choiceTitle
import dev.rivulet.app.logic.defaultValue
import dev.rivulet.app.logic.input
import dev.rivulet.app.model.ComponentEditing
import dev.rivulet.app.model.KernelStore
import dev.rivulet.app.model.NodesModel
import dev.rivulet.app.model.typeLabel
import dev.rivulet.control.string
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonPrimitive

/**
 * A group (the iPhone's `GroupEditor`): its name, type and the type's settings on top, then
 * two panes taking turns: everything there is to pick from (by source, searchable, a whole
 * source at once) and the group's members in order (the default marked), the sources it takes
 * nodes of among them. The save bar is the node editor's.
 */
@Composable
fun GroupEditor(model: NodesModel, e: ComponentEditing, padding: PaddingValues, delete: () -> Unit) {
    var members by rememberSaveable { mutableStateOf(false) }
    var search by rememberSaveable { mutableStateOf("") }
    // The subscription whose nodes are to be picked.
    var source by rememberSaveable { mutableStateOf<String?>(null) }
    val top = rememberScrollState()
    // What is above the list goes away before the list moves.
    val first = remember {
        object : NestedScrollConnection {
            override fun onPreScroll(available: Offset, source: NestedScrollSource) =
                if (available.y < 0) Offset(0f, -top.dispatchRawDelta(-available.y)) else Offset.Zero
        }
    }
    BoxWithConstraints(Modifier.fillMaxSize().padding(top = padding.calculateTopPadding())) {
        // On its side a phone has no room for the list under all the rest.
        val low = maxHeight < 480.dp
        Column(if (low) Modifier.fillMaxSize().nestedScroll(first).verticalScroll(top) else Modifier.fillMaxSize()) {
            Header(model, e, delete)
            Column(if (low) Modifier.height(this@BoxWithConstraints.maxHeight) else Modifier.weight(1f)) {
                val count = GroupRows(e.value).rows.size
                Segments(listOf(false, true), members, { if (it) tr(S.members, count) else tr(S.available) }, Modifier.padding(horizontal = FormMargin).padding(bottom = 10.dp)) { members = it; source = null }
                val room = PaddingValues(start = FormMargin, end = FormMargin, bottom = padding.calculateBottomPadding() + 16.dp)
                Box(Modifier.weight(1f).fillMaxWidth()) {
                    if (members) Members(model, e, room) { source = it; search = ""; members = false } else Picker(model, e, search, source, room) { search = it }
                }
            }
        }
    }
}

/** The name with the group's page name, deleting it, its type, and the type's settings. */
@Composable
private fun Header(model: NodesModel, e: ComponentEditing, delete: () -> Unit) {
    val catalog = model.catalog
    val types = catalog.ofRole(Catalog.Role.Group)
    val spec = catalog.spec(e.type)
    // The type's own settings; members, sources and their filters are below.
    val elsewhere = setOf("members", "default", "name", "type")
    val settings = (spec?.primary.orEmpty() + spec?.more.orEmpty()).filter { it.name !in elsewhere }
    Column(Modifier.fillMaxWidth().padding(horizontal = FormMargin, vertical = 16.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
            Box(Modifier.weight(1f)) {
                NameField(e.name, tr(S.new_selection_group), startEditing = e.original == null) { model.setField("name", JsonPrimitive(it)) }
            }
            if (e.original != null) {
                Text(
                    tr(S.delete_more), style = MaterialTheme.typography.bodyMedium, color = Data.colors.danger,
                    modifier = Modifier.clip(RoundedCornerShape(6.dp)).clickable(onClick = delete).padding(horizontal = 4.dp, vertical = 2.dp),
                )
            }
        }
        // Wide enough for the longest title in each segment alike (the iPhone's fitted picker).
        Box(Modifier.horizontalScroll(rememberScrollState())) { Segments(types, types.firstOrNull { it.type == e.type }, { it?.title.orEmpty() }) { t -> t?.let { model.setType(it.type) } } }
        // The settings of this type, a compact row each.
        settings.forEach { f -> CompactSetting(catalog, f, e.value[f.name], model.referable(e.name)) { model.setField(f.name, it) } }
    }
}

/** A setting in the header: its label, then its value as a quiet menu (the iPhone's columns
 * form); other kinds of field as the form's row. */
@Composable
private fun CompactSetting(catalog: Catalog, field: Catalog.Field, value: JsonElement?, referable: List<String>, set: (JsonElement?) -> Unit) {
    val input = catalog.input(field)
    if (input !is dev.rivulet.app.logic.FieldInput.Select) {
        Box(Modifier.clip(ControlShape).background(Data.colors.card)) { SchemaRow(catalog, field, value, referable, set = set) }
        return
    }
    var open by remember { mutableStateOf(false) }
    val default = catalog.defaultValue(field)
    val none = default?.let { tr(S.default_with_value, catalog.choiceTitle(field, it) ?: JsonText.text(it)) } ?: tr(S.none)
    FlowRow(horizontalArrangement = Arrangement.spacedBy(12.dp), itemVerticalAlignment = Alignment.CenterVertically) {
        Text(field.title, style = MaterialTheme.typography.labelMedium.copy(fontWeight = FontWeight.Normal), color = Data.colors.t1)
        Box {
            Row(
                Modifier.clip(RoundedCornerShape(6.dp)).clickable { open = true }.padding(horizontal = 4.dp, vertical = 2.dp),
                verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(4.dp),
            ) {
                Text(value?.let { catalog.choiceTitle(field, it) ?: JsonText.text(it) } ?: none, style = MaterialTheme.typography.bodyLarge, color = Data.colors.accent)
                Icon(Icons.Outlined.UnfoldMore, contentDescription = null, tint = Data.colors.accent, modifier = Modifier.size(16.dp))
            }
            Menu(expanded = open, onDismissRequest = { open = false }) {
                DropdownMenuItem(text = { Text(none) }, onClick = { open = false; set(null) })
                input.choices.forEach { c ->
                    DropdownMenuItem(text = { Text(catalog.choiceTitle(field, c) ?: JsonText.text(c)) }, onClick = { open = false; set(c) })
                }
            }
        }
    }
}

/** The names a subscription's nodes have in it. */
private fun KernelStore.shortNames(source: String): List<String> = nodesOf(source).map { shortName(it, listOf(source)) }

private fun NodesModel.group(change: (GroupRows) -> GroupRows) = update { it.copy(value = change(GroupRows(it.value)).value) }

/** Everything a group can take: its own nodes and other groups, then each node source, taken
 * whole or a node at a time. [from]: the source to start at. */
@Composable
private fun Picker(model: NodesModel, e: ComponentEditing, search: String, from: String?, room: PaddingValues, setSearch: (String) -> Unit) {
    val store = model.store
    val sources = store.summary.subscriptions
    val fromSources = sources.flatMap { store.nodesOf(it) }.toSet()
    val own = model.referable(e.name).filter { it !in fromSources && it !in sources }
    val group = GroupRows(e.value)
    val included = group.included(store::shortNames)
    val q = search.trim()
    val match = { s: String -> q.isEmpty() || s.contains(q, ignoreCase = true) }
    val shown = own.filter(match)
    var issue by remember { mutableStateOf<String?>(null) }
    fun pick(source: String, names: List<String>, selected: Boolean) {
        issue = null
        try {
            model.group { it.nodes(names, source, selected, store::shortNames) }
        } catch (refused: GroupPick.Refused) {
            issue = if (refused.sharedName) tr(S.another_subscription_has_a_node_with_this) else tr(S.adjust_this_group_s_subscription_filter_first)
        }
    }
    val list = rememberLazyListState(if (from in sources) 1 + own.size + sources.takeWhile { it != from }.sumOf { 2 + store.nodesOf(it).size } else 0)
    Column {
        FindField(search, Modifier.padding(horizontal = FormMargin).padding(bottom = 10.dp), change = setSearch)
        issue?.let {
            Text(it, style = MaterialTheme.typography.labelMedium.copy(fontWeight = FontWeight.Normal), color = Data.colors.danger, modifier = Modifier.padding(horizontal = FormMargin).padding(bottom = 10.dp))
        }
        LazyColumn(Modifier.fillMaxSize(), list, contentPadding = room) {
            listHeader("own", tr(S.nodes_and_groups))
            items(shown.size, key = { "own:${shown[it]}" }) { i ->
                val tag = shown[i]
                val taken = tag in group.members
                CardPart(first = i == 0, last = i == shown.lastIndex) { PickRow(store, tag, taken) { model.group { it.members(listOf(tag), !taken) } } }
            }
            // A source is taken whole or a node at a time (spelled as exact names in the group's
            // filters, which is all the kernel takes).
            sources.forEach { src ->
                val all = store.nodesOf(src)
                val taken = group.sources.filter { it.name == src }.flatMap { included[it.key].orEmpty() }.toSet()
                listHeader("src:$src", src)
                val nodes = all.filter(match)
                item(key = "whole:$src") {
                    CardPart(first = true, last = q.isEmpty() && nodes.isEmpty()) { FormRow(onClick = { pick(src, store.shortNames(src), taken.size < all.size) }, minHeight = 48.dp) {
                        CheckMark(if (taken.isEmpty()) ToggleableState.Off else if (taken.size == all.size) ToggleableState.On else ToggleableState.Indeterminate)
                        Text(tr(S.entire_source), style = MaterialTheme.typography.bodyMedium.copy(fontWeight = FontWeight.Medium), color = Data.colors.t1, modifier = Modifier.weight(1f))
                        Text(
                            if (taken.isEmpty()) tr(S.item_count, all.size) else tr(S.selected_fraction, taken.size, all.size),
                            style = MaterialTheme.typography.labelSmall.copy(fontWeight = FontWeight.Normal).tabular, color = Data.colors.t3,
                        )
                    } }
                }
                if (q.isNotEmpty()) {
                    item(key = "matching:$src") {
                        CardPart(first = false, last = nodes.isEmpty()) {
                            TextButton(onClick = { model.group { it.narrow(src, q) } }, modifier = Modifier.padding(start = 8.dp)) { Text(tr(S.only_names_containing, q), fontSize = 12.sp) }
                        }
                    }
                }
                items(nodes.size, key = { "node:$src:${nodes[it]}" }) { i ->
                    val tag = nodes[i]
                    val short = shortName(tag, listOf(src))
                    CardPart(first = false, last = i == nodes.lastIndex) { FormRow(onClick = { pick(src, listOf(short), short !in taken) }, minHeight = 48.dp) {
                        CheckMark(ToggleableState(short in taken))
                        Text(short, style = MaterialTheme.typography.bodyMedium, color = Data.colors.t1, maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f))
                        if (store.runs) LatencyLabel(store.latency(tag))
                    } }
                }
            }
        }
    }
}

private fun LazyListScope.listHeader(key: String, title: String) = item(key = "header:$key") {
    Box(Modifier.padding(top = 14.dp)) { FormHeader(title) }
}

/** A node or group to pick: the box, its name and kind, its latency. */
@Composable
private fun PickRow(store: KernelStore, tag: String, taken: Boolean, toggle: () -> Unit) {
    val role = store.summary.roles[tag]
    FormRow(onClick = toggle, minHeight = 48.dp) {
        CheckMark(ToggleableState(taken))
        Row(Modifier.weight(1f), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            Text(tag, style = MaterialTheme.typography.bodyMedium, color = Data.colors.t1, maxLines = 1, overflow = TextOverflow.MiddleEllipsis, modifier = Modifier.weight(1f, fill = false))
            store.typeLabel(tag)?.let { Text(it, style = MaterialTheme.typography.labelSmall.copy(fontWeight = FontWeight.Normal), color = Data.colors.t3, maxLines = 1) }
        }
        if (role != Catalog.Role.Block && role != Catalog.Role.Group && store.runs) LatencyLabel(store.latency(tag))
    }
}

/** The picker's box: empty, partly taken, taken. */
@Composable
private fun CheckMark(state: ToggleableState) {
    Icon(
        when (state) {
            ToggleableState.On -> Icons.Rounded.CheckBox
            ToggleableState.Indeterminate -> Icons.Rounded.IndeterminateCheckBox
            ToggleableState.Off -> Icons.Outlined.CheckBoxOutlineBlank
        },
        contentDescription = null, tint = if (state == ToggleableState.Off) Data.colors.t4 else Data.colors.accent, modifier = Modifier.size(20.dp),
    )
}

/**
 * The group's members in order, the default marked (a manual group starts on it): held by its
 * handle one moves, a press offers more. A source it takes nodes of stands among them once for
 * each place it has, with how many nodes it gives there; it opens where its nodes are picked
 * ([choose]), the button beside it its name filters.
 */
@Composable
private fun Members(model: NodesModel, e: ComponentEditing, room: PaddingValues, choose: (String) -> Unit) {
    val store = model.store
    // Types with a default member (from the schema): a manual group starts on it.
    val manual = model.catalog.spec(e.type)?.let { s -> (s.primary + s.more).any { it.name == "default" } } == true
    val group = GroupRows(e.value)
    val included = group.included(store::shortNames)
    val deflt = e.value["default"].string ?: (group.rows.firstOrNull() as? GroupRow.Member)?.name
    var filtering by rememberSaveable { mutableStateOf<String?>(null) }
    val list = rememberLazyListState()
    val held = rememberHeldRow(list) { from, to -> model.group { it.move(from, to) } }
    val rows = held.arrange(group.rows)
    Box(Modifier.fillMaxSize()) {
        LazyColumn(Modifier.fillMaxSize(), list, contentPadding = room) {
            items(rows.size, key = { rows[it].key }) { i ->
                val row = rows[i]
                CardPart(first = i == 0, last = i == rows.lastIndex, held.slot(i), held.row(i, Data.colors.card)) {
                    Pressable(
                        menu = { close ->
                            if (manual && row is GroupRow.Member && row.name != deflt) MenuItem(tr(S.set_as_default)) { close(); model.setField("default", JsonPrimitive(row.name)) }
                            MenuItem(tr(S.move_up), enabled = i > 0) { close(); model.group { it.move(i, i - 1) } }
                            MenuItem(tr(S.move_down), enabled = i < rows.size - 1) { close(); model.group { it.move(i, i + 1) } }
                        },
                    ) { press ->
                        FormRow(onLongClick = press, onClick = if (row is GroupRow.Source) ({ choose(row.name) }) else press, minHeight = 52.dp, vertical = 6.dp) {
                            Box(held.handle(row.key) { group.rows.indexOfFirst { it.key == row.key } }.size(width = 28.dp, height = 36.dp), contentAlignment = Alignment.CenterStart) {
                                Icon(Icons.Outlined.DragHandle, contentDescription = null, tint = Data.colors.t4, modifier = Modifier.size(18.dp))
                            }
                            when (row) {
                                is GroupRow.Member -> Member(store, row.name, manual && row.name == deflt)
                                is GroupRow.Source -> Source(row, included[row.key].orEmpty().size, store.nodesOf(row.name).size) { filtering = row.key }
                            }
                            Box(Modifier.size(28.dp).clip(CircleShape).clickable(onClickLabel = tr(S.remove_from_group)) { model.group { it.remove(row) } }, contentAlignment = Alignment.Center) {
                                Icon(Icons.Rounded.RemoveCircle, contentDescription = null, tint = Data.colors.t3, modifier = Modifier.size(20.dp))
                            }
                        }
                    }
                }
            }
        }
        if (rows.isEmpty()) Text(tr(S.select_nodes_under_available), color = Data.colors.t3, modifier = Modifier.align(Alignment.Center))
    }
    group.sources.firstOrNull { it.key == filtering }?.let { FilterSheet(model, it) { filtering = null } }
}

@Composable
private fun RowScope.Member(store: KernelStore, name: String, default: Boolean) {
    Row(Modifier.weight(1f), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        Text(name, style = MaterialTheme.typography.bodyMedium, color = Data.colors.t1, maxLines = 1, overflow = TextOverflow.MiddleEllipsis, modifier = Modifier.weight(1f, fill = false))
        // A source's node cannot be a member on its own; take the source.
        if (store.sourceOf(name) != null && name !in store.summary.subscriptions) {
            Text(tr(S.add_the_entire_source_and_filter_it), style = MaterialTheme.typography.labelSmall.copy(fontSize = 10.5.sp, fontWeight = FontWeight.Normal), color = Data.colors.danger, maxLines = 1)
        }
        if (default) {
            Text(
                tr(S.default_label), style = MaterialTheme.typography.labelSmall.copy(fontSize = 10.sp), color = Data.colors.accent,
                modifier = Modifier.clip(CircleShape).background(Data.colors.accent.copy(alpha = 0.12f)).padding(horizontal = 5.dp, vertical = 1.dp),
            )
        }
    }
    val role = store.summary.roles[name]
    if (role != Catalog.Role.Block && role != Catalog.Role.Group && store.runs) LatencyLabel(store.latency(name))
}

/** What the group takes of a subscription in one place: [taken] of its [count] nodes. */
@Composable
private fun RowScope.Source(source: GroupRow.Source, taken: Int, count: Int, filter: () -> Unit) {
    Column(Modifier.weight(1f)) {
        Text(source.name, style = MaterialTheme.typography.bodyMedium, color = Data.colors.t1, maxLines = 1, overflow = TextOverflow.MiddleEllipsis)
        Text(
            "${Phrase.kind("subscription")} · $taken / $count", style = MaterialTheme.typography.labelSmall.copy(fontWeight = FontWeight.Normal).tabular,
            color = Data.colors.t3, maxLines = 1,
        )
    }
    Box(Modifier.size(36.dp).clip(CircleShape).clickable(onClick = filter), contentAlignment = Alignment.Center) {
        Icon(
            Icons.Outlined.FilterList, contentDescription = tr(S.filter_nodes, source.name), modifier = Modifier.size(20.dp),
            tint = if (source.include.isEmpty() && source.exclude.isEmpty()) Data.colors.t3 else Data.colors.accent,
        )
    }
}

/** A source's name filters (only names matching, none matching) and how many of its nodes pass
 * them now. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun FilterSheet(model: NodesModel, source: GroupRow.Source, close: () -> Unit) {
    val nodes = model.store.shortNames(source.name)
    val passing = GroupFilter.passing(nodes, source.include, source.exclude)
    val include = NamePattern.parse(source.include)
    val exclude = NamePattern.parse(source.exclude)
    fun set(include: NamePattern, exclude: NamePattern) = model.group { it.filter(source, include.pattern, exclude.pattern) }
    Sheet(close, rememberSheet(whole = true), Data.colors.card) {
        Column(
            Modifier.fillMaxWidth().navigationBarsPadding().imePadding().padding(start = 24.dp, end = 24.dp, bottom = 20.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text(source.name, style = MaterialTheme.typography.titleLarge, color = Data.colors.t1, maxLines = 1, overflow = TextOverflow.MiddleEllipsis, modifier = Modifier.weight(1f))
                Text(
                    passing?.let { tr(S.item_fraction, it.size, nodes.size) } ?: Phrase.reason("import.invalid_item"),
                    style = MaterialTheme.typography.bodyMedium.tabular, color = if (passing == null) Data.colors.danger else Data.colors.t3,
                )
            }
            Filter(tr(S.include_matching_names), include, tr(S.e_g_hong_kong_hk)) { set(it, exclude) }
            Filter(tr(S.exclude_matching_names), exclude, tr(S.e_g_expired_remaining)) { set(include, it) }
            val picked = include.names.size
            val dropped = exclude.names.size
            if (picked + dropped > 0) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Text(
                        listOfNotNull(if (picked > 0) tr(S.selected_individually, picked) else null, if (dropped > 0) tr(S.excluded_individually, dropped) else null).joinToString(Format.comma),
                        style = MaterialTheme.typography.bodyMedium, color = Data.colors.t3, modifier = Modifier.weight(1f),
                    )
                    TextButton(onClick = { set(NamePattern(include.custom), NamePattern(exclude.custom)) }) { Text(tr(S.clear_individual_selections)) }
                }
            }
        }
    }
}

@Composable
private fun Filter(label: String, pattern: NamePattern, placeholder: String, set: (NamePattern) -> Unit) {
    Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
        Text(label, style = MaterialTheme.typography.labelMedium.copy(fontWeight = FontWeight.Normal), color = Data.colors.t3)
        Box(
            Modifier.fillMaxWidth().heightIn(min = 44.dp).clip(ControlShape).background(Data.colors.fill).padding(horizontal = 12.dp, vertical = 10.dp),
            contentAlignment = Alignment.CenterStart,
        ) {
            InlineText(pattern.custom, placeholder, align = TextAlign.Start, mono = true, style = MaterialTheme.typography.bodyMedium) { set(pattern.copy(custom = it)) }
        }
    }
}
