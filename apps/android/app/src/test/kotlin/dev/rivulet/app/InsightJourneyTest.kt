package dev.rivulet.app

import android.content.Intent
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasScrollToNodeAction
import androidx.compose.ui.test.hasSetTextAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isDisplayed
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.onFirst
import androidx.compose.ui.test.onLast
import androidx.compose.ui.test.performScrollToNode
import androidx.compose.ui.test.performSemanticsAction
import androidx.compose.ui.test.performTextReplacement
import androidx.lifecycle.ViewModelProvider
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import dev.rivulet.app.logic.InsightConnections
import dev.rivulet.app.logic.LinkKey
import dev.rivulet.app.model.InsightMode
import dev.rivulet.app.model.InsightModel
import dev.rivulet.app.sample.SampleDay
import dev.rivulet.app.ui.PageModels
import dev.rivulet.control.Flow
import dev.rivulet.control.Network
import dev.rivulet.control.Notice
import dev.rivulet.control.RivuletJson
import dev.rivulet.control.RouteSummary
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** The ways through the insight, on the real activity with the sample's day. Mirrors the iPhone's
 * `InsightTests`. */
@RunWith(RobolectricTestRunner::class)
@Config(application = TestApplication::class, sdk = [36], qualifiers = "w360dp-h800dp-xxhdpi")
class InsightJourneyTest {
    @get:Rule
    val compose = createEmptyComposeRule()

    private lateinit var insight: InsightModel

    private fun launch(mode: InsightMode, case: SampleDay.Case = SampleDay.Case.Slow, body: (ActivityScenario<MainActivity>) -> Unit) {
        val app = ApplicationProvider.getApplicationContext<TestApplication>()
        val intent = Intent(app, MainActivity::class.java).putExtra("onboarded", true).putExtra("start", true).putExtra("page", "Insight").putExtra("insight", case.name.lowercase())
        ActivityScenario.launch<MainActivity>(intent).use { scenario ->
            scenario.onActivity {
                insight = ViewModelProvider(it)[PageModels::class.java].insight
                insight.mode = mode
            }
            compose.waitForIdle()
            compose.waitUntil(5_000) { insight.flows.loaded && insight.discovery.loaded }
            if (case != SampleDay.Case.Empty) compose.waitUntil(5_000) { insight.flows.rows.isNotEmpty() }
            compose.waitForIdle()
            body(scenario)
        }
    }

    private fun press(matcher: SemanticsMatcher) {
        compose.waitUntil(5_000) { compose.onAllNodes(matcher).fetchSemanticsNodes().isNotEmpty() }
        compose.onAllNodes(matcher).onFirst().performSemanticsAction(SemanticsActions.OnClick)
        compose.waitForIdle()
    }

    private fun tap(text: String) = press(hasText(text) and hasClickAction() and !hasSetTextAction())
    private fun tapLabel(label: String) = press(hasContentDescription(label))

    /** Scrolls the page to it: a lazy list has only what shows. */
    private fun reveal(matcher: SemanticsMatcher) = compose.onAllNodes(hasScrollToNodeAction()).onLast().performScrollToNode(matcher).also { compose.waitForIdle() }

    private fun back() = tapLabel("返回")
    private fun shows(text: String) = compose.onAllNodes(hasText(text)).fetchSemanticsNodes().isNotEmpty()
    private fun assertTitle(text: String) {
        val nodes = compose.onAllNodes(hasText(text) and !hasClickAction())
        assertTrue(text, nodes.fetchSemanticsNodes().indices.any { nodes[it].isDisplayed() })
    }

    private fun tab(title: String) = press(hasText(title) and SemanticsMatcher.expectValue(SemanticsProperties.Role, Role.Tab))

    /** Narrowed by an app here as well, which the phone can tell. */
    @Test
    fun theListIsNarrowedByAppSiteAndOutbound() = launch(InsightMode.Links) {
        tap("应用")
        press(hasText("Netflix") and SemanticsMatcher.keyIsDefined(SemanticsProperties.Selected))
        assertEquals(LinkKey.Axis.Source, insight.links.filters.single().id.axis)
        val frame = insight.frame(System.currentTimeMillis())
        val rows = insight.links.pool(frame, insight.naming, insight.flows::speed).visible
        assertTrue(rows.isNotEmpty() && rows.all { "netflix" in it.host.title || "nflx" in it.host.title })
        // How it is doing stands over its connections, and leads to all that is known of it.
        press(hasText("Netflix") and hasText("变慢", substring = true) and hasClickAction())
        assertTitle("应用")
        back()
        tapLabel("移除 Netflix")
        assertTrue(insight.links.filters.isEmpty())
        assertTrue(shows("应用") && shows("网站") && shows("出口"))
    }

    /** A statistics host that never answers is named, and the site it belongs to is not called broken. */
    @Test
    fun aSiteThatWorksNamesTheHostThatDoesNot() = launch(InsightMode.Links) {
        tap("网站")
        assertTrue(compose.onAllNodes(hasContentDescription("1 个域名没连上")).fetchSemanticsNodes().isNotEmpty())
        press(hasText("bilibili.com") and SemanticsMatcher.keyIsDefined(SemanticsProperties.Selected))
        press(hasText("bilibili.com") and hasText("1 个域名没连上", substring = true) and hasClickAction())
        reveal(hasText("没连上的域名"))
        assertTrue(shows("没连上的域名") && shows("data.bilibili.com"))
        assertTrue("how long it takes stands there as well", shows("打开 bilibili.com 要多久"))
        reveal(hasText("1 个域名没连上"))
        tap("1 个域名没连上")
        assertTrue("those that failed, and no others", shows("data.bilibili.com") && !shows("api.bilibili.com") && !shows("www.bilibili.com"))
    }

    /** What nothing matches can be tested, and the way out of the filters is there. */
    @Test
    fun aSearchThatFindsNothingOffersATest() = launch(InsightMode.Links) {
        tapLabel("搜索连接")
        compose.onNode(hasSetTextAction()).performTextReplacement("github-nowhere.example")
        compose.waitForIdle()
        assertTrue(shows("没有匹配的连接") && shows("测一下 github-nowhere.example"))
        tap("清除筛选")
        assertFalse(insight.links.restricted)
    }

    /** A connection's details narrow the list it is from to what it shares, and the way back out. */
    @Test
    fun aConnectionNarrowsTheListToItsRule() = launch(InsightMode.Links) {
        press(hasText("chatgpt.com"))
        assertTitle("实际路径")
        press(hasText("example sites") and hasClickAction())
        tap("只看相关连接")
        assertEquals(LinkKey.Axis.Rule, insight.links.filters.single().id.axis)
        assertTrue(shows("chatgpt.com"))
    }

    /** The two ways from a connection to a rule for what it is about, from its row and its page. */
    @Test
    fun aConnectionLeadsToARuleForItsSiteAndItsApp() = launch(InsightMode.Links) {
        compose.onAllNodes(hasText("chatgpt.com") and SemanticsMatcher.keyIsDefined(SemanticsActions.OnLongClick)).onFirst().performSemanticsAction(SemanticsActions.OnLongClick)
        compose.waitForIdle()
        tap("更改走向…")
        compose.waitUntil(5_000) { shows("更改走向") }
        assertTrue(shows("chatgpt.com"))
        back()
        press(hasText("chatgpt.com"))
        assertTitle("实际路径")
        tapLabel("连接操作")
        tap("给这个应用建规则…")
        compose.waitUntil(5_000) { shows("添加规则") && shows("最近连接") }
    }

    /** The way out can be one node of a subscription, found by its name. */
    @Test
    fun aRuleIsSentToOneNodeOfASubscription() = launch(InsightMode.Links) {
        compose.onAllNodes(hasText("chatgpt.com") and SemanticsMatcher.keyIsDefined(SemanticsActions.OnLongClick)).onFirst().performSemanticsAction(SemanticsActions.OnLongClick)
        compose.waitForIdle()
        tap("更改走向…")
        compose.waitUntil(5_000) { shows("更改走向") }
        press(hasContentDescription("出口：", substring = true) and hasClickAction())
        assertTrue(shows("搜索出口"))
        compose.onAllNodes(hasSetTextAction()).onLast().performTextReplacement("jp")
        compose.waitForIdle()
        assertTrue(shows("airport") && !shows("分组"))
        tap("JP 01")
        assertFalse("chosen, the sheet is gone", shows("airport"))
        press(hasText("临时 1 小时") and hasClickAction())
        compose.waitUntil(5_000) { sample.sent.any { it.first == "overlay.add" && "^(?:JP 01)$" in it.second } }
        // Told where the menu was opened, with the way back.
        compose.waitUntil(5_000) { shows("chatgpt.com 改走 JP 01，1 小时后换回") }
        assertFalse(shows("更改走向"))
        tap("撤销")
        compose.waitUntil(5_000) { overlays().second == 1 }
    }

    /** How long it lasts is one list, whose end is for good. */
    @Test
    fun aConnectionsDestinationIsSentAnotherWayForGood() = launch(InsightMode.Links) {
        compose.onAllNodes(hasText("chatgpt.com") and SemanticsMatcher.keyIsDefined(SemanticsActions.OnLongClick)).onFirst().performSemanticsAction(SemanticsActions.OnLongClick)
        compose.waitForIdle()
        tap("更改走向…")
        compose.waitUntil(5_000) { shows("更改走向") }
        tapLabel("有效期")
        assertTrue(listOf("临时应用 30 分钟", "临时应用 1 天", "一直这样").all(::shows))
        assertFalse(shows("直到撤销") || shows("保存到配置文件"))
        tap("一直这样")
        compose.waitUntil(5_000) { sample.sent.any { it.first == "config.write" } }
        compose.waitUntil(5_000) { shows("以后 chatgpt.com 都走 直连") }
        assertFalse(shows("撤销"))
        assertTrue(overlays().first.isEmpty())
    }

    /** A problem, the connections it had, one of them, and all the way back. */
    @Test
    fun aProblemLeadsToItsConnections() = launch(InsightMode.Discoveries) {
        press(hasText("tokyo-naive 变慢") and hasClickAction())
        assertTitle("慢在 tokyo-naive")
        assertTrue("moved bytes stand under their own word", shows("流量"))
        reveal(hasText("连接") and hasClickAction())
        press(hasText("连接") and hasText("条", substring = true))
        compose.waitUntil(5_000) { shows("youtube.com") || compose.onAllNodes(hasText("tokyo-naive", substring = true)).fetchSemanticsNodes().size > 2 }
        // Its own list, the tab's own is as it was.
        assertTrue(insight.links.evidence == null && insight.links.filters.isEmpty())
        back()
        assertTitle("变慢的网站")
        back()
        assertTrue(shows("问题"))
    }

    private val sample get() = ApplicationProvider.getApplicationContext<TestApplication>().sample!!
    private fun overlays() = (sample.sent.filter { it.first == "overlay.add" }.map { it.second } to sample.sent.count { it.first == "overlay.remove" })

    /** Whether the site's page has [outbound] as the one in use. */
    private fun used(outbound: String) = compose.onAllNodes(hasText(outbound) and hasText("正在用")).fetchSemanticsNodes().isNotEmpty()

    /** A tap on another way out of a site's has it go there, as the menu bar of the Mac does. */
    @Test
    fun aSiteIsSentAnotherWayAndBackOrForGood() = launch(InsightMode.Links) {
        press(hasText("chatgpt.com"))
        assertTitle("实际路径")
        press(hasText("hk-naive") and hasClickAction())
        reveal(hasText("ChatGPT") and hasClickAction())
        press(hasText("ChatGPT") and hasClickAction())
        reveal(hasText("各出口"))
        reveal(hasText("选别的出口…"))
        press(hasText("sg-naive") and hasClickAction())
        compose.waitUntil(5_000) { overlays().first.size == 1 }
        val (added, removed) = overlays()
        assertTrue(added.single(), """\"to\":\"sg-naive\"""" in added.single() && """\"domain_suffix\":[\"chatgpt.com\"]""" in added.single() && """"expires_in_ms":3600000""" in added.single())
        // A browser would go on over what it has open.
        assertTrue(added.single(), """"connection_policy":"disconnect"""" in added.single())
        assertEquals(0, removed)
        // Told, with the way back; the page has it at once, before any connection goes there.
        compose.waitUntil(5_000) { shows("ChatGPT 改走 sg-naive，1 小时后换回") }
        reveal(hasText("各出口"))
        compose.waitUntil(5_000) { used("sg-naive") }
        tap("撤销")
        compose.waitUntil(5_000) { overlays().second == 1 }

        // One node of a subscription, in place of the first.
        reveal(hasText("选别的出口…"))
        tap("选别的出口…")
        compose.onAllNodes(hasSetTextAction()).onLast().performTextReplacement("jp")
        compose.waitForIdle()
        tap("JP 01")
        compose.waitUntil(5_000) { overlays().first.size == 2 }
        reveal(hasText("测一下"))
        compose.waitUntil(5_000) { shows("一直这样") }
        assertTrue(compose.onAllNodes(hasText("改走 JP 01 · ", substring = true)).fetchSemanticsNodes().isNotEmpty())
        tap("一直这样")
        compose.waitUntil(5_000) { sample.sent.any { it.first == "config.write" } }
        val write = sample.sent.last { it.first == "config.write" }.second
        assertTrue(write, "replaces_overlays" in write)
        assertEquals("one change", 1, overlays().second)
        assertTrue(write, "^(?:JP 01)$" in write && """\"name\":\"chatgpt.com\"""" in write && "临时" !in write && """"connection_policy":"disconnect"""" in write)
        compose.waitUntil(5_000) { !shows("一直这样") && shows("以后 ChatGPT 都走 JP 01") }
    }

    @Test
    fun aSiteIsSentAnotherWayFromTheHomePage() = launch(InsightMode.Links) {
        tab("首页")
        val held = hasText("YouTube") and SemanticsMatcher.keyIsDefined(SemanticsActions.OnLongClick)
        reveal(held)
        compose.onAllNodes(held).onFirst().performSemanticsAction(SemanticsActions.OnLongClick)
        compose.waitForIdle()
        tap("改走…")
        assertTrue(shows("YouTube 改走"))
        compose.onAllNodes(hasSetTextAction()).onLast().performTextReplacement("jp")
        compose.waitForIdle()
        tap("JP 01")
        // The kernel knows what else the site uses.
        compose.waitUntil(5_000) { overlays().first.singleOrNull()?.let { "youtube.com" in it && "googlevideo.com" in it } == true }
    }

    /** The number in its record is another rule's by now: its page says what the rule of then asked
     * for, the list only the number. */
    @Test
    fun anOldConnectionSaysWhatItsRuleAskedFor() = launch(InsightMode.Links) {
        val sample = ApplicationProvider.getApplicationContext<TestApplication>().sample!!
        sample.remember(41, listOf("a.example", "b.example", "example.com").map { RivuletJson.parseToJsonElement("""{"domain_suffix":["$it"],"to":"proxy"}""") })
        fun flow(id: Long, host: String, generation: Long) = Flow(
            destination = "203.0.113.200:443", domain = host, generation = generation, id = id, inbound = "tun-in", network = Network.Tcp,
            route = RouteSummary(outbound = "proxy", reason = "rule 3"), source = "s", startedMs = System.currentTimeMillis(),
        )
        sample.push(Notice.Payload.FlowOpened(flow(9001, "old.example.com", 41)))
        sample.push(Notice.Payload.FlowOpened(flow(9002, "older.example.com", 40)))
        for ((host, rule) in listOf("old.example.com" to "规则 3 · 域名后缀 example.com", "older.example.com" to "规则 3")) {
            insight.links.search = host
            press(hasText(host) and hasClickAction() and !hasSetTextAction())
            compose.waitUntil(5_000) { shows(rule) }
            tapLabel("连接操作")
            tap("核对规则")
            compose.waitUntil(5_000) { shows("当时命中") }
            assertTrue(compose.onAllNodes(hasText("$rule → ", substring = true)).fetchSemanticsNodes().isNotEmpty())
            compose.onAllNodes(SemanticsMatcher.keyIsDefined(SemanticsActions.Dismiss)).onFirst().performSemanticsAction(SemanticsActions.Dismiss)
            compose.waitForIdle()
            back()
        }
    }

    /** Another node for the group, and back to the one before. */
    @Test
    fun aNodeIsSwitchedFromItsProblemAndBack() = launch(InsightMode.Discoveries) {
        press(hasText("tokyo-naive 变慢") and hasClickAction())
        press(hasContentDescription("换到 hk-naive", substring = true) and hasClickAction())
        compose.waitUntil(5_000) { insight.store.selected("proxy") == "hk-naive" }
        press(hasContentDescription("换回 tokyo-naive", substring = true) and hasClickAction())
        compose.waitUntil(5_000) { insight.store.selected("proxy") == "tokyo-naive" }
        assertTrue(insight.subjects.standing.isEmpty())
    }

    @Test
    fun whatMovedTheMostLeadsToAnAppAndItsConnections() = launch(InsightMode.Discoveries) {
        reveal(hasText("流量最多的应用"))
        reveal(hasText("Chrome") and hasClickAction())
        press(hasText("Chrome") and hasClickAction())
        assertTitle("应用")
        reveal(hasText("连接") and hasText("条", substring = true))
        press(hasText("连接") and hasText("条", substring = true))
        compose.onNode(hasContentDescription("移除 Chrome")).assertExists()
    }

    /** The page opened in the insight stays while another tab is looked at. */
    @Test
    fun thePageStaysAcrossTabs() = launch(InsightMode.Discoveries) {
        press(hasText("tokyo-naive 变慢") and hasClickAction())
        tab("规则")
        tab("洞察")
        assertTitle("慢在 tokyo-naive")
    }

    @Test
    fun aKernelThatSawNothingSaysSo() = launch(InsightMode.Links, SampleDay.Case.Empty) {
        assertTrue(shows("这段时间没有连接"))
        assertEquals(InsightConnections.Show.All, insight.links.status)
    }

    /** Every page at the largest text on a narrow phone: it draws, and its title is whole. */
    @Test
    @Config(qualifiers = "w320dp-h680dp-xxhdpi", fontScale = 2f)
    fun thePagesHoldTheLargestText() = launch(InsightMode.Discoveries) {
        reveal(hasText("变慢", substring = true) and hasClickAction())
        press(hasText("变慢", substring = true) and hasClickAction())
        reveal(hasText("测一下"))
        back()
        it.onActivity { insight.mode = InsightMode.Links }
        compose.waitForIdle()
        assertTrue(shows("出口"))
    }
}
