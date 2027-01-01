package dev.rivulet.app.ui

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import androidx.compose.animation.animateContentSize
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.animateScrollBy
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.Timer
import androidx.compose.material.icons.rounded.Check
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.saveable.Saver
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.navigation.NavHostController
import dev.rivulet.app.logic.FlowRow
import dev.rivulet.app.logic.Format
import dev.rivulet.app.logic.RuleDraft
import dev.rivulet.app.logic.RuleNoting
import dev.rivulet.app.logic.RuleOrigin
import dev.rivulet.app.logic.RuleText
import dev.rivulet.app.model.RuleAdding
import dev.rivulet.app.model.RuleEditing
import dev.rivulet.app.model.RuleSetEditor
import dev.rivulet.app.model.RulesModel
import dev.rivulet.app.model.appsRow
import dev.rivulet.app.model.canKeep
import dev.rivulet.app.model.choose
import dev.rivulet.app.model.dismiss
import dev.rivulet.app.model.end
import dev.rivulet.app.model.leave
import dev.rivulet.app.model.pack
import dev.rivulet.app.model.place
import dev.rivulet.app.model.placeText
import dev.rivulet.app.model.ruleTitle
import dev.rivulet.app.model.shown
import dev.rivulet.app.model.type
import dev.rivulet.app.model.unpack
import dev.rivulet.app.model.write
import dev.rivulet.app.model.writes
import java.text.NumberFormat
import kotlinx.coroutines.delay

/** What a page over the rules is about: one rule, a comment, or a rule set. */
private sealed interface Subject {
    data class Rule(val edit: RuleEditing) : Subject

    data class Comment(val note: RuleNoting) : Subject

    data class Set(val editor: RuleSetEditor) : Subject
}

private val RulesModel.subject: Subject?
    get() = noting?.let(Subject::Comment) ?: setEditor?.let(Subject::Set) ?: editing?.takeIf { it.inPlace }?.let(Subject::Rule)

/** What was on the page when the system ended the app, until the model has it again. */
private class Kept(text: String?) {
    var text by mutableStateOf(text)
}

/**
 * A rule, or one being added, a comment above or below rules, or a rule set (the iPhone's
 * `RuleEditor`): opening it changes nothing, and what is changed waits for 保存. [look] shows the
 * connections of a rule to one site.
 */
@Composable
internal fun RulePage(model: RulesModel, models: PageModels, nav: NavHostController, pickApps: (Long) -> Unit, look: (FlowRow) -> Unit) {
    val back = rememberBack(nav)
    val kept = rememberSaveable(model, saver = Saver({ model.pack().orEmpty() }, { Kept(it) })) { Kept(null) }
    LaunchedEffect(kept) {
        kept.text?.let(model::unpack)
        kept.text = null
    }
    LaunchedEffect(model.store.configVersion, model.store.status.isOpen) { model.load() }
    WhileShown(model) { model.follow() }
    val now = model.subject
    // While it slides away it is what it was at last.
    val last = remember { arrayOf(now) }
    if (now != null) last[0] = now
    if (now == null && kept.text == null && model.kept == null) LaunchedEffect(Unit) { back.go() }
    val leave = { model.leave { model.dismiss(); back.go() } }
    val context = LocalContext.current
    val names = appNames(context)
    var deleting by remember { mutableStateOf<RuleOrigin?>(null) }
    val shown = last[0]
    val origin = remember { arrayOf<RuleOrigin?>(null) }
    model.shown?.let { origin[0] = it }
    // Those of the rule until they were read again.
    val recent = remember { arrayOf<List<FlowRow>?>(null) }
    model.recent?.let { recent[0] = it }
    SubScaffold(
        when (shown) {
            is Subject.Rule -> if (shown.edit.isNew) tr(S.add_rule) else origin[0]?.let { ruleTitle(it, names) }.orEmpty()
            is Subject.Comment -> RuleText.ui(if (shown.note.was.isEmpty()) "add_note" else "edit_note")
            is Subject.Set -> shown.editor.name ?: tr(S.add_rule_set)
            null -> ""
        },
        nav, onBack = leave, about = model.store, wash = Wash.Page,
        bottomBar = {
            when (shown) {
                is Subject.Rule -> EditBar(model.ruleActions(shown.edit))
                is Subject.Comment -> EditBar(model.noteActions())
                is Subject.Set -> EditBar(model.setActions())
                null -> Unit
            }
        },
    ) { padding ->
        when (shown) {
            is Subject.Rule -> LazyColumn(state = rememberRouteInSight(shown.edit.draft, padding), contentPadding = formPadding(padding, top = 12.dp), verticalArrangement = Arrangement.spacedBy(20.dp)) {
                if (shown.edit.isNew) addition(model, shown.edit, pickApps, names) else facts(model, shown.edit.draft, origin[0], recent[0], pickApps, look) { deleting = it }
            }
            is Subject.Comment -> Comment(model, shown.note, padding)
            is Subject.Set -> RuleSetForm(model, shown.editor, padding)
            null -> Unit
        }
    }
    RuleLeaving(model, leave)
    deleting?.let { o -> DeleteRule(model, o, deleted = { model.dismiss() }) { deleting = null } }
}

/** The list of a rule's page: once another way is chosen, the bar that comes up is not over it. */
@Composable
private fun rememberRouteInSight(d: RuleDraft, padding: PaddingValues): LazyListState {
    val list = rememberLazyListState()
    val bars by rememberUpdatedState(with(LocalDensity.current) { (padding.calculateBottomPadding() + 12.dp).roundToPx() })
    val opened = remember { listOf(d.action, d.outbound, d.drop) }
    val now = listOf(d.action, d.outbound, d.drop)
    LaunchedEffect(now) {
        if (now == opened) return@LaunchedEffect
        delay(BAR_MS + 30L)
        val row = list.layoutInfo.visibleItemsInfo.firstOrNull { it.key == "route" } ?: return@LaunchedEffect
        val under = row.offset + row.size - (list.layoutInfo.viewportEndOffset - bars)
        if (under > 0) list.animateScrollBy(under.toFloat())
    }
    return list
}

private fun LazyListScope.facts(model: RulesModel, d: RuleDraft, o: RuleOrigin?, recent: List<FlowRow>?, pickApps: (Long) -> Unit, look: (FlowRow) -> Unit, delete: (RuleOrigin) -> Unit) {
    val temporary = o?.overlay != null
    item(key = "words") {
        Column {
            o?.let { Standing(model, it) }
            FormSection { RuleWords(model, d, commented = !temporary && (model.writes || d.comment.isNotEmpty()), writes = model.writes) }
        }
    }
    item(key = "conditions") { RuleConditions(model, d, pickApps) }
    item(key = "route") { FormSection { RouteRow(model, d) } }
    item(key = "more") {
        RuleMore {
            if (temporary) RuleLasts(model, d, o.overlay.expiresAtMs, model.canKeep(o))
            RuleSwitch(tr(S.resolve_domain_first), d.resolve) { on -> model.write { it.copy(resolve = on) } }
            if (!temporary) RuleSwitch(tr(S.disable), d.disabled) { on -> model.write { it.copy(disabled = on) } }
            RuleReach(model)
        }
    }
    if (o == null) return
    if (model.store.runs && model.store.status.isOpen) {
        // Taking the rule out stands under what the kernel tells last, and is not moved by it.
        if (recent == null) return
        item(key = "hits") { Hits(model, o, recent, look) }
    }
    item(key = "remove") {
        when {
            temporary -> FormSection { DestructiveRow(tr(S.undo_temporary_rule)) { model.leave { model.end(o); model.dismiss() } } }
            model.writes -> FormSection { DestructiveRow(tr(S.delete_this_rule)) { delete(o) } }
            model.store.runs -> FormSection { DestructiveRow(tr(S.remove_for_hour)) { delete(o) } }
        }
    }
}

/** Where a rule stands and what is unusual about it, in one quiet line. */
@Composable
private fun Standing(model: RulesModel, o: RuleOrigin) = Row(Modifier.padding(bottom = 6.dp), verticalAlignment = Alignment.CenterVertically) {
    val finding = model.shadowed[o.index]?.takeIf { !o.disabled }?.let(RuleText::finding)
    Text(
        listOfNotNull(tr(S.rule, o.index + 1), tr(S.disabled_status).takeIf { o.disabled }, finding).joinToString(" · "), Modifier.weight(1f, fill = false).padding(start = FormInset),
        style = MaterialTheme.typography.labelSmall.copy(fontWeight = FontWeight.SemiBold), color = Data.colors.t4,
    )
    o.overlay?.let {
        val until = it.expiresAtMs?.let { at -> tr(S.expiry_time, Format.until(at, model.now)) } ?: tr(S.temporary_label)
        Icon(Icons.Outlined.Timer, contentDescription = null, Modifier.padding(start = 8.dp, end = 3.dp).size(13.dp), tint = Data.colors.temporary)
        Text(until, style = MaterialTheme.typography.labelSmall, color = Data.colors.temporary, maxLines = 1)
    }
}

/** How often it matched, when last, and the latest connections that did. */
@Composable
private fun Hits(model: RulesModel, o: RuleOrigin, recent: List<FlowRow>, look: (FlowRow) -> Unit) = Column {
    val hit = model.hit(o)
    FormHeader(tr(S.matches), small = true)
    FormSection(Modifier.animateContentSize()) {
        // Until the kernel has said it, not that there was none.
        val known = model.hits != null
        PairRow(tr(S.count)) { Figure(if (known) NumberFormat.getIntegerInstance(dev.rivulet.app.Language.locale).format(hit?.hits ?: 0) else "") }
        FormDivider()
        PairRow(tr(S.last)) { Figure(if (known) hit?.lastHitMs?.let { Format.ago(it, model.now) } ?: tr(S.never_matched) else "") }
        recent.forEach { row ->
            FormDivider()
            FormRow(onClick = { look(row) }) {
                Text(row.host, Modifier.weight(1f), style = MaterialTheme.typography.bodyLarge, color = Data.colors.t1, maxLines = 1, overflow = TextOverflow.MiddleEllipsis)
                Figure(Format.ago(row.endedMs ?: row.startedMs, model.now))
            }
        }
    }
}

// MARK: Adding

/** A new rule: what it is about, then where that goes. */
private fun LazyListScope.addition(model: RulesModel, e: RuleEditing, pickApps: (Long) -> Unit, names: (String) -> String) {
    val adding = model.adding ?: RuleAdding()
    if (adding.what == RuleAdding.What.Other) item(key = "conditions") { RuleConditions(model, e.draft, pickApps) }
    else {
        item(key = "about") { About(model, adding, e.draft, pickApps, names) }
        val apps = adding.what == RuleAdding.What.App
        if (apps || adding.what == RuleAdding.What.Site) {
            val typed = adding.typed.trim().lowercase()
            val taken = e.draft.rows.flatMap { it.values }
            val listed = (if (apps) adding.apps else adding.sites).orEmpty()
            val shown = listed.filter { typed.isEmpty() || it.value in taken || it.value.lowercase().contains(typed) || it.title.lowercase().contains(typed) }.take(5)
            if (shown.isNotEmpty()) item(key = "lately") {
                Column {
                    FormHeader(tr(S.recent_connections), small = true)
                    FormSection { Rows(shown) { c -> Lately(c, if (apps) names(c.value) else c.title, apps, c.value in taken) { model.choose(c) } } }
                }
            }
        }
    }
    item(key = "route") {
        FormSection {
            RouteRow(model, e.draft)
            FormDivider()
            val at = (e.kind as? RuleEditing.Kind.New)?.at ?: model.list.size
            val places = setOf(0, adding.natural ?: model.list.size, at, model.list.size).sorted()
            PickRow(tr(S.position), model.placeText(at, names), places.map { "$it" to model.placeText(it, names) }, "$at", oneLine = true) { model.place(it.toInt()) }
        }
    }
    item(key = "more") {
        RuleMore {
            FormDivider()
            RuleWords(model, e.draft, commented = model.writes)
            RuleSwitch(tr(S.resolve_domain_first), e.draft.resolve) { on -> model.write { it.copy(resolve = on) } }
            RuleReach(model)
        }
    }
}

@Composable
private fun About(model: RulesModel, adding: RuleAdding, d: RuleDraft, pickApps: (Long) -> Unit, names: (String) -> String) = Column {
    // Back from the apps with none chosen, there is nothing to ask about.
    LaunchedEffect(Unit) { if (d.rows.isNotEmpty() && d.rows.all { it.values.isEmpty() }) model.write { it.copy(rows = emptyList()) } }
    FormSection {
        FormRow { Segments(RuleAdding.What.usual, adding.what, { it.label }, Modifier.fillMaxWidth()) { model.choose(it) } }
        FormDivider()
        when (adding.what) {
            RuleAdding.What.Site -> Entry(tr(S.domain_or_ip), adding.typed, "example.com", keyboard = KeyboardType.Uri) { model.type(it) }
            RuleAdding.What.App -> PairRow(adding.what.label, { pickApps(model.appsRow()) }) {
                Chosen(d.rows.flatMap { it.values }.joinToString(Format.listSeparator, transform = names).ifEmpty { tr(S.choose_one) })
            }
            RuleAdding.What.RuleSet -> PickRow(adding.what.label, adding.typed.ifEmpty { tr(S.choose_one) }, model.ruleSets.map { it.name to it.name }, adding.typed) { model.type(it) }
            RuleAdding.What.Protocol -> {
                val all = RuleAdding.Known.all
                PickRow(
                    adding.what.label, adding.typed.ifEmpty { tr(S.choose_one) },
                    all.flatMapIndexed { i, part -> (if (i > 0) listOf(null) else emptyList()) + part.map { it.title to it.title } }, adding.typed,
                    detail = { title -> all.flatten().firstOrNull { it.title == title }?.detail },
                ) { key -> all.flatten().firstOrNull { it.title == key }?.let { model.choose(it) } }
            }
            RuleAdding.What.Other -> Unit
        }
    }
    Box(Modifier.align(Alignment.End).padding(top = 2.dp, end = 8.dp).clickable { model.choose(RuleAdding.What.Other) }) {
        Text(RuleText.ui("other"), Modifier.padding(horizontal = 12.dp, vertical = 10.dp), style = MaterialTheme.typography.bodySmall, color = Data.colors.t3)
    }
}

/** Something lately connected, to choose instead of typing it. */
@Composable
private fun Lately(c: RuleAdding.Choice, title: String, app: Boolean, on: Boolean, choose: () -> Unit) = FormRow(onClick = choose) {
    if (app) AppIcon(c.value, 32.dp)
    val beside = if (app) c.value.takeIf { it != title } else c.detail
    Text(title, if (app && beside != null) Modifier else Modifier.weight(1f), style = MaterialTheme.typography.bodyLarge, color = Data.colors.t1, maxLines = 1, overflow = TextOverflow.MiddleEllipsis)
    if (beside != null && app) Text(
        beside, Modifier.weight(1f).padding(start = 8.dp), style = MaterialTheme.typography.bodySmall, color = Data.colors.t3,
        maxLines = 1, overflow = TextOverflow.MiddleEllipsis, textAlign = TextAlign.End,
    ) else beside?.let { Figure(it) }
    if (on) Icon(Icons.Rounded.Check, contentDescription = tr(S.selection_active), Modifier.size(20.dp), tint = Data.colors.accentText)
}

// MARK: Comments

@Composable
private fun Comment(model: RulesModel, note: RuleNoting, padding: PaddingValues) {
    val focus = remember { FocusRequester() }
    LaunchedEffect(Unit) { runCatching { focus.requestFocus() } }
    LazyColumn(contentPadding = formPadding(padding, top = 12.dp)) {
        item(key = "note") {
            FormSection {
                InlineText(
                    note.text, RuleText.ui("add_note"), Modifier.fillMaxWidth().padding(horizontal = FormInset, vertical = 14.dp).focusRequester(focus), align = TextAlign.Start,
                    lines = 3, label = tr(S.comment), keyboard = KeyboardOptions.Default, onChange = model::write,
                )
            }
        }
    }
}
