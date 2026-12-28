package dev.rivulet.app.logic

import dev.rivulet.control.RuleBlock
import dev.rivulet.control.RuleComment

/**
 * The rules as their author wrote them (the macOS App's `RuleLayout`): which stand together, what
 * is above and below those, and what is beside one alone. The kernel says where a block begins.
 */
class RuleLayout private constructor(
    /** What each rule is, whatever its place. */
    val ids: List<Int>,
    private val blocks: List<Block>,
    private val comments: Map<Int, RuleComment>,
) {
    /** What lies between two rules that do not stand together: the comment [below] the upper ones,
     * the space, and the comment [above] the lower ones. */
    data class Seam(
        /** The rule under it, or the number of rules at the end. */
        val at: Int,
        val below: String? = null,
        val spaced: Boolean = false,
        val above: String? = null,
    )

    sealed interface Line {
        data class Between(val seam: Seam) : Line

        data class Rule(val at: Int) : Line
    }

    /** A line that stays the same one while rules move, come and go. */
    data class Row(val id: String, val line: Line)

    private data class Block(
        val id: Int,
        val above: String?,
        val below: String?,
        val spaced: Boolean,
        /** The rules in it, by what they are and not by their place. */
        val rules: List<Int>,
    )

    val rows: List<Row> = buildList {
        var i = 0
        var below: String? = null
        for (block in blocks) {
            if (below != null || block.above != null || block.spaced && i > 0) {
                // With a comment more or less it is another line: a list only moves the others for those.
                val has = (if (below == null) "" else " below") + (if (block.above == null) "" else " above")
                add(Row("seam ${block.id}$has", Line.Between(Seam(i, below, i > 0 && block.spaced, block.above))))
            }
            for (rule in block.rules) add(Row(key(rule), Line.Rule(i++)))
            below = block.below
        }
        if (below != null) add(Row("seam end", Line.Between(Seam(i, below))))
    }
    val lines: List<Line> get() = rows.map { it.line }

    constructor() : this(emptyList(), emptyList(), emptyMap())

    constructor(count: Int, blocks: List<RuleBlock>, comments: List<RuleComment>) : this((0 until count).toList(), blocks, comments, RuleLayout())

    constructor(ids: List<Int>, blocks: List<RuleBlock>, comments: List<RuleComment>, after: RuleLayout) : this(
        ids, blocks(ids, blocks, after),
        comments.mapNotNull { c -> ids.getOrNull(c.index.toInt())?.let { it to c } }.asReversed().toMap(),
    )

    override fun equals(other: Any?) = other is RuleLayout && rows == other.rows && ids.map(comments::get) == other.ids.map(other.comments::get)

    override fun hashCode() = rows.hashCode()

    /** What the line of the rule at [i] goes by. */
    fun row(i: Int): String? = ids.getOrNull(i)?.let(::key)

    /** All that is written of this rule alone, to be changed with it. */
    fun comment(i: Int): String? = ids.getOrNull(i)?.let { comments[it]?.text }

    /** The part of it no line of the list shows yet. */
    fun beside(i: Int): String? = line(ids.getOrNull(i)?.let { comments[it]?.beside })

    fun seam(at: Int): Seam? = rows.firstNotNullOfOrNull { row -> (row.line as? Line.Between)?.seam?.takeIf { it.at == at } }

    /** The rules that stand together with the one at [i]. */
    fun block(i: Int): IntRange? {
        var first = 0
        for (block in blocks) {
            val end = first + block.rules.size
            if (i in first until end) return first until end
            first = end
        }
        return null
    }

    /** Whether these can stand apart under a comment of their own: no other rule would lose what is
     * written above or below it, and nothing is written between them. */
    fun parts(rules: IntRange): Boolean {
        var first = 0
        for (block in blocks) {
            val own = first until first + block.rules.size
            first += block.rules.size
            if (own.first > rules.last || own.last < rules.first) continue
            if (block.above != null && (own.last > rules.last || own.first > rules.first)) return false
            if (block.below != null && (own.first < rules.first || own.last < rules.last)) return false
        }
        return true
    }

    /** Where a rule is put: its place among the others, and whether it joins the rules above that
     * place or the ones [under] it. Between two blocks these are different places. */
    data class Place(val at: Int, val under: Boolean)

    /** Where the rule at [from] goes when it is dropped above the line [offset] of [rows]; null when
     * that is where it is. */
    fun place(from: Int, offset: Int): Place? {
        fun rest(i: Int) = if (i > from) i - 1 else i
        val others = rows.withIndex().filter { it.value.line != Line.Rule(from) }
        val over = others.lastOrNull { it.index < offset }?.value?.line
        val under = others.firstOrNull { it.index >= offset }?.value?.line
        val place = when {
            over is Line.Rule -> Place(rest(over.at) + 1, true)
            under is Line.Rule -> Place(rest(under.at), false)
            over == null && from > 0 -> Place(0, false)
            over is Line.Between && over.seam.at == ids.size && from != ids.size - 1 -> Place(ids.size - 1, true)
            // Within its own two seams, where it is alone.
            else -> return null
        }
        val block = block(from)
        if (place.at != from || block == null) return place
        return place.takeUnless { if (place.under) from > block.first else from < block.last }
    }

    /** Whether the rule under the place [to] is alone below a title once the one at [from] is gone:
     * the title would be taken for its own. */
    fun titled(from: Int, to: Place): Boolean {
        val rule = ids.getOrNull(from)
        val next = (ids - listOfNotNull(rule).toSet()).getOrNull(to.at).takeIf { !to.under } ?: return false
        return blocks.any { it.above != null && it.rules - listOfNotNull(rule).toSet() == listOf(next) }
    }

    /** The list with the rule at [from] put there, as the kernel is going to say it. */
    fun moving(from: Int, to: Place): RuleLayout {
        val rule = ids.getOrNull(from) ?: return this
        val rest = ids - rule
        val left = blocks.map { it.copy(rules = it.rules - rule) }.filter { it.rules.isNotEmpty() }
        val beside = rest.getOrNull(if (to.under) to.at - 1 else to.at) ?: rest.lastOrNull() ?: return this
        return RuleLayout(
            rest.toMutableList().apply { add(minOf(to.at, size), rule) },
            left.map { block ->
                val at = block.rules.indexOf(beside)
                if (at < 0) block else block.copy(rules = block.rules.toMutableList().apply { add(if (to.under) at + 1 else at, rule) })
            },
            comments,
        )
    }

    /** The one rule that went elsewhere between this and [next], and where to; [likely] when either
     * of two could have. Null when anything else changed. */
    fun moved(next: RuleLayout, likely: Int? = null): Pair<Int, Place>? {
        if (rows == next.rows || ids.size != next.ids.size) return null
        val first = ids.indices.firstOrNull { ids[it] != next.ids[it] }
        val last = ids.indices.lastOrNull { ids[it] != next.ids[it] }
        // Across a comment alone, no rule has another number.
        val rules = listOfNotNull(likely, first?.let(ids::get), last?.let(ids::get)).distinct()
        for (rule in rules) {
            val from = ids.indexOf(rule)
            val at = next.ids.indexOf(rule)
            if (from < 0 || at < 0) continue
            for (under in listOf(true, false)) Place(at, under).let { if (moving(from, it).rows == next.rows) return from to it }
        }
        return null
    }

    companion object {
        private fun key(rule: Int) = "rule $rule"

        private fun some(text: String?) = text?.takeIf { it.isNotBlank() }

        private fun blocks(ids: List<Int>, given: List<RuleBlock>, old: RuleLayout): List<Block> {
            val starts = given.filter { it.first.toInt() in ids.indices }.let { if (it.firstOrNull()?.first?.toInt() == 0) it else listOf(RuleBlock(first = 0)) + it }
            // A block is the one it shares most rules with.
            val free = old.blocks.toMutableList()
            var next = (old.blocks.maxOfOrNull { it.id } ?: -1) + 1
            return starts.mapIndexed { n, block ->
                val end = starts.getOrNull(n + 1)?.first?.toInt() ?: ids.size
                val rules = ids.subList(minOf(block.first.toInt(), end), end)
                val best = free.maxByOrNull { was -> was.rules.count(rules::contains) }?.takeIf { was -> was.rules.any(rules::contains) }
                if (best != null) free -= best
                Block(best?.id ?: next++, some(block.above), some(block.below), block.spaced == true, rules)
            }
        }

        /** A comment in one line, as the list has room for. */
        fun line(text: String?): String? = text.orEmpty().lines().map(String::trim).filter(String::isNotEmpty).joinToString(" ").ifEmpty { null }

        /** A piece of a comment: words, or a command. */
        data class Piece(val text: String, val code: Boolean = false)

        /** A comment in pieces: what a pair of backticks is around is code, and loses them. Nothing
         * else of Markdown is read. */
        fun words(text: String): List<Piece> = buildList {
            val plain = StringBuilder()
            fun flush() {
                if (plain.isNotEmpty()) add(Piece(plain.toString()))
                plain.clear()
            }
            var at = 0
            while (true) {
                val open = text.indexOf('`', at)
                val close = if (open < 0) -1 else text.indexOf('`', open + 1)
                if (close < 0) break
                val code = text.substring(open + 1, close)
                if (code.isBlank()) plain.append(text, at, close + 1)
                else {
                    plain.append(text, at, open)
                    flush()
                    add(Piece(code, code = true))
                }
                at = close + 1
            }
            plain.append(text, at, text.length)
            flush()
        }

        /** Who the rules are that are there [now], by who they were. */
        fun identify(now: List<RuleOrigin>, old: List<RuleOrigin>, ids: List<Int>): List<Int> {
            if (old.size != ids.size) return now.indices.toList()
            val free = old.indices.groupByTo(HashMap()) { old[it].rule }
            val found = now.map { free[it.rule]?.removeFirstOrNull() }.toMutableList()
            val left = (old.indices.toSet() - found.filterNotNull().toSet()).toSortedSet()
            // Changed in its place, or under the same name.
            for (i in now.indices) if (found[i] == null) {
                val was = now[i].name?.let { name -> left.firstOrNull { old[it].name == name } } ?: i.takeIf(left::contains) ?: continue
                found[i] = was
                left -= was
            }
            var next = (ids.maxOrNull() ?: -1) + 1
            return found.map { if (it == null) next++ else ids[it] }
        }
    }
}
