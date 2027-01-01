package dev.rivulet.app.model

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import dev.rivulet.app.logic.Duration
import dev.rivulet.app.logic.JsonText
import dev.rivulet.app.logic.RuleDraft
import dev.rivulet.app.logic.RuleNoting
import dev.rivulet.app.logic.RuleSetDraft
import dev.rivulet.control.RivuletJson
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.JsonElement

// What was typed and not saved comes back when the system ended the app behind it.

/** The page of a rule, a comment or a rule set as the system keeps it: one of these. */
@Serializable
class KeptRule(val rule: Rule? = null, val note: Note? = null, val set: Set? = null) {
    @Serializable
    class Row(val negate: Boolean, val field: String, val text: String)

    @Serializable
    class Rule(
        val at: Int,
        /** The rule as it was opened; null for a new one. */
        val was: JsonElement?,
        val name: String, val rows: List<Row>, val either: Boolean, val reject: Boolean, val outbound: String, val drop: Boolean, val resolve: Boolean, val disabled: Boolean,
        val comment: String, val always: Boolean, val more: String?, val extra: List<String>,
        val toFile: Boolean, val duration: String, val destination: String?,
        val what: String?, val typed: String, val follows: Boolean, val under: Boolean, val natural: Int?,
    )

    @Serializable
    class Note(val above: Boolean, val at: Int, val rules: Int, val parts: Boolean, val was: String, val text: String)

    @Serializable
    class Set(val name: String?, val draft: JsonElement)
}

/** What the page that shows has, for when the system ends the app; null when there is none. A file
 * that was picked is not kept with it. */
fun RulesModel.pack(): String? {
    val e = editing?.takeIf { it.inPlace }
    val note = noting
    val set = setEditor?.takeIf { it.ready }
    val kept = when {
        note != null -> KeptRule(note = KeptRule.Note(note.side == RuleNoting.Side.Above, note.at, note.rules.size, note.parts, note.was, note.text))
        e != null -> KeptRule(
            e.draft.run {
                KeptRule.Rule(
                    (e.kind as? RuleEditing.Kind.New)?.at ?: (e.kind as RuleEditing.Kind.Edit).index, opened?.rule,
                    name, rows.map { KeptRule.Row(it.negate, it.field, it.text) }, either, action == RuleDraft.Action.Reject, outbound, drop, resolve, disabled,
                    comment, lasts == RuleDraft.Lasts.Always, (lasts as? RuleDraft.Lasts.More)?.duration?.name, extra.keys.toList(),
                    e.toFile, e.duration.name, e.lookup?.destination,
                    adding?.what?.name, adding?.typed.orEmpty(), adding?.follows ?: true, adding?.under ?: false, adding?.natural,
                )
            },
        )
        set != null -> KeptRule(set = KeptRule.Set(set.name, (if (set.picked == null) set.draft else set.draft.copy(path = "")).value))
        else -> return null
    }
    return RivuletJson.encodeToString(KeptRule.serializer(), kept)
}

/** Shows again what [text] kept, once the rules are known. */
fun RulesModel.unpack(text: String) {
    if (editing != null || noting != null || setEditor != null) return
    kept = runCatching { RivuletJson.decodeFromString(KeptRule.serializer(), text) }.getOrNull() ?: return
    launch(tr(S.couldn_t_read_rules)) { load() }
}

internal fun RulesModel.restore(kept: KeptRule) {
    this.kept = null
    kept.rule?.let(::restore)
    kept.note?.let { note ->
        val rules = if (note.above) note.at until note.at + note.rules else note.at - note.rules until note.at
        val ids = rules.mapNotNull(layout.ids::getOrNull)
        if (ids.size == note.rules) noting = RuleNoting(if (note.above) RuleNoting.Side.Above else RuleNoting.Side.Below, note.at, ids, note.parts, note.was, note.text)
    }
    kept.set?.let {
        editSet(it.name)
        setEditor?.load(kept = RuleSetDraft.of(it.draft))
    }
}

private fun RulesModel.restore(k: KeptRule.Rule) {
    if (k.was == null) {
        if (k.destination != null) search(k.destination)
        add(k.at.takeIf { !k.follows }, k.under)
        adding = adding?.copy(what = RuleAdding.What.entries.firstOrNull { it.name == k.what } ?: RuleAdding.What.Other, typed = k.typed, follows = k.follows, natural = k.natural)
        editing = editing?.copy(kind = RuleEditing.Kind.New(minOf(k.at, list.size)), lookup = k.destination?.let { RuleEditing.Lookup(it, null) })
    } else {
        val was = JsonText.canonical(k.was)
        val at = list.indices.filter { JsonText.canonical(list[it].rule) == was }.minByOrNull { kotlin.math.abs(it - k.at) }
            ?: RuleDraft.of(k.was).name.let { name -> list.indexOfFirst { name.isNotEmpty() && it.name == name } }.takeIf { it >= 0 } ?: return
        open(at)
    }
    update { e ->
        e.copy(
            toFile = k.toFile, duration = duration(k.duration) ?: Duration.Hour,
            draft = e.draft.copy(
                name = k.name, either = k.either, action = if (k.reject) RuleDraft.Action.Reject else RuleDraft.Action.Route, outbound = k.outbound,
                rows = k.rows.map { RuleDraft.Row(it.negate, it.field, it.text) },
                drop = k.drop, resolve = k.resolve, disabled = k.disabled, comment = k.comment,
                lasts = if (k.always) RuleDraft.Lasts.Always else duration(k.more)?.let(RuleDraft.Lasts::More) ?: RuleDraft.Lasts.AsIs,
                extra = e.draft.extra.filterKeys { it in k.extra },
            ),
        )
    }
}

private fun duration(name: String?) = Duration.entries.firstOrNull { it.name == name }
