package dev.rivulet.app.ui

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.selection.selectable
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.RadioButton
import androidx.compose.material3.Switch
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
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.navigation.NavHostController
import dev.rivulet.app.logic.Duration
import dev.rivulet.app.logic.Labels
import dev.rivulet.app.logic.Phrase
import dev.rivulet.app.logic.Reroute
import dev.rivulet.app.logic.RuleDraft
import dev.rivulet.app.model.RuleEditing
import dev.rivulet.app.model.RulesModel

/** Sends one destination elsewhere: whether its whole domain goes along, where to, which recent
 * connections would change route, then for a while or into the file. */
@Composable
fun RuleEditScreen(model: RulesModel, nav: NavHostController) {
    val e = model.editing?.takeIf { it.lookup != null && !it.inPlace }
    val back = rememberBack(nav)
    // Nothing being edited: the draft went with the process (the system ended the app while it
    // was in the background); back to where it was asked for.
    if (e == null) LaunchedEffect(Unit) { back.go() }
    val leave = discardGuard(e != null && model.unsaved(e) && !model.committing, back)
    SubScaffold(
        tr(S.change_route_action), nav, onBack = leave, about = model.store,
        bottomBar = { EditBar(if (e == null) EditActions.None else model.rerouteActions(e, back::go), Wash.Bar) },
    ) { padding ->
        val lookup = e?.lookup ?: return@SubScaffold
        LazyColumn(
            contentPadding = PaddingValues(start = 16.dp, end = 16.dp, top = padding.calculateTopPadding() + 8.dp, bottom = padding.calculateBottomPadding() + 16.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            item { Destination(model, e, lookup) }
            item { Target(model, e) }
            if (model.store.runs) item { PreviewBlock(model, e) }
        }
    }
}

/** For a while unless it is asked for good. */
private fun RulesModel.rerouteActions(e: RuleEditing, done: () -> Unit): EditActions {
    val apply = { toFile: Boolean, d: Duration ->
        update { it.copy(toFile = toFile, duration = d) }
        commit(done)
    }
    val writable = writable(e)
    return EditActions(
        shows = change(e) != null, ready = problem(e) == null && previewError == null && (store.runs || writable), title = if (store.runs) HOUR else tr(S.save),
        save = { apply(!store.runs, Duration.Hour) }, discard = done, stays = false,
        apply = if (store.runs) ({ d -> apply(false, d) }) else null, always = if (store.runs && writable) ({ apply(true, Duration.Hour) }) else null,
        message = commitError ?: problem(e) ?: previewError, busy = committing,
    )
}

/** The destination being sent elsewhere, the way it goes now, and whether its whole domain goes along. */
@Composable
private fun Destination(model: RulesModel, e: RuleEditing, lookup: RuleEditing.Lookup) {
    Block(null) {
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
            Text(lookup.host, Modifier.weight(1f), style = MaterialTheme.typography.titleMedium, maxLines = 2, overflow = TextOverflow.Ellipsis)
            lookup.outbound?.let { RouteWords(model.store, it, false) }
        }
        if (!Reroute.isIP(lookup.host)) Column {
            lookup.scopes.forEach { s ->
                val row = lookup.condition(s)
                val on = e.draft.rows.firstOrNull()?.field == row.field
                Row(
                    Modifier.fillMaxWidth().selectable(on, role = Role.RadioButton) { model.updateDraft { it.copy(rows = listOf(row)) } }.heightIn(min = 44.dp),
                    verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp),
                ) {
                    RadioButton(selected = on, onClick = null)
                    Text(
                        when {
                            s == Reroute.Scope.Exact -> Phrase.message("reroute_exact", "host" to lookup.host)
                            lookup.site != null && lookup.site.domains.size > 1 -> Phrase.message("reroute_site", "site" to lookup.site.name)
                            else -> Phrase.message("reroute_domain", "domain" to (lookup.site?.domains?.firstOrNull() ?: lookup.registrable ?: lookup.host))
                        },
                        style = MaterialTheme.typography.bodyLarge, maxLines = 1, overflow = TextOverflow.MiddleEllipsis,
                    )
                }
            }
        }
    }
}

/** Where it goes: an outbound, or reject (optionally without answering). */
@Composable
private fun Target(model: RulesModel, e: RuleEditing) {
    val d = e.draft
    Block(tr(S.route)) {
        Segments(RuleDraft.Action.entries, d.action, { if (it == RuleDraft.Action.Route) tr(S.use_outbound) else tr(S.block) }) { a -> model.updateDraft { it.copy(action = a) } }
        if (d.action == RuleDraft.Action.Route) {
            var choosing by remember { mutableStateOf(false) }
            ChoiceField(tr(S.outbound), d.outbound.ifEmpty { null }?.let { shortName(Labels.outbound(it), model.store.summary.subscriptions) } ?: tr(S.choose_one), open = choosing) { choosing = true }
            if (choosing) ExitSheet(model.store, tr(S.outbound), model.exits, d.outbound, { choosing = false }) { v -> model.updateDraft { it.copy(outbound = v) } }
        } else {
            Row(Modifier.fillMaxWidth().clickable { model.updateDraft { it.copy(drop = !it.drop) } }, verticalAlignment = Alignment.CenterVertically) {
                Text(tr(S.no_response_drop), Modifier.weight(1f))
                Switch(checked = d.drop, onCheckedChange = { on -> model.updateDraft { it.copy(drop = on) } })
            }
        }
        model.problem(e)?.let { Text(it, color = MaterialTheme.colorScheme.onSurfaceVariant) }
    }
}

/** After a destination was sent elsewhere: whether it has answered since, and looking again. */
@Composable
internal fun VerifyRow(model: RulesModel, target: String, modifier: Modifier = Modifier) {
    val v = model.verification?.takeIf { it.target.equals(target, ignoreCase = true) } ?: return
    val colors = Data.colors
    Row(modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
        Text(
            when {
                v.outbound != null -> tr(S.response_received, Labels.outbound(v.outbound))
                v.looked -> tr(S.no_recent_response)
                else -> tr(S.waiting_for_another_visit)
            },
            Modifier.weight(1f), style = MaterialTheme.typography.bodyMedium, maxLines = 1, overflow = TextOverflow.Ellipsis,
            color = if (v.outbound != null) colors.ok else if (v.looked) colors.reject else colors.t3,
        )
        TextButton(onClick = model::verify, enabled = !v.checking) { Text(if (v.checking) tr(S.verifying) else tr(S.check_new_connections)) }
    }
}

/** Which recent connections would change route, as the kernel previews it. */
@Composable
private fun PreviewBlock(model: RulesModel, e: RuleEditing) {
    if (model.problem(e) != null || model.change(e) == null || model.previewError != null) return
    val p = model.preview
    RaisedCard {
        Column(Modifier.fillMaxWidth().padding(16.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text(tr(S.connections_that_will_change_route), Modifier.weight(1f), style = MaterialTheme.typography.titleSmall, color = Data.colors.t2)
                if (p == null) CircularProgressIndicator(Modifier.size(16.dp), strokeWidth = 2.dp)
                else Text("${p.changed.size} / ${p.flows}", style = MaterialTheme.typography.bodyMedium.tabular, color = if (p.changed.isEmpty()) Data.colors.t3 else Data.colors.accentText)
            }
            p?.changed.orEmpty().take(12).forEach { RouteChangeRow(model.store, it) }
            if (p != null && p.changed.size > 12) Caption(tr(S.more_records, p.changed.size - 12))
        }
    }
}
