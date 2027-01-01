package dev.rivulet.app.logic

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import dev.rivulet.control.ConnectionPolicy
import dev.rivulet.control.LatencyResult
import dev.rivulet.control.PlanTarget
import dev.rivulet.control.array
import dev.rivulet.control.double
import dev.rivulet.control.get
import dev.rivulet.control.string
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive

/** JSON as text for comparing and showing: keys sorted, compact. */
object JsonText {
    fun canonical(e: JsonElement): String = sorted(e).toString()

    private fun sorted(e: JsonElement): JsonElement = when (e) {
        is JsonObject -> JsonObject(e.toSortedMap().mapValues { sorted(it.value) })
        is JsonArray -> JsonArray(e.map(::sorted))
        else -> e
    }

    /** A value in words: text as is, `是`/`否`, lists joined, objects as compact JSON. */
    fun text(e: JsonElement): String = when (e) {
        is JsonNull -> "—"
        is JsonPrimitive -> when {
            e.isString -> e.content
            e.content == "true" -> tr(S.yes)
            e.content == "false" -> tr(S.no)
            else -> e.double?.let { if (it == Math.rint(it)) it.toLong().toString() else it.toString() } ?: e.content
        }
        is JsonArray -> if (e.isEmpty()) tr(S.none_label) else e.joinToString(Format.listSeparator, transform = ::text)
        is JsonObject -> canonical(e)
    }

    /** A plain value for a text field: numbers without `.0`. */
    fun plain(e: JsonElement): String = when (e) {
        is JsonPrimitive -> if (e.isString) e.content else e.double?.let { if (it == Math.rint(it)) it.toLong().toString() else it.toString() } ?: e.content
        else -> canonical(e)
    }

    const val MASK = "••••••••"
}

/** How a latency result is coloured, as the panel and the Apple apps colour it. */
enum class LatencyTone {
    None, Fast, Usable, Slow;

    companion object {
        /** On the unified latency, one round trip. Most proxies sit a border or
         * an ocean away, so 300 ms is still good; past 800 ms browsing feels it. */
        const val FAST_BELOW_MS = 300L
        const val SLOW_FROM_MS = 800L

        fun of(r: LatencyResult?): LatencyTone {
            if (r == null) return None
            val ms = LatencyText.ms(r) ?: return Slow
            return if (ms < FAST_BELOW_MS) Fast else if (ms < SLOW_FROM_MS) Usable else Slow
        }
    }
}

/** How a field is edited, from its schema (the panel's `inputKind`, the macOS App's `FieldInput`). */
sealed interface FieldInput {
    /** One of a fixed list of values. */
    data class Select(val choices: kotlin.collections.List<JsonElement>) : FieldInput

    data object Bool : FieldInput

    data object Number : FieldInput

    data object Text : FieldInput

    /** Masked text. */
    data object Secret : FieldInput

    /** A list of strings, entered separated by commas. */
    data object List : FieldInput

    /** A list of integers, entered as one line separated by commas (`0, 0, 0`). */
    data object Numbers : FieldInput

    /** The tag of another outbound or endpoint. */
    data object Reference : FieldInput

    /** Nested settings (`tls`), edited field by field. */
    data class Nested(val fields: kotlin.collections.List<Catalog.Field>) : FieldInput

    /** Anything else, as JSON text. */
    data object Json : FieldInput
}

/** The fields of a nested settings object (`tls`, `multiplex`), its primary ones first. */
fun Catalog.subfields(f: Catalog.Field): List<Catalog.Field> {
    val r = resolve(f.schema)
    if (r["properties"] == null) return emptyList()
    val first = r["x-rivulet-primary"].array.orEmpty().mapNotNull { it.string }
    return fields(r).withIndex().sortedWith(compareBy({ first.indexOf(it.value.name).let { i -> if (i < 0) first.size else i } }, { it.index }))
        .map { it.value }
}

fun Catalog.input(f: Catalog.Field): FieldInput {
    val sub = subfields(f)
    if (sub.isNotEmpty()) return FieldInput.Nested(sub)
    val types = mutableListOf<String>()
    val choices = mutableListOf<JsonElement>()
    var stringItems = false
    var numberItems = false
    fun visit(s: JsonElement, depth: Int) {
        val r = resolve(s)
        if (r !is JsonObject || depth > 4) return
        r["type"].string?.let { types += it }
        r["type"].array?.forEach { t -> t.string?.let { types += it } }
        r["const"]?.let { choices += it }
        r["enum"].array?.let { choices += it }
        if (r["type"].string == "array") {
            val items = resolve(r["items"] ?: JsonNull)
            if (items["type"].string == "string" || items["enum"] != null) stringItems = true
            if (items["type"].string == "integer") numberItems = true
        }
        for (k in listOf("anyOf", "oneOf")) r[k].array?.forEach { visit(it, depth + 1) }
    }
    visit(f.schema, 0)
    return when {
        choices.isNotEmpty() && "array" !in types -> FieldInput.Select(choices)
        "boolean" in types -> FieldInput.Bool
        "array" in types && stringItems -> FieldInput.List
        "array" in types && numberItems && "object" !in types -> FieldInput.Numbers
        "object" in types || "array" in types -> FieldInput.Json
        "integer" in types || "number" in types -> FieldInput.Number
        "string" in types -> if (f.secret) FieldInput.Secret else if (f.reference) FieldInput.Reference else FieldInput.Text
        else -> FieldInput.Json
    }
}

/** Integers as one line: `0, 0, 0`. */
object NumberList {
    fun text(e: JsonElement?): String = e.array.orEmpty().joinToString(", ", transform = JsonText::plain)

    /** The integers of a line, or null when one is not an integer; an empty line is null too. */
    fun parse(t: String): JsonArray? {
        val items = t.split(',', '，', ' ').map { it.trim() }.filter { it.isNotEmpty() }
        if (items.isEmpty()) return null
        return JsonArray(items.map { it.toLongOrNull()?.let(::JsonPrimitive) ?: return null })
    }
}

/** The display name of one of a field's choices (`x-rivulet-enum-titles`), or null when the schema gives none. */
fun Catalog.choiceTitle(f: Catalog.Field, v: JsonElement): String? {
    val key = JsonText.canonical(v)
    fun visit(s: JsonElement, depth: Int): String? {
        val r = resolve(s)
        if (r !is JsonObject || depth > 4) return null
        val values = r["enum"].array
        val titles = r["x-rivulet-enum-titles"].array
        if (values != null && titles != null) {
            val i = values.indexOfFirst { JsonText.canonical(it) == key }
            if (i >= 0) titles.getOrNull(i)?.string?.let { return SchemaText.annotation(it) }
        }
        for (k in listOf("anyOf", "oneOf")) r[k].array?.forEach { b -> visit(b, depth + 1)?.let { return it } }
        return null
    }
    return visit(f.schema, 0)
}

/** The schema's default for a field, if it has one. */
fun Catalog.defaultValue(f: Catalog.Field): JsonElement? = resolve(f.schema)["default"]?.takeIf { it !is JsonNull }

/** A starting value: the default, the first choice, or an empty value of the type. */
fun Catalog.blank(s: JsonElement): JsonElement {
    val r = resolve(s)
    r["default"]?.takeIf { it !is JsonNull }?.let { return it }
    r["const"]?.let { return it }
    r["enum"].array?.firstOrNull()?.let { return it }
    return when (r["type"].string ?: r["type"].array?.firstOrNull()?.string) {
        "object" -> JsonObject(emptyMap())
        "array" -> JsonArray(emptyList())
        "boolean" -> JsonPrimitive(false)
        "integer", "number" -> JsonPrimitive(r["minimum"].double?.toLong() ?: 0)
        "string" -> JsonPrimitive("")
        else -> r["anyOf"].array?.firstOrNull()?.let(::blank) ?: JsonPrimitive("")
    }
}

/** A new node, group or endpoint of a type, its required fields filled in so it can be edited. */
fun Catalog.newComponent(spec: Catalog.TypeSpec, name: String): Map<String, JsonElement> {
    val out = linkedMapOf<String, JsonElement>("type" to JsonPrimitive(spec.type), "name" to JsonPrimitive(name))
    for (f in spec.primary) {
        if (f.name == spec.server || !f.required) continue
        val v = blank(f.schema)
        // Only values that start the form valid: a choice, a number, a switch.
        if (v is JsonPrimitive && v.isString && v.content.isEmpty()) continue
        if (v is JsonObject || v is JsonArray) continue
        out[f.name] = v
    }
    return out
}

/** How long a temporary change lasts; one that is to stay goes into the file. */
enum class Duration(private val localized: () -> String, val ms: Long) {
    HalfHour({ tr(S.minutes) }, 1_800_000), Hour({ tr(S.hour) }, 3_600_000), Day({ tr(S.day) }, 86_400_000);

    val label: String get() = localized()
}

/** A change as patch operations: against the configuration in effect (temporary) and against the
 * file, or what a provider's will have once it is the user's own ([ChangeBase]); null when it does
 * not have what is changed. */
data class PatchChange(val overlay: List<JsonElement>, val write: List<JsonElement>?) {
    /** The change for the file when [toFile], and it can go there, which makes a provider's
     * configuration ([provided]) the user's own; else a temporary one. */
    fun bound(toFile: Boolean, generation: Long?, provided: Boolean): BoundPatch =
        if (toFile && write != null) BoundPatch.file(write, generation, provided) else BoundPatch(PlanTarget.Overlay, overlay, generation)

    companion object {
        fun json(ops: List<JsonElement>): String = JsonText.canonical(JsonArray(ops))
    }
}

/** A change as it is sent: previewing and applying send the same operations, to the same place,
 * against the same configuration. */
data class BoundPatch(val target: PlanTarget, val ops: List<JsonElement>, val generation: Long?) {
    val json: String get() = PatchChange.json(ops)

    /** A change of the rules cuts the connections it sends another way: a browser would keep
     * using them. */
    val policy: ConnectionPolicy? get() = ConnectionPolicy.Disconnect.takeIf { ops.any { it["section"].string == "rules" } }

    companion object {
        /** Into the file, which for a provider's configuration ([provided]) makes it the user's own. */
        fun file(ops: List<JsonElement>, generation: Long?, provided: Boolean) =
            BoundPatch(if (provided) PlanTarget.Takeover else PlanTarget.Write, ops, generation)
    }
}

/** Changes to nodes, groups and endpoints, as patch operations addressed by section and name
 * (the macOS App's `ComponentChange`). */
object ComponentChange {
    fun op(op: String, section: String, name: String, value: JsonElement? = null): JsonElement {
        val fields = linkedMapOf<String, JsonElement>("op" to JsonPrimitive(op), "section" to JsonPrimitive(section), "name" to JsonPrimitive(name))
        if (value != null) fields["value"] = value
        return JsonObject(fields)
    }

    private fun hasSources(g: JsonElement): Boolean = (g as? JsonObject)?.let { GroupRows(it).sources.isNotEmpty() } == true

    /** [value] as an entry of [section], new or in the place of [original]. A new name is given
     * by the kernel, which changes it wherever the configuration uses it. */
    fun put(value: JsonObject, section: String, original: String?, config: JsonElement): List<JsonElement> {
        val name = value["name"].string.orEmpty()
        val entry = config[section].array?.firstOrNull { Profile.name(it) == original } as? JsonObject
        if (original == null || original == name || entry == null) return listOf(op("upsert", section, name, value))
        val rename = JsonObject(op("rename", section, original) as JsonObject + ("to" to JsonPrimitive(name)))
        val renamed = JsonObject(entry + ("name" to JsonPrimitive(name)))
        return if (renamed == value) listOf(rename) else listOf(rename, op("upsert", section, name, value))
    }

    /** Saving [value] (new, or replacing [original]) and putting it into the groups [memberOf]
     * names (taking it out of the others). */
    fun save(
        value: JsonObject, kind: Catalog.Kind, original: String?, memberOf: Map<String, Boolean>, config: JsonElement, catalog: Catalog,
    ): List<JsonElement> {
        val name = value["name"].string.orEmpty()
        val ops = put(value, kind.section, original, config).toMutableList()
        for (g in Profile.groups(config)) {
            val gname = Profile.name(g) ?: continue
            if ((gname == name || gname == original) && kind == Catalog.Kind.Group) continue
            // As they are once [original] has its new name.
            val members = Profile.members(g).map { if (it == original) name else it }
            val current = g["default"].string?.let { if (it == original) name else it }
            var next = members
            val want = memberOf[gname] ?: (name in next)
            if (want && name !in next) next = next + name
            if (!want) next = next.filter { it != name }
            var def = current
            if (def != null && def in members && def !in next) def = next.firstOrNull()
            if (next == members && def == current) continue
            val list = Profile.members(next, g["members"]) { if (it == original) name else it }
            if (list.isEmpty() && !hasSources(g)) continue
            val updated = (g as JsonObject).toMutableMap()
            if (list.isEmpty()) updated.remove("members") else updated["members"] = list
            if (def != null) updated["default"] = JsonPrimitive(def) else updated.remove("default")
            ops += op("upsert", "groups", gname, JsonObject(updated))
        }
        return ops
    }
}

/** Deleting a node, a group or a subscription: groups stop using it, and one left with nothing
 * goes too. What else names something that goes has to be changed first. Every client does it
 * alike (`apps/cases/removals.json`). */
class ComponentRemoval(name: String, private val section: String, config: JsonElement, catalog: Catalog) {
    val ops: List<JsonElement>
    /** The groups left without members, which go with it. */
    val emptied: List<String>
    /** The groups that go on without it. */
    val leaving: List<String>
    /** What still names something that goes, in words; it cannot be deleted while there is any. */
    val places: List<String>

    init {
        val gone = mutableSetOf(name)
        val groups = Profile.groups(config).filterIsInstance<JsonObject>()
            .mapNotNull { g -> Profile.name(g)?.let { it to g } }.filter { section != "groups" || it.first != name }
        do {
            val empty = groups.filter { (group, was) -> group !in gone && without(gone, was).let { it != was && "members" !in it } }
        } while (gone.addAll(empty.map { it.first }))
        val left = groups.filter { it.first !in gone }.mapNotNull { (group, was) -> without(gone, was).takeIf { it != was }?.let { group to it } }.toMap()
        emptied = groups.map { it.first }.filter { it in gone }
        leaving = left.keys.toList()
        places = places(gone, config, catalog)
        ops = listOf(ComponentChange.op("remove", section, name)) + groups.mapNotNull { (group, _) ->
            if (group in gone) ComponentChange.op("remove", "groups", group) else left[group]?.let { ComponentChange.op("upsert", "groups", group, it) }
        }
    }

    /** What is asked before. */
    val says: String
        get() {
            fun groups(key: String, names: List<String>) = if (names.isEmpty()) "" else Phrase.message(key, "groups" to names.joinToString(if (dev.rivulet.app.Language.locale.language == "zh") "」、「" else Format.listSeparator))
            val empty = groups("remove_empty", emptied)
            if (places.isNotEmpty()) return empty + Phrase.message("remove_first", "places" to places.joinToString(Format.listSeparator))
            return (if (section == "subscriptions") Phrase.message("remove_nodes") else "") + empty + groups("remove_leaves", leaving)
        }

    private companion object {
        /** [group] without what is [gone] among its members, after them and as the one used first. */
        fun without(gone: Set<String>, group: JsonObject): JsonObject {
            fun hit(v: JsonElement) = (v[GroupRow.SUBSCRIPTION].string ?: v.string) in gone
            val list = group["members"].array.orEmpty()
            if (list.none(::hit)) return group
            val out = group.toMutableMap()
            list.filterNot(::hit).let { if (it.isEmpty()) out.remove("members") else out["members"] = JsonArray(it) }
            val members = out["members"].array.orEmpty()
            val first = out["default"].string
            // It may be one of the nodes of a subscription still among the members.
            val stays = members.any { it.string == first } || members.any { it is JsonObject } && gone.none { first == it || first?.startsWith("$it/") == true }
            if (!stays) out.remove("default")
            return JsonObject(out)
        }

        fun places(gone: Set<String>, config: JsonElement, catalog: Catalog): List<String> = buildList {
            Profile.rules(config).forEachIndexed { i, r ->
                val to = r["to"].string?.takeIf { it in gone } ?: return@forEachIndexed
                val name = r["name"].string
                add(if (name == null) Phrase.message("remove_rule", "n" to "${i + 1}", "to" to to) else Phrase.message("remove_rule/named", "n" to "${i + 1}", "name" to name, "to" to to))
            }
            Profile.final(config)?.takeIf { it in gone }?.let { add(Phrase.message("remove_final", "to" to it)) }
            fun add(c: JsonElement, key: String, title: String) {
                val name = Profile.name(c)?.takeIf { it !in gone } ?: return
                val to = c[key].string?.takeIf { it in gone } ?: return
                add(Phrase.message("remove_field", "name" to name, "field" to title, "to" to to))
            }
            for (c in Profile.nodes(config) + Profile.endpoints(config)) {
                val spec = catalog.spec(c["type"].string.orEmpty()) ?: continue
                for (f in spec.primary + spec.more) if (f.reference) add(c, f.name, f.title)
            }
            for (section in listOf("subscriptions", "rule_sets")) config[section].array?.forEach { add(it, "download_detour", tr(S.download_via)) }
            config["dns"]["servers"].array?.forEach { add(it, "detour", tr(S.outbound)) }
        }
    }
}

/** What is missing from a component before it can be saved, in words; null when nothing is. */
object ComponentCheck {
    fun problem(value: Map<String, JsonElement>, original: String?, taken: Set<String>, catalog: Catalog): String? {
        val name = value["name"].string?.trim().orEmpty()
        if (name.isEmpty()) return tr(S.enter_a_name)
        if (name != original && name in taken) return tr(S.an_outbound_named_already_exists, name)
        val type = value["type"].string
        val spec = type?.let(catalog::spec) ?: return tr(S.unknown_type, type.orEmpty())
        fun empty(v: JsonElement?) = when (v) {
            null, JsonNull -> true
            is JsonPrimitive -> v.isString && v.content.isBlank()
            is JsonArray -> v.isEmpty()
            else -> false
        }
        spec.server?.let { server ->
            if (empty(value[server])) return tr(S.enter, spec.primary.firstOrNull { it.name == server }?.title ?: server)
        }
        for (f in spec.primary + spec.more) {
            if (f.required && f.name != "type" && f.name != "name" && empty(value[f.name])) return tr(S.enter, f.title)
        }
        for (f in spec.primary + spec.more) {
            val v = value[f.name]
            if (catalog.input(f) == FieldInput.Number && v is JsonPrimitive && v.isString) return tr(S.requires_a_number_got, f.title, v.content)
        }
        if (spec.role == Catalog.Role.Group && value["members"].array.isNullOrEmpty()) {
            return tr(S.add_at_least_one_member)
        }
        return null
    }

    /** `naive`, `naive-2`, … the first name not taken. */
    fun uniqueName(base: String, taken: Set<String>): String {
        if (base !in taken) return base
        var i = 2
        while ("$base-$i" in taken) i += 1
        return "$base-$i"
    }
}
