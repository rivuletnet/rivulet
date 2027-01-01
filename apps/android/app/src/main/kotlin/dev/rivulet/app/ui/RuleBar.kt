package dev.rivulet.app.ui

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import dev.rivulet.app.logic.RuleText
import dev.rivulet.app.model.RuleEditing
import dev.rivulet.app.model.RulesModel
import dev.rivulet.app.model.Saving
import dev.rivulet.app.model.addable
import dev.rivulet.app.model.dirty
import dev.rivulet.app.model.discard
import dev.rivulet.app.model.discardAndLeave
import dev.rivulet.app.model.discardNote
import dev.rivulet.app.model.dismiss
import dev.rivulet.app.model.leave
import dev.rivulet.app.model.savable
import dev.rivulet.app.model.save
import dev.rivulet.app.model.saveAndLeave
import dev.rivulet.app.model.saveNote
import dev.rivulet.app.model.saveSet
import dev.rivulet.app.model.saving
import dev.rivulet.app.model.shown
import dev.rivulet.app.model.stay
import dev.rivulet.app.model.unsaved
import dev.rivulet.app.model.writes
import kotlinx.coroutines.launch

/** For the rule [e], as it is or as it was when its page began to leave. */
internal fun RulesModel.ruleActions(e: RuleEditing): EditActions {
    val live = editing?.inPlace == true
    // One that is temporary already is changed where it is.
    val either = store.runs && shown?.overlay == null
    val writes = !either || writes && (e.isNew || change(e)?.write != null)
    // Nothing is wrong with a new rule that is not finished yet.
    val unfinished = e.isNew && (!addable || e.draft.outbound.isEmpty() && e.draft.action == dev.rivulet.app.logic.RuleDraft.Action.Route)
    return EditActions(
        shows = e.isNew || live && dirty, ready = live && savable(e), title = if (!writes) HOUR else if (e.isNew) tr(S.add_action) else tr(S.save),
        save = { save(Saving(writes)) }, discard = if (live && dirty) ({ discard() }) else null,
        // Only the file has comments.
        apply = if (either && e.draft.comment == original?.comment.orEmpty()) ({ d -> save(Saving(false, d)) }) else null,
        stays = !e.isNew, message = commitError ?: previewError ?: if (unfinished) null else problem(e), busy = committing || store.managedBusy,
    )
}

internal fun RulesModel.noteActions(): EditActions {
    val changed = noting?.changed == true
    return EditActions(shows = changed, ready = changed, save = ::saveNote, discard = if (changed) ::discardNote else null, stays = false, message = noting?.error, busy = notingBusy)
}

internal fun RulesModel.setActions(): EditActions {
    val editor = setEditor ?: return EditActions.None
    val new = editor.name == null
    return EditActions(
        shows = editor.ready && (new || editor.changed), ready = editor.changed && editor.problem == null, save = ::saveSet, title = if (new) tr(S.add_action) else tr(S.save),
        discard = if (editor.changed) ({ if (new) dismiss() else editor.discard() }) else null,
        stays = !new, message = editor.error ?: editor.problem.takeIf { editor.changed }, busy = editor.busy,
    )
}

/** What becomes of a page with changes when something else is asked for, by who is asked: the arrow
 * and the back gesture here, the tabs through [Holds]. */
@Composable
internal fun RuleLeaving(model: RulesModel, leave: () -> Unit) {
    val holds = model.unsaved || model.saving
    BackHandler(enabled = holds) { leave() }
    Holds(holds) { next -> model.leave { model.dismiss(); next() } }
    val asks = model.leaving != null && !model.saving && model.confirmingAll == null
    if (asks) {
        val set = model.setEditor
        val note = model.noting?.takeIf { it.changed }
        val e = model.editing
        val new = note == null && if (set != null) set.name == null else e?.isNew == true
        val able = when {
            note != null -> true
            set != null -> set.changed && set.problem == null && !set.busy
            else -> e != null && model.savable(e)
        }
        val writes = note != null || set != null || e == null || !model.store.runs || model.shown?.overlay != null || model.writes && model.writable(e)
        val context = androidx.compose.ui.platform.LocalContext.current
        ChoiceSheet(
            when {
                note != null -> RuleText.ui(if (note.was.isEmpty()) "new_note_prompt" else "note_prompt")
                new -> RuleText.ui(if (set == null) "rule_prompt" else "set_prompt")
                else -> RuleText.ui("changed", "name" to (set?.name ?: model.shown?.let { dev.rivulet.app.model.ruleTitle(it, appNames(context)) }.orEmpty()))
            },
            listOfNotNull(
                SheetChoice(if (!writes) HOUR else if (new) tr(S.add_action) else tr(S.save), SheetChoice.Kind.Main, model::saveAndLeave).takeIf { able },
                SheetChoice(if (new) tr(S.don_t_add) else tr(S.don_t_save), SheetChoice.Kind.Danger, model::discardAndLeave),
            ),
            cancel = tr(S.keep_editing), dismiss = model::stay,
        )
    }
    model.confirmingAll?.let { how ->
        ChoiceSheet(
            RuleText.ui("all_prompt"),
            listOf(SheetChoice(tr(S.continue_action), SheetChoice.Kind.Main) { model.save(how, sure = true) }), dismiss = model::stay,
        )
    }
}

internal class SheetChoice(val title: String, val kind: Kind, val go: () -> Unit) {
    enum class Kind { Main, Plain, Danger }
}

/** Asks from the bottom of the screen, one thing under the other; [dismiss] is only for leaving it
 * unanswered. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun ChoiceSheet(title: String, choices: List<SheetChoice>, cancel: String = tr(S.cancel), dismiss: () -> Unit) {
    val state = rememberSheet(whole = true)
    val scope = rememberCoroutineScope()
    var answered by remember { mutableStateOf(false) }
    fun answer(then: () -> Unit) {
        if (answered) return
        answered = true
        scope.launch { state.hide() }.invokeOnCompletion { then() }
    }
    Sheet({ if (!answered) dismiss() }, state, Data.colors.card) {
        Column(
            Modifier.fillMaxWidth().verticalScroll(rememberScrollState()).navigationBarsPadding().padding(start = 24.dp, end = 24.dp, bottom = 12.dp),
            verticalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            Text(title, Modifier.padding(bottom = 6.dp), style = MaterialTheme.typography.titleLarge, color = Data.colors.t1)
            choices.forEach { c ->
                if (c.kind == SheetChoice.Kind.Main) PrimaryButton(c.title, Modifier.fillMaxWidth()) { answer(c.go) }
                else QuietButton({ answer(c.go) }, Modifier.fillMaxWidth().heightIn(min = 52.dp)) {
                    Text(c.title, style = MaterialTheme.typography.titleMedium, color = if (c.kind == SheetChoice.Kind.Danger) Data.colors.danger else Data.colors.t1)
                }
            }
            TextButton(onClick = { answer(dismiss) }, Modifier.fillMaxWidth().heightIn(min = 48.dp)) { Text(cancel) }
        }
    }
}
