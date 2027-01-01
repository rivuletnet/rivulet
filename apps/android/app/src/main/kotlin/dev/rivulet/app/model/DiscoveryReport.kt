package dev.rivulet.app.model

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import dev.rivulet.app.logic.LinkKey
import dev.rivulet.app.logic.LinkPoint
import dev.rivulet.app.logic.ProblemTone
import dev.rivulet.app.logic.Troubles
import dev.rivulet.app.logic.isAbout
import dev.rivulet.app.logic.FlowRow
import dev.rivulet.app.logic.point
import dev.rivulet.app.logic.running
import dev.rivulet.app.logic.said
import dev.rivulet.app.logic.tone
import dev.rivulet.control.ConclusionLevel
import dev.rivulet.control.ConclusionObjectKind
import dev.rivulet.control.FlowFilter
import dev.rivulet.control.FlowOrigin
import dev.rivulet.control.FlowOriginKind
import dev.rivulet.control.FlowPage
import dev.rivulet.control.FlowScope
import dev.rivulet.control.InsightAppBytes
import dev.rivulet.control.InsightBar
import dev.rivulet.control.InsightCondition
import dev.rivulet.control.InsightIconQuery
import dev.rivulet.control.InsightLeg
import dev.rivulet.control.InsightOrigin
import dev.rivulet.control.InsightOriginsQuery
import dev.rivulet.control.InsightOverview
import dev.rivulet.control.InsightOverviewQuery
import dev.rivulet.control.InsightProblem
import dev.rivulet.control.InsightProblemDetail
import dev.rivulet.control.InsightProblemKind
import dev.rivulet.control.InsightProblemQuery
import dev.rivulet.control.InsightProblemsQuery
import dev.rivulet.control.InsightSite
import dev.rivulet.control.InsightSiteUsage
import dev.rivulet.control.InsightSitesQuery
import dev.rivulet.control.InsightSubjectKind
import dev.rivulet.control.Methods
import dev.rivulet.control.SiteKey
import dev.rivulet.control.call
import dev.rivulet.control.flows
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.async
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

/** What 发现 shows: the traffic over time, the problems in it and what moved the most. The problems
 * are read while any page of the insight shows, the rest only while 发现 does. */
class DiscoveryReport(
    private val store: KernelStore,
    private val scope: CoroutineScope,
    private val appName: (String) -> String?,
    private val clock: () -> Long = System::currentTimeMillis,
) {
    enum class Span(private val localized: () -> String, val length: Long) {
        Day({ tr(S.twenty_four_hours) }, DAY_MS), Days({ tr(S.ten_days) }, 10 * DAY_MS);

        val title: String get() = localized()

        /** Quarter hours or three hours at a time, and twice that where the chart is narrow. */
        fun bars(narrow: Boolean): Long = (if (this == Day) 96L else 80L) / if (narrow) 2 else 1
    }

    /** What the answers are for. */
    data class Question(val network: String?, val span: Span, val narrow: Boolean)

    var span by mutableStateOf(Span.Day)

    /** Every network when null. */
    var network: String? by mutableStateOf(null)
        private set

    /** The chart is a phone's. */
    var narrow by mutableStateOf(true)
    val question: Question get() = Question(network, span, narrow)

    var overview: InsightOverview? by mutableStateOf(null)
        private set
    var apps: List<InsightOrigin> by mutableStateOf(emptyList())
        private set
    var sites: List<InsightSiteUsage> by mutableStateOf(emptyList())
        private set

    /** The running ones first, then the latest. */
    var problems: List<InsightProblem> by mutableStateOf(emptyList())
        private set
    var loaded by mutableStateOf(false)
        private set
    var unavailable: String? by mutableStateOf(null)
        private set

    /** Whether the network that was chosen has had its bars and what moved, and its problems, or
     * the kernel could not say. */
    private var told by mutableStateOf(false)
    private var asked by mutableStateOf(false)

    /** All of it is there for the network that was chosen, or will not be: what stands under the
     * chart shows at once, so that nothing that arrives later moves it from under a finger. */
    val ready: Boolean get() = unavailable != null || told && asked

    /** What is known of a problem that was opened, and how many of its connections are still kept. */
    data class Detail(val answer: InsightProblemDetail, val kept: Long)

    private var details: Map<Long, Detail> by mutableStateOf(emptyMap())

    private var answered: Pair<Question, Long>? = null
    private var problemsAt: Long? = null
    private var problemRequest = 0
    private var epoch = store.connectionEpoch

    fun show(network: String?) {
        if (network == this.network) return
        this.network = network
        problems = emptyList()
        details = emptyMap()
        loaded = false
        told = false
        asked = false
        problemsAt = null
    }

    /** Those the user is told of. One too brief or too uncertain for that is told of on the
     * page of its site, and leads to its own from there. */
    val listed: List<InsightProblem> get() = problems.filter { it.level != ConclusionLevel.RecordOnly }

    /** Those going on that the user can feel. */
    val pressing: Int get() = listed.count { it.running && it.tone != ProblemTone.Note }

    fun running(id: Long?): InsightProblem? = problems.firstOrNull { it.id == id && it.running }

    private fun InsightProblem.isOf(node: String) = running && `object`.kind == ConclusionObjectKind.Node && `object`.name == node

    /** What a node is going through. */
    fun trouble(node: String): InsightProblem? = problems.firstOrNull { it.isOf(node) }

    /** The nodes that do well while this one does not, and what each takes. */
    fun measured(besides: String): Map<String, Double> {
        val out = HashMap<String, Double>()
        for (way in problems.filter { it.isOf(besides) }.flatMap { it.measures.orEmpty() }) {
            if (way.leg == InsightLeg.Node && way.slow != true) out.merge(way.outbound ?: continue, way.nowMs ?: continue, ::minOf)
        }
        return out
    }

    /** What the listed problems do to connections and what they are of. */
    val troubles: Troubles get() = Troubles.listed(problems)

    /** How a site or a node is doing, by what is only recorded too: to choose another node. */
    val conditions: Map<LinkKey, InsightCondition> get() = Troubles(problems).conditions

    // MARK: One problem

    /** The problem as its page shows it. */
    fun problem(id: Long): InsightProblem? = details[id]?.answer?.problem ?: problems.firstOrNull { it.id == id }

    fun detail(id: Long): Detail? = details[id]

    /** Whether the kernel no longer has the problem a page is open for: one that turned out to be
     * part of another, or fell out of the record. */
    fun lost(id: Long): Boolean = loaded && problem(id) == null

    suspend fun read(id: Long) {
        if (!store.status.isOpen) return
        val answer = runCatching { store.connection.call(Methods.insightProblem, InsightProblemQuery(id = id)) }.getOrNull() ?: return
        // The kernel's own count is of every way out at the time.
        val kept = answer.flows?.let { runCatching { store.connection.flows(page(answer.problem, limit = 1)).total }.getOrNull() }
        if (loaded && problems.none { it.id == id }) return
        details = (details - id).entries.toList().takeLast(KEPT - 1).associate { it.toPair() } + (id to Detail(answer, kept ?: 0))
    }

    /** The connections of a problem that are still kept one by one. */
    suspend fun connections(problem: InsightProblem): LinkInvestigation.Frame {
        val list = store.connection.flows(page(problem, limit = ConnectionsModel.KEEP_FINISHED.toLong()))
        return LinkInvestigation.Frame(problem.endedMs ?: clock(), null, list.flows.map(FlowRow::of), incomplete = list.total > list.flows.size)
    }

    private fun page(problem: InsightProblem, limit: Long) = FlowPage(
        filter = FlowFilter(
            networkId = problem.networkId, outbound = problem.`object`.name.takeIf { problem.`object`.kind == ConclusionObjectKind.Node },
            service = if (problem.`object`.kind == ConclusionObjectKind.Site) problem.site?.key ?: problem.`object`.name else null,
        ),
        limit = limit, scope = FlowScope.Closed, sinceMs = problem.startedMs, untilMs = (problem.endedMs ?: clock()) + 1,
    )

    /** The problem that something the kernel told of is about: the one that runs, or the latest that
     * ran within a day. Waits for a kernel that is only being connected to. */
    suspend fun latest(kind: ConclusionObjectKind, name: String): InsightProblem? {
        for (i in 0 until 50) if (store.status.isOpen) break else delay(200)
        problemsAt = null
        loadProblems()
        val since = clock() - DAY_MS
        return problems.filter { it.isAbout(kind, name) && (it.running || it.lastMs >= since) }
            .maxWithOrNull(compareBy<InsightProblem> { it.running }.thenBy { it.startedMs })
    }

    // MARK: Reading

    /** Reads what is due. [showing] is whether 发现 itself is on screen. */
    suspend fun refresh(showing: Boolean) {
        if (!store.status.isOpen) return
        if (epoch != store.connectionEpoch) {
            // Another kernel can use the numbers again.
            epoch = store.connectionEpoch
            details = emptyMap()
            answered = null
            problemsAt = null
        }
        coroutineScope {
            launch { loadProblems() }
            if (showing) launch { load() }
        }
    }

    private suspend fun load() {
        val question = question
        val now = clock()
        answered?.let { (asked, at) -> if (asked == question && now - at in 0 until EVERY_MS) return }
        answered = question to now
        val c = store.connection
        val since = now - question.span.length
        try {
            coroutineScope {
                val a = async { runCatching { c.call(Methods.insightOrigins, InsightOriginsQuery(limit = 100, networkId = question.network, sinceMs = since)) }.getOrNull() }
                val s = async { runCatching { c.call(Methods.insightSites, InsightSitesQuery(limit = 100, networkId = question.network, sinceMs = since)) }.getOrNull() }
                val o = c.call(Methods.insightOverview, InsightOverviewQuery(bars = question.span.bars(question.narrow), networkId = question.network, sinceMs = since))
                val origins = a.await()?.origins.orEmpty()
                val used = s.await()?.sites.orEmpty()
                if (question != this@DiscoveryReport.question) return@coroutineScope
                overview = o
                apps = origins
                sites = used
                unavailable = null
                told = true
                icons(used.map { it.site })
            }
        } catch (e: Exception) {
            if (question == this.question) answered = null
            if (e is CancellationException) throw e
            if (question == this.question) unavailable = KernelStore.message(e)
        }
    }

    private suspend fun loadProblems() {
        val now = clock()
        if (!store.status.isOpen || problemsAt?.let { now - it in 0 until PROBLEMS_EVERY_MS } == true) return
        problemsAt = now
        val request = ++problemRequest
        val answer = runCatching { store.connection.call(Methods.insightProblems, InsightProblemsQuery(networkId = network)) }.onFailure {
            // Given up for another question: this one was not answered.
            if (it is CancellationException) {
                if (request == problemRequest) problemsAt = null
                throw it
            }
        }.getOrNull()
        if (request != problemRequest) return
        asked = true
        if (answer == null) {
            problemsAt = null
            return
        }
        problems = answer.problems
        details = details.filterKeys { id -> answer.problems.any { it.id == id } }
        loaded = true
        icons(answer.problems.flatMap { p -> p.sites.orEmpty().map { it.site } + listOfNotNull(p.site) })
    }

    private fun icons(sites: List<SiteKey>) {
        scope.launch {
            SiteIcons.shared?.offer(sites.map { InsightSite(hosts = emptyList(), iconDomain = it.key, kind = InsightSubjectKind.Domain, name = it.key) }) {
                store.connection.call(Methods.insightIcon, InsightIconQuery(service = it))
            }
        }
    }

    // MARK: What moved the most

    /** An app or a site by what it moved, and what is wrong with it, as a listed problem says. No
     * app has that: what cannot be reached is a site or an outbound it uses. */
    data class Mover(val point: LinkPoint, val down: Long, val up: Long, val note: InsightCondition? = null) {
        val total: Long get() = down + up
        val said: String? get() = note?.said(point.id.axis)
    }

    fun movers(axis: LinkKey.Axis): List<Mover> = if (axis == LinkKey.Axis.Source) movingApps else movingSites

    private val movingApps: List<Mover>
        get() = apps.map { app -> Mover(LinkPoint.origin(FlowOrigin(key = app.key, kind = app.kind, name = app.name), appName), app.downloadedBytes, app.uploadedBytes) }
            .sortedByDescending { it.total }

    private val movingSites: List<Mover>
        get() {
            val troubles = troubles
            return sites.map { site -> LinkPoint.site(site.site).let { Mover(it, site.downloadedBytes, site.uploadedBytes, troubles[it.id]?.condition) } }.sortedByDescending { it.total }
        }

    /** Whether the kernel can tell which app a connection is of. */
    val namesApps: Boolean get() = apps.any { it.kind == FlowOriginKind.App }

    /** Those that ran in a bar's time. */
    fun problems(during: InsightBar): List<InsightProblem> = listed.filter { it.startedMs < during.startMs + during.durationMs && it.lastMs >= during.startMs }

    /** Who an app of a problem is. The kernel calls each of them an app there, the system's processes
     * too, while everywhere else those are what they are. */
    fun origin(app: InsightAppBytes): LinkPoint {
        val known = apps.firstOrNull { it.key == app.key && (it.kind == FlowOriginKind.App || it.kind == FlowOriginKind.System) }
        return LinkPoint.origin(FlowOrigin(key = app.key, kind = known?.kind ?: app.kind, name = known?.name ?: app.name), appName)
    }

    /** A site by its name where a report has told it; what leads here may know only the domain. */
    fun named(point: LinkPoint): LinkPoint {
        if (point.id.axis != LinkKey.Axis.Site || point.title != point.id.name) return point
        val told = sites.asSequence().map { it.site } + problems.asSequence().flatMap { p -> listOfNotNull(p.site) + p.sites.orEmpty().map { it.site } }
        return told.firstOrNull { it.key == point.id.name && it.name != null }?.let(LinkPoint::site) ?: point
    }

    companion object {
        private const val DAY_MS = 86_400_000L

        /** How long an answer stands: a day's bars move slowly, a problem can start any moment. */
        const val EVERY_MS = 60_000L
        private const val PROBLEMS_EVERY_MS = 15_000L

        /** How many opened problems keep what was read of them, for a page gone back to. */
        private const val KEPT = 8
    }
}
