package dev.rivulet.app.model

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import dev.rivulet.app.logic.Duration
import dev.rivulet.app.logic.FlowRow
import dev.rivulet.app.logic.JsonText
import dev.rivulet.app.logic.PatchChange
import dev.rivulet.app.logic.Phrase
import dev.rivulet.app.logic.ReasonText
import dev.rivulet.app.logic.RuleDraft
import dev.rivulet.app.logic.RuleLayout
import dev.rivulet.app.logic.RuleOps
import dev.rivulet.app.logic.RuleOrigin
import dev.rivulet.app.logic.RuleText
import dev.rivulet.app.logic.unnamedRule
import dev.rivulet.control.ConnectionPolicy
import dev.rivulet.control.ErrorCode
import dev.rivulet.control.FlowPage
import dev.rivulet.control.FlowScope
import dev.rivulet.control.Methods
import dev.rivulet.control.NewOverlay
import dev.rivulet.control.Overlay
import dev.rivulet.control.ReasonCode
import dev.rivulet.control.RemoveOverlay
import dev.rivulet.control.Rollback
import dev.rivulet.control.RpcException
import dev.rivulet.control.TextTable
import dev.rivulet.control.WritePatch
import dev.rivulet.control.array
import dev.rivulet.control.call
import dev.rivulet.control.get
import dev.rivulet.control.string
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.async
import kotlinx.coroutines.awaitAll
import kotlinx.coroutines.coroutineScope
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive

// The page of one rule (the macOS App's `RuleDetails`). Opening one changes nothing; what is
// changed there waits for 保存, and nothing leaves it unsaved without asking.

/** How a change is saved: into the file, or for a while. */
data class Saving(val toFile: Boolean, val duration: Duration = Duration.Hour)

/** What was just done, told at the foot of the page, the way back from it, and the [version] it
 * made of the configuration [profile], or of the one in use. */
class Said(val text: String, val action: String = tr(S.undo), val version: Long? = null, val profile: String? = null, val undo: (() -> Unit)? = null)

// Reading

fun RulesModel.comment(o: RuleOrigin): String? = layout.comment(o.index)

/** The rule whose page shows. */
val RulesModel.shown: RuleOrigin? get() = (editing?.kind as? RuleEditing.Kind.Edit)?.let { list.getOrNull(it.index) }

/** Whether a rule can be written into the configuration's file. */
val RulesModel.writes: Boolean get() = fromFile && !store.followed

val RulesModel.dirty: Boolean get() = editing?.let { it.inPlace && ((if (it.isNew) it.draft.filled else it.draft) != original || adding?.begun == true) } == true

/** Without the conditions nothing is filled in for: leaving loses nothing of them. */
private val RuleDraft.filled get() = copy(rows = rows.filter { it.values.isNotEmpty() })

/** Whether something is changed and not saved. */
val RulesModel.unsaved: Boolean get() = dirty || setEditor?.changed == true || noting?.changed == true

/** A change is on its way to the kernel. */
val RulesModel.saving: Boolean get() = committing || notingBusy || setEditor?.let { it.busy && it.ready } == true

// Opening and leaving

/** Shows a rule as it is. */
fun RulesModel.open(index: Int) {
    if (list.getOrNull(index) == null) return
    endDetails()
    present(index)
}

private fun RulesModel.draft(o: RuleOrigin) = RuleDraft.of(o.rule, lists = true).copy(comment = comment(o).orEmpty())

/** Rules are for a while where the file cannot have them; nothing is where nothing runs. */
private fun RulesModel.toFile(inFile: Boolean = true) = !store.runs || writes && inFile

private fun RulesModel.present(index: Int) {
    val o = list.getOrNull(index) ?: return dismiss()
    val d = draft(o)
    opened = o
    original = d
    stale = false
    editing = RuleEditing(RuleEditing.Kind.Edit(index), d, JsonText.canonical(d.rule), toFile = toFile(o.fileIndex != null), inPlace = true)
    commitError = null
    schedulePreview()
    loadRecent()
}

/** Ends what the page of a rule, a comment or a rule set had, without a word. */
fun RulesModel.dismiss() {
    endDetails()
    editing = null
    noting = null
    setEditor = null
}

internal fun RulesModel.endDetails() {
    original = null
    opened = null
    adding = null
    stale = false
    restored = false
    recent = null
    commitError = null
    leaving = null
    after = null
    confirmingAll = null
    recentJob?.cancel()
    placing?.cancel()
}

/** Goes on with [next]: at once when nothing is changed, when it is saved while that is on its
 * way, and else after asking. */
fun RulesModel.leave(next: () -> Unit) {
    when {
        saving -> after = next
        unsaved -> leaving = next
        else -> next()
    }
}

fun RulesModel.stay() {
    leaving = null
    after = null
    confirmingAll = null
}

fun RulesModel.discardAndLeave() {
    val next = leaving ?: return
    dismiss()
    next()
}

/** Back to the rule as it is, which goes on showing. A new one is given up. */
fun RulesModel.discard() {
    val e = editing ?: return
    val was = original ?: return
    leaving = null
    if (e.isNew) return dismiss()
    if (stale) (e.kind as? RuleEditing.Kind.Edit)?.let { present(it.index) }
    else update { it.copy(draft = was) }
    commitError = null
    restored = true
    restoring?.cancel()
    restoring = later(1_300) { restored = false }
}

// Saving

/** Whether the change can be saved now, or once the kernel has checked it. */
fun RulesModel.savable(e: RuleEditing): Boolean = dirty && (!e.isNew || addable) && !committing && !store.managedBusy && problem(e) == null

/** Saves, then goes on with what asked. */
fun RulesModel.saveAndLeave() {
    after = leaving
    leaving = null
    when {
        noting != null -> saveNote()
        setEditor != null -> saveSet()
        else -> save(Saving(editing?.toFile == true, editing?.duration ?: Duration.Hour))
    }
}

/** What is saved is as [how] says; one without conditions waits for a yes ([sure]). */
fun RulesModel.save(how: Saving, sure: Boolean = false) {
    val e = editing?.takeIf(::savable) ?: return failed()
    if (e.draft.rows.isEmpty() && e.draft.extra.isEmpty() && !sure) {
        confirmingAll = how
        return
    }
    confirmingAll = null
    shown?.overlay?.let { return saveTemporary(e, shown!!, it) }
    update { it.copy(toFile = how.toFile, duration = how.duration) }
    commit {}
}

/** It was not saved: what waited for that does not go on. */
internal fun RulesModel.failed() {
    after = null
}

/** A temporary rule is changed where it is: in the modification that put it there. */
private fun RulesModel.saveTemporary(e: RuleEditing, o: RuleOrigin, overlay: Overlay) {
    val rule = e.draft.rule
    val old = JsonText.canonical(o.rule)
    val ops = overlay.ops.array.orEmpty().map { op ->
        if (op is JsonObject && op["value"]?.let(JsonText::canonical) == old) JsonObject(op + ("value" to rule)) else op
    }
    committing = true
    commitError = null
    launch(tr(S.not_saved)) {
        try {
            if (e.draft.lasts == RuleDraft.Lasts.Always) {
                val base = generation
                val made = writeKept(o, rule, overlay)
                load()
                committing = false
                if (made == null) return@launch failed()
                savedInPlace(e)
                tell(tr(S.written_to_configuration), base, made) { runCatching { put(overlay) } }
            } else {
                val end = (e.draft.lasts as? RuleDraft.Lasts.More)?.let { time() + it.duration.ms } ?: overlay.expiresAtMs
                swap(overlay, ops, end)
                load()
                committing = false
                savedInPlace(e)
                said = Said(tr(S.saved_status)) {
                    launch(tr(S.not_undone)) {
                        val now = list.firstOrNull { it.rule == rule }?.overlay ?: error(CONFLICT)
                        takingBack = true
                        try {
                            swap(now, overlay.ops.array.orEmpty(), overlay.expiresAtMs)
                            load()
                        } finally {
                            takingBack = false
                        }
                    }
                }
            }
        } catch (ex: CancellationException) {
            throw ex
        } catch (ex: Exception) {
            commitError = refusal(ex)
            failed()
        } finally {
            committing = false
        }
    }
}

/** The saved rule goes on showing, as it is now, unless something waited to go on. */
internal fun RulesModel.savedInPlace(e: RuleEditing) {
    if (editing?.inPlace != true) return
    val next = after
    if (next != null) {
        dismiss()
        return next()
    }
    val at = when (val k = e.kind) {
        is RuleEditing.Kind.New -> k.at
        is RuleEditing.Kind.Edit -> k.index
        is RuleEditing.Kind.Move -> k.to
    }
    val written = JsonText.canonical(e.draft.rule)
    val found = list.indices.filter { JsonText.canonical(list[it].rule) == written }.minByOrNull { kotlin.math.abs(it - at) }
    adding = null
    val index = found ?: at.takeIf(list.indices::contains)
    if (index == null) dismiss() else refresh(index)
}

/** The page follows its rule to where it is now, without being opened again. */
private fun RulesModel.refresh(index: Int) {
    val o = list.getOrNull(index) ?: return
    val e = editing ?: return
    opened = o
    var d = draft(o)
    // The rows that say the same stay the same rows.
    d = d.copy(rows = d.rows.mapIndexed { i, row -> e.draft.rows.getOrNull(i)?.takeIf { it == row } ?: row })
    original = d
    stale = false
    editing = e.copy(kind = RuleEditing.Kind.Edit(index), draft = d, baseline = JsonText.canonical(d.rule), toFile = toFile(o.fileIndex != null), lookup = null)
    schedulePreview()
    if (recent == null) loadRecent()
}

/** The configuration changed: the page goes with its rule. One that was changed as well is only
 * shown anew when nothing would be lost by it. */
internal fun RulesModel.settle() {
    val e = editing ?: return
    when (val k = e.kind) {
        // It keeps its place in front of the same rule.
        is RuleEditing.Kind.New -> {
            editing = e.copy(kind = RuleEditing.Kind.New(minOf(k.at, list.size)))
            schedulePreview()
        }
        is RuleEditing.Kind.Move -> Unit
        is RuleEditing.Kind.Edit -> {
            val was = opened ?: return
            val same = list.indices.filter { list[it].rule == was.rule && comment(list[it]).orEmpty() == original?.comment }.minByOrNull { kotlin.math.abs(it - k.index) }
            if (!dirty) {
                val at = same ?: list.indices.filter { list[it].rule == was.rule }.minByOrNull { kotlin.math.abs(it - k.index) } ?: was.name?.let { name -> list.indexOfFirst { it.name == name }.takeIf { it >= 0 } }
                if (at == null) dismiss() else refresh(at)
            } else if (same != null) {
                opened = list[same]
                editing = e.copy(kind = RuleEditing.Kind.Edit(same))
                stale = false
                schedulePreview()
            } else {
                // Taken back here while the next change is being made: that is one to the rule as it was.
                val before = list.getOrNull(k.index)?.takeIf { takingBack && (it.overlay == null) == (was.overlay == null) }
                stale = before == null
                if (before != null) {
                    val d = draft(before)
                    opened = before
                    original = d
                    editing = e.copy(baseline = JsonText.canonical(d.rule))
                    schedulePreview()
                }
            }
        }
    }
}

// Rule sets

/** Writes the rule set that shows, then goes on with what waited for it. */
fun RulesModel.saveSet() {
    val editor = setEditor ?: return failed()
    editor.save(failed = ::failed) { base, made ->
        val next = after
        after = null
        tell(if (editor.name == null) tr(S.added) else tr(S.saved_status), base, made)
        if (next != null) {
            dismiss()
            next()
        } else if (editor.name == null) dismiss()
        else editor.load(again = true)
    }
}

fun RulesModel.removeSet() {
    setEditor?.save(removing = true) { base, made ->
        dismiss()
        tell(tr(S.deleted), base, made)
    }
}

// Taking back

/** Says what was done, with the way back to the version before. */
internal fun RulesModel.tell(done: String, base: Long?, made: KernelStore.Made, then: suspend () -> Unit = {}) {
    val text = if (made.followsAgain) done + " · " + Phrase.message("followed_again") else done
    said = Said(text, version = made.version, profile = store.profile, undo = made.generation?.let { { takeBack(base, it, then) } })
}

private fun RulesModel.takeBack(base: Long?, made: Long, then: suspend () -> Unit) = launch(tr(S.not_undone)) {
    takingBack = true
    try {
        // One that never ran has no version until the first change of it, which keeps what was there.
        val generation = base?.takeIf { it > 0 } ?: store.connection.call(Methods.configHistory).lastOrNull { it.generation < made }?.generation ?: error(CONFLICT)
        // Refused when something else changed since, which would go too.
        val back = store.connection.call(Methods.configRollback, Rollback(actor = KernelStore.ACTOR, baseGeneration = made, connectionPolicy = ConnectionPolicy.Disconnect, generation = generation))
        said = Said(TextTable.reason.getValue("change.undone"), version = back.generation, profile = store.profile)
        then()
        load()
    } catch (e: RpcException) {
        if (e.code != ErrorCode.GENERATION_CONFLICT) throw e
        store.actionError = tr(S.can_t_undo_after_later_changes)
    } finally {
        takingBack = false
    }
}

// Done at once

/** Moves a rule in the list, into the file. The list shows it there at once. */
fun RulesModel.move(from: Int, to: RuleLayout.Place) {
    val change = RuleOps.move(list, fileRules, from, to.at, to.under, layout.titled(from, to))
    if (!writes || !still || change == null) return
    val patch = bound(change, true)
    arrange(from, to)
    launch(tr(S.move_failed)) {
        try {
            store.made(patch)?.let { tell(tr(S.moved_to_position, to.at + 1), patch.generation, it) }
        } finally {
            arranged()
        }
    }
}

/** Takes a temporary rule back, and can put it there again for as long as it had left. */
fun RulesModel.end(o: RuleOrigin) {
    val overlay = o.overlay ?: return
    launch(tr(S.undo_failed)) {
        store.connection.call(Methods.overlayRemove, RemoveOverlay(actor = KernelStore.ACTOR, id = overlay.id))
        load()
        said = Said(tr(S.temporary_rule_undone), tr(S.recover_action)) { launch(tr(S.not_restored)) { put(overlay); load() } }
    }
}

/** Whether what a temporary rule does can go into the file as it is. */
fun RulesModel.canKeep(o: RuleOrigin): Boolean = writes && o.overlay?.ops.array?.size == 1

/** Writes a temporary rule into the file at the place it has among the rules in effect; null when
 * a provider's configuration is to stay as it is. */
private suspend fun RulesModel.writeKept(o: RuleOrigin, rule: JsonElement, overlay: Overlay): KernelStore.Made? {
    val op = overlay.ops.array.orEmpty().singleOrNull() as? JsonObject
    if (!canKeep(o) || op == null) error(CONFLICT)
    val ops = when {
        op["op"].string == "replace_rule" && op["rule"].string != null -> listOf(JsonObject(op + ("value" to rule)))
        op["op"].string == "insert_rule" -> RuleOps.insert(list - o, fileRules, o.index, rule).write.orEmpty()
        else -> error(CONFLICT)
    }
    return store.made(bound(PatchChange(emptyList(), ops), true), replaces = overlay.id)
}

private suspend fun RulesModel.put(overlay: Overlay, ops: List<JsonElement> = overlay.ops.array.orEmpty(), until: Long? = overlay.expiresAtMs) {
    val left = until?.let { it - time() }
    if (left != null && left <= 0) error(CONFLICT)
    store.connection.call(
        Methods.overlayAdd,
        NewOverlay(actor = KernelStore.ACTOR, connectionPolicy = ConnectionPolicy.Disconnect, expiresInMs = left, note = overlay.note, patch = PatchChange.json(ops)),
    )
}

/** Another modification in the place of one. The rule must not be there twice, so the old one goes
 * first; it returns when the new one cannot be. */
private suspend fun RulesModel.swap(overlay: Overlay, ops: List<JsonElement>, until: Long?) {
    store.connection.call(Methods.overlayRemove, RemoveOverlay(actor = KernelStore.ACTOR, id = overlay.id))
    try {
        put(overlay, ops, until)
    } catch (e: Exception) {
        runCatching { put(overlay) }
        throw e
    }
}

private val CONFLICT: String get() = tr(S.rules_updated_check_again)

private val COMMENT_REASONS = setOf(ReasonCode.RulesCommentedOut, ReasonCode.RulesCommentBetween, ReasonCode.RulesCommentShared, ReasonCode.FollowReadOnly)

/** Why a change was refused. About a comment the reason says all; the rest is about the whole
 * configuration. */
internal fun refusal(e: Throwable): String = commentReason(e) ?: KernelStore.message(e)

internal fun commentReason(e: Throwable): String? =
    (e as? RpcException)?.error?.let(ReasonText::diagnostics).orEmpty()
        .firstOrNull { it.code in COMMENT_REASONS }?.let { ReasonText.text(it.code, it.params, it.message) }

// Connections

/** The latest connections by the rule that shows, a site once; [again] those there were show until
 * they are read. */
internal fun RulesModel.loadRecent(again: Boolean = false) {
    recentJob?.cancel()
    if (!again) recent = null
    val o = shown ?: return
    if (!store.runs || !store.status.isOpen) return
    recentJob = later(0) {
        val now = generation
        recent = RuleFlows.read(store).filter { RuleFlows.took(it, o, now) }.distinctBy { it.host.lowercase() }.take(5)
    }
}

/** The latest connections, for the rule each took. */
internal object RuleFlows {
    suspend fun read(store: KernelStore): List<FlowRow> = coroutineScope {
        listOf(FlowScope.Active, FlowScope.Closed, FlowScope.Rejected)
            .map { scope -> async { runCatching { store.connection.call(Methods.flowsList, FlowPage(limit = 500, scope = scope)) }.getOrNull()?.flows.orEmpty() } }.awaitAll().flatten()
    }.map(FlowRow::of).sortedByDescending { it.endedMs ?: it.startedMs }

    /** By its name, which holds over changes of the configuration, or by its number in this one. */
    fun took(row: FlowRow, o: RuleOrigin, generation: Long?): Boolean =
        o.name?.let { "($it)" in row.reason } ?: (row.generation == generation && unnamedRule(row.reason) == o.index + 1)
}
