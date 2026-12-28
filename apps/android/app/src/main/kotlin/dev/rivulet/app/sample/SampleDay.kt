package dev.rivulet.app.sample

import dev.rivulet.control.ConclusionAction
import dev.rivulet.control.ConclusionEnd
import dev.rivulet.control.ConclusionLevel
import dev.rivulet.control.ConclusionObject
import dev.rivulet.control.ConclusionObjectKind
import dev.rivulet.control.DomainSource
import dev.rivulet.control.ErrorCode
import dev.rivulet.control.Flow
import dev.rivulet.control.FlowEndInfo
import dev.rivulet.control.FlowEndReason
import dev.rivulet.control.FlowList
import dev.rivulet.control.FlowOrigin
import dev.rivulet.control.FlowOriginKind
import dev.rivulet.control.FlowPage
import dev.rivulet.control.FlowScope
import dev.rivulet.control.FlowState
import dev.rivulet.control.FlowTarget
import dev.rivulet.control.FlowTargetKind
import dev.rivulet.control.FlowTiming
import dev.rivulet.control.FlowWait
import dev.rivulet.control.FlowTraffic
import dev.rivulet.control.InsightAppBytes
import dev.rivulet.control.InsightAppPoint
import dev.rivulet.control.InsightApps
import dev.rivulet.control.InsightAppsQuery
import dev.rivulet.control.InsightBar
import dev.rivulet.control.InsightCondition
import dev.rivulet.control.InsightCounts
import dev.rivulet.control.InsightCurve
import dev.rivulet.control.InsightCurvePoint
import dev.rivulet.control.InsightFailures
import dev.rivulet.control.InsightFamily
import dev.rivulet.control.InsightLeg
import dev.rivulet.control.InsightMeasure
import dev.rivulet.control.InsightOrigin
import dev.rivulet.control.InsightOriginSite
import dev.rivulet.control.InsightOrigins
import dev.rivulet.control.InsightOriginsQuery
import dev.rivulet.control.InsightOutboundBytes
import dev.rivulet.control.InsightOutboundUsage
import dev.rivulet.control.InsightOutboundUsageQuery
import dev.rivulet.control.InsightOutboundUse
import dev.rivulet.control.InsightOverview
import dev.rivulet.control.InsightOverviewQuery
import dev.rivulet.control.InsightProblem
import dev.rivulet.control.InsightProblemDetail
import dev.rivulet.control.InsightProblemKind
import dev.rivulet.control.InsightProblemMeasure
import dev.rivulet.control.InsightProblemOutbound
import dev.rivulet.control.InsightProblemQuery
import dev.rivulet.control.InsightProblemSite
import dev.rivulet.control.InsightProblems
import dev.rivulet.control.InsightProblemsQuery
import dev.rivulet.control.InsightReport
import dev.rivulet.control.InsightReportCursor
import dev.rivulet.control.InsightReportQuery
import dev.rivulet.control.InsightRouter
import dev.rivulet.control.InsightRouterState
import dev.rivulet.control.InsightSegment
import dev.rivulet.control.InsightSiteDetail
import dev.rivulet.control.InsightSiteOutbound
import dev.rivulet.control.InsightSiteQuery
import dev.rivulet.control.InsightSiteUsage
import dev.rivulet.control.InsightSites
import dev.rivulet.control.InsightSitesQuery
import dev.rivulet.control.InsightSwitch
import dev.rivulet.control.Network
import dev.rivulet.control.NetworkIdentity
import dev.rivulet.control.NetworkKind
import dev.rivulet.control.NetworkNameSource
import dev.rivulet.control.ProtocolObservation
import dev.rivulet.control.ReasonCode
import dev.rivulet.control.ReportCategory
import dev.rivulet.control.RouteSummary
import dev.rivulet.control.RpcException
import dev.rivulet.control.SelectorChoice
import dev.rivulet.control.SiteKey
import dev.rivulet.control.TimingStage
import java.time.Instant
import java.time.ZoneId
import kotlin.math.exp
import kotlin.math.max
import kotlin.math.min
import kotlin.math.pow
import kotlin.math.sin

/** One made-up day behind every answer of the insight, so what one page says another says too
 * (the Mac sample's `SampleDay`, with a phone's apps). */
class SampleDay(private val case: Case, private val now: Long) {
    enum class Case {
        /** A node slower than usual now, a site that fails, and a week of past problems. */
        Slow,

        /** Nothing wrong, now or before. */
        Calm,

        /** Hundreds of nodes, long names, connections to hundreds of sites. */
        Many,

        /** A kernel that has seen nothing yet. */
        Empty,
    }

    /** Put together as the kernel does it; called what the site calls itself, as far as its home
     * page was read, else by its domain. [down] and [up] are the megabytes of 24 hours, [site] and
     * [processing] the milliseconds from the exit to the site and its answer. */
    private class Site(
        val key: String, name: String?, val hosts: List<String>, val app: Int, val exit: String, val flows: Int, val down: Double, val up: Double,
        val site: Double, val processing: Double, val failed: Int = 0, val udp: Boolean = false,
        /** A host of its that never answers, as a statistics host that is blocked, while the site works. */
        val silent: String? = null,
    ) {
        val called = SiteKey(key = key, name = name)
    }

    private class App(val key: String, val name: String)

    private val main = if (case == Case.Many) "🇯🇵 日本 东京 IEPL 专线 02 | 流媒体解锁 | 1.5x" else "tokyo-naive"
    val nodes: List<String> = listOf(main, "tokyo-snell6", "hk-naive", "sg-naive", "us-naive") +
        if (case == Case.Many) (1..360).map { "香港 ${"%03d".format(it)} · IEPL 专线 | 倍率 ${it % 4 + 1}x" } else emptyList()

    /** The node most goes through. */
    val selected: String get() = main

    private val rows: List<Site> = if (case == Case.Empty) emptyList() else {
        val bad = case == Case.Slow
        listOf(
            Site("youtube.com", "YouTube", listOf("www.youtube.com", "rr3---sn-example.googlevideo.com", "i.ytimg.com"), 1, main, 23, 14_950.0, 400.0, 39.0, 88.0, udp = true),
            Site("netflix.com", "Netflix", listOf("www.netflix.com", "ipv4-c001.nflxvideo.net"), 2, main, 12, 9_010.0, 82.0, 58.0, 89.0),
            Site("github.com", "GitHub", listOf("github.com", "api.github.com"), 3, main, 31, 3_170.0, 400.0, 108.0, 87.0, failed = if (bad) 13 else 0),
            Site("google.com", null, listOf("www.google.com"), 0, main, 19, 1_290.0, 196.0, 31.0, 69.0),
            Site("gstatic.com", null, listOf("fonts.gstatic.com"), 0, main, 6, 140.0, 9.0, 30.0, 41.0),
            Site("discord.com", "Discord", listOf("gateway.discord.gg", "cdn.discordapp.com"), 0, main, 11, 614.0, 113.0, 80.0, 87.0, failed = if (bad) 3 else 0),
            Site("bilibili.com", null, listOf("upos-sz-mirrorali.bilivideo.com", "api.bilibili.com", "www.bilibili.com"), 0, "direct", 16, 6_250.0, 96.0, 24.0, 28.0, silent = "data.bilibili.com"),
            Site("apple.com", null, listOf("configuration.apple.com", "swscan.apple.com"), 0, "direct", 23, 4_480.0, 90.0, 22.0, 26.0),
            Site("icloud.com", "iCloud", listOf("gateway.icloud.com"), 0, "direct", 12, 220.0, 1_040.0, 22.0, 26.0),
            Site("qq.com", null, listOf("short.weixin.qq.com"), 4, "direct", 13, 510.0, 290.0, 18.0, 22.0),
            Site("tencent.com", null, listOf("mmbiz.qpic.cn"), 4, "direct", 5, 210.0, 20.0, 18.0, 22.0),
            Site("telegram.org", "Telegram", listOf("web.telegram.org"), 5, "tokyo-snell6", 13, 980.0, 140.0, 44.0, 31.0, udp = true),
            Site("chatgpt.com", "ChatGPT", listOf("chatgpt.com", "ab.chatgpt.com"), 3, "hk-naive", 8, 210.0, 36.0, 52.0, 260.0),
            Site("example.org", null, listOf("news.example.org"), 0, "direct", 6, 96.0, 4.0, 150.0, 40.0),
        ) + if (case == Case.Many) (1..300).map { i ->
            Site(
                "a-rather-long-site-name-$i.example.com", null, listOf("cdn-$i.edge.a-rather-long-site-name-$i.example.com"), i % APPS.size, nodes[i % nodes.size],
                1 + i % 5, 40.0 / i, 4.0 / i, 30.0 + i % 90, 20.0,
            )
        } else emptyList()
    }

    /** The day's answer to a query of the insight, null for what the day says nothing of. */
    fun answer(params: Any?): Any? = when (params) {
        is InsightOverviewQuery -> overview(params)
        is InsightProblemsQuery -> InsightProblems(atMs = now, problems = problems(params.networkId))
        is InsightProblemQuery -> problem(params.id) ?: throw RpcException(ErrorCode.NOT_FOUND, "no such problem")
        is InsightSitesQuery -> sites(params)
        is InsightSiteQuery -> site(params) ?: throw RpcException(ErrorCode.NOT_FOUND, "no such site")
        is InsightOutboundUsageQuery -> outbounds(params)
        is InsightOriginsQuery -> origins(params)
        is InsightAppsQuery -> app(params)
        is InsightReportQuery -> report(params)
        is FlowPage -> if (params.scope == FlowScope.Closed && params.untilMs != null) closed(params) else null
        else -> null
    }

    // MARK: Times

    /** When the slow stretch began: 38 minutes ago. */
    private val began: Long get() = now - 38 * MINUTE

    private fun usual(exit: String): Double = when (exit) {
        main -> 74.0
        "direct" -> 0.0
        "hk-naive" -> 45.0
        "tokyo-snell6" -> 70.0
        else -> 60.0 + exit.encodeToByteArray().fold(0) { sum, b -> (sum + (b.toInt() and 0xFF)) % 90 }
    }

    private fun trip(exit: String) = if (exit == main && case == Case.Slow) 310.0 else usual(exit)

    private fun condition(exit: String): InsightCondition = if (exit == main && case == Case.Slow) InsightCondition.Slow else InsightCondition.Fine

    private fun condition(site: Site): InsightCondition =
        if (case != Case.Slow || site.exit != main) InsightCondition.Fine else if (site.failed > 5) InsightCondition.Failing else InsightCondition.Slow

    private fun time(value: Double, usual: Double) =
        InsightMeasure(enough = true, nowMs = value, samples = 64, usualHighMs = usual * 1.3, usualLowMs = usual * 0.85, usualMs = usual)

    // MARK: Traffic

    /** A day's shape, so that the bars of any period add up to its total. */
    private fun weight(start: Long, length: Long): Double {
        val hour = Instant.ofEpochMilli(start).atZone(ZoneId.systemDefault()).hour.toDouble()
        val base = if (hour < 7) 0.05 else 0.35 + 0.65 * exp(-((hour - 21.5) / 3.4).pow(2)) + 0.25 * exp(-((hour - 11) / 2.2).pow(2))
        val quarter = (start / 900_000).toDouble()
        return max(0.01, base * (0.72 + 0.28 * sin(quarter * 1.7) + 0.2 * sin(quarter * 0.61))) * length
    }

    private fun mb(value: Double, share: Double = 1.0) = (value * MB * share).toLong()

    private fun overview(q: InsightOverviewQuery): InsightOverview {
        val until = q.untilMs ?: now
        val since = q.sinceMs ?: (until - DAY)
        val length = (until - since) / (q.bars ?: 96)
        // On the clock, as the kernel's are: the last one is still filling.
        val first = since - since % (5 * MINUTE)
        val weights = (0 until (until - first + length - 1) / length).map { weight(first + it * length, length) }
        val scale = (until - since) / DAY.toDouble() * if (q.networkId == office.id) 0.2 else 1.0
        val exits = rows.groupBy { it.exit }.mapValues { (_, sites) -> sites.sumOf { it.down } to sites.sumOf { it.up } }
        val bars = weights.mapIndexed { i, w ->
            val part = w / weights.sum() * scale
            val out = exits.map { (exit, moved) -> InsightOutboundBytes(downloadedBytes = mb(moved.first, part), outbound = exit, uploadedBytes = mb(moved.second, part)) }
            InsightBar(
                downloadedBytes = mb(rows.sumOf { it.down }, part), durationMs = length, outbounds = out.sortedByDescending { it.downloadedBytes }.ifEmpty { null },
                startMs = first + i * length, uploadedBytes = mb(rows.sumOf { it.up }, part),
            )
        }
        return InsightOverview(
            apps = rows.map { it.app }.distinct().size.toLong(), atMs = now, bars = bars, downloadedBytes = bars.sumOf { it.downloadedBytes }, flows = rows.sumOf { it.flows } * 40L,
            flowsKeptSinceMs = now - 6 * HOUR, outbounds = exits.size.toLong(),
            router = InsightRouter(atMs = now - 20_000, latestMs = 3.1, state = InsightRouterState.Measured, time = time(3.1, 3.4)),
            sinceMs = first, sites = rows.size.toLong(), untilMs = until, uploadedBytes = bars.sumOf { it.uploadedBytes },
        )
    }

    private fun usage(site: Site, share: Double = 1.0) = InsightSiteUsage(
        condition = condition(site), downloadedBytes = mb(site.down, share), failed = site.failed.toLong(), flows = (site.flows * 40 * share).toLong(), outbound = site.exit,
        problem = if (condition(site) == InsightCondition.Fine) null else 1,
        response = if (site.flows < 3) InsightMeasure(enough = false, samples = site.flows.toLong())
        else time(trip(site.exit) + site.site + site.processing, usual(site.exit) + site.site + site.processing),
        site = site.called, uploadedBytes = mb(site.up, share),
    )

    private fun sites(q: InsightSitesQuery): InsightSites {
        val until = q.untilMs ?: now
        val since = q.sinceMs ?: (until - DAY)
        val list = rows.filter { q.outbound == null || it.exit == q.outbound }
            .sortedWith(compareByDescending<Site> { condition(it) != InsightCondition.Fine }.thenByDescending { it.down }).map { usage(it, (until - since) / DAY.toDouble()) }
        return InsightSites(atMs = now, sinceMs = since, sites = list.take((q.limit ?: 100).toInt()), total = list.size.toLong(), untilMs = until)
    }

    private fun site(q: InsightSiteQuery): InsightSiteDetail? {
        val site = rows.firstOrNull { s -> s.key == q.site || s.hosts.any { it.endsWith(q.site) } } ?: return null
        val exits = listOf(site.exit) + if (site.exit == "direct") emptyList() else nodes.filter { it != site.exit }.take(4)
        val outbounds = exits.mapIndexed { i, exit ->
            // One was never used for the site: nothing to say of it.
            val known = i < 3
            val segments = listOf(segment(InsightLeg.Node, trip(exit), usual(exit)), segment(InsightLeg.Site, site.site, site.site * 0.98), segment(InsightLeg.Processing, site.processing, site.processing))
            InsightSiteOutbound(
                condition = condition(exit), current = if (i == 0) true else null, downloadedBytes = 0, failed = if (i == 0) site.failed.toLong() else 0,
                failures = if (i == 0 && site.failed > 0) listOf(InsightFailures(flows = site.failed.toLong(), stage = TimingStage.Connect)) else null,
                flows = if (known) site.flows * (if (i == 0) 40L else 3L) else 0, outbound = exit,
                response = if (known) time(trip(exit) + site.site + site.processing, usual(exit) + site.site + site.processing) else InsightMeasure(enough = false, samples = 0),
                segments = segments.filter { exit != "direct" || it.leg != InsightLeg.Node }.takeIf { known },
                udp = if (exit == "sg-naive") false else if (exit == "hk-naive") true else null, uploadedBytes = 0,
            )
        }
        val app = APPS[site.app]
        return InsightSiteDetail(
            apps = listOf(InsightAppBytes(downloadedBytes = mb(site.down), flows = site.flows * 40L, key = app.key, kind = FlowOriginKind.App, name = app.name, uploadedBytes = mb(site.up))),
            atMs = now, domains = site.hosts.map(::registrable).distinct().sorted(), group = "proxy".takeIf { site.exit != "direct" }, outbounds = outbounds, sinceMs = now - DAY,
            slowIn = InsightLeg.Node.takeIf { condition(site) != InsightCondition.Fine }, testTarget = "${site.hosts[0]}:443", testUrl = "https://${site.hosts[0]}/", untilMs = now, usage = usage(site),
        )
    }

    private fun segment(leg: InsightLeg, value: Double, usual: Double) =
        InsightSegment(enough = true, leg = leg, nowMs = value, samples = 64, usualHighMs = usual * 1.3, usualLowMs = usual * 0.85, usualMs = usual)

    private fun outbounds(q: InsightOutboundUsageQuery): InsightOutboundUsage {
        val exits = rows.groupBy { it.exit }
        val list = exits.filterKeys { q.outbound == null || it == q.outbound }.map { (exit, sites) ->
            InsightOutboundUse(
                condition = condition(exit), direct = if (exit == "direct") true else null, downloadedBytes = mb(sites.sumOf { it.down }), failed = sites.sumOf { it.failed }.toLong(),
                flows = sites.sumOf { it.flows } * 40L, outbound = exit, problem = if (condition(exit) == InsightCondition.Fine) null else 1, sites = sites.size.toLong(),
                time = if (exit == "direct") time(24.0, 25.0) else time(trip(exit), usual(exit)), udp = exit != main, uploadedBytes = mb(sites.sumOf { it.up }),
            )
        }.sortedByDescending { it.downloadedBytes }
        return InsightOutboundUsage(atMs = now, curve = q.outbound?.takeIf { it in exits }?.let { curve(it, now - DAY, now) }, outbounds = list, sinceMs = now - DAY, untilMs = now)
    }

    /** Five-minute medians that step up when the slow stretch begins, with a gap overnight. */
    private fun curve(exit: String, since: Long, until: Long, slow: LongRange? = null, by: Double = 310.0): InsightCurve {
        val step = 5 * MINUTE
        val base = usual(exit).takeIf { it > 0 } ?: 25.0
        val stretch = slow ?: if (condition(exit) == InsightCondition.Slow) began..now else LongRange.EMPTY
        val points = (since / step * step until until step step).map { start ->
            val at = (start / step).toDouble()
            val quiet = until - since > 12 * HOUR && start / HOUR % 24 == (since / HOUR + 8) % 24
            InsightCurvePoint(durationMs = step, medianMs = if (quiet) null else (if (start in stretch) by else base) * (1 + 0.07 * sin(at * 1.3) + 0.05 * sin(at * 0.37)), startMs = start)
        }
        return InsightCurve(leg = if (exit == "direct") InsightLeg.Site else InsightLeg.Node, outbound = exit, points = points, usualHighMs = base * 1.3, usualLowMs = base * 0.85, usualMs = base)
    }

    private fun origins(q: InsightOriginsQuery): InsightOrigins {
        val until = q.untilMs ?: now
        val since = q.sinceMs ?: (until - DAY)
        val share = (until - since) / DAY.toDouble()
        val list = rows.groupBy { it.app }.map { (index, sites) ->
            InsightOrigin(
                downloadedBytes = mb(sites.sumOf { it.down }, share), failed = sites.sumOf { it.failed }.toLong(), flows = (sites.sumOf { it.flows } * 40 * share).toLong(),
                key = APPS[index].key, kind = FlowOriginKind.App, name = APPS[index].name,
                sites = if (q.sites == true) sites.sortedByDescending { it.down }.map {
                    InsightOriginSite(condition = condition(it), downloadedBytes = mb(it.down, share), flows = it.flows * 40L, site = it.called, uploadedBytes = mb(it.up, share))
                } else null,
                uploadedBytes = mb(sites.sumOf { it.up }, share),
            )
        }.sortedByDescending { it.downloadedBytes }
        return InsightOrigins(atMs = now, origins = list.take((q.limit ?: 100).toInt()), sinceMs = since, supported = true, untilMs = until)
    }

    private fun app(q: InsightAppsQuery): InsightApps {
        val sites = rows.filter { APPS[it.app].key == q.app }
        val first = now / HOUR * HOUR - 23 * HOUR
        val weights = (0 until 24).map { weight(first + it * HOUR, HOUR) }
        val series = weights.mapIndexed { i, w ->
            val part = w / weights.sum()
            InsightAppPoint(counts = InsightCounts(downloadedBytes = mb(sites.sumOf { it.down }, part), failed = 0, flows = 10, uploadedBytes = mb(sites.sumOf { it.up }, part)), daily = false, startMs = first + i * HOUR)
        }
        return InsightApps(
            apps = emptyList(), atMs = now, series = series.takeIf { q.app != null }, sinceMs = first, supported = true,
            unknown = InsightCounts(downloadedBytes = 0, failed = 0, flows = 0, uploadedBytes = 0), untilMs = now,
        )
    }

    /** A report to send, in two pages. */
    private fun report(q: InsightReportQuery): InsightReport {
        val cursor = q.after
        if (cursor != null) {
            require(q == InsightReportQuery(after = cursor))
            val app = if (ReportCategory.Apps in cursor.keep) APPS[0].key else "app_1"
            return InsightReport(listOf("""{"kind":"app","app":{"app":"$app","flows":68}}"""))
        }
        val until = requireNotNull(q.untilMs)
        val since = requireNotNull(q.sinceMs)
        val keep = requireNotNull(q.keep)
        val fields = ReportCategory.knownCases.joinToString {
            """{"category":"${it.raw}","values":${if (it == ReportCategory.Apps) 1 else 0},"kept":${it in keep}}"""
        }
        val kept = keep.joinToString { "\"${it.raw}\"" }
        val header = """{"kind":"report","report":{"at_ms":$until,"since_ms":$since,"until_ms":$until,"keep":[$kept],"categories":[$fields],"records":{"app":1}}}"""
        return InsightReport(listOf(header), InsightReportCursor(until, 0, keep, "sample-secret", 1, 0, since, until))
    }

    // MARK: Problems

    private fun problems(network: String?): List<InsightProblem> {
        if (case != Case.Slow && case != Case.Many) return emptyList()
        val home = SampleInsight.network.id
        fun at(daysAgo: Long, hour: Int, minute: Int): Long =
            Instant.ofEpochMilli(now).atZone(ZoneId.systemDefault()).minusDays(daysAgo).withHour(hour).withMinute(minute).withSecond(12).withNano(0).toInstant().toEpochMilli()
        fun measure(leg: InsightLeg, outbound: String?, value: Double, usual: Double, slow: Boolean = false) = InsightProblemMeasure(
            enough = true, leg = leg, nowMs = value, outbound = outbound, samples = 60, slow = if (slow) true else null, usualHighMs = usual * 1.3, usualLowMs = usual * 0.85, usualMs = usual,
        )
        fun hit(keys: List<String>, condition: InsightCondition, failed: Long = 0) = keys.mapNotNull { key -> rows.firstOrNull { it.key == key } }.map { site ->
            InsightProblemSite(
                condition = condition, failed = failed, flows = max(failed, site.flows.toLong()),
                response = time(310 + site.site + site.processing, usual(site.exit) + site.site + site.processing), site = site.called,
            )
        }
        fun apps(vararg list: Pair<Int, Double>) = list.map { (i, moved) ->
            InsightAppBytes(downloadedBytes = mb(moved), flows = 40, key = APPS[i].key, kind = FlowOriginKind.App, name = APPS[i].name, uploadedBytes = (moved * 52_000).toLong())
        }
        fun node(name: String) = ConclusionObject(kind = ConclusionObjectKind.Node, name = name)
        val out = mutableListOf<InsightProblem>()
        if (case == Case.Slow) out += InsightProblem(
            action = ConclusionAction.RefuseQuic, downloadedBytes = mb(96.0), id = 10, kind = InsightProblemKind.QuicUnreachable, lastMs = now, level = ConclusionLevel.Handled, networkId = home,
            `object` = node(main), sites = hit(listOf("youtube.com", "google.com"), InsightCondition.Fine), sitesTotal = 2, startedMs = at(0, 0, 0) + 20 * MINUTE, uploadedBytes = mb(4.0),
        )
        if (case == Case.Slow) out += InsightProblem(
            apps = apps(1 to 640.0, 2 to 410.0, 0 to 38.0), downloadedBytes = mb(1_141.0), id = 1, kind = InsightProblemKind.Slow, lastMs = now, level = ConclusionLevel.TellsWhy,
            measures = listOf(measure(InsightLeg.Node, main, 310.0, 74.0, slow = true), measure(InsightLeg.Node, "hk-naive", 45.0, 46.0), measure(InsightLeg.Node, "tokyo-snell6", 70.0, 69.0)),
            networkId = home, `object` = node(main), sites = hit(listOf("youtube.com", "netflix.com", "github.com", "google.com", "discord.com"), InsightCondition.Slow), sitesTotal = 5,
            slowIn = InsightLeg.Node, startedMs = began, uploadedBytes = mb(64.0),
        )
        val evening = at(1, 21, 10)
        val snell = at(1, 10, 28)
        val switched = at(1, 18, 33)
        val brief = at(1, 9, 2)
        val example = at(2, 16, 4)
        val old = at(16, 22, 2)
        val long = "日本 东京 IEPL 专线 02 | 流媒体解锁 | 1.5x"
        out += listOf(
            InsightProblem(
                apps = apps(2 to 2_100.0, 0 to 900.0), downloadedBytes = mb(3_310.0), end = ConclusionEnd.Recovered, endedMs = evening + 42 * MINUTE, id = 2, kind = InsightProblemKind.Slow,
                lastMs = evening + 42 * MINUTE, level = ConclusionLevel.TellsWhy,
                measures = listOf(
                    measure(InsightLeg.Router, null, 86.0, 4.0, slow = true), measure(InsightLeg.Broadband, "direct", 131.0, 26.0, slow = true),
                    measure(InsightLeg.Node, main, 168.0, 74.0, slow = true),
                ),
                networkChangedMs = evening - 70_000, networkId = home, `object` = ConclusionObject(kind = ConclusionObjectKind.Network, name = home),
                sites = hit(listOf("youtube.com", "netflix.com", "bilibili.com"), InsightCondition.Slow), sitesTotal = 3, slowIn = InsightLeg.Router, startedMs = evening, uploadedBytes = mb(180.0),
            ),
            InsightProblem(
                downloadedBytes = mb(21.0), end = ConclusionEnd.Recovered, endedMs = switched + 9_000, id = 3, kind = InsightProblemKind.Switched, lastMs = switched + 9_000,
                level = ConclusionLevel.Handled, networkId = home, `object` = ConclusionObject(kind = ConclusionObjectKind.Group, name = "auto"),
                sites = hit(listOf("google.com"), InsightCondition.Fine), sitesTotal = 1, startedMs = switched,
                switch = InsightSwitch(failures = 3, from = "sg-naive", group = "auto", to = "hk-naive"), uploadedBytes = mb(1.0),
            ),
            InsightProblem(
                downloadedBytes = mb(260.0), end = ConclusionEnd.Recovered, endedMs = snell + 23 * MINUTE, id = 4, kind = InsightProblemKind.Slow, lastMs = snell + 23 * MINUTE,
                level = ConclusionLevel.TellsWhy, measures = listOf(measure(InsightLeg.Node, "tokyo-snell6", 262.0, 69.0, slow = true), measure(InsightLeg.Node, "hk-naive", 47.0, 46.0)),
                networkId = home, `object` = node("tokyo-snell6"), sites = hit(listOf("telegram.org"), InsightCondition.Slow), sitesTotal = 1, slowIn = InsightLeg.Node, startedMs = snell,
                uploadedBytes = mb(9.0),
            ),
            // Too brief to be told of: in no list.
            InsightProblem(
                downloadedBytes = mb(1.0), end = ConclusionEnd.Recovered, endedMs = brief + 12_000, id = 9, kind = InsightProblemKind.Slow, lastMs = brief + 12_000,
                level = ConclusionLevel.RecordOnly, networkId = home, `object` = ConclusionObject(kind = ConclusionObjectKind.Site, name = "chatgpt.com"),
                site = SiteKey(key = "chatgpt.com", name = "ChatGPT"), sites = hit(listOf("chatgpt.com"), InsightCondition.Slow), sitesTotal = 1, startedMs = brief, uploadedBytes = 40_000,
            ),
            InsightProblem(
                downloadedBytes = 0, end = ConclusionEnd.Recovered, endedMs = example + 36 * MINUTE, id = 5, kind = InsightProblemKind.Failing, lastMs = example + 36 * MINUTE,
                level = ConclusionLevel.TellsWhy, networkId = home, `object` = ConclusionObject(kind = ConclusionObjectKind.Site, name = "example.org"),
                outbounds = listOf(InsightProblemOutbound(failed = 14, flows = 14, outbound = "direct"), InsightProblemOutbound(failed = 6, flows = 6, outbound = main)),
                site = SiteKey(key = "example.org"), sites = hit(listOf("example.org"), InsightCondition.Failing, failed = 20), sitesAffected = 1, sitesTotal = 1, startedMs = example, uploadedBytes = 40_000,
            ),
            InsightProblem(
                action = ConclusionAction.DialIpv4, downloadedBytes = mb(900.0), end = ConclusionEnd.Recovered, endedMs = at(2, 13, 40), id = 6, kind = InsightProblemKind.Ipv6Unreachable,
                lastMs = at(2, 13, 40), level = ConclusionLevel.Handled, networkId = home, `object` = ConclusionObject(kind = ConclusionObjectKind.Network, name = home),
                sites = hit(listOf("apple.com", "google.com"), InsightCondition.Fine), sitesTotal = 2, startedMs = at(3, 9, 0), uploadedBytes = mb(30.0),
            ),
            InsightProblem(
                action = ConclusionAction.PortalDirect, downloadedBytes = 0, end = ConclusionEnd.Cleared, endedMs = at(4, 9, 14), id = 7, kind = InsightProblemKind.CaptivePortal,
                lastMs = at(4, 9, 14), level = ConclusionLevel.NeedsYou, networkId = office.id, `object` = ConclusionObject(kind = ConclusionObjectKind.Network, name = office.id), sitesTotal = 0,
                startedMs = at(4, 9, 12), uploadedBytes = 0,
            ),
            InsightProblem(
                downloadedBytes = mb(410.0), end = ConclusionEnd.NotInUse, endedMs = old + 29 * MINUTE, id = 8, kind = InsightProblemKind.Slow, lastMs = old + 29 * MINUTE,
                level = ConclusionLevel.TellsWhy, measures = listOf(measure(InsightLeg.Node, long, 402.0, 96.0, slow = true), measure(InsightLeg.Node, "hk-naive", 44.0, 46.0)), networkId = home,
                `object` = node(long), sites = hit(listOf("netflix.com"), InsightCondition.Slow), sitesTotal = 1, slowIn = InsightLeg.Node, startedMs = old, uploadedBytes = mb(12.0),
            ),
        )
        return out.filter { network == null || it.networkId == network }
    }

    private fun problem(id: Long): InsightProblemDetail? {
        val problem = problems(null).firstOrNull { it.id == id } ?: return null
        val end = problem.endedMs ?: now
        val stretch = problem.startedMs until end
        val slow = problem.measures?.firstOrNull { it.slow == true }.takeIf { problem.kind == InsightProblemKind.Slow }
        val curve = slow?.let { curve(it.outbound ?: "router", problem.startedMs - 35 * MINUTE, min(now, end + 30 * MINUTE), stretch, it.nowMs ?: 300.0) }?.let { c ->
            if (slow.leg != InsightLeg.Router) c.copy(leg = slow.leg) else c.copy(
                leg = slow.leg, outbound = null, usualMs = 4.0, usualLowMs = 3.0, usualHighMs = 7.0,
                points = c.points.map { p -> if (p.startMs in stretch) p else p.copy(medianMs = p.medianMs?.let { it / 20 }) },
            )
        }
        val kept = if (end >= now - 6 * HOUR) flows.count { f ->
            f.endedMs?.let { it in problem.startedMs..end } == true && (problem.`object`.kind != ConclusionObjectKind.Node || f.route.outbound == problem.`object`.name)
        } else null
        return InsightProblemDetail(curve = curve, flows = kept?.toLong(), problem = problem)
    }

    // MARK: Connections

    private val flows: List<Flow> by lazy {
        var id = 5000L
        rows.flatMapIndexed { n, site ->
            (0 until site.flows).map { i ->
                id += 1
                val silent = site.silent.takeIf { i % 4 == 3 }
                val failed = silent != null || i % 2 == 0 && i / 2 < site.failed
                val active = !failed && i % 5 < 2
                // Spread over the last five minutes, the failed ones among them; a few older.
                val ago = 3_000 + (i * 37 + n * 11) % 280 * 1000L + if (active && i % 10 == 0) 11 * MINUTE else 0
                val host = silent ?: site.hosts[i / 2 % site.hosts.size]
                val udp = site.udp && i % 3 == 0
                val app = APPS[if (site.app == 0 && i % 7 == 3) 3 else site.app]
                val direct = site.exit == "direct"
                val wobble = 1 + 0.12 * sin(id.toDouble())
                val node = trip(site.exit) * wobble
                val far = site.site * wobble
                val started = now - ago
                val ended = if (active) null else min(now - 1000, started + if (failed) 10_000L else 4_000 + i % 6 * 9_000L)
                val (down, up) = speed(id, 0)
                val bytes = if (active) down * 40 + 24_000 + i * 91_000L else if (failed) 0 else 6_000 + i * 7919L % 5_400_000
                Flow(
                    app = app.key, destination = "203.0.113.${id % 200}:443", destinationFamily = if (active) null else InsightFamily.Ipv4, domain = host, domainSource = DomainSource.Request,
                    downloadRate = if (active) down else 0, downloadedBytes = bytes,
                    end = if (active) null else FlowEndInfo(code = if (failed) ReasonCode.OutboundTimeout else ReasonCode.FlowCompleted, reason = if (failed) FlowEndReason.Error else FlowEndReason.Completed),
                    endedMs = ended, generation = 52, id = id, inbound = "tun-in", network = if (udp) Network.Udp else Network.Tcp, networkId = SampleInsight.network.id,
                    origin = FlowOrigin(key = app.key, kind = FlowOriginKind.App, name = app.name), process = app.key, registrableDomain = registrable(host),
                    route = RouteSummary(
                        outbound = site.exit, reason = if (direct) "rule 5 (cn sites)" else "rule 2 (example sites)",
                        selectors = if (direct) emptyList() else listOf(SelectorChoice(group = "proxy", member = site.exit)),
                    ),
                    sniff = ProtocolObservation(elapsedMs = 1, protocol = if (udp) "quic" else "tls"), source = "198.18.0.1:${40_000 + id % 20_000}", startedMs = started,
                    state = if (active) FlowState.Established else FlowState.Closed, target = FlowTarget(host = host, key = registrable(host), kind = FlowTargetKind.Domain, site = site.called),
                    timing = if (failed) FlowTiming(failedStage = if (silent == null) TimingStage.Connect else TimingStage.Confirm, resolveMs = 5.0) else FlowTiming(
                        connectMs = if (direct) far else node, firstDownloadMs = (if (direct) 0.0 else node) + far + site.processing, handoffMs = node * 2, nodeRttMs = if (direct) null else node,
                        processingMs = site.processing, resolveMs = 6.0, siteMs = far,
                        wait = FlowWait(nodeMs = if (direct) null else node, siteMs = far, processingMs = site.processing),
                    ).let {
                        // One that waited for its name.
                        if (n > 0 || i != 4) it else it.copy(
                            firstDownloadMs = it.firstDownloadMs!! + 1960, handoffMs = it.handoffMs!! + 1960, routeDnsMs = 1960.0, routingMs = 1960.4, slowIn = InsightLeg.Dns,
                            wait = it.wait?.copy(dnsMs = 1960.0),
                        )
                    },
                    uploadRate = if (active) up else 0, uploadedBytes = bytes / 22 + 900,
                )
            }
        }
    }

    /** One in four active connections moves something, and they take turns. */
    private fun speed(id: Long, second: Long): Pair<Long, Long> {
        val turn = ((id * 7 + second / 9) % 11).toInt()
        if (turn > 2) return 0L to 0L
        val down = doubleArrayOf(2_400_000.0, 210_000.0, 18_000.0)[turn] * (1 + 0.45 * sin(second * 0.9 + id))
        return down.toLong() to (down / if (turn == 2) 3 else 38).toLong()
    }

    /** What the connections move in a second. */
    fun moves(second: Long): List<FlowTraffic> = flows.filter { it.endedMs == null }.mapNotNull { f ->
        val (down, up) = speed(f.id, second)
        if (down == 0L) null else FlowTraffic(
            downloadRate = down, downloadedBytes = f.downloadedBytes + down * (second + 1), id = f.id, uploadRate = up, uploadedBytes = f.uploadedBytes + up * (second + 1),
        )
    }

    /** The connections by where the sample keeps them. */
    fun connections(): Map<String, Any> {
        val (closed, open) = flows.partition { it.endedMs != null }
        return mapOf(
            dev.rivulet.control.Methods.flowsList.name to FlowList(flows = open, total = open.size.toLong()),
            SampleInsight.CLOSED_KEY to FlowList(flows = closed.sortedByDescending { it.endedMs }, total = closed.size.toLong()),
            SampleInsight.REJECTED_KEY to listOf(SampleInsight.quicRefused(now)).filter { case == Case.Slow }.let { FlowList(flows = it, total = it.size.toLong()) },
        )
    }

    private fun closed(q: FlowPage): FlowList {
        val list = flows.filter { f ->
            val end = f.endedMs ?: return@filter false
            end >= (q.sinceMs ?: 0) && end < (q.untilMs ?: Long.MAX_VALUE) && (q.filter?.outbound ?: f.route.outbound) == f.route.outbound &&
                q.filter?.service.let { it == null || it == f.target?.site?.key }
        }.sortedByDescending { it.endedMs }
        return FlowList(flows = list.drop(q.offset.toInt()).take(q.limit.toInt()), total = list.size.toLong())
    }

    companion object {
        /** What one test of a site took. */
        fun probed(exit: String, dns: Double, node: Double, site: Double, processing: Double): InsightSiteOutbound {
            fun once(leg: InsightLeg, ms: Double) = InsightSegment(enough = true, leg = leg, nowMs = ms, samples = 1)
            return InsightSiteOutbound(
                condition = InsightCondition.Fine, downloadedBytes = 0, failed = 0, flows = 0, outbound = exit, uploadedBytes = 0,
                response = InsightMeasure(enough = true, nowMs = dns + node + site + processing, samples = 1),
                segments = listOf(once(InsightLeg.Dns, dns), once(InsightLeg.Node, node), once(InsightLeg.Site, site), once(InsightLeg.Processing, processing)),
            )
        }

        private const val MINUTE = 60_000L
        private const val HOUR = 60 * MINUTE
        private const val DAY = 24 * HOUR
        private const val MB = 1L shl 20

        val office = NetworkIdentity(gateway = "10.0.0.1", id = "n-office", kind = NetworkKind.Wifi, name = "公司", nameSource = NetworkNameSource.User, wifiName = "office")

        private val APPS = listOf(
            App("com.android.chrome", "Chrome"), App("com.google.android.youtube", "YouTube"), App("com.netflix.mediaclient", "Netflix"),
            App("com.termux", "Termux"), App("com.tencent.mm", "微信"), App("org.telegram.messenger", "Telegram"),
        )

        private fun registrable(host: String) = host.split('.').takeLast(2).joinToString(".")
    }
}
