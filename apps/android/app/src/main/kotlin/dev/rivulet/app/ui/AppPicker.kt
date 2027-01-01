package dev.rivulet.app.ui

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import dev.rivulet.app.logic.Format
import android.content.Context
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyItemScope
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.Apps
import androidx.compose.material3.Checkbox
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.FilterQuality
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.LifecycleResumeEffect
import androidx.navigation.NavHostController
import dev.rivulet.app.logic.AppChoices
import dev.rivulet.app.logic.AppScope
import dev.rivulet.app.logic.InstalledApp
import dev.rivulet.app.logic.Phrase
import dev.rivulet.app.logic.RuleDraft
import dev.rivulet.app.model.AppIdentities
import dev.rivulet.app.model.RulesModel
import dev.rivulet.app.model.VpnAppsModel

/** The apps a condition of the rule being edited names; a tap is in the draft at once. */
@Composable
fun RuleAppsScreen(model: RulesModel, row: Long, nav: NavHostController) {
    val condition = model.editing?.draft?.rows?.firstOrNull { it.id == row }
    val back = rememberBack(nav)
    // The draft went with the process.
    if (condition == null) LaunchedEffect(Unit) { back.go() }
    val chosen = condition?.values.orEmpty()
    SubScaffold(Phrase.kind("app"), nav) { padding ->
        AppPicker(
            chosen, padding, noteColor = Data.colors.reject, checked = { it.pkg in chosen },
            // The kernel cannot tell which of these a connection is from, so a rule never matches them.
            note = { a -> if (a.shared.isEmpty()) null else tr(S.rules_can_t_distinguish_apps_with_the) }, selectable = { it.shared.isEmpty() },
        ) { app, on ->
            model.updateDraft { d -> d.copy(rows = d.rows.map { if (it.id == row) it.choosing(app.pkg, on) else it }) }
        }
    }
}

private fun RuleDraft.Row.choosing(pkg: String, on: Boolean) = copy(text = (if (on) values + pkg else values - pkg).distinct().joinToString(", "))

/** Which apps enter the VPN: all, only the chosen, or all but the chosen. */
@Composable
fun VpnAppsScreen(model: VpnAppsModel, error: String?, busy: Boolean, nav: NavHostController) {
    val back = rememberBack(nav)
    val leave = discardGuard(model.changed && !busy, back, discard = model::discard)
    val shown = model.shown
    SubScaffold(
        tr(S.apps_using_vpn), nav, onBack = leave, wash = Wash.Page,
        bottomBar = { EditBar(model.actions(error, busy, back::go)) },
    ) { padding ->
        AppPicker(
            shown.packages, padding, enabled = model.editable, listed = shown.mode != AppScope.Mode.All,
            checked = { AppChoices.covers(shown.packages, it) },
            note = { a -> if (a.shared.isEmpty()) null else tr(S.also_applies_to) + a.shared.joinToString(Format.listSeparator) { it.name } },
            header = {
                Box(Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()).padding(start = 16.dp, end = 16.dp, top = 8.dp, bottom = 4.dp)) {
                    Segments(AppScope.Mode.entries, shown.mode, { it.title }, enabled = model.editable) { model.choose(it) }
                }
            },
            chooseChinese = { model.set(it, true) },
        ) { app, on ->
            // Off takes the ones that hold it in the list with it.
            model.set(if (on) listOf(app.pkg) else listOf(app.pkg) + app.shared.map { it.pkg }, on)
        }
    }
}

private fun VpnAppsModel.actions(error: String?, busy: Boolean, done: () -> Unit): EditActions {
    val waits = pending && !changed
    return EditActions(
        shows = changed || waits || error != null || busy, ready = waits || changed && problem == null && editable, title = if (waits) tr(S.reconnect) else tr(S.save_and_reconnect),
        save = { if (waits) reconnect() else save(done) }, discard = if (changed) ::discard else null, message = error ?: problem ?: if (waits) NOT_YET else null, busy = busy,
    )
}

/** Saved, and the VPN that runs was built before. */
internal val NOT_YET: String get() = tr(S.takes_effect_on_reconnect)

/**
 * The apps of this phone to choose from: a search, whether the system's own show, then the
 * chosen ones and the rest. [selected] may name apps the phone does not have.
 */
@Composable
private fun AppPicker(
    selected: List<String>,
    padding: PaddingValues,
    enabled: Boolean = true,
    /** Whether the apps show at all, or only the [header]. */
    listed: Boolean = true,
    noteColor: Color = Data.colors.t3,
    checked: (InstalledApp) -> Boolean,
    note: (InstalledApp) -> String?,
    selectable: (InstalledApp) -> Boolean = { true },
    header: (@Composable () -> Unit)? = null,
    /** Marks the packages of the apps made for mainland China; null offers no such thing. */
    chooseChinese: ((List<String>) -> Unit)? = null,
    toggle: (InstalledApp, Boolean) -> Unit,
) {
    val context = LocalContext.current
    // Read again when the page is back on screen: an app may have come or gone meanwhile.
    var looks by remember { mutableIntStateOf(0) }
    LifecycleResumeEffect(Unit) {
        looks++
        onPauseOrDispose {}
    }
    var apps by remember { mutableStateOf<List<InstalledApp>?>(null) }
    LaunchedEffect(looks) { if (looks > 0) apps = AppIdentities.list(context) }
    var pinned by rememberSaveable { mutableStateOf<List<String>>(ArrayList(selected)) }
    var query by rememberSaveable { mutableStateOf("") }
    var system by rememberSaveable { mutableStateOf(false) }
    val all = apps
    // Found before the tap, so the button can say how many it would mark.
    var chinese by remember { mutableStateOf<List<InstalledApp>?>(null) }
    if (chooseChinese != null && listed) LaunchedEffect(all) {
        if (all != null) chinese = AppIdentities.chinese(context, all).toSet().let { found -> all.filter { it.pkg in found } }
    }
    val listing = remember(all, pinned, selected, query, system) { all?.let { AppChoices.listing(it, pinned, selected, query, system) } }
    LazyColumn(
        contentPadding = PaddingValues(top = padding.calculateTopPadding(), bottom = padding.calculateBottomPadding() + 16.dp),
    ) {
        if (header != null) item(key = "header") { header() }
        if (!listed) return@LazyColumn
        item(key = "tools") {
            Row(Modifier.padding(horizontal = 16.dp, vertical = 8.dp), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                FindField(query, Modifier.weight(1f)) { query = it }
                ToggleChip(selected = system, onClick = { system = !system }, label = { Text(tr(S.system_apps)) })
            }
        }
        if (chooseChinese != null) item(key = "chinese") {
            val left = chinese?.filterNot(checked).orEmpty()
            QuietButton(
                onClick = {
                    // They join the chosen at the top, to be looked through and changed.
                    pinned = ArrayList(selected + left.map { it.pkg })
                    chooseChinese(left.map { it.pkg })
                },
                enabled = enabled && left.isNotEmpty(), modifier = Modifier.padding(horizontal = 16.dp),
            ) { Text(if (left.isEmpty()) tr(S.select_chinese_apps) else tr(S.select_chinese_apps_count, left.size), style = MaterialTheme.typography.labelLarge.tabular) }
        }
        if (listing == null) {
            item(key = "loading") {
                Box(Modifier.fillMaxWidth().padding(30.dp), contentAlignment = Alignment.Center) { CircularProgressIndicator(Modifier.size(24.dp), strokeWidth = 2.dp) }
            }
            return@LazyColumn
        }
        val row: @Composable LazyItemScope.(InstalledApp) -> Unit = { a ->
            val on = checked(a)
            AppRow(a.name, a.pkg, a.pkg, note(a), noteColor, on, enabled && (on || selectable(a))) { toggle(a, it) }
        }
        if (listing.chosen.isNotEmpty() || listing.missing.isNotEmpty()) {
            heading(tr(S.selection_active), selected.size)
            items(listing.chosen, key = { it.pkg }, contentType = { "app" }, itemContent = row)
            items(listing.missing, key = { it }, contentType = { "app" }) { pkg ->
                AppRow(pkg, null, tr(S.not_installed), null, noteColor, pkg in selected, enabled) { toggle(InstalledApp(pkg, pkg), it) }
            }
        }
        if (listing.others.isNotEmpty()) {
            if (listing.chosen.isNotEmpty() || listing.missing.isNotEmpty()) heading(tr(S.other), listing.others.size)
            items(listing.others, key = { it.pkg }, contentType = { "app" }, itemContent = row)
        }
        if (listing.chosen.isEmpty() && listing.missing.isEmpty() && listing.others.isEmpty()) {
            item(key = "none") {
                Box(Modifier.fillMaxWidth().padding(30.dp), contentAlignment = Alignment.Center) { Text(tr(S.no_matching_apps), color = Data.colors.t3) }
            }
        }
    }
}

private fun LazyListScope.heading(title: String, count: Int) = item(key = "h:$title", contentType = "heading") {
    Text(
        "$title $count", style = MaterialTheme.typography.titleSmall.tabular, color = Data.colors.t3,
        modifier = Modifier.padding(start = 16.dp, end = 16.dp, top = 12.dp, bottom = 4.dp).semantics { heading() },
    )
}

@Composable
private fun AppRow(name: String, pkg: String?, detail: String, note: String?, noteColor: Color, checked: Boolean, enabled: Boolean, onChange: (Boolean) -> Unit) {
    Row(
        Modifier.fillMaxWidth().toggleable(checked, enabled = enabled, role = Role.Checkbox, onValueChange = onChange)
            .heightIn(min = 60.dp).padding(start = 16.dp, end = 12.dp, top = 6.dp, bottom = 6.dp).alpha(if (enabled) 1f else 0.5f),
        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        AppIcon(pkg, 40.dp)
        Column(Modifier.weight(1f)) {
            Text(name, style = MaterialTheme.typography.bodyLarge, color = Data.colors.t1, maxLines = 1, overflow = TextOverflow.Ellipsis)
            Caption(detail)
            if (note != null) Caption(note, color = noteColor)
        }
        Checkbox(checked = checked, onCheckedChange = null, enabled = enabled)
    }
}

/** An app's icon, or the placeholder while it is drawn and for one this phone does not have. */
@Composable
internal fun AppIcon(pkg: String?, size: Dp) {
    val icon = AppIdentities.icon(pkg)
    if (icon != null) {
        Image(icon, contentDescription = null, filterQuality = FilterQuality.High, modifier = Modifier.size(size))
    } else {
        Box(Modifier.size(size).clip(RoundedCornerShape(size * 0.24f)).background(Data.colors.fill), contentAlignment = Alignment.Center) {
            Icon(Icons.Outlined.Apps, contentDescription = null, tint = Data.colors.t4, modifier = Modifier.size(size * 0.6f))
        }
    }
}

/** The packages of a rule's condition by their names on this phone. */
internal fun appNames(context: Context): (String) -> String = { AppIdentities.name(context, it) ?: it }
