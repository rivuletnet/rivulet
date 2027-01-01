package dev.rivulet.app.logic

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import dev.rivulet.control.RejectMethod
import dev.rivulet.control.RouteOutcome
import dev.rivulet.control.get
import dev.rivulet.control.string
import java.util.concurrent.atomic.AtomicLong
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive

/**
 * A rule as the editor shows it: conditions one row at a time ("且 域名后缀 example.com",
 * "且不 模式 全局"), then where it goes. The panel's `rule-edit.ts` and the macOS App's
 * `RuleDraft`.
 */
data class RuleDraft(
    val name: String = "",
    val rows: List<Row> = emptyList(),
    /** Any one of the rows is enough, not all of them. */
    val either: Boolean = false,
    val action: Action = Action.Route,
    val outbound: String = "",
    /** Reject without answering. */
    val drop: Boolean = false,
    val resolve: Boolean = false,
    val disabled: Boolean = false,
    /** How long a temporary rule is to stay. */
    val lasts: Lasts = Lasts.AsIs,
    /** What the author wrote beside it in the file. */
    val comment: String = "",
    /** Conditions the rows cannot show (`any`, `all`, a `not` of several fields), kept as they are. */
    val extra: Map<String, JsonElement> = emptyMap(),
    /** The rule it is a draft of, as it is written. */
    private val given: JsonObject = JsonObject(emptyMap()),
    /** The same as the draft would write it: what is not changed stays as it is written, or the
     * kernel would take it for another rule and count anew. */
    private val rewritten: Map<String, JsonElement> = emptyMap(),
) {
    enum class Action { Route, Reject }

    /** As it is, for a while from now, or for good. */
    sealed interface Lasts {
        data object AsIs : Lasts

        data class More(val duration: Duration) : Lasts

        data object Always : Lasts
    }

    data class Row(
        /** `且不`: the rule matches only when this does not hold. */
        val negate: Boolean = false,
        val field: String = "domain_suffix",
        /** Values as text, separated by commas or spaces, or one a line ([LINES]); `true`/`false` for a yes-or-no field. */
        val text: String = "",
        val id: Long = ids.incrementAndGet(),
    ) {
        val values: List<String> get() = when (this.field) {
            in LINES -> text.split('\n')
            else -> text.split(',', '，', ' ', '、', '\n')
        }.filter { it.isNotEmpty() }

        // What it says; which of the rows it is, [id] tells.
        override fun equals(other: Any?) = other is Row && negate == other.negate && field == other.field && text == other.text

        override fun hashCode() = text.hashCode()

        /** With a value after the ones the row has. */
        fun adding(value: String): Row = if (value in values) this else copy(text = (values + value).joinToString(separator(field)))

        /** About [field] instead, keeping what was typed where that can be a value of it: a
         * yes-or-no field begins with yes, a kind of network with the current one. */
        fun becoming(field: String, network: String?): Row {
            val next = copy(field = field)
            return when (RuleText.field(field)?.kind) {
                RuleText.Kind.Bool -> next.copy(text = "true")
                RuleText.Kind.NetworkType -> next.copy(text = network ?: RuleNetwork.kinds.first().first)
                else -> if (RuleText.field(this.field)?.kind.let { it == RuleText.Kind.Bool || it == RuleText.Kind.NetworkType }) next.copy(text = "") else next
            }
        }
    }

    /** The rule the draft describes. Rows without values are left out; rows on the same field are
     * merged ("or"); several negated rows become `not: {any: [...]}`. */
    val rule: JsonObject
        get() {
            val out = fields().toMutableMap()
            // Where the conditions are listed they are kept or written anew as a whole.
            val lists = extra.isEmpty() && given.keys.any { it == "any" || it == "all" }
            val conditions = out.keys + rewritten.keys - RuleText.ruleFields
            if (lists && conditions.all { out[it] == rewritten[it] }) {
                out -= conditions
                for ((key, value) in given) if (key !in RuleText.ruleFields) out[key] = value
            }
            for ((key, value) in given) if ((!lists || key in RuleText.ruleFields) && out[key] == rewritten[key]) out[key] = value
            // How to refuse is nothing to a rule that does not.
            if (out["action"].string != "reject") out -= "method"
            return JsonObject(out)
        }

    private fun fields(): Map<String, JsonElement> {
        val out = linkedMapOf<String, JsonElement>()
        name.trim().takeIf { it.isNotEmpty() }?.let { out["name"] = JsonPrimitive(it) }
        if (disabled) out["disabled"] = JsonPrimitive(true)
        fun one(row: Row): JsonElement? = value(row)?.let { JsonObject(mapOf(row.field to it)) }
        val listed = if (either) rows.mapNotNull { row -> one(row)?.let { if (row.negate) JsonObject(mapOf("not" to it)) else it } } else emptyList()
        if (listed.size > 1) out["any"] = JsonArray(listed)
        val negative = mutableListOf<JsonElement>()
        for (row in if (listed.size > 1) emptyList() else rows) {
            val v = value(row) ?: continue
            val had = out[row.field]
            when {
                row.negate -> negative += JsonObject(mapOf(row.field to v))
                v is JsonArray && had is JsonArray -> out[row.field] = JsonArray(had + v)
                else -> out[row.field] = v
            }
        }
        for ((k, v) in extra) if (k != "not" || negative.isEmpty()) out[k] = v
        if (negative.size == 1) out["not"] = negative[0] else if (negative.size > 1) out["not"] = JsonObject(mapOf("any" to JsonArray(negative)))
        if (resolve) out["resolve"] = JsonPrimitive(true)
        if (action == Action.Reject) {
            out["action"] = JsonPrimitive("reject")
            if (drop) out["method"] = JsonPrimitive("drop")
        } else {
            out["to"] = JsonPrimitive(outbound)
        }
        return out
    }

    /** Why the draft cannot be a rule yet, in words; null when it can. */
    fun problem(otherNames: List<String>): String? {
        for (row in rows) {
            if (RuleText.field(row.field)?.kind == RuleText.Kind.Port && row.values.any { it.toUShortOrNull() == null }) return tr(S.check_the_port_number)
            // The rule leaves it out and would match more than the editor shows, or everything.
            if (value(row) == null) return tr(S.complete_conditions_or_remove_empty_rows)
        }
        if (action == Action.Route && outbound.isEmpty()) return tr(S.choose_a_route)
        val trimmed = name.trim()
        if (trimmed.isNotEmpty() && trimmed in otherNames) return tr(S.a_rule_named_already_exists, trimmed)
        return null
    }

    companion object {
        private val ids = AtomicLong()

        /** Fields whose values may hold spaces and commas themselves: one a line. */
        val LINES = setOf("process_name", "process_path", "wifi_ssid")

        private fun separator(field: String) = if (field in LINES) "\n" else ", "

        /** The draft of an existing rule. [lists]: conditions the rule lists under `any` or `all`
         * are rows as well, for an editor that can say which of the two it is. */
        fun of(rule: JsonElement, lists: Boolean = false): RuleDraft {
            val any = if (lists) RuleText.alternatives(rule) else null
            val (rows, extraKeys) = (any ?: if (lists) RuleText.together(rule) else null)?.let { it to emptyList() } ?: RuleText.rows(rule)
            val draft = RuleDraft(
                name = rule["name"].string.orEmpty(),
                rows = rows.map { Row(it.negate, it.field, it.values.joinToString(separator(it.field))) },
                either = any != null,
                action = if (RuleText.isReject(rule)) Action.Reject else Action.Route,
                outbound = rule["to"].string.orEmpty(),
                drop = rule["method"].string == "drop",
                resolve = rule["resolve"] == JsonPrimitive(true),
                disabled = rule["disabled"] == JsonPrimitive(true),
                extra = extraKeys.associateWith { rule[it]!! },
            )
            return draft.copy(given = rule as? JsonObject ?: JsonObject(emptyMap()), rewritten = draft.fields())
        }

        fun value(row: Row): JsonElement? {
            val values = row.values
            return when (RuleText.field(row.field)?.kind) {
                RuleText.Kind.Bool -> JsonPrimitive(values.firstOrNull() != "false")
                RuleText.Kind.Port -> {
                    val nums = values.mapNotNull { it.toLongOrNull() }.map(::JsonPrimitive)
                    when (nums.size) {
                        0 -> null
                        1 -> nums[0]
                        else -> JsonArray(nums)
                    }
                }
                else -> if (values.isEmpty()) null else JsonArray(values.map(::JsonPrimitive))
            }
        }
    }
}

/** A change to the route rules, as patch operations for each way of applying it. */
object RuleOps {
    /** How to address a rule: by its name when unique among [rules], else by position. */
    private fun ref(rule: JsonElement, at: Int, rules: List<JsonElement>): JsonElement {
        val name = rule["name"].string
        if (name != null && rules.count { it["name"].string == name } == 1) return JsonPrimitive(name)
        return JsonPrimitive(at)
    }

    private fun op(name: String, fields: Map<String, JsonElement>): JsonElement =
        JsonObject(linkedMapOf<String, JsonElement>("op" to JsonPrimitive(name), "section" to JsonPrimitive("rules")) + fields)

    /** Only the file has comments; left out, the rule keeps the one it has. */
    private fun written(fields: Map<String, JsonElement>, comment: String?) = if (comment == null) fields else fields + ("comment" to JsonPrimitive(comment))

    /** The rule of the file to name a place by: after the one above it, or before the one under it. */
    private fun anchor(list: List<RuleOrigin>, at: Int, under: Boolean): Pair<String, RuleOrigin>? {
        val place = minOf(at, list.size)
        if (under) list.take(place).lastOrNull { it.fileIndex != null }?.let { return "after" to it }
        return list.drop(place).firstOrNull { it.fileIndex != null }?.let { "before" to it }
    }

    /** The comment above or below the rules of the file at [rules], which are a block; none when
     * [text] is empty. [parts]: they become one, apart from the others. */
    fun note(text: String, side: RuleNoting.Side, rules: IntRange, parts: Boolean): List<JsonElement> = listOf(
        op(
            "set_rule_block",
            buildMap {
                put("first", JsonPrimitive(rules.first))
                if (parts) put("last", JsonPrimitive(rules.last))
                put(if (side == RuleNoting.Side.Above) "above" else "below", JsonPrimitive(text))
            },
        ),
    )

    /** Replacing the rule at an effective position with [value]. */
    fun replace(list: List<RuleOrigin>, file: List<JsonElement>, at: Int, value: JsonElement, comment: String? = null): PatchChange {
        val o = list[at]
        val eff = list.map { it.rule }
        return PatchChange(
            listOf(op("replace_rule", mapOf("rule" to ref(o.rule, at, eff), "value" to value))),
            o.fileIndex?.let { listOf(op("replace_rule", written(mapOf("rule" to ref(o.rule, it, file), "value" to value), comment))) },
        )
    }

    fun remove(list: List<RuleOrigin>, file: List<JsonElement>, at: Int): PatchChange {
        val o = list[at]
        val eff = list.map { it.rule }
        return PatchChange(
            listOf(op("remove_rule", mapOf("rule" to ref(o.rule, at, eff)))),
            o.fileIndex?.let { listOf(op("remove_rule", mapOf("rule" to ref(o.rule, it, file)))) },
        )
    }

    /** Inserting [value] so it lands at effective position [at] (the end when past it), with the
     * rules under that place, or with those above it ([under]). */
    fun insert(list: List<RuleOrigin>, file: List<JsonElement>, at: Int, value: JsonElement, comment: String? = null, under: Boolean = false): PatchChange {
        val eff = list.map { it.rule }
        val overlay = linkedMapOf("value" to value)
        if (at < list.size) overlay["before"] = ref(list[at].rule, at, eff)
        // In the file: before the first file rule at or after that position.
        val write = linkedMapOf("value" to value)
        anchor(list, at, under)?.let { (side, o) -> write[side] = ref(o.rule, o.fileIndex!!, file) }
        return PatchChange(listOf(op("insert_rule", overlay)), listOf(op("insert_rule", written(write, comment))))
    }

    /** Moving the rule at effective position [from] to position [to] in the list without it. Only
     * rules the file has can move; temporary ones stay where their modification put them.
     * [titled]: the rule at [to] is alone under a title, which stays above both. */
    fun move(list: List<RuleOrigin>, file: List<JsonElement>, from: Int, to: Int, under: Boolean = false, titled: Boolean = false): PatchChange? {
        val moving = list.getOrNull(from) ?: return null
        val movingFile = moving.fileIndex ?: return null
        val eff = list.map { it.rule }
        val rest = list.toMutableList().apply { removeAt(from) }
        val effRest = rest.map { it.rule }
        val insertEff = linkedMapOf("value" to moving.rule)
        if (to < rest.size) insertEff["before"] = ref(rest[to].rule, to, effRest)
        val fileRest = file.toMutableList().apply { if (movingFile in indices) removeAt(movingFile) }
        val insertFile = linkedMapOf("value" to moving.rule)
        anchor(rest, to, under)?.let { (side, o) ->
            val fi = o.fileIndex!!
            insertFile[side] = ref(o.rule, if (fi > movingFile) fi - 1 else fi, fileRest)
        }
        val removal = op("remove_rule", mapOf("rule" to ref(moving.rule, movingFile, file)))
        val next = rest.getOrNull(to)?.takeIf { titled && !under }
        val at = next?.fileIndex?.let { if (it > movingFile) it - 1 else it }
        return PatchChange(
            listOf(op("remove_rule", mapOf("rule" to ref(moving.rule, from, eff))), op("insert_rule", insertEff)),
            if (next == null || at == null) listOf(removal, op("insert_rule", insertFile)) else {
                // Before it would be above its title: it goes behind that one, and that one behind it.
                val both = fileRest.toMutableList().apply { add(at + 1, moving.rule) }
                val behind = both.toMutableList().apply { removeAt(at) }
                listOf(
                    removal, op("insert_rule", mapOf("value" to moving.rule, "after" to ref(next.rule, at, fileRest))),
                    op("remove_rule", mapOf("rule" to ref(next.rule, at, both))), op("insert_rule", mapOf("value" to next.rule, "after" to ref(moving.rule, at, behind))),
                )
            },
        )
    }

    /** How a connection is refused in the preview, `拦截` or `丢弃`; null for one that goes out. */
    fun refusal(o: RouteOutcome): String? = o.reject?.let { if (it == RejectMethod.Drop) tr(S.drop) else tr(S.block) }
}
