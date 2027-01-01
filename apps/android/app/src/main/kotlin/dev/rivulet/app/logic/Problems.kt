package dev.rivulet.app.logic

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import dev.rivulet.control.ConclusionEnd
import dev.rivulet.control.ConclusionLevel
import dev.rivulet.control.ConclusionObjectKind
import dev.rivulet.control.InsightCondition
import dev.rivulet.control.InsightLeg
import dev.rivulet.control.InsightMeasure
import dev.rivulet.control.InsightProblem
import dev.rivulet.control.InsightProblemKind
import dev.rivulet.control.InsightProblemMeasure
import dev.rivulet.control.InsightProblemPart
import dev.rivulet.control.SiteKey
import dev.rivulet.control.TextTable
import java.time.Instant
import java.time.LocalDate
import java.time.LocalDateTime
import java.time.ZoneId
import java.util.Locale

/** What its marks are coloured by. */
enum class ProblemTone {
    Failing, Slow,

    /** Known, and nothing for the user to feel or do. */
    Note,
}

val InsightProblem.tone: ProblemTone
    get() = when (kind) {
        InsightProblemKind.Failing -> ProblemTone.Failing
        InsightProblemKind.Slow -> ProblemTone.Slow
        else -> if (level == ConclusionLevel.NeedsYou || level == ConclusionLevel.TellsWhy) ProblemTone.Slow else ProblemTone.Note
    }

/** Quiet for one that 发现 does not list. */
val InsightProblem.marked: ProblemTone get() = if (level == ConclusionLevel.RecordOnly) ProblemTone.Note else tone

val InsightProblem.running: Boolean get() = endedMs == null

/** The measures to show: the slow ones are never the ones left out. */
val InsightProblem.shownMeasures: List<InsightProblemMeasure>
    get() = measures.orEmpty().let { all -> if (all.size > 4) all.sortedBy { it.slow != true }.take(4) else all }

val InsightProblem.sitesTitle: String
    get() {
        val hit = sites.orEmpty().map { it.condition }.toSet() - InsightCondition.Fine
        return when {
            hit.isEmpty() -> tr(S.sites_in_use_at_the_time)
            hit == setOf<InsightCondition>(InsightCondition.Slow) -> tr(S.slower_sites)
            hit == setOf<InsightCondition>(InsightCondition.Failing) -> tr(S.unreachable_sites)
            else -> tr(S.affected_sites)
        }
    }

/** What it happened to, where that has a page of its own. */
val InsightProblem.point: LinkPoint?
    get() = when (`object`.kind) {
        ConclusionObjectKind.Node -> LinkPoint(LinkKey.exit(`object`.name), `object`.name)
        ConclusionObjectKind.Site -> LinkPoint.site(site ?: SiteKey(key = `object`.name))
        else -> null
    }

/** Whether it happened to it, or took in what did. */
fun InsightProblem.isAbout(kind: ConclusionObjectKind, name: String): Boolean =
    (listOf(`object`) + parts.orEmpty().map { it.`object` }).any {
        it.name == name && (it.kind == kind || kind == ConclusionObjectKind.Node && it.kind == ConclusionObjectKind.Group)
    }

val InsightProblemMeasure.time: InsightMeasure
    get() = InsightMeasure(enough = enough, fromMs = fromMs, nowMs = nowMs, samples = samples, usualHighMs = usualHighMs, usualLowMs = usualLowMs, usualMs = usualMs)

val InsightLeg.title: String get() = TextTable.leg[raw] ?: raw

/** As the problem that makes it so is called. */
fun InsightCondition.said(axis: LinkKey.Axis): String =
    ProblemWords.phrase(raw, if (axis == LinkKey.Axis.Site) ConclusionObjectKind.Site else ConclusionObjectKind.Node)?.let(ProblemWords::state) ?: raw

/** A problem in words: what the lists, the chart and its own page call it. */
class ProblemWords(
    val problem: InsightProblem,
    /** Names a network by its identifier. */
    private val network: (String) -> String?,
    private val zone: ZoneId = ZoneId.systemDefault(),
) {
    /** What it happened to: `tokyo-naive`, `GitHub`, `家里`. */
    val subject: String
        get() = when (problem.`object`.kind) {
            ConclusionObjectKind.Network -> network(problem.`object`.name) ?: Phrase.word("scope.local_network")
            ConclusionObjectKind.Site -> problem.site?.let { it.name ?: it.key } ?: problem.`object`.name
            ConclusionObjectKind.Group -> problem.`object`.name
            ConclusionObjectKind.Device -> Phrase.kind("device")
            else -> problem.`object`.name
        }

    /** `tokyo-naive 变慢`, `GitHub 打不开`. Only the name for a kind newer than this app. */
    val title: String get() = phrase?.let { TextTable.fill(it, mapOf("subject" to subject)) } ?: subject

    /** `变慢`, `打不开`: the title where the name already stands. */
    val state: String? get() = phrase?.let(::state)

    /** The one the kernel names in `text`; by its kind for one of an earlier version. */
    private val phrase: String?
        get() = problem.text?.takeIf { it.startsWith("problem.") }?.let { TextTable.problem[it.removePrefix("problem.")] }
            ?: phrase(problem.kind.raw, problem.`object`.kind)

    /** What the kernel did about it, where the user is left with nothing to do: `改走 TCP`. */
    val done: String? get() = if (problem.tone == ProblemTone.Note) problem.action?.let { TextTable.action[it.raw] } else null

    /** Where it lies, as far as the evidence tells: `慢在 tokyo-naive`. The title when it does not,
     * or when this app has no words for it. */
    val headline: String
        get() = problem.slowIn?.let { TextTable.leg["${it.raw}/slow"] }?.let { TextTable.fill(it, mapOf("outbound" to node, "subject" to subject)) } ?: title

    /** The node the time went to, when only one can be meant. */
    private val node: String
        get() {
            if (problem.`object`.kind == ConclusionObjectKind.Node) return Labels.outbound(problem.`object`.name)
            val slow = problem.measures.orEmpty().filter { it.slow == true && it.leg == InsightLeg.Node }.mapNotNull { it.outbound }
            return slow.singleOrNull()?.let(Labels::outbound) ?: Phrase.kind("node")
        }

    // MARK: When

    private fun at(ms: Long): LocalDateTime = LocalDateTime.ofInstant(Instant.ofEpochMilli(ms), zone)

    private fun time(ms: Long): String = at(ms).let { String.format(Locale.ROOT, "%02d:%02d", it.hour, it.minute) }

    /** `昨天 21:10`, or the time alone today. */
    private fun start(now: Long): String =
        (if (at(problem.startedMs).toLocalDate() == at(now).toLocalDate()) "" else day(problem.startedMs, now, zone) + " ") + time(problem.startedMs)

    /** `01:27 起`, `21:10 · 42 分钟`. The day it is under says the rest. */
    fun `when`(now: Long): String = lasted?.let { time(problem.startedMs) + it } ?: (start(now) + tr(S.onward))

    /** The same with its day, for where no day stands above: `昨天 21:10 · 42 分钟`. */
    fun full(now: Long): String = start(now) + (lasted ?: tr(S.onward))

    private val lasted: String? get() = if (problem.running) null else " · " + length((problem.lastMs - problem.startedMs).coerceAtLeast(0))

    // MARK: Facts

    data class Fact(val label: String, val value: String, val bad: Boolean = false)

    /** What is known besides the times, and all there is without them. */
    val facts: List<Fact>
        get() = buildList {
            val measured = !problem.measures.isNullOrEmpty()
            fun add(label: String, value: String?, bad: Boolean = false) {
                if (!value.isNullOrEmpty()) add(Fact(label, value, bad))
            }
            for (o in problem.outbounds.orEmpty()) if (o.flows > 0) add(Labels.outbound(o.outbound), tr(S.failed_fraction, o.failed, o.flows), bad = o.failed * 2 > o.flows)
            problem.switch?.let { change ->
                add(tr(S.before), Labels.outbound(change.from))
                add(tr(S.switched_to), Labels.outbound(change.to))
                add(tr(S.reason), change.reason?.let { TextTable.reason[it] })
                change.failures?.takeIf { it > 0 }?.let { add(tr(S.consecutive_failures), tr(S.attempts_count, it)) }
            }
            if (!measured && problem.`object`.kind != ConclusionObjectKind.Network) problem.networkId?.let { add(Phrase.kind("network"), network(it)) }
            problem.networkChangedMs?.let { add(tr(S.connected_to_network), time(it)) }
            if (!measured && problem.sitesAffected > 0) add(tr(S.sites_affected), tr(S.item_count, problem.sitesAffected))
            add(TextTable.level.getValue("handled"), problem.action?.let { TextTable.action[it.raw] })
            if (!measured && !problem.running) add(tr(S.end), end)
            add(tr(S.same_cause), also.joinToString(Format.listSeparator))
        }

    /** Why it ended: `已恢复`, `被「家里 变慢」取代`. Nothing when what took its place is not known. */
    private val end: String?
        get() {
            val end = problem.end ?: return null
            if (end != ConclusionEnd.Superseded) return TextTable.conclusionEnd[end.raw]
            val part = problem.supersededBy ?: return null
            val title = phrase(part.kind.raw, part.`object`.kind)?.let { TextTable.fill(it, mapOf("subject" to name(part))) } ?: name(part)
            return TextTable.fill(TextTable.conclusionEnd.getValue("superseded/by"), mapOf("problem" to title))
        }

    private fun name(part: InsightProblemPart): String = when (part.`object`.kind) {
        ConclusionObjectKind.Network -> network(part.`object`.name) ?: Phrase.word("scope.local_network")
        ConclusionObjectKind.Group -> part.`object`.name
        ConclusionObjectKind.Device -> Phrase.kind("device")
        else -> part.siteName ?: part.`object`.name
    }

    /** What had the same cause and is not listed as a problem of its own, nor beside it as a site. */
    private val also: List<String>
        get() {
            val sites = problem.sites.orEmpty().map { it.site.key }.toSet()
            return problem.parts.orEmpty().filter { it.`object`.kind != ConclusionObjectKind.Site || it.`object`.name !in sites }.map(::name).distinct() - subject
        }

    companion object {
        internal fun phrase(kind: String, of: ConclusionObjectKind): String? = TextTable.problem["$kind/${of.raw}"] ?: TextTable.problem[kind]

        internal fun state(phrase: String): String = phrase.replace("{subject} ", "")

        fun length(ms: Long): String {
            val minutes = ms / 60_000
            val hours = minutes / 60
            return when {
                minutes < 1 -> tr(S.less_than_min)
                minutes < 60 -> tr(S.duration_minutes, minutes)
                hours < 24 -> if (minutes % 60 == 0L || hours >= 10) tr(S.duration_hours, hours) else tr(S.hours_minutes, hours, minutes % 60)
                else -> if (hours % 24 == 0L) tr(S.duration_days, hours / 24) else tr(S.days_hours, hours / 24, hours % 24)
            }
        }

        /** `今天`, `昨天`, `12月22日`. */
        fun day(ms: Long, now: Long, zone: ZoneId = ZoneId.systemDefault()): String {
            fun date(ms: Long): LocalDate = Instant.ofEpochMilli(ms).atZone(zone).toLocalDate()
            val day = date(ms)
            val today = date(now)
            return when (day) {
                today -> tr(S.today)
                today.minusDays(1) -> tr(S.yesterday)
                else -> Format.monthDay(day)
            }
        }
    }
}

/** The problems of one day, or those that hold now; last those the user neither feels nor has
 * anything to do about, apart from the ones that are something. */
data class ProblemDay(val title: String, val problems: List<InsightProblem>, val dated: Boolean = false) {
    companion object {
        fun group(problems: List<InsightProblem>, now: Long, zone: ZoneId = ZoneId.systemDefault()): List<ProblemDay> {
            val (noted, felt) = problems.partition { it.tone == ProblemTone.Note }
            val (running, over) = felt.partition { it.running }
            return listOfNotNull(running.takeIf { it.isNotEmpty() }?.let { ProblemDay(tr(S.now), it) }) +
                over.sortedByDescending { it.startedMs }.groupBy { ProblemWords.day(it.startedMs, now, zone) }.map { (day, list) -> ProblemDay(day, list) } +
                listOfNotNull(noted.takeIf { it.isNotEmpty() }?.let { ProblemDay(TextTable.level.getValue("handled"), it, dated = true) })
        }
    }
}
