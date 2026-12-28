package dev.rivulet.app

import android.content.Intent
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performSemanticsAction
import androidx.lifecycle.Lifecycle
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import dev.rivulet.app.model.KernelStore
import dev.rivulet.app.model.ProfileConnection
import dev.rivulet.app.model.typeLabel
import dev.rivulet.app.sample.SampleKernel
import dev.rivulet.control.ConfigQuery
import dev.rivulet.control.ConfigView
import dev.rivulet.control.Empty
import dev.rivulet.control.FileLayer
import dev.rivulet.control.LatencyTest
import dev.rivulet.control.Methods
import dev.rivulet.control.RpcException
import dev.rivulet.control.Selection
import dev.rivulet.control.SubscriptionNode
import dev.rivulet.control.WritePatch
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.advanceUntilIdle
import kotlinx.coroutines.test.runTest
import kotlinx.serialization.json.Json
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** The configurations' list and pages, with the kernel and without it, and one that is not in
 * use changed through a connection of its own. */
@RunWith(RobolectricTestRunner::class)
@Config(application = TestApplication::class, sdk = [36], qualifiers = "w411dp-h891dp-xxhdpi")
class ProfilesTest {
    @get:Rule
    val compose = createEmptyComposeRule()

    private lateinit var scenario: ActivityScenario<MainActivity>

    private val app get() = ApplicationProvider.getApplicationContext<TestApplication>()

    private fun open(running: Boolean) {
        scenario = ActivityScenario.launch(Intent(app, MainActivity::class.java).putExtra("onboarded", true).putExtra("start", running).putExtra("page", "Config"))
        shows("机场A")
    }

    @After
    fun close() {
        if (::scenario.isInitialized && scenario.state != Lifecycle.State.DESTROYED) scenario.close()
    }

    private fun shows(text: String) = compose.waitUntil(5_000) {
        compose.waitForIdle()
        compose.onAllNodesWithText(text).fetchSemanticsNodes().isNotEmpty()
    }

    private fun gone(text: String) = compose.waitUntil(5_000) {
        compose.waitForIdle()
        compose.onAllNodesWithText(text).fetchSemanticsNodes().isEmpty()
    }

    private fun tap(text: String) = compose.onNode(hasText(text) and hasClickAction()).performSemanticsAction(SemanticsActions.OnClick).also { compose.waitForIdle() }

    private fun back() = scenario.onActivity { it.onBackPressedDispatcher.onBackPressed() }.also { compose.waitForIdle() }

    @Test
    @Config(instrumentedPackages = ["own.profiles1"])
    fun oneNotInUseHasItsOwnNodesAndRules() {
        open(running = true)
        compose.onNodeWithContentDescription("使用中").assertExists()
        tap("测试")
        shows("使用这份配置")
        compose.onNode(hasText("规则") and hasClickAction() and SemanticsMatcher.keyNotDefined(SemanticsProperties.Role)).performSemanticsAction(SemanticsActions.OnClick)
        shows("测试 · 没在使用")
        shows("example sites")
        back()
        shows("使用这份配置")
        back()
        shows("机场A")
        assertFalse(Methods.profileSwitch.name in app.sample!!.calls)
        // The one in use stays, and its menu says why.
        compose.onNodeWithContentDescription("「日常」的更多操作").performClick()
        shows("正在使用")
        compose.onNode(hasText("删除…")).assertIsNotEnabled()
    }

    @Test
    @Config(instrumentedPackages = ["own.profiles2"])
    fun withoutTheKernelItIsTheSamePage() {
        open(running = false)
        tap("测试")
        shows("使用这份配置")
        tap("使用这份配置")
        gone("使用这份配置")
        assertTrue(Methods.profileSwitch.name in app.sample!!.calls)
        // The one in use is read and changed as any other while nothing runs.
        val rules = hasText("规则") and hasClickAction() and SemanticsMatcher.keyNotDefined(SemanticsProperties.Role)
        compose.waitUntil(5_000) { compose.onAllNodes(rules).fetchSemanticsNodes().isNotEmpty() }
        compose.onNode(rules).performSemanticsAction(SemanticsActions.OnClick)
        shows("example sites")
        compose.onNodeWithText("测试").assertExists()
        back()
        back()
        compose.onNodeWithContentDescription("「机场A」的更多操作").performClick()
        shows("删除…")
        tap("删除…")
        shows("删除「机场A」？")
        tap("删除")
        gone("机场A")
        assertEquals(listOf("日常", "测试"), app.sample!!.links.profiles)
        // The first one goes as any other.
        compose.onNodeWithContentDescription("「日常」的更多操作").performClick()
        tap("删除…")
        tap("删除")
        gone("日常")
        assertEquals(listOf("测试"), app.sample!!.links.profiles)
    }

    /** One that is not in use has versions of its own, and goes back to them by itself. */
    @Test
    @Config(instrumentedPackages = ["own.profiles5"])
    fun oneNotInUseGoesBackByItself() {
        open(running = true)
        val inUse = app.store.info?.profile?.name
        tap("测试")
        shows("版本记录")
        shows("当前")
        compose.onNode(hasText("9 天前")).performClick()
        shows("回到这一版")
        // A number would be taken for a version of the one in use.
        assertEquals(0, compose.onAllNodes(hasText("第 ", substring = true)).fetchSemanticsNodes().size)
        tap("回到这一版")
        shows("回到这一版？")
        tap("回退")
        shows("回到以前的版本")
        val sample = app.sample!!
        assertFalse(Methods.profileSwitch.name in sample.calls)
        assertEquals(inUse, app.store.info?.profile?.name)
        compose.onNodeWithText("使用这份配置").assertExists()
    }

    /** The one in use has its own versions as well, and goes back to one of those. */
    @Test
    @Config(instrumentedPackages = ["own.profiles8"])
    fun theOneInUseGoesBackToAVersionOfItsOwn() {
        open(running = true)
        tap(app.store.info!!.profile!!.name)
        shows("版本记录")
        compose.onNode(hasText("当前")).performScrollTo().assertExists()
        compose.onNode(hasText("6 小时前")).performClick()
        tap("回到这一版")
        shows("配置文件一起改回这一版。")
        tap("回退")
        val sent = app.sample!!.sent
        compose.waitUntil(5_000) { sent.any { it.first == Methods.configRollback.name } }
        val name = "\"profile\":\"${app.store.info!!.profile!!.name}\""
        assertTrue(sent.last { it.first == Methods.configRollback.name }.second.contains(name))
        assertTrue(sent.filter { it.first == Methods.configHistory.name }.all { it.second.contains(name) })
    }

    /** The button stays while the switch goes on, says that it is done together with the page, and
     * then leaves; the page shows the same configuration and its versions all the while. */
    @Test
    @Config(instrumentedPackages = ["own.profiles6"])
    fun theButtonShowsTheSwitch() {
        open(running = true)
        tap("测试")
        shows("使用这份配置")
        app.store.overlayCount.let { if (it > 0) { tap("使用这份配置"); shows("使用「测试」？") } }
        compose.mainClock.autoAdvance = false
        if (app.store.overlayCount > 0) tap("使用") else tap("使用这份配置")
        val seen = LinkedHashSet<String>()
        val until = System.currentTimeMillis() + 6_000
        while (System.currentTimeMillis() < until) {
            compose.mainClock.advanceTimeByFrame()
            org.robolectric.Shadows.shadowOf(android.os.Looper.getMainLooper()).idleFor(java.time.Duration.ofMillis(16))
            val now = listOf("使用这份配置", "正在切换", "使用中").filter { compose.onAllNodesWithText(it).fetchSemanticsNodes().isNotEmpty() }
            seen += now
            for (same in listOf("内容", "9 天前", "3 天前", "当前")) assertEquals(same, 1, compose.onAllNodesWithText(same).fetchSemanticsNodes().size)
            assertEquals("使用中" in seen, compose.onAllNodesWithText("自定义 · 使用中").fetchSemanticsNodes().isNotEmpty())
            if ("使用中" in seen && now.isEmpty()) break
        }
        compose.mainClock.autoAdvance = true
        assertEquals(listOf("使用这份配置", "正在切换", "使用中"), seen.toList())
        gone("使用中")
        shows("自定义 · 使用中")
    }

    /** Refused, the button is back at once, with why over it. */
    @Test
    @Config(instrumentedPackages = ["own.profiles7"])
    fun aRefusedSwitchSaysWhyOnThePage() {
        open(running = false)
        tap("测试")
        shows("使用这份配置")
        app.sample!!.fail(Methods.profileSwitch.name, RpcException(dev.rivulet.control.ErrorCode.INVALID_CONFIG, "端口被占用"))
        compose.mainClock.autoAdvance = false
        tap("使用这份配置")
        fun there(text: String) = compose.onAllNodesWithText(text).fetchSemanticsNodes().isNotEmpty()
        val until = System.currentTimeMillis() + 6_000
        while (!there("切换失败：端口被占用") && System.currentTimeMillis() < until) {
            compose.mainClock.advanceTimeByFrame()
            org.robolectric.Shadows.shadowOf(android.os.Looper.getMainLooper()).idleFor(java.time.Duration.ofMillis(16))
        }
        // The button is on its way back as the reason comes.
        assertTrue(there("使用这份配置") && there("正在切换"))
        compose.mainClock.autoAdvance = true
        shows("切换失败：端口被占用")
        shows("使用这份配置")
        assertNull(app.store.actionError)
        tap("使用这份配置")
        gone("切换失败：端口被占用")
        gone("使用这份配置")
        shows("自定义 · 使用中")
    }

    @Test
    @Config(instrumentedPackages = ["own.profiles3"])
    fun theOnlyOneOpensAtOnce() {
        app.sample!!.links.profiles = listOf("日常")
        scenario = ActivityScenario.launch(Intent(app, MainActivity::class.java).putExtra("onboarded", true).putExtra("start", false).putExtra("page", "Config"))
        shows("内容")
        compose.onNodeWithText("日常").assertExists()
        compose.onNodeWithContentDescription("添加配置").assertExists()
    }

    /** The subscriptions of one's own configuration are updated where a provider's is, and it can
     * follow its provider again. */
    @Test
    @Config(instrumentedPackages = ["own.profiles4"])
    fun oneOfTheUsersOwnUpdatesItsSubscriptionsAndFollowsAgain() {
        open(running = true)
        tap("日常")
        shows("airport")
        compose.onNodeWithContentDescription("更新").performClick()
        compose.waitUntil(5_000) { Methods.subscriptionUpdate.name in app.sample!!.calls }
        back()
        tap("机场A")
        shows("example.com")
        compose.onNodeWithContentDescription("更多").performClick()
        tap("改成自定义…")
        shows("改这份配置？")
        tap("改")
        gone("example.com")
        compose.onNodeWithContentDescription("更多").performClick()
        tap("改回跟随机场…")
        shows("改回跟随机场？")
        tap("改回")
        shows("example.com")
        assertTrue(app.sample!!.sent.last { it.first == Methods.configHandBack.name }.second.contains("机场A"))
    }

    @OptIn(ExperimentalCoroutinesApi::class)
    @Test
    fun onlyWhatNamesAConfigurationGoesOut() = runTest(UnconfinedTestDispatcher()) {
        val sample = SampleKernel(schema = Repo.configSchema)
        sample.setRunning(true)
        val c = ProfileConnection(sample, "测试")
        c.call(Methods.configWrite, WritePatch(actor = "test", patch = "[]"))
        assertTrue(sample.sent.last().second, sample.sent.last().second.contains("\"profile\":\"测试\""))
        c.call(Methods.configGet, ConfigQuery(offset = 0))
        assertTrue(sample.sent.last().second.contains("测试"))
        val sent = sample.sent.size
        for (refused in listOf<suspend () -> Any?>(
            { c.call(Methods.outboundsTest, LatencyTest(outbounds = emptyList())) },
            { c.call(Methods.selectorSelect, Selection(group = "proxy", member = "a")) },
            { c.call(Methods.stateGet, Empty()) },
        )) try {
            refused()
            fail("went out")
        } catch (_: RpcException) {
        }
        c.end("「测试」已在使用")
        assertNull(runCatching { c.call(Methods.configGet, ConfigQuery(offset = 0)) }.getOrNull())
        assertEquals(sent, sample.sent.size)
    }

    /** What the nodes of a subscription are, which the configuration does not have: the kernel
     * says it with the configuration. */
    @OptIn(ExperimentalCoroutinesApi::class)
    @Test
    fun aConfigurationNotInUseSaysWhatItsSubscriptionsNodesAre() = runTest(UnconfinedTestDispatcher()) {
        val sample = SampleKernel(schema = Repo.configSchema).also { it.setRunning(true) }
        val config = """{"nodes":[{"name":"tokyo","type":"socks5","server":"a","port":1}],"subscriptions":[{"name":"shop","url":"https://a.example"}]}"""
        val view = ConfigView(
            config = Json.parseToJsonElement(config), file = FileLayer(config = Json.parseToJsonElement(config), fromFile = true, path = "/tmp/other.jsonc", profile = "测试", text = config),
            generation = 7, overlays = emptyList(), subscriptions = mapOf("shop" to listOf("shop/HK 01", "shop/HK 02").map { SubscriptionNode(name = it, protocol = "vless") }),
        )
        val live = KernelStore(sample, backgroundScope).also { it.start() }
        advanceUntilIdle()
        sample.keep("测试", view)
        val store = KernelStore("测试", live, backgroundScope)
        store.loadConfig()
        assertEquals("VLESS", store.typeLabel("shop/HK 01"))
        assertEquals("VLESS", store.typeLabel("shop/HK 02"))
    }
}
