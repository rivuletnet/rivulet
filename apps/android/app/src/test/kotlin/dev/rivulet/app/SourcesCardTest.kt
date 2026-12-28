package dev.rivulet.app

import android.content.Intent
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.SemanticsNodeInteraction
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.getUnclippedBoundsInRoot
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.onAllNodesWithContentDescription
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onFirst
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performSemanticsAction
import androidx.lifecycle.Lifecycle
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import dev.rivulet.app.logic.Format
import dev.rivulet.app.sample.SampleKernel
import dev.rivulet.control.ConfigView
import dev.rivulet.control.FileLayer
import dev.rivulet.control.Methods
import kotlinx.serialization.json.Json
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** The subscriptions on a configuration's page: a row and an update for each. */
@RunWith(RobolectricTestRunner::class)
@Config(application = TestApplication::class, sdk = [36], qualifiers = "w411dp-h891dp-xxhdpi")
class SourcesCardTest {
    @get:Rule
    val compose = createEmptyComposeRule()

    private lateinit var scenario: ActivityScenario<MainActivity>

    private val app get() = ApplicationProvider.getApplicationContext<TestApplication>()

    private fun open(vararg extras: Pair<String, String>, profile: String = "日常") {
        val intent = Intent(app, MainActivity::class.java).putExtra("onboarded", true).putExtra("start", true).putExtra("page", "Config")
        extras.forEach { (k, v) -> intent.putExtra(k, v) }
        scenario = ActivityScenario.launch(intent)
        shows(profile)
        tap(profile)
    }

    private fun openWithoutCache(profile: String = "日常") {
        val empty = SampleKernel.sources(System.currentTimeMillis()).first().copy(updatedMs = null, nodes = 0, userinfo = null)
        app.sample!!.showSources(several = false)
        app.sample!!.respond(Methods.subscriptionList.name, listOf(empty))
        open(profile = profile)
    }

    @After
    fun close() {
        if (::scenario.isInitialized && scenario.state != Lifecycle.State.DESTROYED) scenario.close()
    }

    /** Its lines are set so that they break between their parts only. */
    private fun kept(text: String) = Format.keepParts(text)

    private fun count(text: String) = compose.onAllNodesWithText(text, substring = true).fetchSemanticsNodes().size

    private fun shows(text: String) = compose.waitUntil(5_000) { compose.waitForIdle(); count(text) > 0 }

    private fun tap(text: String) = compose.onNode(hasText(text) and hasClickAction()).performSemanticsAction(SemanticsActions.OnClick).also { compose.waitForIdle() }

    private fun left(node: SemanticsNodeInteraction) = node.getUnclippedBoundsInRoot().left

    private fun updates() = app.sample!!.sent.filter { it.first == Methods.subscriptionUpdate.name }.map { it.second }

    @Test
    @Config(instrumentedPackages = ["own.sources1"])
    fun eachHasItsOwnRowAndUpdate() {
        open("sources" to "several")
        shows("服务器拒绝了请求，仍在用 5 天前的内容")
        assertEquals(0, count("更新失败") + count("修改网址"))
        assertEquals("no status, and nothing to do about it", 0, count(kept("HTTP")) + count(kept("检查")))
        assertEquals("no total", 0, count(kept("200 GB")))
        compose.onNodeWithText(kept("剩余 5.00 GB · 4 天后到期")).assertExists()
        // Said only where the provider says nothing else.
        assertEquals(1, count(kept("前更新")))
        compose.onNodeWithText(kept("3 小时前更新")).assertExists()

        // Everything starts at the edge of the names, those of the contents below too.
        val edge = left(compose.onNodeWithText("shop"))
        for (text in listOf("office", kept("3 小时前更新"), kept("剩余 5.00 GB · 4 天后到期"), "DNS 服务器")) assertEquals(text, edge, left(compose.onNodeWithText(text, useUnmergedTree = true)))

        compose.onAllNodesWithContentDescription("更新").assertCountEquals(3)[1].performClick()
        compose.onNodeWithContentDescription("正在更新").assertIsNotEnabled()
        compose.onAllNodesWithContentDescription("更新").assertCountEquals(2)
        compose.waitUntil(5_000) { compose.onAllNodesWithContentDescription("已更新").fetchSemanticsNodes().isNotEmpty() }
        assertTrue(updates().toString(), updates().single().contains("shop"))
        compose.waitUntil(5_000) { compose.onAllNodesWithContentDescription("更新").fetchSemanticsNodes().size == 3 }
    }

    @Test
    @Config(instrumentedPackages = ["own.sources2"])
    fun aFailedUpdateEndsWithoutACheck() {
        openWithoutCache()
        shows(kept("更新失败"))
        compose.onNodeWithContentDescription("更新").performClick()
        compose.waitUntil(5_000) { updates().isNotEmpty() && compose.onAllNodesWithContentDescription("正在更新").fetchSemanticsNodes().isEmpty() }
        compose.onNode(hasContentDescription("更新") and hasClickAction()).assertExists()
        compose.onNodeWithContentDescription("已更新").assertDoesNotExist()
        shows(kept("更新失败：服务器拒绝访问"))
    }

    @Test
    @Config(instrumentedPackages = ["own.sources6"])
    fun aRefusedRefreshDoesNotClaimAnUpdate() {
        open("sources" to "refused")
        shows("服务器拒绝了请求，仍在用 5 天前的内容")
        compose.onNodeWithContentDescription("更新").performClick()
        compose.waitUntil(5_000) { updates().isNotEmpty() && compose.onAllNodesWithContentDescription("正在更新").fetchSemanticsNodes().isEmpty() }
        compose.onNodeWithContentDescription("已更新").assertDoesNotExist()
        shows("服务器拒绝了请求，仍在用 5 天前的内容")
    }

    /** To where the address is, and the rest of the reason is a tab away. */
    @Test
    @Config(instrumentedPackages = ["own.sources3"])
    fun theAddressOpens() {
        openWithoutCache()
        shows("修改网址…")
        tap("修改网址…")
        shows("https://example.com/sub?token=REPLACE_ME")
        // Above the bar with the pages, which has a 节点 too.
        compose.onAllNodes(hasText("节点") and SemanticsMatcher.expectValue(SemanticsProperties.Role, Role.Tab)).onFirst().performSemanticsAction(SemanticsActions.OnClick)
        shows("服务器拒绝访问（HTTP 401） · 检查网址是否完整、有没有过期")
    }

    @Test
    @Config(instrumentedPackages = ["own.sources4"])
    fun theAddressOfOneNotInUseOpensToo() {
        val text = """{"subscriptions":[{"type":"remote","name":"airport","url":"https://other.example.com/sub"}]}"""
        val config = Json.parseToJsonElement(text)
        app.sample!!.keep("测试", ConfigView(config = config, file = FileLayer(config = config, fromFile = true, path = "/tmp/other.jsonc", profile = "测试", text = text), generation = 7, overlays = emptyList()))
        openWithoutCache(profile = "测试")
        shows("修改网址…")
        tap("修改网址…")
        shows("https://other.example.com/sub")
    }

    /** One that follows a provider as a whole has the same row, without an address to change. */
    @Test
    @Config(instrumentedPackages = ["own.sources5"])
    fun aProvidersIsTheSameRow() {
        open("managed" to "failed")
        shows(kept("更新失败：下载超时"))
        compose.onNodeWithText("跳过 3 项").assertExists()
        assertEquals(0, count("修改网址") + count(kept("Clash")) + count(kept("每 12 小时")) + count(kept("前更新")))
        compose.onAllNodesWithContentDescription("更新").assertCountEquals(1)
    }
}
