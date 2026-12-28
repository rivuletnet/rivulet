package dev.rivulet.app.logic

import dev.rivulet.control.array
import dev.rivulet.control.get
import dev.rivulet.control.string
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonPrimitive

/**
 * The shared profile's layout: nodes, groups and endpoints in sections of their own, each
 * named by `name`; rules, rule sets and the final target at the top level. The same
 * reading as the macOS App's `Profile`.
 */
object Profile {
    /** The component sections a rule, a group member or `detour` can name. */
    val componentSections = listOf("nodes", "groups", "endpoints")

    /** Names that are always there without being declared. */
    val builtins = listOf("direct" to Catalog.Role.Direct, "block" to Catalog.Role.Block)

    fun nodes(c: JsonElement?): List<JsonElement> = c["nodes"].array.orEmpty()

    fun groups(c: JsonElement?): List<JsonElement> = c["groups"].array.orEmpty()

    fun endpoints(c: JsonElement?): List<JsonElement> = c["endpoints"].array.orEmpty()

    fun rules(c: JsonElement?): List<JsonElement> = c["rules"].array.orEmpty()

    fun final(c: JsonElement?): String? = c["final"].string

    /** A component's name. */
    fun name(v: JsonElement?): String? = v["name"].string

    /** A group's members by name. */
    fun members(g: JsonElement?): List<String> = g["members"].array.orEmpty().mapNotNull { it.string }

    /**
     * The `members` of a group with these names in this order. What [old] has besides names,
     * a subscription's nodes in place, stays before the name it was before, so that a name
     * after it never comes to stand in front of it.
     */
    fun members(names: List<String>, old: JsonElement?, now: (String) -> String = { it }): JsonArray {
        val before = old.array.orEmpty()
        fun kept(item: JsonElement) = item.string?.let { JsonPrimitive(now(it)) } ?: item
        val next = names.map<String, JsonElement>(::JsonPrimitive).toMutableList()
        before.forEachIndexed { i, item ->
            if (item.string != null) return@forEachIndexed
            val after = before.drop(i + 1).filter { it.string != null }.map { next.indexOf(kept(it)) }.firstOrNull { it >= 0 }
            next.add(after ?: ((before.take(i).asReversed().map { next.indexOf(kept(it)) }.firstOrNull { it >= 0 } ?: -1) + 1), item)
        }
        return JsonArray(next)
    }

    /** Every name in the component sections and the node sources. */
    fun names(c: JsonElement?): Set<String> =
        (componentSections + "subscriptions").flatMap { c[it].array.orEmpty() }.mapNotNull(::name).toSet()

    /** The group named [name], or null. */
    fun group(name: String, c: JsonElement?): JsonElement? = groups(c).firstOrNull { name(it) == name }
}
