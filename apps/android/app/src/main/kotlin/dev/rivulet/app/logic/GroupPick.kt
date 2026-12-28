package dev.rivulet.app.logic

import dev.rivulet.control.array
import dev.rivulet.control.get
import dev.rivulet.control.string
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive

/** A group's name filters, as the kernel applies them to a node source's nodes: a name passes
 * when it matches `include` (or that is empty) and does not match `exclude`. */
object GroupFilter {
    /** The names that pass, or null when a pattern is not a valid regular expression. */
    fun passing(names: List<String>, include: String, exclude: String): List<String>? {
        val inc = if (include.isEmpty()) null else runCatching { Regex(include) }.getOrNull() ?: return null
        val exc = if (exclude.isEmpty()) null else runCatching { Regex(exclude) }.getOrNull() ?: return null
        return names.filter { (inc == null || inc.containsMatchIn(it)) && exc?.containsMatchIn(it) != true }
    }
}

/** A group's name filter split in two: what the user wrote, and the exact names picked one at a
 * time, kept at the end as `^(?:a|b)$` so the kernel still gets one regex (the Apple apps'
 * `NamePattern`). */
data class NamePattern(val custom: String = "", val names: List<String> = emptyList()) {
    val isEmpty: Boolean get() = custom.isEmpty() && names.isEmpty()

    val pattern: String
        get() {
            val exact = if (names.isEmpty()) null else "^(?:" + names.joinToString("|", transform = ::escape) + ")$"
            return listOfNotNull(custom.ifEmpty { null }, exact).joinToString("|")
        }

    companion object {
        private const val META = "\\.+*?()|[]{}^$"

        /** What a name written elsewhere may have a backslash before, as the kernel does. */
        private const val ESCAPED = "$META#&-~"

        fun escape(s: String): String = buildString { for (c in s) { if (c in META) append('\\'); append(c) } }

        /** Reads a written filter: picked names at the end come apart from what was written. */
        fun parse(pattern: String): NamePattern {
            var start = 0
            while (true) {
                val at = pattern.indexOf("^(?:", start)
                if (at < 0) break
                val atTop = at == 0 || pattern[at - 1] == '|'
                if (atTop && pattern.endsWith(")$") && pattern.length - 2 >= at + 4) {
                    split(pattern.substring(at + 4, pattern.length - 2))?.let { list ->
                        return NamePattern(custom = if (at == 0) "" else pattern.substring(0, at - 1), names = list)
                    }
                }
                start = at + 4
            }
            return NamePattern(custom = pattern)
        }

        /** Escaped names separated by bare `|`; null when something else is in there. */
        private fun split(body: String): List<String>? {
            val out = mutableListOf<String>()
            val cur = StringBuilder()
            var escaped = false
            for (c in body) {
                when {
                    escaped -> { if (c !in ESCAPED) return null; cur.append(c); escaped = false }
                    c == '\\' -> escaped = true
                    c == '|' -> { out += cur.toString(); cur.clear() }
                    c in META -> return null
                    else -> cur.append(c)
                }
            }
            if (escaped) return null
            out += cur.toString()
            return if (out.contains("")) null else out
        }
    }
}

/**
 * What a group takes of [sources] that share one include and one exclude pattern, as the kernel
 * narrows them; picking a single node is spelled as exact names in those patterns (the Apple
 * apps' `GroupPick`).
 */
data class GroupPick(val sources: List<String>, val include: NamePattern, val exclude: NamePattern, private val nodes: (String) -> List<String>) {
    /** Why [setting] changes nothing: the written filter would have to change, or another source
     * has a node of the same name. */
    class Refused(val sharedName: Boolean) : Exception()

    fun passing(source: String): List<String> =
        if (source in sources) GroupFilter.passing(nodes(source), include.pattern, exclude.pattern).orEmpty() else emptyList()

    /** With [names] of [source] taken or not. Rebuilds only its exact names, then checks that no
     * other source silently changed. */
    fun setting(names: Collection<String>, source: String, selected: Boolean): GroupPick {
        val all = nodes(source)
        val known = all.toSet()
        val before = passing(source).toSet()
        val changes = known.intersect(names.toSet())
        val wanted = if (selected) before + changes else before - changes
        if (wanted == before) return this
        val next = if (wanted.isEmpty()) {
            val left = sources - source
            val gone = known - left.flatMap(nodes).toSet()
            if (left.isEmpty()) copy(sources = left, include = NamePattern(), exclude = NamePattern())
            else copy(sources = left, include = include.without(gone), exclude = exclude.without(gone))
        } else {
            val others = copy(sources = if (source in sources) sources else sources + source, include = include.without(known), exclude = exclude.without(known))
            // An explicit subset stays an allowlist. For a previously whole source, keep
            // following new arrivals and record only the unchecked exceptions.
            val exact = include.custom.isEmpty() && (sources.isEmpty() || !include.isEmpty) && !(wanted == known && others.include.isEmpty)
            val covered = if (exact) emptySet() else GroupFilter.passing(all, include.custom, exclude.custom).orEmpty().toSet()
            others.copy(
                include = others.include.let { it.copy(names = it.names + all.filter { n -> n !in covered && n in wanted }) },
                exclude = others.exclude.let { it.copy(names = it.names + all.filter { n -> n in covered && n !in wanted }) },
            )
        }
        if (next.passing(source).toSet() != wanted) throw Refused(sharedName = false)
        if (sources.any { it != source && next.passing(it) != passing(it) }) throw Refused(sharedName = true)
        return next
    }

    private fun NamePattern.without(gone: Set<String>) = copy(names = names.filter { it !in gone })
}

/**
 * A way to one node of a subscription. A rule can name only what the configuration has, and such
 * a node is not in it, as an update may take it away: the rule goes to a group of that node alone,
 * as the kernel has it when a provider's rules become the user's own.
 */
data class SingleNode(val tag: String, val source: String) {
    private val name = Cleaning.short(tag, source)
    private val member = JsonObject(mapOf("subscription" to JsonPrimitive(source), "include" to JsonPrimitive(NamePattern(names = listOf(name)).pattern)))

    /** The group of this node that [config] has already, whoever wrote its pattern. */
    fun existing(config: JsonElement): String? = Profile.groups(config).firstOrNull { group ->
        val only = group["members"].array?.singleOrNull() as? JsonObject
        only?.keys == member.keys && only["subscription"] == member["subscription"] && only["include"].string?.let { NamePattern.parse(it) } == NamePattern(names = listOf(name))
    }?.let(Profile::name)

    /** What to call a new one beside the names [taken]: `机场/香港 01`, or without the
     * subscription where the nodes themselves are called that. */
    fun name(taken: Set<String>): String = ComponentCheck.uniqueName(if (name == tag) "$source/$name" else name, taken)

    fun group(called: String): JsonElement =
        ComponentChange.op("upsert", "groups", called, JsonObject(mapOf("name" to JsonPrimitive(called), "members" to JsonArray(listOf(member)))))
}
