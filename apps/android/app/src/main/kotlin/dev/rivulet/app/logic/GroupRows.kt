package dev.rivulet.app.logic

import dev.rivulet.control.array
import dev.rivulet.control.get
import dev.rivulet.control.string
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive

/** One of a group's members, in order: a node, group or endpoint by its name, or what the group
 * takes of a subscription. */
sealed interface GroupRow {
    /** Tells the rows of one group apart: the same subscription can stand in several places,
     * each with other nodes of it. */
    val key: String

    data class Member(val name: String) : GroupRow {
        override val key get() = "m:$name"
    }

    data class Source(
        internal val value: JsonObject,
        /** Which one of the same name it is. */
        internal val copy: Int = 0,
    ) : GroupRow {
        val name: String get() = value[SUBSCRIPTION].string.orEmpty()
        val include: String get() = value["include"].string.orEmpty()
        val exclude: String get() = value["exclude"].string.orEmpty()
        override val key get() = "s:$copy:$name"

        internal fun filtered(include: String, exclude: String) =
            copy(value = JsonObject(value - "include" - "exclude" + filters(include, exclude)))
    }

    companion object {
        internal const val SUBSCRIPTION = "subscription"

        internal fun filters(include: String, exclude: String): Map<String, JsonElement> =
            listOf("include" to include, "exclude" to exclude).filter { it.second.isNotEmpty() }.associate { it.first to JsonPrimitive(it.second) }
    }
}

/** The members of a group [value], and changes to them; each gives the group as it is then (the
 * Apple apps' `GroupRevision`). */
class GroupRows(val value: Map<String, JsonElement>) {
    val rows: List<GroupRow> = numbered(
        value["members"].array.orEmpty().mapNotNull { m -> if (m is JsonObject) GroupRow.Source(m) else m.string?.let(GroupRow::Member) },
    )

    /** The members given by name. */
    val members: List<String> get() = rows.filterIsInstance<GroupRow.Member>().map { it.name }
    val sources: List<GroupRow.Source> get() = rows.filterIsInstance<GroupRow.Source>()

    private fun with(rows: List<GroupRow>, default: String? = value["default"].string): GroupRows {
        val out = value.toMutableMap()
        fun set(key: String, to: JsonElement?) { if (to == null) out.remove(key) else out[key] = to }
        set("members", rows.map { if (it is GroupRow.Source) it.value else JsonPrimitive((it as GroupRow.Member).name) }.ifEmpty { null }?.let(::JsonArray))
        set("default", default?.let(::JsonPrimitive))
        return GroupRows(out)
    }

    fun members(names: Collection<String>, selected: Boolean): GroupRows {
        if (!selected) return with(rows.filter { it !is GroupRow.Member || it.name !in names }, value["default"].string?.takeIf { it !in names || it !in members })
        return with(rows + (names.distinct() - members.toSet()).map(GroupRow::Member))
    }

    fun remove(row: GroupRow): GroupRows {
        if (row is GroupRow.Member) return members(listOf(row.name), selected = false)
        val left = rows.filter { it.key != row.key }
        val name = (row as GroupRow.Source).name
        val others = left.filterIsInstance<GroupRow.Source>()
        // The default was one of its nodes.
        val gone = value["default"].string?.let { it !in members && others.none { s -> s.name == name } && (others.isEmpty() || it.startsWith("$name/")) } == true
        return if (gone) with(left, default = null) else with(left)
    }

    fun move(from: Int, to: Int): GroupRows = if (from == to) this else with(rows.moved(from, to))

    fun filter(source: GroupRow.Source, include: String, exclude: String): GroupRows = with(
        rows.map { if (it is GroupRow.Source && it.key == source.key) it.filtered(include, exclude) else it },
    )

    fun join(name: String): GroupRows = with(rows + GroupRow.Source(JsonObject(mapOf(GroupRow.SUBSCRIPTION to JsonPrimitive(name)))))

    /** Without the subscription [name], wherever it stands. */
    fun leave(name: String): GroupRows = if (sources.none { it.name == name }) this else with(rows.filter { it !is GroupRow.Source || it.name != name })

    /** Taking only the nodes of [name] that have [text] in their names: where it stands first. */
    fun narrow(name: String, text: String): GroupRows {
        val there = if (sources.any { it.name == name }) this else join(name)
        val first = there.sources.first { it.name == name }
        return there.with(there.rows.filter { it !is GroupRow.Source || it.name != name || it.key == first.key }).filter(first, NamePattern.escape(text), first.exclude)
    }

    /** The nodes each source gives the group by [GroupRow.key], [nodes] being all a subscription
     * has: what one before it already gave is not given twice. */
    fun included(nodes: (String) -> List<String>): Map<String, List<String>> {
        val given = mutableMapOf<String, MutableSet<String>>()
        return sources.associate { s -> s.key to passing(s, nodes).filter { given.getOrPut(s.name, ::mutableSetOf).add(it) } }
    }

    /** With [names] of the subscription [name] taken or not, wherever it stands; a new one comes
     * last. Throws [GroupPick.Refused]. */
    fun nodes(names: Collection<String>, name: String, selected: Boolean, nodes: (String) -> List<String>): GroupRows {
        val theirs = sources.filter { it.name == name }
        if (selected) {
            val missing = names - theirs.flatMap { passing(it, nodes) }.toSet()
            if (missing.isEmpty()) return this
            theirs.lastOrNull()?.let { return pick(missing, it, true, nodes) }
            val next = join(name)
            return next.pick(missing, next.sources.last(), true, nodes, new = true)
        }
        // The last first: one that goes leaves the keys of those before it.
        val next = theirs.asReversed().fold(this) { rows, s ->
            val gone = names.intersect(passing(s, nodes).toSet())
            if (gone.isEmpty()) rows else rows.pick(gone, s, false, nodes)
        }
        val default = value["default"].string ?: return next
        return if (default !in members && names.any { it == default || "$name/$it" == default }) next.with(next.rows, default = null) else next
    }

    private fun pick(names: Collection<String>, source: GroupRow.Source, selected: Boolean, nodes: (String) -> List<String>, new: Boolean = false): GroupRows {
        val before = GroupPick(if (new) emptyList() else listOf(source.name), NamePattern.parse(source.include), NamePattern.parse(source.exclude), nodes)
        val after = before.setting(names, source.name, selected)
        return if (after.sources.isEmpty()) remove(source) else filter(source, after.include.pattern, after.exclude.pattern)
    }

    private fun passing(source: GroupRow.Source, nodes: (String) -> List<String>) =
        GroupFilter.passing(nodes(source.name), source.include, source.exclude).orEmpty()

    private companion object {
        fun numbered(rows: List<GroupRow>): List<GroupRow> {
            val seen = mutableMapOf<String, Int>()
            return rows.map { row -> if (row is GroupRow.Source) row.copy(copy = seen.merge(row.name, 1, Int::plus)!! - 1) else row }
        }
    }
}

/** With the item at [from] at [to]. */
fun <T> List<T>.moved(from: Int, to: Int): List<T> = toMutableList().apply { add(to, removeAt(from)) }
