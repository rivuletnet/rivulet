package dev.rivulet.app.model

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import dev.rivulet.app.logic.Format
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import dev.rivulet.app.logic.FlowFacts
import dev.rivulet.app.logic.FlowRow
import dev.rivulet.app.logic.HostReach
import dev.rivulet.app.logic.InsightConnections
import dev.rivulet.app.logic.Labels
import dev.rivulet.app.logic.LinkKey
import dev.rivulet.app.logic.LinkNaming
import dev.rivulet.app.logic.LinkPoint
import dev.rivulet.app.logic.LinkTrace
import dev.rivulet.app.logic.Phrase
import dev.rivulet.app.logic.ProblemTone
import dev.rivulet.app.logic.SubjectFact
import dev.rivulet.app.logic.SubjectLive
import dev.rivulet.app.logic.SubjectStatus
import dev.rivulet.app.logic.own
import dev.rivulet.app.logic.marked
import dev.rivulet.app.logic.tone
import dev.rivulet.control.FlowOriginKind
import dev.rivulet.control.InsightCondition
import dev.rivulet.control.InsightOutbounds
import dev.rivulet.control.InsightProblem
import dev.rivulet.control.InsightProblemKind
import dev.rivulet.control.InsightSiteDetail
import dev.rivulet.control.SiteKey
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.isActive
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import kotlinx.coroutines.withTimeoutOrNull

/** The insight tab: 连接 is about who, 发现 about when. */
enum class InsightMode(private val localized: () -> String) {
    Links({ tr(S.connections) }), Discoveries({ tr(S.discoveries) });

    val title: String get() = localized()
}

/** What the insight's pages share: the live connections and the lists over them, what the kernel
 * found and how an app, a site or an outbound is doing. */
class InsightModel(
    val store: KernelStore,
    private val scope: CoroutineScope,
    private val settings: AppSettings? = null,
    val appName: (String) -> String? = { null },
    private val clock: () -> Long = System::currentTimeMillis,
) {
    var mode by mutableStateOf(InsightMode.Links)
    val flows = ConnectionsModel(store, scope, clock)
    val discovery = DiscoveryReport(store, scope, appName, clock)
    val subjects = SubjectReport(store)

    /** The list of 连接 itself. */
    val links = LinkInvestigation()

    /** The lists cover every network, not only the current one. */
    var everywhere by mutableStateOf(false)
    val network: String? get() = if (everywhere) null else store.info?.network?.id

    // MARK: Lists opened over a page

    private val lists = LinkedHashMap<Long, LinkInvestigation>()
    private var last = 0L

    /** A number of its own for a list over a page, also after the app was ended in between. */
    fun listNumber(): Long {
        last = maxOf(last + 1, clock())
        return last
    }

    /** The list of [number], 0 for that of 连接. One long out of sight is made again. */
    fun list(number: Long, make: LinkInvestigation.() -> Unit = {}): LinkInvestigation {
        if (number == 0L) return links
        val list = lists.remove(number) ?: LinkInvestigation().also { it.period = links.period }.apply(make)
        lists[number] = list
        if (lists.size > KEPT_LISTS) lists.remove(lists.keys.first())
        return list
    }

    // MARK: Reading

    private var users = 0
    private var discovering = 0
    private var poll: Job? = null

    /** The problems are read while any page shows them or marks something by them; the rest of 发现
     * only with [all]. */
    fun attach(all: Boolean) {
        users++
        if (all) discovering++
        if (all || users == 1) {
            poll?.cancel()
            poll = scope.launch {
                while (isActive) {
                    val open = store.status.isOpen
                    discovery.refresh(discovering > 0)
                    // At once when there is a kernel to ask.
                    withTimeoutOrNull(EVERY_MS) { snapshotFlow { store.status.isOpen }.first { it != open } }
                }
            }
        }
    }

    fun detach(all: Boolean) {
        users--
        if (all) discovering--
        if (users == 0) poll?.cancel()
    }

    // MARK: Connections

    val naming: LinkNaming get() = naming(flows::ruleTitle)

    /** What names a connection on its own page. */
    val namingThen: LinkNaming get() = naming(flows::ruleThen)

    private fun naming(rule: (FlowRow) -> String) = LinkNaming(store.flowGeneration, store.flowRoles(), appName, discovery.troubles, rule)

    /** The connections in scope now, up to [now]. */
    fun frame(now: Long): LinkInvestigation.Frame {
        val network = network
        return LinkInvestigation.Frame(
            now + 1, network, if (network == null) flows.rows else flows.rows.filter { it.isOn(network) }, incomplete = flows.unavailable != null || flows.omitted > 0,
        )
    }

    /** How many connections every network has under the same conditions, 0 when the list covers them. */
    fun others(state: LinkInvestigation, now: Long): Int =
        if (network == null || state.paused != null) 0 else state.pool(LinkInvestigation.Frame(now + 1, null, flows.rows), naming, flows::speed).visible.size

    /** Whether something tells which app a connection is of, Rivulet's own included. */
    val namesApps: Boolean get() = discovery.namesApps || flows.rows.any { it.origin?.kind == FlowOriginKind.App || it.own }

    /** The facts of a connection, against its way out's usual figures. */
    fun sheet(row: FlowRow, outbounds: InsightOutbounds?, nowMs: Long = clock()): FlowFacts.Sheet = FlowFacts.sheet(
        row,
        FlowFacts.Context(
            role = store.flowRoles()[row.outbound], outbound = outbounds?.outbounds?.firstOrNull { it.outbound == row.outbound },
            from = row.origin?.let { InsightConnections.name(it, appName) },
            rule = flows.ruleThen(row), nowMs = nowMs,
        ),
    )

    // MARK: Pins

    /** What the choosers keep at their top. */
    var pins: List<LinkPoint> by mutableStateOf(settings?.pins.orEmpty())
        private set

    fun pinned(point: LinkPoint): Boolean = pins.any { it.id == point.id }

    fun togglePin(point: LinkPoint) {
        pins = if (pinned(point)) pins.filter { it.id != point.id } else pins + point
        settings?.pins = pins
    }

    // MARK: How something is doing

    /** What the listed period's connections say of it. */
    fun live(key: LinkKey, frame: LinkInvestigation.Frame, period: LinkInvestigation.Period): SubjectLive {
        val naming = naming
        return SubjectLive(if (key.own) frame.rows else frame.rows.filterNot { it.own }, key, frame.end - period.minutes * 60_000L, frame.end, naming.troubles) { LinkTrace(it, naming).direct }
    }

    /** Null when there is nothing to say of it yet, or the figures say it. */
    fun status(answer: SubjectReport.Answer?, live: SubjectLive, now: Long): SubjectStatus? {
        // How many hosts are in trouble: red only when the list has it red.
        val troubled = HostReach.words(live.troubled)?.let { SubjectStatus(it, if (live.trouble != null) ProblemTone.Failing else ProblemTone.Note, failed = true) }
        val failed = troubled.takeIf { live.fails }
        val fine = SubjectStatus(tr(S.normal), ProblemTone.Note)
        val none = SubjectStatus(tr(S.not_connected), ProblemTone.Note)
        return when (answer) {
            null -> null
            is SubjectReport.Answer.Site -> (live.trouble?.problem ?: discovery.running(answer.detail.usage.problem))
                ?.let { SubjectStatus(store.words(it).title, it.marked, it) }
                ?: troubled ?: if (answer.detail.usage.flows == 0L && live.total == 0) none else fine
            is SubjectReport.Answer.Exit -> discovery.running(answer.use.problem)?.let {
                val words = store.words(it)
                SubjectStatus(listOfNotNull(words.state, words.`when`(now)).joinToString(Format.comma), it.marked, it)
            } ?: failed ?: when {
                answer.use.flows == 0L && live.total == 0 -> none
                // Slower than usual, but not found to be a problem: the two numbers say it.
                answer.use.time.run { nowMs != null && usualHighMs != null && nowMs!! > usualHighMs!! } -> null
                else -> fine
            }
            is SubjectReport.Answer.App -> troubled.takeIf { live.trouble?.condition == InsightCondition.Failing } ?: failed ?: run {
                val slow = answer.origin.sites.orEmpty().count { live.condition(it.site.key) == InsightCondition.Slow }
                if (slow > 0) SubjectStatus(tr(S.sites_that_slowed_down, slow), ProblemTone.Slow) else troubled ?: fine
            }
        }
    }

    fun facts(answer: SubjectReport.Answer?, live: SubjectLive): List<SubjectFact> {
        val now = SubjectFact(tr(S.now), SubjectFact.Value.Moved(live.down, live.up, perSecond = true))
        fun day(down: Long, up: Long) = SubjectFact(tr(S.twenty_four_hours), SubjectFact.Value.Moved(down, up, perSecond = false))
        val blocked = if (live.blocked == 0) null else SubjectFact(tr(S.dns_blocks), SubjectFact.Value.Text(tr(S.domains, live.blocked)))
        return when (answer) {
            null -> listOf(now)
            is SubjectReport.Answer.App -> listOfNotNull(now, blocked, day(answer.origin.downloadedBytes, answer.origin.uploadedBytes))
            is SubjectReport.Answer.Site -> {
                // The one marked as in use below. The rule is of the last connection, which may
                // be from before the site was sent another way.
                val exit = answer.detail.usage.outbound ?: live.latest?.outbound
                listOfNotNull(
                    exit?.let { SubjectFact(tr(S.outbound), SubjectFact.Value.Text(Labels.outbound(it))) },
                    live.latest?.takeIf { it.outbound == exit }?.let { SubjectFact(Phrase.rule, SubjectFact.Value.Text(flows.ruleTitle(it))) },
                    blocked,
                    day(answer.detail.usage.downloadedBytes, answer.detail.usage.uploadedBytes),
                )
            }
            is SubjectReport.Answer.Exit -> {
                val use = answer.use
                // What got through before it failed says nothing of now.
                val time = use.time.nowMs.takeUnless { discovery.trouble(use.outbound)?.kind == InsightProblemKind.Failing }
                listOfNotNull(
                    SubjectFact(tr(S.latency), SubjectFact.Value.Latency(time, use.time.usualMs)),
                    SubjectFact(tr(S.couldn_t_connect), SubjectFact.Value.Text(if (live.troubled.isEmpty()) tr(S.none_label) else tr(S.domains, live.troubled.size))),
                    use.udp?.let { SubjectFact("UDP", SubjectFact.Value.Text(if (it) tr(S.available_status) else tr(S.unavailable_status))) }, day(use.downloadedBytes, use.uploadedBytes),
                )
            }
        }
    }

    companion object {
        /** How often it is looked whether something is due. */
        const val EVERY_MS = 5_000L
        private const val KEPT_LISTS = 6
    }
}

/** A site an app went to, or that went through an outbound. */
data class SubjectSite(
    val site: SiteKey,
    /** As the list marks it. */
    val condition: InsightCondition,
    /** Its hosts in trouble, when there are any. */
    val live: SubjectLive.Site?,
    val time: Double? = null, val bytes: Long? = null,
) {
    private val weight: Int
        get() = when {
            condition == InsightCondition.Failing -> 3
            condition == InsightCondition.Slow -> 2
            live != null -> 1
            else -> 0
        }

    companion object {
        /** The ones with something wrong first; the rest as the kernel ordered them. */
        fun of(answer: SubjectReport.Answer?, live: SubjectLive): List<SubjectSite> = when (answer) {
            is SubjectReport.Answer.Exit -> answer.sites.map { SubjectSite(it.site, it.condition, live.sites[it.site.key], time = it.response.nowMs) }
            is SubjectReport.Answer.App ->
                answer.origin.sites.orEmpty().map { SubjectSite(it.site, it.condition, live.sites[it.site.key], bytes = it.downloadedBytes + it.uploadedBytes) }
            else -> emptyList()
        }.sortedByDescending { it.weight }

        fun title(answer: SubjectReport.Answer?): String = if (answer is SubjectReport.Answer.Exit) tr(S.sites_using_it, answer.use.sites) else tr(S.sites_accessed)
    }
}

fun KernelStore.words(problem: InsightProblem) = dev.rivulet.app.logic.ProblemWords(problem, ::networkName)
