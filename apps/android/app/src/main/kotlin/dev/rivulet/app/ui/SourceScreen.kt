package dev.rivulet.app.ui

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.outlined.ArrowForward
import androidx.compose.material.icons.outlined.Pending
import androidx.compose.material.icons.outlined.RemoveCircleOutline
import androidx.compose.material.icons.outlined.UnfoldMore
import androidx.compose.material.icons.rounded.Add
import androidx.compose.material.icons.rounded.Cancel
import androidx.compose.material.icons.rounded.Check
import androidx.compose.material.icons.rounded.Warning
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.navigation.NavHostController
import dev.rivulet.app.logic.cachedDownload
import dev.rivulet.app.logic.Cleaning
import dev.rivulet.app.logic.CleaningStep
import dev.rivulet.app.logic.Format
import dev.rivulet.app.logic.ImportPlan
import dev.rivulet.app.logic.Labels
import dev.rivulet.app.logic.Phrase
import dev.rivulet.app.logic.SelectionWhy
import dev.rivulet.app.logic.currentMs
import dev.rivulet.app.logic.failed
import dev.rivulet.app.logic.failure
import dev.rivulet.app.model.SourcesModel
import dev.rivulet.control.ProcessEffect
import dev.rivulet.control.SortOrder
import dev.rivulet.control.get
import dev.rivulet.control.string
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject

/**
 * A node source (the iPhone's `SourceInspector`): its name and where it comes from with a way to
 * update it, then its nodes with the state of its last update, its cleaning steps with what each
 * did (the kernel previewing edited ones), or its settings from the configuration schema.
 * Changes are written into the file; a provider's configuration is made the user's own first.
 */
@Composable
fun SourceScreen(model: SourcesModel, tag: String, nav: NavHostController) {
    val store = model.store
    LaunchedEffect(tag) { if (model.source != tag) model.open(tag) }
    val shown = model.source ?: tag
    val back = rememberBack(nav)
    // What is changed on one tab waits there while another is shown.
    val leave = discardGuard(model.edited && !model.saving, back, model::discard)
    SubScaffold(
        shown, nav, onBack = leave, wash = Wash.Page, about = store,
        bottomBar = {
            EditBar(
                when (model.tab.takeIf { store.editable(shown) }) {
                    SourcesModel.Tab.Settings -> model.settingsActions()
                    SourcesModel.Tab.Cleaning -> model.cleaningActions()
                    else -> EditActions.None
                },
            )
        },
    ) { padding ->
        if (model.file == JsonNull) return@SubScaffold Loading(store.shows, padding)
        Column(Modifier.fillMaxSize().padding(top = padding.calculateTopPadding())) {
            Header(model, shown)
            if (store.editable(shown)) Segments(SourcesModel.Tab.entries, model.tab, { it.title }, Modifier.align(Alignment.CenterHorizontally)) { model.tab = it }
            val list = formPadding(PaddingValues(bottom = padding.calculateBottomPadding()), top = 20.dp)
            when (if (store.editable(shown)) model.tab else SourcesModel.Tab.Nodes) {
                SourcesModel.Tab.Nodes -> SourceNodes(model, shown, list)
                SourcesModel.Tab.Cleaning -> CleaningList(model, shown, list)
                SourcesModel.Tab.Settings -> SourceSettings(model, shown, list) { back.go() }
            }
        }
    }
}

/** The host the subscription comes from, and 更新. */
@Composable
private fun Header(model: SourcesModel, tag: String) {
    val store = model.store
    Row(Modifier.fillMaxWidth().heightIn(min = 44.dp).padding(start = FormMargin, end = 8.dp), verticalAlignment = Alignment.CenterVertically) {
        val host = (Cleaning.source(tag, model.effective) as? JsonObject)?.get("url").string?.let(ImportPlan::host)
        Text(host.orEmpty(), Modifier.weight(1f), style = MaterialTheme.typography.bodyMedium, color = Data.colors.t3, maxLines = 1, overflow = TextOverflow.MiddleEllipsis)
        if (tag in store.sourceUpdating) CircularProgressIndicator(Modifier.padding(12.dp).size(20.dp), strokeWidth = 2.dp)
        else if (!store.localSource(tag)) TextButton(onClick = { store.updateSource(tag) }) { Text(tr(S.update)) }
    }
}

/** A failure in red with its mark (`ErrorLine`). */
@Composable
fun ErrorLine(text: String) {
    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
        Icon(Icons.Rounded.Cancel, contentDescription = null, tint = Data.colors.danger, modifier = Modifier.size(16.dp))
        Text(text, style = MaterialTheme.typography.bodyMedium, color = Data.colors.danger, maxLines = 3, overflow = TextOverflow.Ellipsis)
    }
}

/** The source's state, then its nodes; a tap chooses one, a long press cleans it. */
@Composable
private fun SourceNodes(model: SourcesModel, tag: String, contentPadding: PaddingValues) {
    val store = model.store
    val s = store.subscription(tag)
    val members = store.nodesOf(tag)
    val chosen = store.selected(tag)
    val picks = store.picks && store.isManual(tag)
    val now = System.currentTimeMillis()
    LazyColumn(contentPadding = contentPadding) {
        item(key = "state") {
            FormSection {
                FormValueRow(Phrase.kind("node"), "${s?.nodes ?: members.size}")
                val cached = s?.cachedDownload(now)
                if (cached != null) { FormDivider(); FormRow { Text(cached, color = Data.colors.t3) } }
                else s?.currentMs?.let { FormDivider(); FormValueRow(tr(S.updated), Format.ago(it, now)) }
                s?.nextUpdateMs?.let { FormDivider(); FormValueRow(tr(S.next), Format.until(it, now)) }
                s?.updateIntervalMs?.let { FormDivider(); FormValueRow(tr(S.check_interval), Format.interval(it)) }
                store.sourceChanges[tag]?.let { FormDivider(); FormValueRow(tr(S.last_update), Cleaning.change(it)) }
                if (s != null && s.failed) {
                    FormDivider()
                    FormRow {
                        Column(verticalArrangement = Arrangement.spacedBy(3.dp)) {
                            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                                Icon(Icons.Rounded.Warning, contentDescription = null, tint = Data.colors.reject, modifier = Modifier.size(16.dp))
                                Text(tr(S.update_failed), style = MaterialTheme.typography.bodyLarge, color = Data.colors.t1)
                            }
                            Text(s.failure, style = MaterialTheme.typography.bodyMedium, color = Data.colors.t2)
                        }
                    }
                }
                Cleaning.quota(s?.userinfo)?.let { (used, line) ->
                    FormDivider()
                    FormRow {
                        Text(Phrase.traffic, style = MaterialTheme.typography.bodyLarge, color = Data.colors.t1, modifier = Modifier.weight(1f))
                        Column(horizontalAlignment = Alignment.End, verticalArrangement = Arrangement.spacedBy(4.dp)) {
                            Text(line, style = MaterialTheme.typography.bodyLarge.tabular, color = Data.colors.t3)
                            QuotaBar(used, Modifier.width(120.dp))
                        }
                    }
                }
                s?.skipped.orEmpty().forEach { k -> FormDivider(); FormValueRow(tr(S.skipped_value, Cleaning.skipReason(k.reason)), "${k.count}") }
                SelectionWhy.of(tag, store.facts)?.let { why ->
                    FormDivider()
                    FormValueRow(tr(S.choose_action), why.text)
                    why.lost?.let { FormDivider(); FormValueRow(tr(S.no_longer_present_status), Cleaning.short(it, tag), valueColor = Data.colors.temporary) }
                }
            }
        }
        item(key = "gap") { Spacer(Modifier.height(20.dp)) }
        item(key = "members") {
            FormSection(
                header = Phrase.kind("node"),
                headerTrailing = {
                    if (store.runs) TextButton(onClick = { store.test(listOf(tag)) }, enabled = store.status.isOpen && members.isNotEmpty()) { Text(Phrase.test) }
                },
            ) {
                members.forEachIndexed { i, m ->
                    if (i > 0) FormDivider()
                    Pressable(
                        menu = { close ->
                            if (store.editable(tag)) MenuItem(tr(S.rename_more)) { close(); model.cleanNode(m, rename = true) }
                            if (store.editable(tag)) MenuItem(tr(S.exclude_from_subscription)) { close(); model.cleanNode(m, rename = false) }
                            if (store.runs) MenuItem(Phrase.test) { close(); store.test(listOf(m)) }
                        },
                    ) { press ->
                        FormRow(onClick = if (picks) ({ store.select(tag, m) }) else press, onLongClick = press) {
                            if (picks) Icon(Icons.Rounded.Check, contentDescription = if (m == chosen) tr(S.select) else null, tint = if (m == chosen) Data.colors.accent else androidx.compose.ui.graphics.Color.Transparent, modifier = Modifier.size(20.dp))
                            Text(Cleaning.short(store.memberName(m), tag), style = MaterialTheme.typography.bodyLarge, color = Data.colors.t1, maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f))
                            if (store.runs) Box(Modifier.clip(RoundedCornerShape(6.dp)).clickable(enabled = store.status.isOpen && m !in store.testing, onClickLabel = tr(S.test_latency, m)) { store.test(listOf(m)) }.padding(2.dp)) {
                                LatencyLabel(store.latency(m), testing = m in store.testing)
                            }
                        }
                    }
                }
            }
        }
    }
}

/** A label and its value on one line. */
@Composable
internal fun Figure(label: String, value: String, color: androidx.compose.ui.graphics.Color = MaterialTheme.colorScheme.onSurface) {
    Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
        Text(label, color = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.weight(1f))
        Text(value, color = color, style = MaterialTheme.typography.bodyLarge.tabular, maxLines = 1, overflow = TextOverflow.Ellipsis)
    }
}

/** The source's steps in order, each with what it did; steps are added, changed, moved and
 * removed, then written into the file from the last section. */
@Composable
private fun CleaningList(model: SourcesModel, tag: String, contentPadding: PaddingValues) {
    val effects = model.effects(tag)
    val steps = model.cleaning
    var adding by remember { mutableStateOf(false) }
    LazyColumn(contentPadding = contentPadding) {
        if (steps.isEmpty()) {
            item(key = "none") {
                FormSection { FormRow { Text(tr(S.none_label), style = MaterialTheme.typography.bodyLarge, color = Data.colors.t3) } }
                Spacer(Modifier.height(36.dp))
            }
        }
        steps.forEachIndexed { i, step ->
            item(key = "step:$i") {
                StepSection(
                    step, i, steps.size, effects.getOrNull(i),
                    set = { next -> model.editCleaning(steps.toMutableList().also { it[i] = next }) },
                    move = { to -> model.editCleaning(steps.toMutableList().also { it.add(to, it.removeAt(i)) }) },
                    remove = { model.editCleaning(steps.filterIndexed { j, _ -> j != i }) },
                )
                Spacer(Modifier.height(36.dp))
            }
        }
        item(key = "add") {
            FormSection {
                FormRow {
                    Box {
                        Row(
                            Modifier.clip(RoundedCornerShape(6.dp)).clickable { adding = true }.padding(vertical = 4.dp),
                            verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp),
                        ) {
                            Icon(Icons.Rounded.Add, contentDescription = null, tint = Data.colors.accent, modifier = Modifier.size(20.dp))
                            Text(tr(S.add_step), style = MaterialTheme.typography.bodyLarge, color = Data.colors.accent)
                        }
                        Menu(expanded = adding, onDismissRequest = { adding = false }) {
                            CleaningStep.Kind.entries.forEach { k ->
                                DropdownMenuItem(text = { Text(k.title) }, onClick = { adding = false; model.editCleaning(steps + CleaningStep(k)) })
                            }
                        }
                    }
                }
            }
        }
    }
}

private fun SourcesModel.cleaningActions() = EditActions(
    shows = cleaningEdited || error != null, ready = cleaningEdited && fromFile && cleaning.none { it.problem != null }, save = ::saveCleaning,
    discard = ::resetCleaning, message = error ?: previewError, busy = saving,
)

/** One step: its number and kind, what it did, its fields, and moving or removing it. */
@Composable
private fun StepSection(step: CleaningStep, index: Int, count: Int, effect: ProcessEffect?, set: (CleaningStep) -> Unit, move: (Int) -> Unit, remove: () -> Unit) {
    var menu by remember { mutableStateOf(false) }
    var names by remember { mutableStateOf(false) }
    FormSection {
        FormRow {
            NumberBadge(index + 1)
            PlainPicker(step.kind.title, CleaningStep.Kind.entries.map { it.name to it.title }) { k ->
                val kind = CleaningStep.Kind.valueOf(k)
                if (kind != step.kind) set(step.of(kind))
            }
            Spacer(Modifier.weight(1f))
            when {
                effect != null -> Text(Cleaning.effect(effect), style = MaterialTheme.typography.bodyLarge.tabular, color = Data.colors.t3)
                step.problem != null -> Text(step.problem!!, style = MaterialTheme.typography.bodyLarge, color = Data.colors.reject, maxLines = 1)
            }
            Box {
                Box(Modifier.size(28.dp).clip(CircleShape).clickable(onClickLabel = tr(S.more)) { menu = true }, contentAlignment = Alignment.Center) {
                    Icon(Icons.Outlined.Pending, contentDescription = null, tint = Data.colors.accent, modifier = Modifier.size(22.dp))
                }
                Menu(expanded = menu, onDismissRequest = { menu = false }) {
                    DropdownMenuItem(text = { Text(tr(S.move_up)) }, enabled = index > 0, onClick = { menu = false; move(index - 1) })
                    DropdownMenuItem(text = { Text(tr(S.move_down)) }, enabled = index < count - 1, onClick = { menu = false; move(index + 1) })
                    Hairline()
                    DropdownMenuItem(text = { Text(tr(S.delete_action), color = Data.colors.danger) }, onClick = { menu = false; remove() })
                }
            }
        }
        when (step.kind) {
            CleaningStep.Kind.Include, CleaningStep.Kind.Exclude -> {
                FormDivider()
                FormRow { InlineText(step.pattern, tr(S.hong_kong_hk), Modifier.weight(1f), align = TextAlign.Start, mono = true) { set(step.copy(pattern = it)) } }
            }
            CleaningStep.Kind.Rename -> {
                step.renames.forEachIndexed { i, (pattern, replace) ->
                    FormDivider()
                    FormRow {
                        InlineText(pattern, tr(S.hong_kong), Modifier.weight(1f), align = TextAlign.Start, mono = true) { v -> set(step.copy(renames = step.renames.toMutableList().also { it[i] = v to replace })) }
                        Icon(Icons.AutoMirrored.Outlined.ArrowForward, contentDescription = null, tint = Data.colors.t3, modifier = Modifier.size(16.dp))
                        InlineText(replace, "HK", Modifier.weight(1f), align = TextAlign.Start, mono = true) { v -> set(step.copy(renames = step.renames.toMutableList().also { it[i] = pattern to v })) }
                        Box(
                            Modifier.size(28.dp).clip(CircleShape).clickable(enabled = step.renames.size > 1, onClickLabel = tr(S.remove_substitution)) { set(step.copy(renames = step.renames.filterIndexed { j, _ -> j != i })) },
                            contentAlignment = Alignment.Center,
                        ) {
                            Icon(Icons.Outlined.RemoveCircleOutline, contentDescription = null, tint = if (step.renames.size > 1) Data.colors.accent else Data.colors.t4, modifier = Modifier.size(22.dp))
                        }
                    }
                }
                FormDivider()
                FormRow(onClick = { set(step.copy(renames = step.renames + ("" to ""))) }) {
                    Icon(Icons.Rounded.Add, contentDescription = null, tint = Data.colors.accent, modifier = Modifier.size(22.dp))
                    Text(tr(S.replace), style = MaterialTheme.typography.bodyLarge, color = Data.colors.accent)
                }
                val changed = Cleaning.renamed(effect)
                if (changed.isNotEmpty()) {
                    FormDivider()
                    DisclosureRow(tr(S.before_and_after), names) { names = !names }
                    if (names) {
                        Column(Modifier.padding(start = FormInset, end = FormInset, bottom = 12.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                            changed.forEach { (before, after) ->
                                Row(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically) {
                                    Text(before, style = MaterialTheme.typography.bodyMedium, color = Data.colors.t3, modifier = Modifier.weight(1f), maxLines = 1, overflow = TextOverflow.Ellipsis)
                                    Icon(Icons.AutoMirrored.Outlined.ArrowForward, contentDescription = null, tint = Data.colors.t4, modifier = Modifier.size(12.dp))
                                    Text(after, style = MaterialTheme.typography.bodyMedium, color = Data.colors.t1, modifier = Modifier.weight(1f), maxLines = 1, overflow = TextOverflow.Ellipsis)
                                }
                            }
                        }
                    }
                }
            }
            CleaningStep.Kind.Sort -> {
                FormDivider()
                FormRow {
                    Text(tr(S.order), style = MaterialTheme.typography.bodyLarge, color = Data.colors.t1)
                    Segments(listOf<SortOrder>(SortOrder.Name, SortOrder.Original), step.order ?: SortOrder.Name, { if (it == SortOrder.Name) tr(S.name_label) else tr(S.original_order) }) { set(step.copy(order = it)) }
                }
            }
            CleaningStep.Kind.Dedupe -> Unit
        }
    }
}

/** A step's number in a small grey square (`NumberBadge`). */
@Composable
private fun NumberBadge(n: Int) {
    Box(Modifier.size(width = 26.dp, height = 22.dp).clip(RoundedCornerShape(5.dp)).background(Data.colors.fill), contentAlignment = Alignment.Center) {
        Text("$n", style = MaterialTheme.typography.labelMedium.tabular, color = Data.colors.t3)
    }
}

/** A choice shown as its value and up-down chevrons, label hidden (`Picker` with `labelsHidden`). */
@Composable
private fun PlainPicker(shown: String, options: List<Pair<String, String>>, pick: (String) -> Unit) {
    var open by remember { mutableStateOf(false) }
    Box {
        Row(
            Modifier.clip(RoundedCornerShape(6.dp)).clickable { open = true }.padding(horizontal = 6.dp, vertical = 4.dp),
            verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(4.dp),
        ) {
            Text(shown, style = MaterialTheme.typography.bodyLarge, color = Data.colors.t3)
            Icon(Icons.Outlined.UnfoldMore, contentDescription = null, tint = Data.colors.t3, modifier = Modifier.size(16.dp))
        }
        Menu(expanded = open, onDismissRequest = { open = false }) {
            options.forEach { (key, title) -> DropdownMenuItem(text = { Text(title) }, onClick = { open = false; pick(key) }) }
        }
    }
}

/** Whether the settings name the source and say where it is. */
private val JsonObject.complete: Boolean
    get() = this["name"].string.orEmpty().let { it.isNotEmpty() && '/' !in it } &&
        if (this["type"].string == "remote") ImportPlan.address(this["url"].string.orEmpty()) != null else !this["path"].string.isNullOrEmpty()

private fun SourcesModel.settingsActions(): EditActions {
    val now = settings ?: return EditActions.None
    return EditActions(
        shows = settingsEdited || settingsError != null, ready = settingsEdited && now.complete, save = ::saveSettings, discard = ::resetSettings,
        message = settingsError ?: if (now["type"].string == "remote") ImportPlan.addressProblem(now["url"].string.orEmpty()) else null, busy = saving,
    )
}

/** The source's own settings from the configuration schema, and removing it. A source the file
 * does not have cannot be changed. */
@Composable
private fun SourceSettings(model: SourcesModel, tag: String, contentPadding: PaddingValues, deleted: () -> Unit) {
    var deleting by remember { mutableStateOf(false) }
    val original = model.sourceValue(tag)
    val draft = model.settings
    if (original == null || draft == null) {
        Box(Modifier.fillMaxSize().padding(contentPadding), contentAlignment = Alignment.TopCenter) { Text(tr(S.not_in_the_configuration_file), color = Data.colors.t3) }
        return
    }
    val takenBy = model.settingsGroups
    val remote = draft["type"].string == "remote"
    fun text(key: String) = draft[key].string.orEmpty()
    val put = model::setSetting
    LazyColumn(contentPadding = contentPadding) {
        item(key = "fields") {
            // The iPhone's form: a field's value with its prompt, a choice with its label.
            FormSection {
                FieldRowText("", text("name"), tr(S.name)) { put("name", it) }
                FormDivider()
                if (remote) {
                    FieldRowText("", text("url"), "https://", keyboard = KeyboardOptions(keyboardType = KeyboardType.Uri)) { put("url", it) }
                    FormDivider()
                    val interval = text("update_interval")
                    // What the provider asks for, which shows while it is in use.
                    val given = model.store.subscription(tag)?.updateIntervalMs?.takeIf { original["update_interval"] == null }
                    val intervals = listOf("" to listOfNotNull(tr(S.default_label), given?.let(Format::interval)).joinToString(" · ")) + INTERVALS + listOfNotNull((interval to interval).takeIf { interval.isNotEmpty() && INTERVALS.none { it.first == interval } })
                    PickerRow(tr(S.check_interval), intervals.first { it.first == interval }.second, intervals, interval) { put("update_interval", it) }
                    FormDivider()
                    val detour = text("download_detour")
                    val detours = listOf("" to tr(S.use_rules)) + model.referable(tag).filter { it != "block" }.map { it to Labels.outbound(it) }
                    PickerRow(tr(S.download_via), detours.firstOrNull { it.first == detour }?.second ?: detour, detours, detour) { put("download_detour", it) }
                    FormDivider()
                    FieldRowText("", text("user_agent"), tr(S.default_mihomo_compatible)) { put("user_agent", it) }
                } else {
                    FieldRowText("", text("path"), tr(S.files)) { put("path", it) }
                }
            }
        }
        if (takenBy.isNotEmpty()) item(key = "groups") {
            Spacer(Modifier.height(20.dp))
            FormHeader(tr(S.in_these_groups), small = true)
            FormSection {
                Rows(takenBy.keys.toList()) { g -> ToggleRow(g, takenBy[g] == true) { v -> model.setGroup(g, v) } }
            }
        }
        item(key = "delete") {
            Spacer(Modifier.height(36.dp))
            FormSection { DestructiveRow(tr(S.delete_this_source)) { deleting = true } }
        }
    }
    if (deleting) DeleteSourceDialog(model, tag, { deleting = false }) { model.deleteSource(tag, deleted) }
}

/** Asks before a source goes, saying what goes with it or what has to be changed first. */
@Composable
internal fun DeleteSourceDialog(model: SourcesModel, tag: String, close: () -> Unit, delete: () -> Unit) {
    val removal = model.removal(tag)
    AlertDialog(
        onDismissRequest = close,
        title = { Text(tr(S.delete_source, tag)) },
        text = { Text(removal?.says ?: Phrase.message("remove_nodes")) },
        confirmButton = {
            if (removal?.places.isNullOrEmpty()) TextButton(onClick = { close(); delete() }) { Text(tr(S.delete_action), color = Data.colors.danger) }
        },
        dismissButton = { TextButton(onClick = close) { Text(tr(S.cancel)) } },
    )
}

/** How often a remote source is checked, as the iPhone offers it. */
private val INTERVALS get() = listOf("6h" to tr(S.hours), "12h" to tr(S.twelve_hours), "1d" to tr(S.day), "3d" to tr(S.days), "7d" to tr(S.seven_days))
