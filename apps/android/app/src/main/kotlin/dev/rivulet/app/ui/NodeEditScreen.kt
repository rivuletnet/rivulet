package dev.rivulet.app.ui

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.CheckCircle
import androidx.compose.material.icons.outlined.ContentCopy
import androidx.compose.material.icons.outlined.Delete
import androidx.compose.material.icons.outlined.LibraryAdd
import androidx.compose.material.icons.outlined.Speed
import androidx.compose.material.icons.rounded.MoreHoriz
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalClipboardManager
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.unit.dp
import androidx.navigation.NavHostController
import dev.rivulet.app.logic.Catalog
import dev.rivulet.app.logic.Phrase
import dev.rivulet.app.model.ComponentEditing
import dev.rivulet.app.model.NodesModel

/**
 * Edits a node or a group (the iPhone's `NodeDetail`): a node in the shared editor's form, a
 * group in the group editor; saved into the file or for a while from the bar at the bottom.
 */
@Composable
fun NodeEditScreen(editor: NodeEditor, target: NodeTarget, nav: NavHostController) {
    val model = editor.model
    LaunchedEffect(target) {
        // A screen recreated after a configuration change keeps its draft.
        if (editor.begun) return@LaunchedEffect
        editor.begun = true
        model.load()
        when (target) {
            is NodeTarget.Existing -> model.beginEdit(target.tag)
            is NodeTarget.NewNode -> model.beginNewNode(target.type)
            is NodeTarget.Like -> model.beginNewNodeLike(target.template)
            is NodeTarget.NewGroup -> model.beginNewGroup(target.type)
            else -> Unit
        }
    }
    val e = model.editing
    val isGroup = e != null && model.catalog.spec(e.type)?.role == Catalog.Role.Group
    // By what was asked for until it is read.
    val old = if (e != null) e.original != null else target is NodeTarget.Existing
    val ofGroup = if (e != null) isGroup else target is NodeTarget.NewGroup || target is NodeTarget.Existing && target.tag in model.store.summary.groups
    val title = if (ofGroup) if (old) tr(S.edit_selection_group) else tr(S.create_selection_group) else if (old) tr(S.edit_node) else tr(S.create_node)
    var deleting by remember { mutableStateOf(false) }
    val back = rememberBack(nav)
    val leave = discardGuard(e != null && e.changed && !model.committing, back)
    SubScaffold(
        title, nav, onBack = leave, wash = Wash.Page, about = model.store,
        actions = { if (!isGroup) e?.original?.let { EditorMenu(model, it, delete = { deleting = true }) } },
        bottomBar = { EditBar(if (e == null) EditActions.None else model.componentActions(e, back::go)) },
    ) { padding ->
        if (e == null) {
            Box(Modifier.fillMaxSize().padding(padding), contentAlignment = Alignment.Center) {
                if (model.loaded) Text(tr(S.no_longer_in_configuration)) else CircularProgressIndicator()
            }
            return@SubScaffold
        }
        if (isGroup) GroupEditor(model, e, padding) { deleting = true } else NodeForm(model, e, padding) { deleting = true }
    }
    if (deleting && e?.original != null) DeleteDialog(model, e.original) { deleting = false; if (it) back.go() }
}

/** The editor's "more" menu: what a long press on the node offers. */
@Composable
private fun EditorMenu(model: NodesModel, tag: String, delete: () -> Unit) {
    val store = model.store
    val clipboard = LocalClipboardManager.current
    var open by remember { mutableStateOf(false) }
    Box {
        IconButton(onClick = { open = true }) { Icon(Icons.Rounded.MoreHoriz, contentDescription = tr(S.more)) }
        Menu(expanded = open, onDismissRequest = { open = false }) {
            val close = { open = false }
            if (store.summary.roles[tag] == Catalog.Role.Node) MenuItem(tr(S.use_as_template), Icons.Outlined.LibraryAdd) { close(); model.beginNewNodeLike(tag) }
            if (store.picks) store.ownGroups.filter { tag in store.members(it) && store.selected(it) != tag && store.isManual(it) }.forEach { g ->
                MenuItem(tr(S.switch_to_this_in, g), Icons.Outlined.CheckCircle) { close(); store.select(g, tag) }
            }
            if (store.runs && store.summary.roles[tag] != Catalog.Role.Block) MenuItem(Phrase.test, Icons.Outlined.Speed) { close(); store.test(listOf(tag)) }
            MenuItem(tr(S.copy_name), Icons.Outlined.ContentCopy) { close(); clipboard.setText(AnnotatedString(tag)) }
            MenuItem(tr(S.delete_more), Icons.Outlined.Delete, danger = true) { close(); delete() }
        }
    }
}

/**
 * A node (the iPhone's `ComponentEditor`): the header, its type while new, the connection's
 * fields, more settings folded away, the groups it is in, and deleting it.
 */
@Composable
private fun NodeForm(model: NodesModel, e: ComponentEditing, padding: androidx.compose.foundation.layout.PaddingValues, delete: () -> Unit) {
    val spec = model.catalog.spec(e.type)
    val referable = model.referable(e.name)
    var more by remember { mutableStateOf(false) }
    LazyColumn(contentPadding = formPadding(padding, top = 16.dp)) {
        item(key = "header") { EditorHeader(model, e) }
        if (e.original == null && spec?.kind != Catalog.Kind.Endpoint) {
            item(key = "type") {
                Spacer(Modifier.height(36.dp))
                FormSection {
                    PickerRow(tr(S.type), model.catalog.label(e.type), model.nodeTypes.map { it.type to it.title }, e.type) { model.setType(it) }
                }
            }
        }
        if (spec != null) {
            item(key = "primary") {
                Spacer(Modifier.height(20.dp))
                FormHeader(tr(S.connections), small = true)
                FormSection {
                    Rows(spec.primary) { f -> SchemaRow(model.catalog, f, e.value[f.name], referable) { model.setField(f.name, it) } }
                }
            }
            if (spec.more.isNotEmpty()) {
                item(key = "more") {
                    Spacer(Modifier.height(36.dp))
                    FormSection {
                        DisclosureRow(tr(S.more_settings), more) { more = !more }
                        if (more) {
                            spec.more.forEach { f ->
                                FormDivider()
                                SchemaRow(model.catalog, f, e.value[f.name], referable) { model.setField(f.name, it) }
                            }
                        }
                    }
                }
            }
            val groups = model.groupTags
            if (groups.isNotEmpty()) {
                item(key = "groups") {
                    Spacer(Modifier.height(20.dp))
                    FormHeader(tr(S.in_these_groups), small = true)
                    FormSection {
                        Rows(groups) { g ->
                            ToggleRow(g, e.memberOf[g] == true) { v -> model.update { it.copy(memberOf = it.memberOf + (g to v)) } }
                        }
                    }
                }
            }
        }
        if (e.original != null) {
            item(key = "delete") {
                Spacer(Modifier.height(36.dp))
                FormSection { DestructiveRow(tr(S.delete_this_node), delete) }
            }
        }
    }
}
