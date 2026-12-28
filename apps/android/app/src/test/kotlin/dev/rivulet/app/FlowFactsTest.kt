package dev.rivulet.app

import dev.rivulet.app.logic.Catalog
import dev.rivulet.app.logic.FlowFacts
import dev.rivulet.app.logic.FlowRow
import dev.rivulet.app.logic.InsightConnections
import dev.rivulet.app.logic.LinkKey
import dev.rivulet.app.logic.LinkTrace
import dev.rivulet.control.Flow
import dev.rivulet.control.InsightOutbound
import dev.rivulet.control.RivuletJson
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** One connection's details. Mirrors the Apple apps' tests. */
class FlowFactsTest {
    companion object {
        /** A connection with an origin and a target; [extra] adds JSON fields. */
        fun row(
            id: Long, app: String = "com.spotify.client", site: String = "spotifycdn.com", host: String? = null,
            outbound: String = "company-naive", state: String = "established", bytes: Long = 1000, started: Long = 1_000,
            extra: String = "",
        ): FlowRow {
            val h = host ?: "audio.$site"
            val kind = if (app == "unknown") "system" else "app"
            val json = """
                {"id": $id, "destination": "$h:443", "domain": "$h", "domain_source": "fakeip", "download_rate": 0,
                 "downloaded_bytes": $bytes, "uploaded_bytes": 0, "upload_rate": 0, "generation": 1, "inbound": "tun-in",
                 "network": "tcp", "source": "[fd00::7]:52256", "started_ms": $started, "state": "$state",
                 "route": {"outbound": "$outbound", "reason": "final", "selectors": [{"group": "proxy", "member": "$outbound"}]},
                 "origin": {"kind": "$kind", "key": "$app"}, "target": {"kind": "domain", "key": "$site", "host": "$h"}
                 ${if (extra.isEmpty()) "" else ", $extra"}}
            """
            return FlowRow.of(RivuletJson.decodeFromString<Flow>(json))
        }

    }

    // MARK: Details

    private val outbound: InsightOutbound = RivuletJson.decodeFromString("""
        {"outbound": "company-naive", "ended": 10, "failed": 0, "routes": [],
         "tcp": {"down_bytes": 0, "flows": 0, "open": 0, "up_bytes": 0}, "udp": {"down_bytes": 0, "flows": 0, "open": 0, "up_bytes": 0},
         "node_rtt": {"median_ms": 180, "p90_ms": 200, "samples": 10,
                      "reference": {"median_ms": 190, "p10_ms": 160, "p90_ms": 240, "samples": 500}}}
    """)

    private fun FlowFacts.Sheet.section(title: String) = sections.firstOrNull { it.title == title }

    @Test
    fun firstByteLightsTheLongestAndMarksTheSlow() {
        val r = row(1, extra = """"timing": {"node_rtt_ms": 172, "site_estimated": true, "first_download_ms": 238, "wait": {"routing_ms": 0.5, "node_ms": 172, "site_ms": 65.5}}""")
        val sheet = FlowFacts.sheet(r, FlowFacts.Context(role = Catalog.Role.Node, outbound = outbound, from = "Spotify"))
        val first = sheet.section("首字节")!!
        assertEquals(FlowFacts.Summary.Of(FlowFacts.Figure("238", "ms")), first.summary)
        assertEquals(listOf("匹配规则", "到节点", "到网站"), first.rows.map { it.key })
        assertEquals(FlowFacts.Tone.Top, first.rows[1].tone)
        assertEquals("估算", first.rows[2].mark)
        assertEquals(FlowFacts.Tone.Plain, first.tone)
        val slow = row(2, extra = """"timing": {"node_rtt_ms": 250, "first_download_ms": 400}""")
        fun trip(r: FlowRow) = FlowFacts.sheet(r, FlowFacts.Context(role = Catalog.Role.Node, outbound = outbound)).section("出口")!!.let { s -> s.tone to s.rows.single { it.key == "往返" } }
        val (usual, far) = trip(r) to trip(slow)
        assertEquals(FlowFacts.Tone.Plain to "平时 190 ms", usual.first to usual.second.usual)
        assertEquals(FlowFacts.Tone.Warn to FlowFacts.Tone.Warn, far.first to far.second.tone)
        assertEquals("Spotify", sheet.header.from)
        assertEquals("spotifycdn.com", sheet.header.title)
        assertEquals(FlowFacts.State.Active, sheet.header.state)
    }

    @Test
    fun sessionIdentityDoesNotImplyReuse() {
        for ((reused, mode) in listOf(false to "新建", true to "复用")) {
            val flow = row(1, extra = """
                "timing": {"reused": $reused},
                "detail": {"session": {"id": 4, "established_ms": 900000, "flows": 1}}
            """)
            val sheet = FlowFacts.sheet(flow, FlowFacts.Context(role = Catalog.Role.Node))
            val session = sheet.section("出口")!!.rows.single { it.key == "会话" }
            assertTrue((session.value as FlowFacts.Value.Text).text.startsWith(mode))
        }
    }

    @Test
    fun blocksGiveTheirConclusionAndOnlyWhatTheKernelGave() {
        val path = "/data/app/~~x/com.spotify.music-1/lib/arm64/libspotify.so"
        val r = row(1, state = "closed", extra = """
            "ended_ms": 1000000, "process": "Spotify Helper",
            "timing": {"node_rtt_ms": 172, "reused": true},
            "transfer": {"path": {"source": "session", "rtt_ms": 179, "base_rtt_ms": 172, "queue_ms": 7,
                                  "out_segments": 1000, "out_retransmitted": 0, "in_segments": 1000, "in_out_of_order": 89}},
            "detail": {"remote": "203.0.113.10:443", "pid": 3057, "process_path": "$path",
                       "handshake": {"sni": "audio.spotifycdn.com", "alpn": ["h2", "http/1.1"]},
                       "session": {"id": 4, "established_ms": 900000, "flows": 4}, "closed_by": "client", "dropped": "app upload: connection reset",
                       "dns": {"fakeip": {"queried_ms": 999000, "query_type": "A"}}}
        """)
        val sheet = FlowFacts.sheet(r, FlowFacts.Context(role = Catalog.Role.Node, from = "Spotify", rule = "兜底规则"))
        val exit = sheet.section("出口")!!
        assertEquals(FlowFacts.Summary.Name("company-naive"), exit.summary)
        assertEquals(listOf("规则", "节点地址", "会话", "往返"), exit.rows.map { it.key })
        assertEquals(FlowFacts.Value.Text("兜底规则 › proxy"), exit.rows[0].value)
        assertEquals(FlowFacts.Value.Mono("203.0.113.10:443"), exit.rows[1].value)
        val link = sheet.section("链路")!!
        assertEquals(FlowFacts.Tone.Warn, link.tone)
        assertEquals(listOf("排队", "重传", "乱序"), link.rows.map { it.key })
        assertEquals(FlowFacts.Value.Text("0.0%"), link.rows[1].value)
        assertEquals(FlowFacts.Tone.Warn, link.rows[2].tone)
        val origin = sheet.section("来源")!!
        assertEquals(FlowFacts.Summary.Named("Spotify Helper", "3057"), origin.summary)
        assertEquals(FlowFacts.Value.Path("libspotify.so", path), origin.rows[0].value)
        assertEquals(FlowFacts.Value.Labelled("TUN", "[fd00::7]:52256"), origin.rows[1].value)
        val target = sheet.section("目标")!!
        assertEquals(FlowFacts.Summary.Name("audio.spotifycdn.com"), target.summary)
        // The server name repeats the host: only the protocols.
        assertEquals(listOf("端口", "握手", "域名来自"), target.rows.map { it.key })
        assertEquals(FlowFacts.Value.Text("TLS · h2, http/1.1"), target.rows[1].value)
        val time = sheet.section("时间")!!
        assertEquals(listOf("开始", "结束", "断开方", "原始原因"), time.rows.map { it.key })
        assertEquals(FlowFacts.Value.Text("App 先关"), time.rows[2].value)
        assertEquals(FlowFacts.State.Ended to null, sheet.header.state to sheet.header.failure)
        // Nothing of its first byte is known.
        assertNull(sheet.section("首字节"))
    }

    @Test
    fun aFailureSaysWhereAndTheKernelsWords() {
        val r = row(1, state = "closed", extra = """
            "ended_ms": 2000, "timing": {"node_rtt_ms": 170, "failed_stage": "confirm", "wait": {"node_ms": 170}},
            "end": {"reason": "error", "error": "remote download: connection aborted"}
        """)
        val sheet = FlowFacts.sheet(r, FlowFacts.Context(role = Catalog.Role.Node))
        assertEquals(FlowFacts.State.Failed, sheet.header.state)
        assertEquals("节点连网站时断开", sheet.header.failure?.words)
        assertEquals("对方一侧中断 · connection aborted", sheet.header.failure?.raw)
        assertNull(sheet.header.down)
        val first = sheet.section("首字节")!!
        assertEquals(FlowFacts.Tone.Bad, first.rows.last().tone)
        assertEquals(FlowFacts.Value.Text("断开"), first.rows.last().value)
        assertEquals(listOf("开始"), sheet.section("时间")?.rows?.map { it.key })
    }

    @Test
    fun directShowsTheSiteLegAndItsAddress() {
        val r = row(1, outbound = "direct", extra = """"timing": {"connect_ms": 15, "first_download_ms": 101, "wait": {"site_ms": 15, "processing_ms": 86}}, "detail": {"remote": "[2001:db8::d]:80"}""")
        val sheet = FlowFacts.sheet(r, FlowFacts.Context(role = Catalog.Role.Direct))
        assertEquals(listOf("到网站", "网站处理"), sheet.section("首字节")?.rows?.map { it.key })
        assertEquals(FlowFacts.Summary.Name("直连"), sheet.section("出口")?.summary)
        assertEquals(listOf("规则"), sheet.section("出口")?.rows?.map { it.key })
        assertEquals(FlowFacts.Value.Mono("2001:db8::d"), sheet.section("目标")?.rows?.first()?.value)
        assertEquals("curl", FlowFacts.shortPath("/usr/bin/curl"))
        assertEquals(FlowFacts.Figure("17 分 17", "秒"), FlowFacts.duration(1_037_000))
    }

    /** The app went on over TCP: nobody was refused anything, and none of the kernel's English shows. */
    @Test
    fun quicGivenUpForTcpIsNoRefusal() {
        val refusal = { code: String -> """"ended_ms": 3000, "rejection": {"reason": "QUIC is unreachable through 'jp' (observation 2)", "cause": "observation", "code": "$code", "params": {"observation": 2}, "method": "default"}""" }
        val r = row(1, outbound = "jp", state = "rejected", extra = refusal("route.quic_unreachable"))
        assertTrue(r.fellBack)
        assertEquals("这条路径的 QUIC 不通，让应用改走 TCP", r.ending)
        assertEquals("—", r.rule)
        val trace = LinkTrace(r)
        assertEquals(InsightConnections.Show.All, trace.status)
        assertEquals(LinkKey.exit("jp"), trace.exit.id)
        val sheet = FlowFacts.sheet(r, FlowFacts.Context())
        assertEquals("改走 TCP", sheet.header.state.title)
        assertEquals(FlowFacts.Summary.Name("jp"), sheet.section("出口")?.summary)
        // Another refusal stays one, in words as well.
        val none = row(2, outbound = "", state = "rejected", extra = refusal("route.no_route"))
        assertFalse(none.fellBack)
        assertEquals(listOf("没有路由", "—"), listOf(none.ending, none.rule))
        assertEquals(InsightConnections.Show.Rejected, LinkTrace(none).status)
    }

    @Test
    fun aRefusedOneSaysWhichRuleAndWhen() {
        val r = row(1, outbound = "", state = "rejected", extra = """"ended_ms": 3000, "rejection": {"reason": "rule 2 (ads)", "cause": "rule", "method": "default"}""")
        val sheet = FlowFacts.sheet(r, FlowFacts.Context())
        assertEquals(FlowFacts.State.Rejected, sheet.header.state)
        assertNull(sheet.section("首字节"))
        assertEquals(FlowFacts.Summary.Name("拦截"), sheet.section("出口")?.summary)
        assertEquals(listOf("时刻"), sheet.section("时间")?.rows?.map { it.key })
        assertNull(sheet.section("时间")?.summary)
    }

    @Test
    fun theVmSampleExplainsItsConnections() {
        val dir = java.io.File("../../fixtures/insight-vm")
        fun list(scope: String) = RivuletJson.decodeFromString<dev.rivulet.control.FlowList>(java.io.File(dir, "flows.list.$scope.json").readText()).flows
        val rows = listOf("active", "closed", "rejected").flatMap(::list).map(FlowRow::of)
        val byId = rows.associateBy { it.id }
        val failed = FlowFacts.sheet(byId.getValue(2092), FlowFacts.Context(role = Catalog.Role.Node))
        assertEquals("节点连网站时断开", failed.header.failure?.words)
        assertEquals("远端 · 下载 · 没有权限", failed.header.failure?.raw)
        // A proxied one: its first byte in three legs, the site's estimated, its path out of order.
        val youtube = FlowFacts.sheet(byId.getValue(1959), FlowFacts.Context(role = Catalog.Role.Node))
        val first = youtube.section("首字节")!!
        assertEquals(FlowFacts.Summary.Of(FlowFacts.Figure("216", "ms")), first.summary)
        assertEquals(listOf("匹配规则", "到节点", "到网站"), first.rows.map { it.key })
        assertEquals(FlowFacts.Tone.Top, first.rows[2].tone)
        assertEquals("估算", first.rows[2].mark)
        assertEquals(FlowFacts.Tone.Warn, youtube.section("链路")?.tone)
        assertEquals("www.youtube.com", (youtube.section("目标")?.summary as FlowFacts.Summary.Name).name)
        // Failed reaching the node: the leg to it is where it broke.
        val unreached = FlowFacts.sheet(byId.getValue(2081), FlowFacts.Context(role = Catalog.Role.Node)).section("首字节")!!
        assertEquals(listOf("到节点"), unreached.rows.map { it.key })
        assertEquals(FlowFacts.Value.Text("断开"), unreached.rows.single().value)
        assertEquals(FlowFacts.Tone.Bad, unreached.rows.single().tone)
        // The rate curve gives the fastest second.
        assertTrue(FlowFacts.sheet(byId.getValue(1800), FlowFacts.Context()).header.peak != null)
    }
}
