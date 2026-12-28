package dev.rivulet.app

import dev.rivulet.app.FlowFactsTest.Companion.row
import dev.rivulet.app.logic.FlowFacts
import dev.rivulet.app.logic.HostReach
import dev.rivulet.app.logic.InsightConnections
import dev.rivulet.app.logic.LinkKey
import dev.rivulet.app.logic.LinkTrace
import dev.rivulet.app.logic.SubjectLive
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/** What is told of a site, an app or an outbound by the hosts it goes to. Mirrors the Mac's
 * `InsightReportTests`. */
class HostReachTest {
    /** One connection: it failed in [stage], or ended well. */
    private class Try(val host: String, val at: Long, val received: Long, val stage: String? = null)

    private val site = LinkKey.site("github.com")
    private val app = LinkKey(LinkKey.Axis.Source, "browser", "app")

    private fun flow(id: Long, t: Try) = row(
        id, app = "browser", site = "github.com", host = t.host, state = "closed", bytes = t.received, started = t.at,
        extra = """"ended_ms": 9000, "end": """ + if (t.stage == null) """{"reason": "completed"}""" else """{"reason": "error", "code": "flow.relay_failed"}, "timing": {"failed_stage": "${t.stage}"}""",
    )

    private fun reach(vararg tries: Try, direct: Boolean = false) = HostReach().apply { tries.forEachIndexed { i, t -> add(flow(i.toLong(), t), direct) } }

    /** The page opens; its statistics host is reset thirteen times before a byte came. */
    @Test
    fun aSiteThatOpensDoesNotFailForAHostOfItsThatDoesNot() {
        val tries = (1L..13L).map { Try("collector.github.com", it, 0, "confirm") }.toTypedArray()
        val github = reach(Try("github.com", 5, 9000), *tries)
        assertEquals(listOf(HostReach.Trouble("collector.github.com", 13, "到网站", broken = false)), github.troubled)
        assertFalse(github.fails(site) || github.fails(app))
        assertEquals("1 个域名没连上", HostReach.words(github.troubled))
        assertTrue("nothing else opened: it is all there is to the site", reach(*tries).fails(site))
        // What a person opens does not, though another host does.
        val home = reach(Try("api.github.com", 1, 900), Try("www.github.com", 2, 0, "confirm"))
        assertTrue(home.fails(site) && !home.fails(app))
        // Those of no known app are of several.
        val lost = reach(Try("a.com", 1, 0, "connect"), Try("b.com", 2, 0, "connect"))
        assertTrue(lost.fails(app) && !lost.fails(LinkKey.unknownProcess))
    }

    @Test
    fun aHostIsInTroubleUntilItWorksAgain() {
        val works = Try("a.com", 1, 9)
        assertTrue("once is nothing for one that works", reach(works, Try("a.com", 2, 0, "connect")).troubled.isEmpty())
        assertEquals(listOf(2), reach(works, Try("a.com", 2, 0, "connect"), Try("a.com", 3, 0, "connect")).troubled.map { it.attempts })
        // Whatever order they come in.
        val failed = arrayOf(Try("a.com", 1, 0, "connect"), Try("a.com", 2, 0, "connect"))
        assertTrue(reach(*failed, Try("a.com", 3, 9)).troubled.isEmpty() && reach(Try("a.com", 3, 9), *failed).troubled.isEmpty())
        // It breaks off after something came each time.
        val broken = reach(Try("a.com", 1, 9, "transfer")).troubled
        assertEquals(listOf(HostReach.Trouble("a.com", 1, "传输", broken = true)) to "1 个域名传输中断", broken to HostReach.words(broken))
        assertEquals("到网站", reach(Try("a.com", 1, 0, "connect"), direct = true).troubled.single().stage)
        assertEquals("到节点", reach(Try("a.com", 1, 0, "connect")).troubled.single().stage)
        assertEquals(null, HostReach.words(emptyList()))
    }

    /** One host may be the host's own doing; several with nothing beside them are the node's. */
    @Test
    fun anOutboundFailsWhenNothingGetsThroughIt() {
        val exit = LinkKey.exit("tokyo-naive")
        val two = arrayOf(Try("a.com", 1, 0, "confirm"), Try("b.com", 2, 0, "confirm"))
        assertFalse(reach(two[0]).fails(exit))
        assertTrue(reach(*two).fails(exit))
        assertFalse(reach(*two, Try("c.com", 2, 9)).fails(exit))
    }

    @Test
    fun aNameTheDNSServerBlocksDidNotFail() {
        val row = row(1, state = "closed", bytes = 0, extra = """"ended_ms": 9000, "end": {"reason": "error", "error": "connect: dns", "code": "dns.blocked", "params": {"server": "home"}}""")
        assertFalse(InsightConnections.failed(row))
        assertEquals(InsightConnections.Show.Rejected to FlowFacts.State.Rejected, LinkTrace(row).status to FlowFacts.state(row))
        assertEquals("被 DNS 拦截", row.ending)
        val live = SubjectLive(listOf(row), LinkKey.site("spotifycdn.com"), 0, 100_000) { true }
        assertEquals(1, live.blocked)
        assertTrue(live.troubled.isEmpty() && !live.fails)
    }

    /** An app is told of by its hosts too, and each of its sites by its own. */
    @Test
    fun anAppKnowsWhichOfItsSitesAreInTrouble() {
        val rows = listOf(
            flow(1, Try("github.com", 1, 900)), flow(2, Try("collector.github.com", 2, 0, "confirm")), flow(3, Try("collector.github.com", 3, 0, "confirm")),
            row(4, app = "browser", site = "example.org", host = "example.org", state = "closed", bytes = 0, extra = """"ended_ms": 9000, "timing": {"failed_stage": "connect"}"""),
        )
        val live = SubjectLive(rows, app, 0, 100_000) { false }
        assertEquals(4 to listOf("collector.github.com", "example.org"), live.total to live.troubled.map { it.host })
        assertFalse(live.fails)
        assertEquals(mapOf("github.com" to 1, "example.org" to 1), live.sites.mapValues { it.value.troubled.size })
    }
}
