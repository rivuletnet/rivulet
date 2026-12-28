package dev.rivulet.app.logic

import dev.rivulet.control.ConclusionLevel
import dev.rivulet.control.ConclusionObjectKind
import dev.rivulet.control.InsightCondition
import dev.rivulet.control.InsightProblem
import dev.rivulet.control.InsightProblemKind

/** What a connection, an app, a site or an outbound is caught in: a problem that 发现 lists, and
 * what it does to it. */
data class Trouble(val problem: InsightProblem, val condition: InsightCondition)

/** The problems 发现 lists as going on, asked by everything that marks a connection or what it is
 * of. So the mark beside a name, the red of a connection and that of the count of the failed ones
 * never disagree, and nothing is red while 发现 says that nothing is wrong. */
class Troubles(problems: List<InsightProblem>) {
    private val named = HashMap<LinkKey, Trouble>()
    private val networks = HashMap<String, Trouble>()

    init {
        for (problem in problems) {
            if (!problem.running || problem.tone == ProblemTone.Note) continue
            val trouble = Trouble(problem, if (problem.kind == InsightProblemKind.Failing) InsightCondition.Failing else InsightCondition.Slow)
            if (problem.`object`.kind == ConclusionObjectKind.Network) networks[problem.`object`.name] = trouble
            else if (problem.kind == InsightProblemKind.Failing || problem.kind == InsightProblemKind.Slow) problem.point?.let { mark(it.id, trouble) }
            for (site in problem.sites.orEmpty()) if (site.condition != InsightCondition.Fine) mark(LinkKey.site(site.site.key), Trouble(problem, site.condition))
        }
    }

    private fun mark(key: LinkKey, trouble: Trouble) {
        named[key] = worse(named[key], trouble)!!
    }

    /** Of a site or an outbound by itself. */
    operator fun get(key: LinkKey): Trouble? = named[key]

    val conditions: Map<LinkKey, InsightCondition> get() = named.mapValues { it.value.condition }

    /** The one a connection failed in. Null for one that did not fail, and for one that failed
     * with nothing listed: then it is no more than a connection that failed. */
    fun of(row: FlowRow): Trouble? {
        if (!InsightConnections.failed(row) || InsightConnections.blocked(row)) return null
        val site = named[LinkKey.site(row.to.site?.key ?: row.to.key)] ?: named[LinkKey.site(row.to.key)]
        return worse(site, named[LinkKey.exit(row.outbound)]) ?: networks[row.networkId]
    }

    companion object {
        val none = Troubles(emptyList())

        /** Those the user is told of. */
        fun listed(problems: List<InsightProblem>) = Troubles(problems.filter { it.level != ConclusionLevel.RecordOnly })

        fun worse(a: Trouble?, b: Trouble?): Trouble? =
            if (a == null || b == null) a ?: b else if (b.condition == InsightCondition.Failing && a.condition != InsightCondition.Failing) b else a
    }
}
