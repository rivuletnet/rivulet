package dev.rivulet.app.model

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import dev.rivulet.app.logic.PatchChange
import dev.rivulet.app.logic.RuleNoting
import dev.rivulet.app.logic.RuleNoting.Side
import dev.rivulet.app.logic.RuleOps
import kotlinx.coroutines.CancellationException

// Comments above and below rules that stand together (the macOS App's `RuleNoting`).

/** Whether what is written around the rule at [i] can be changed: the file has it. */
fun RulesModel.notable(i: Int): Boolean = writes && list.getOrNull(i)?.fileIndex != null

private fun RulesModel.block(side: Side, at: Int) = layout.block(if (side == Side.Above) at else at - 1)

/** Whether the comment on this side of a seam can be changed, or one be written there. */
fun RulesModel.notable(side: Side, at: Int): Boolean = writes && block(side, at)?.any { list.getOrNull(it)?.fileIndex != null } == true

/** The comment above the rules that begin at [at], or below those that end before it. */
fun RulesModel.note(side: Side, at: Int) {
    val block = block(side, at)
    if (!notable(side, at) || block == null) return
    val seam = layout.seam(at)
    begin(RuleNoting(side, at, block.map(layout.ids::get), parts = false, was = (if (side == Side.Above) seam?.above else seam?.below).orEmpty()))
}

/** Whether what is above the rule at [i] is what stands over the rules it begins. */
fun RulesModel.titled(i: Int): Boolean = layout.seam(i)?.above != null

/** Whether a comment can be written above the rule at [i], or the one there changed. */
fun RulesModel.notableOver(i: Int): Boolean = notable(i) && (titled(i) || layout.block(i)?.let { layout.parts(i..it.last) } == true)

/** A comment above the rule at [i]: it and the ones under it stand together from then on. */
fun RulesModel.noteOver(i: Int) {
    val block = layout.block(i)
    if (!notableOver(i) || block == null) return
    if (block.first == i) return note(Side.Above, i)
    val rules = i..block.last
    begin(RuleNoting(Side.Above, i, rules.map(layout.ids::get), parts = true, was = ""))
}

private fun RulesModel.begin(new: RuleNoting) {
    leaving = null
    after = null
    noting = new
}

fun RulesModel.write(text: String) {
    if (!notingBusy) noting = noting?.copy(text = text, error = null)
}

fun RulesModel.discardNote() {
    noting = null
    leaving = null
}

fun RulesModel.saveNote() {
    val note = noting?.takeIf { !notingBusy } ?: return
    val next = after
    if (!note.changed) {
        discardNote()
        after = null
        next?.invoke()
        return
    }
    val places = note.rules.mapNotNull { id -> list.getOrNull(layout.ids.indexOf(id))?.fileIndex }
    if (places.isEmpty()) return refuse(tr(S.rules_updated_check_again))
    val patch = bound(PatchChange(emptyList(), RuleOps.note(note.written, note.side, places.min()..places.max(), note.parts)), true)
    notingBusy = true
    noting = note.copy(error = null)
    launch(tr(S.not_saved)) {
        try {
            val made = store.made(patch)
            if (made == null) {
                notingBusy = false
                return@launch failed()
            }
            loadConfig()
            // Asked for meanwhile as well.
            val go = after
            after = null
            notingBusy = false
            noting = null
            tell(if (note.was.isEmpty()) tr(S.comment_added) else if (note.written.isEmpty()) tr(S.comment_removed) else tr(S.saved_status), patch.generation, made)
            go?.invoke()
            load()
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            refuse(refusal(e))
            loadConfig()
        }
    }
}

private fun RulesModel.refuse(reason: String) {
    notingBusy = false
    failed()
    noting = noting?.copy(error = reason)
}

/** The configuration changed: the comment goes with its rules, or with them when they are gone. */
internal fun RulesModel.settleNote() {
    val note = noting ?: return
    val now = note.rules.map(layout.ids::indexOf).filter { it >= 0 }
    if (now.isEmpty()) {
        if (!notingBusy) noting = null
        return
    }
    noting = note.copy(at = if (note.side == Side.Above) now.min() else now.max() + 1)
}
