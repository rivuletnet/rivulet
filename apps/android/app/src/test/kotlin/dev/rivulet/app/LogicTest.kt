package dev.rivulet.app

import dev.rivulet.app.logic.Catalog
import dev.rivulet.app.logic.Conclusions
import dev.rivulet.app.logic.ConfigSummary
import dev.rivulet.app.logic.Format
import dev.rivulet.app.logic.HomeData
import dev.rivulet.app.logic.Labels
import dev.rivulet.app.logic.LatencyText
import dev.rivulet.app.logic.LatencyTone
import dev.rivulet.app.logic.NodeMarks
import dev.rivulet.app.logic.Notices
import dev.rivulet.app.logic.RatePoint
import dev.rivulet.app.logic.Traffic
import dev.rivulet.app.logic.TrafficRange
import dev.rivulet.app.sample.SampleKernel
import dev.rivulet.control.LatencyError
import dev.rivulet.control.LatencyErrorKind
import dev.rivulet.control.LatencyResult
import dev.rivulet.control.LatencySegments
import dev.rivulet.control.OutboundStats
import dev.rivulet.control.RivuletJson
import dev.rivulet.control.Stats
import dev.rivulet.control.TrafficPoint
import dev.rivulet.control.json
import java.io.File
import java.time.LocalDateTime
import java.time.ZoneId
import kotlinx.serialization.json.JsonObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

object Repo {
    val root = File(System.getProperty("rivulet.repo") ?: "../../..")
    val configSchema by lazy { RivuletJson.parseToJsonElement(File(root, "crates/config/schema/config.json").readText()) }
}

private const val MINUTE = 60_000L

private fun point(t: Long, down: Long, up: Long = 0, interval: Long = 1000, partial: Boolean? = null) =
    TrafficPoint(downloadedBytes = down, intervalMs = interval, partial = partial, timeMs = t, uploadedBytes = up)

class TrafficTest {
    @Test
    fun ratesOfFinishedAndRunningIntervals() {
        assertEquals(1000.0, Traffic.rate(point(0, 60_000, interval = MINUTE), 120_000).down, 0.0)
        // A running minute 10 s in is divided by 10 s, not 60 s.
        assertEquals(1000.0, Traffic.rate(point(0, 10_000, interval = MINUTE, partial = true), 10_000).down, 0.0)
        // Never by less than a second.
        assertEquals(500.0, Traffic.rate(point(0, 500, interval = MINUTE, partial = true), 200).down, 0.0)
    }

    @Test
    fun accumulatesSecondsIntoTheRunningMinute() {
        val next = Traffic.accumulate(listOf(point(0, 10, interval = MINUTE, partial = true)), point(5_000, 5), MINUTE, 60 * MINUTE)
        assertEquals(1, next.size)
        assertEquals(15L, next[0].downloadedBytes)
        assertEquals(true, next[0].partial)
    }

    @Test
    fun startsANewMinuteAndClosesThePreviousOne() {
        val next = Traffic.accumulate(listOf(point(0, 10, interval = MINUTE, partial = true)), point(61_000, 7), MINUTE, 60 * MINUTE)
        assertEquals(listOf(0L, MINUTE), next.map { it.timeMs })
        assertEquals(false, next[0].partial)
        assertEquals(7L, next[1].downloadedBytes)
        assertEquals(MINUTE, next[1].intervalMs)
    }

    @Test
    fun ignoresLateSecondsAndDropsOldPoints() {
        val start = listOf(point(2 * MINUTE, 0, interval = MINUTE, partial = true))
        assertEquals(start, Traffic.accumulate(start, point(10_000, 1), MINUTE, 60 * MINUTE))
        val old = listOf(point(0, 1, interval = MINUTE))
        assertEquals(listOf(3 * MINUTE), Traffic.accumulate(old, point(3 * MINUTE, 1), MINUTE, 2 * MINUTE).map { it.timeMs })
    }

    @Test
    fun keepsTheLastMinuteOfSeconds() {
        var s = emptyList<TrafficPoint>()
        for (i in 0 until 70) s = Traffic.appendSecond(s, point(i * 1000L, 1))
        assertEquals(60, s.size)
        assertEquals(10_000L, s.first().timeMs)
        assertEquals(s, Traffic.appendSecond(s, point(5_000, 1)))
    }

    @Test
    fun addsUpTodayInLocalTime() {
        val zone = ZoneId.of("Asia/Shanghai")
        val now = LocalDateTime.of(2026, 11, 28, 10, 20).atZone(zone).toInstant().toEpochMilli()
        val midnight = Traffic.localMidnight(now, zone)
        val q = Traffic.QUARTER_MS
        val quarters = listOf(
            point(midnight - q, 999, interval = q), // yesterday
            point(midnight, 100, 1, interval = q),
            point(midnight + 4 * q, 200, 2, interval = q), // 01:00
            point(midnight + 41 * q, 300, 3, interval = q, partial = true), // 10:15, running
        )
        assertEquals(600L to 6L, Traffic.todayTotals(quarters, now, zone))
        val hours = Traffic.hourlyToday(quarters, now, zone)
        assertEquals(listOf(midnight, midnight + 4 * q, midnight + 40 * q), hours.map { it.t })
        // The running hour is divided by the 20 minutes it has run.
        assertEquals(300.0 / 1200, hours.last().down, 1e-9)
        val slots = Traffic.slots(hours, TrafficRange.Day, now, zone)
        assertEquals(24, slots.size)
        assertEquals(midnight + 40 * q, slots[10]?.t)
        assertNull(slots[11])
    }

    @Test
    fun placesBarsInFixedSlots() {
        // 1_000_000 is the last finished second.
        val points = listOf(RatePoint(999_000, 1.0, 0.0), RatePoint(990_000, 2.0, 0.0), RatePoint(900_000, 3.0, 0.0))
        val slots = Traffic.slots(points, TrafficRange.Minute, 1_000_000)
        assertEquals(60, slots.size)
        assertEquals(1.0, slots[59]!!.down, 0.0)
        assertEquals(2.0, slots[50]!!.down, 0.0)
        assertEquals(2, slots.count { it != null }) // 99 s before the newest is out of range
        // No second for a while: the bars move along.
        val later = Traffic.slots(points, TrafficRange.Minute, 1_003_000)
        assertNull(later[59])
        assertEquals(1.0, later[56]!!.down, 0.0)
        // Minutes stand where their minute is.
        val minutes = listOf(RatePoint(MINUTE * 9, 1.0, 0.0), RatePoint(MINUTE * 7, 2.0, 0.0))
        val hour = Traffic.slots(minutes, TrafficRange.Hour, MINUTE * 9 + 40_000)
        assertEquals(1.0, hour[59]!!.down, 0.0)
        assertEquals(2.0, hour[57]!!.down, 0.0)
        assertNull(hour[58])
    }

    @Test
    fun secondsStampedOffTheSecondFillEverySlot() {
        // The kernel stamps each second when it samples it, here just before the second
        // turns and a few milliseconds late: some stamps fall into the next second.
        val late = listOf(0, 7, 2, 9, 4, 12, 1, 6)
        val points = (0 until 60).map { i -> RatePoint(1_000_995L + i * 1000L + late[i % late.size], i + 1.0, 0.0) }
        val slots = Traffic.slots(points, TrafficRange.Minute, 1_060_000)
        assertEquals((1..60).map { it.toDouble() }, slots.map { it?.down })
    }

    @Test
    fun aRunningMinuteReadFromTheKernelKeepsItsRateAsSecondsComeIn() {
        fun second(s: Int) = TrafficPoint(downloadedBytes = 1000, intervalMs = 1000, timeMs = s * 1000L, uploadedBytes = 0)
        // Read 5 s into the minute: 5 s at 1000 B/s, the kernel's interval the time run.
        var minutes = listOf(TrafficPoint(downloadedBytes = 5000, intervalMs = 5000, partial = true, timeMs = 0, uploadedBytes = 0))
        for (s in 5 until 30) minutes = Traffic.accumulate(minutes, second(s), Traffic.MINUTE_MS, 3_600_000)
        // At 30 s: 30 000 bytes over the 30 s run, not over the 5 s it had run when read.
        assertEquals(1000.0, Traffic.rate(minutes[0], 30_000).down, 0.0)
        // Once over, over the whole minute.
        for (s in 30 until 61) minutes = Traffic.accumulate(minutes, second(s), Traffic.MINUTE_MS, 3_600_000)
        assertEquals(false, minutes[0].partial)
        assertEquals(1000.0, Traffic.rate(minutes[0], 61_000).down, 0.0)
    }

    @Test
    fun peaksAreTheFastestSecondNotTheFastestAverage() {
        // A minute point that averaged 1 KB/s but whose fastest second was 50 KB/s.
        val minute = TrafficPoint(downloadedBytes = 60_000, intervalMs = 60_000, peakDownloadRate = 50_000, timeMs = 0, uploadedBytes = 600)
        // A point saved before the kernel counted peaks: at least its average.
        val old = TrafficPoint(downloadedBytes = 120_000, intervalMs = 60_000, timeMs = 60_000, uploadedBytes = 0)
        assertEquals(50_000.0 to 10.0, Traffic.peak(listOf(minute, old)))
        // Seconds folded into a minute keep the fastest of them.
        var minutes = emptyList<TrafficPoint>()
        for ((i, bytes) in listOf(1_000L, 9_000L, 2_000L).withIndex()) {
            minutes = Traffic.accumulate(minutes, TrafficPoint(downloadedBytes = bytes, intervalMs = 1000, timeMs = i * 1000L, uploadedBytes = 0), Traffic.MINUTE_MS, 3_600_000)
        }
        assertEquals(9_000L, minutes.single().peakDownloadRate)
        assertEquals(12_000L, minutes.single().downloadedBytes)
    }
}

class FormatTest {
    @Test
    fun decimalUnitsWithThreeSignificantDigits() {
        assertEquals("0 B", Format.bytes(0.0))
        assertEquals("512 B", Format.bytes(512.0))
        assertEquals("18.4 GB", Format.bytes(18_400_000_000.0))
        assertEquals("1.27 GB", Format.bytes(1_270_000_000.0))
        assertEquals("1.00 MB", Format.bytes(999_600.0))
        assertEquals("4.21 MB/s", Format.rate(4_210_000.0))
        assertEquals("96.0 KB/s", Format.rate(96_000.0))
    }

    @Test
    fun ratesBelowAMegabyteAreInKilobytes() {
        // Each number in its own unit: never `0.10 MB/s`.
        assertEquals("100 KB/s", Format.rate(100_000.0))
        assertEquals("999" to "KB", Format.split(999_000.0))
        assertEquals("1.00" to "MB", Format.split(999_600.0))
    }

    @Test
    fun relativeTimes() {
        assertEquals("刚刚", Format.ago(0, 10_000))
        assertEquals("8 分钟前", Format.ago(0, 8 * MINUTE))
        assertEquals("2 小时前", Format.ago(0, 150 * MINUTE))
        assertEquals("52 分钟后", Format.until(52 * MINUTE, 0))
        assertEquals("3 小时 12 分", HomeData.uptime(0, (3 * 60 + 12) * MINUTE))
        assertEquals("2 天 3 小时", HomeData.uptime(0, (51 * 60) * MINUTE))
    }

    @Test
    fun latencyTexts() {
        fun result(ms: Long?, kind: LatencyErrorKind? = null, status: Int? = null) = LatencyResult(
            error = kind?.let { LatencyError(kind = it, message = "") }, coldMs = ms, outbound = "a", status = status, testedAtMs = 0, url = "",
        )
        assertEquals("—", LatencyText.short(null))
        assertEquals("<1 ms", LatencyText.short(result(0)))
        assertEquals("86 ms", LatencyText.short(result(86)))
        assertEquals("连不上", LatencyText.short(result(null, LatencyErrorKind.Connect)))
        assertEquals("状态码 503", LatencyText.short(result(null, LatencyErrorKind.Status, 503)))

        // The unified latency is shown, the new connection's only without it.
        val both = result(213).copy(unifiedMs = 71, segments = LatencySegments(connectMs = 140, handshakeMs = 1, requestMs = 71, resolveMs = 0))
        assertEquals("71 ms", LatencyText.short(both))
        assertEquals("统一延迟 71 ms · 新建连接 213 ms", LatencyText.figures(both))
        assertEquals("解析 0 · 连接 140 · 握手 1 · 请求 71 ms", LatencyText.stages(both))
        assertEquals("新建连接 213 ms（第二个请求没有成功，没有统一延迟）", LatencyText.figures(result(213)))
        assertEquals("解析 2 ms", LatencyText.stages(result(213).copy(segments = LatencySegments(resolveMs = 2))))
        assertNull(LatencyText.figures(result(null, LatencyErrorKind.Timeout)))
        assertNull(LatencyText.stages(result(213)))
        // Coloured on the figure shown: below 300 fast, from 800 slow (the Apple apps' too).
        assertEquals(LatencyTone.Fast, LatencyTone.of(result(900).copy(unifiedMs = 299)))
        assertEquals(LatencyTone.Usable, LatencyTone.of(result(300)))
        assertEquals(LatencyTone.Slow, LatencyTone.of(result(800)))
        // Microseconds give a decimal below 10 ms; a timed-out stage is named.
        assertEquals("4.4 ms", LatencyText.short(result(4).copy(coldUs = 4_400)))
        val timeout = LatencyResult(
            error = LatencyError(
                code = dev.rivulet.control.ReasonCode.LatencyTimeout, kind = LatencyErrorKind.Timeout, message = "",
                params = mapOf("stage" to kotlinx.serialization.json.JsonPrimitive("connect"), "timeout_ms" to kotlinx.serialization.json.JsonPrimitive(5_000)),
            ),
            outbound = "a", testedAtMs = 0, url = "",
        )
        assertEquals("建连超时", LatencyText.short(timeout))
        assertEquals(LatencyTone.Slow, LatencyTone.of(result(null, LatencyErrorKind.Connect)))
        assertEquals(LatencyTone.None, LatencyTone.of(null))
    }

    @Test
    fun modesKeepTheDefault() {
        assertEquals(listOf("rule", "global"), ConfigSummary(ruleModes = setOf("global")).modes("global"))
        assertEquals(
            listOf("rule", "global", "direct", "aaa", "x", "zzz"),
            ConfigSummary(ruleModes = setOf("zzz", "direct", "global", "aaa")).modes("x"),
        )
        assertEquals(listOf("rule"), ConfigSummary().modes(null))
    }
}

class CatalogTest {
    private val catalog = Catalog.of(Repo.configSchema)

    @Test
    fun readsRolesAndNamesFromTheSchema() {
        assertTrue(catalog.types.size >= 8)
        assertEquals(Catalog.Role.Group, catalog.role("selector"))
        assertEquals(Catalog.Role.Direct, catalog.role("direct"))
        assertEquals(Catalog.Role.Block, catalog.role("block"))
        assertEquals(Catalog.Role.Endpoint, catalog.role("tailscale"))
        // Outbound types in this order, the first one the default for new nodes.
        val nodes = catalog.ofRole(Catalog.Role.Node).map { it.type }
        assertEquals(
            listOf(
                "naive", "masque", "trusttunnel", "vless", "trojan", "vmess", "tuic",
                "hysteria2", "tsubasa", "shadowsocks", "anytls", "snell", "socks", "http",
            ),
            nodes,
        )
        assertEquals("Naive", catalog.label("naive"))
        assertEquals("unknown-type", catalog.label("unknown-type"))
    }

    @Test
    fun findsServersAndSecrets() {
        val naive = catalog.spec("naive")!!
        assertEquals("server", naive.server)
        assertTrue(naive.primary.any { it.name == "password" && it.secret })
        assertEquals("tokyo.example.com:443", catalog.address(SampleKernel.SAMPLE_NODES[0]))
        assertEquals("tokyo.example.com", catalog.host(SampleKernel.SAMPLE_NODES[0]))
        assertEquals("2001:db8::1", catalog.host(json("type" to "naive", "server" to "[2001:db8::1]:443")))
    }

    @Test
    fun summarisesTheSampleConfiguration() {
        val config = json(
            "nodes" to SampleKernel.SAMPLE_NODES, "groups" to SampleKernel.SAMPLE_GROUPS,
            "endpoints" to listOf(json("name" to "ts", "type" to "tailscale")),
        )
        val s = ConfigSummary.of(config, catalog)
        assertEquals(listOf("proxy", "udp"), s.groups)
        assertEquals("selector", s.types["proxy"])
        // direct and block are built in, listed after what the profile declares.
        assertEquals("direct", s.directOutbound)
        // The two every configuration has go by words, a group by the name it was given.
        assertEquals(listOf("直连", "拦截", "proxy", "tokyo"), listOf("direct", "block", "proxy", "tokyo").map(Labels::outbound))
        assertEquals(listOf("proxy 组", "媒体组", "香港组"), listOf("proxy", "媒体", "香港组").map(Labels::asGroup))
        assertEquals(listOf("direct", "block"), s.components.filter { it.builtin }.map { it.name })
        assertEquals(Catalog.Role.Endpoint, s.roles["ts"])
        assertEquals("naive", s.types["tokyo-naive"])
    }

    @Test
    fun readsModesNamedByRules() {
        val config = json(
            "nodes" to listOf(json("name" to "a", "type" to "naive")),
            "rules" to listOf(
                json("mode" to "global"),
                json("all" to listOf(json("mode" to listOf("direct")))),
                json("not" to json("mode" to "work")),
            ),
        )
        assertEquals(setOf("global", "direct", "work"), ConfigSummary.of(config, catalog).ruleModes)
    }
}

class HomeDataTest {
    private val roles = mapOf("direct" to Catalog.Role.Direct, "tokyo" to Catalog.Role.Node)
    private val outbounds = listOf(
        OutboundStats(activeFlows = 18, downloadedBytes = 900, name = "tokyo", uploadedBytes = 100),
        OutboundStats(activeFlows = 9, downloadedBytes = 2_000, name = "direct", uploadedBytes = 1_000),
        OutboundStats(activeFlows = 0, downloadedBytes = 0, name = "idle", uploadedBytes = 0),
    )

    @Test
    fun countsTheActiveConnectionsByWay() {
        assertEquals(listOf("按出口 代理 18 · 直连 9", "代理 18 · 直连 9"), HomeData.activeCaption(outbounds, roles, 27))
        assertEquals(listOf("现在没有连接"), HomeData.activeCaption(emptyList(), roles, 0))
        // An icon it fetches for itself is no connection of the user's.
        val stats = Stats(activeFlows = 29, ownFlows = 2, downloadedBytes = 0, uploadedBytes = 0, residentBytes = 0)
        assertEquals(listOf(27L, 0L), listOf(stats, stats.copy(activeFlows = 1)).map(HomeData::active))
        val ts = OutboundStats(activeFlows = 2, downloadedBytes = 0, name = "ts", uploadedBytes = 0)
        assertEquals(listOf("暂无出口统计"), HomeData.activeCaption(emptyList(), roles, 5))
        assertEquals(listOf("按出口 代理 2", "代理 2"), HomeData.activeCaption(listOf(ts), roles, 5))
        val mesh = roles + ("ts" to Catalog.Role.Endpoint)
        assertEquals(listOf("按出口 代理 18 · 直连 9 · 组网 2", "代理 18 · 直连 9 · 组网 2"), HomeData.activeCaption(outbounds + ts, mesh, 27))
        // A mesh endpoint with no connections now leaves its line out.
        assertEquals(listOf("按出口 代理 18 · 直连 9", "代理 18 · 直连 9"), HomeData.activeCaption(outbounds + ts.copy(activeFlows = 0), mesh, 27))
    }

    @Test
    fun aShareInWholePercent() {
        assertEquals("<1%", HomeData.percent(1, 1_000))
        assertEquals("25%", HomeData.percent(250, 1_000))
        assertEquals("—", HomeData.percent(0, 0))
    }
}

class NodeOrderTest {
    private fun r(ms: Long?, error: Boolean = false) = LatencyResult(
        error = if (error) dev.rivulet.control.LatencyError(kind = dev.rivulet.control.LatencyErrorKind.Timeout, message = "t") else null,
        outbound = "x", testedAtMs = 0, unifiedMs = ms, url = "https://example.com",
    )

    @Test
    fun ordersByLatencyThenUntestedInPlace() {
        val tags = listOf("b", "slow", "fail", "a", "fast", "none")
        val latency = mapOf("slow" to r(300), "fail" to r(null, error = true), "fast" to r(20), "a" to r(20))
        assertEquals(listOf("a", "fast", "slow", "b", "fail", "none"), NodeMarks.arrange(tags, "", NodeMarks.Order.Latency, latency::get))
        assertEquals(listOf("a", "b", "fail", "fast", "none", "slow"), NodeMarks.arrange(tags, "", NodeMarks.Order.Name, latency::get))
        assertEquals(listOf("slow", "fast"), NodeMarks.arrange(tags, "S", NodeMarks.Order.Config, latency::get))
    }
}

class ConclusionCardsTest {
    @Test
    fun theCardsAreTheKernelsConclusions() {
        val held = listOf(
            conclusion("rule_set_empty", "rule_set", "ads", mapOf("rule_set" to "ads", "category" to "http"), buttons = listOf("open_rule_set"), since = 3),
            conclusion("tailscale_needs_approval", "endpoint", "home", mapOf("endpoint" to "home"), since = 2),
            conclusion(
                "local_network_slow", "network", "n1", mapOf("network" to "n1", "stage" to "connect", "median_ms" to "380", "reference_median_ms" to "40"),
                level = "tells_why",
            ),
            conclusion("ipv6_unreachable", "network", "n1", level = "handled", scope = "carrier").copy(action = dev.rivulet.control.ConclusionAction.DialIpv4),
            conclusion("subscription_expiring", "subscription", "机场A", mapOf("subscription" to "机场A"), level = "tells_why"),
            conclusion("slower", "node", "hk", level = "record_only"),
        )
        // The cards in the kernel's order, with its words and buttons.
        assertEquals(
            listOf(
                "rule_set_empty:rule_set:ads | 规则集 ads 为空 | 下载中断 · 再试一次 | 查看规则集 | rule_sets",
                "tailscale_needs_approval:endpoint:home | Tailscale home 等待管理员批准 | 批准前连不上 tailnet 里的设备 | - | endpoint:home",
            ),
            held.filter { it.level == dev.rivulet.control.ConclusionLevel.NeedsYou }.sortedWith(Conclusions.LISTED).map { Notices.note(it) }.map {
                listOf(it.key, it.title, it.body ?: "-", it.buttons.joinToString { b -> b.label }.ifEmpty { "-" }, it.target?.encode() ?: "-").joinToString(" | ")
            },
        )
    }

    @Test
    fun aDottedLineBreaksOnlyBetweenItsParts() {
        val kept = Format.keepParts("家里 变慢 · 建连 380 ms")
        assertEquals(listOf("家里 变慢", "建连 380 ms"), kept.split("\u00a0· ").map { it.replace("\u2060", "").replace('\u00a0', ' ') })
        // No space inside a part, and the dot holds to the part before it.
        assertTrue(' ' !in kept.substringBefore("·"))
        assertEquals("", Format.keepParts(""))
    }
}
