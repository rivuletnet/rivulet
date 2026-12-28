package dev.rivulet.app.model

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import dev.rivulet.app.logic.LinkKey
import dev.rivulet.app.logic.LinkPoint
import dev.rivulet.app.logic.Reroute
import dev.rivulet.app.logic.SubjectLive
import dev.rivulet.app.logic.going
import dev.rivulet.app.logic.tested
import dev.rivulet.control.FlowOriginKind
import dev.rivulet.control.InsightAppPoint
import dev.rivulet.control.InsightAppsQuery
import dev.rivulet.control.InsightCondition
import dev.rivulet.control.InsightCurve
import dev.rivulet.control.InsightOrigin
import dev.rivulet.control.InsightOriginsQuery
import dev.rivulet.control.InsightOutboundUsageQuery
import dev.rivulet.control.InsightOutboundUse
import dev.rivulet.control.InsightSiteDetail
import dev.rivulet.control.InsightSiteOutbound
import dev.rivulet.control.InsightSiteQuery
import dev.rivulet.control.InsightSiteUsage
import dev.rivulet.control.InsightSitesQuery
import dev.rivulet.control.Methods
import dev.rivulet.control.Overlay
import dev.rivulet.control.SiteKey
import dev.rivulet.control.call
import kotlinx.coroutines.async
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.withTimeoutOrNull

/** The last 24 hours of an app, a site or an outbound, and the ways to change where it goes. Read
 * when its page opens and kept fresh while it shows. */
class SubjectReport(private val store: KernelStore) {
    sealed interface Answer {
        /** [hours] is empty for a system process: only an app's are kept. */
        data class App(val origin: InsightOrigin, val hours: List<InsightAppPoint>) : Answer

        data class Site(val detail: InsightSiteDetail) : Answer

        data class Exit(val use: InsightOutboundUse, val curve: InsightCurve?, val sites: List<InsightSiteUsage>) : Answer

        /** What was asked about, as the kernel calls it: what led here may know a site only by its domain. */
        fun named(point: LinkPoint): LinkPoint = if (this is Site) LinkPoint.site(detail.usage.site) else point

        /** A site as it goes now, by its connections since the kernel was asked. */
        fun going(live: SubjectLive): Answer = if (this is Site) Site(detail.going(live)) else this

        /** A site with what the last test of it measured. */
        fun tested(test: DiagnoseModel): Answer =
            if (this is Site) Site(detail.tested(test.way(detail.testTarget.ifEmpty { detail.usage.site.key }))) else this
    }

    data class Question(val key: LinkKey, val network: String?)

    /** A choice made here, to go back from. */
    data class Change(val group: String, val from: String, val to: String)

    /** The latest answers: a page gone back to has its own at once. */
    private var kept: Map<Question, Answer> by mutableStateOf(emptyMap())

    /** Asked, and the kernel knows nothing of it. */
    private var unknown: Question? by mutableStateOf(null)
    private var changes: Map<String, Change> by mutableStateOf(emptyMap())

    /** The temporary changes in effect, those of [Reroute] among them. */
    private var overlays: List<Overlay> by mutableStateOf(emptyList())

    fun answer(question: Question): Answer? = kept[question]
    fun empty(question: Question): Boolean = unknown == question

    /** Reads [question] and keeps its answer fresh until cancelled: again once a minute, and as
     * soon as something can send connections another way. */
    suspend fun follow(question: Question) {
        fun stands() = store.turns to store.status.isOpen
        while (true) {
            val then = stands()
            read(question)
            withTimeoutOrNull(DiscoveryReport.EVERY_MS) { snapshotFlow(::stands).first { it != then } }
        }
    }

    suspend fun read(question: Question) {
        if (!store.status.isOpen) return
        val answer = load(question)
        if (answer != null) kept = (kept - question).entries.toList().takeLast(KEPT - 1).associate { it.toPair() } + (question to answer)
        if (answer != null || kept[question] == null) unknown = question.takeIf { answer == null }
    }

    private suspend fun load(q: Question): Answer? = coroutineScope {
        val c = store.connection
        when (q.key.axis) {
            LinkKey.Axis.Source -> {
                val kind = FlowOriginKind.of(q.key.kind)
                val origins = async { runCatching { c.call(Methods.insightOrigins, InsightOriginsQuery(kind = kind, limit = 200, networkId = q.network, sites = true)) }.getOrNull() }
                val hours = if (kind != FlowOriginKind.App) null else runCatching { c.call(Methods.insightApps, InsightAppsQuery(app = q.key.name, network = q.network)) }.getOrNull()
                origins.await()?.origins?.firstOrNull { it.key == q.key.name }?.let { Answer.App(it, hours?.series.orEmpty()) }
            }
            LinkKey.Axis.Site -> runCatching { c.call(Methods.insightSite, InsightSiteQuery(networkId = q.network, site = q.key.name)) }.getOrNull()?.let(Answer::Site)
            LinkKey.Axis.Exit -> {
                val through = async { runCatching { c.call(Methods.insightSites, InsightSitesQuery(limit = 30, networkId = q.network, outbound = q.key.name)) }.getOrNull() }
                val usage = runCatching { c.call(Methods.insightOutboundUsage, InsightOutboundUsageQuery(networkId = q.network, outbound = q.key.name)) }.getOrNull()
                val sites = through.await()?.sites.orEmpty()
                usage?.outbounds?.firstOrNull { it.outbound == q.key.name }?.let { Answer.Exit(it, usage.curve, sites) }
            }
            else -> null
        }
    }

    // MARK: Changing the way

    /** What was changed here, and still is as it was changed to: the ways back. */
    val standing: List<Change> get() = changes.values.filter { store.selected(it.group) == it.to }.sortedBy { it.group }

    /** The groups whose own choice now is [outbound], and that someone can change. */
    fun groups(using: String): List<String> = store.runtime?.groups.orEmpty().keys.filter { store.isManual(it) && store.selected(it) == using }.sorted()

    suspend fun readOverlays() {
        overlays = if (store.overlayCount > 0) runCatching { store.connection.call(Methods.overlayList) }.getOrNull().orEmpty() else emptyList()
    }

    /** A temporary rule: what it is for, where that goes, and until when. */
    data class Rerouted(val overlay: Long, val target: String, val to: String, val untilMs: Long?) {
        /** The one of the site's names it is for alone, whose others still go the usual way; null
         * when it is for them all. */
        fun alone(site: SiteKey): String? = target.takeIf { it != site.key }
    }

    /** The one that sends the site, or its latest connection, another way. */
    fun reroute(site: SiteKey, live: SubjectLive): Rerouted? = overlays.asReversed().firstNotNullOfOrNull { overlay ->
        Reroute.target(overlay)?.takeIf { it == site.key || live.latest?.rule == Reroute.PREFIX + it }?.let { Rerouted(overlay.id, it, Reroute.outbound(overlay).orEmpty(), overlay.expiresAtMs) }
    }

    fun switchGroup(group: String, from: String, to: String) {
        store.selectFromInsight(group, from, to)
        if (store.selected(group) != to) return
        changes = if (changes[group] == Change(group, to, from)) changes - group else changes + (group to Change(group, from, to))
    }

    /** The outbound to go through instead: known to be clearly quicker, or to work where this one
     * fails, and one that carries UDP when the site needs it. Null without enough to say so. Never
     * what goes direct: a site that should is a rule's business. */
    fun better(site: InsightSiteDetail, needsUDP: Boolean): InsightSiteOutbound? {
        val current = site.outbounds.firstOrNull { it.current == true } ?: return null
        if (site.usage.condition == InsightCondition.Fine) return null
        val best = site.outbounds.filter {
            it.current != true && !store.isDirect(it.outbound) && it.condition == InsightCondition.Fine && it.response.enough && it.response.nowMs != null && !(needsUDP && it.udp == false)
        }.minByOrNull { it.response.nowMs ?: 0.0 } ?: return null
        if (site.usage.condition == InsightCondition.Failing) return best
        val now = current.response.nowMs ?: return null
        val time = best.response.nowMs ?: return null
        return best.takeIf { time < now * 0.8 && now - time > 30 }
    }

    /** The members of [group] that could stand in for a node: never what goes direct, which is quick
     * and not what the group is for, nor a group that leads to the same node. */
    private fun others(than: String, group: String): List<String> = store.members(group).filter { store.node(it).let { node -> node != than && !store.isDirect(node) } }

    /** The same for a node in trouble [since] then: another member of [group] that is doing well, by
     * what was [measured] along with it, else by a test made since. */
    fun better(than: String, group: String, conditions: Map<LinkKey, InsightCondition>, measured: Map<String, Double> = emptyMap(), since: Long = 0): String? {
        val condition = conditions[LinkKey.exit(than)]?.takeIf { it != InsightCondition.Fine } ?: return null
        val members = others(than, group).filter { conditions[LinkKey.exit(store.node(it))] == null }
        members.filter { it in measured }.minByOrNull { measured.getValue(it) }?.let { return it }
        fun time(tag: String): Long? = store.latency(tag)?.takeIf { it.error == null && it.testedAtMs >= since }?.let { it.unifiedMs ?: it.coldMs }
        val (best, took) = members.mapNotNull { m -> time(m)?.let { m to it } }.minByOrNull { it.second } ?: return null
        val now = time(than)
        return best.takeUnless { condition == InsightCondition.Slow && now != null && took >= now }
    }

    /** What to test to find a better way than this node: it and what could stand in for it. */
    fun candidates(besides: String): List<String> = listOf(besides) + groups(besides).flatMap { others(besides, it) }.toSortedSet()

    companion object {
        private const val KEPT = 8
    }
}
