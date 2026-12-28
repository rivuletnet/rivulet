package dev.rivulet.app

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Intent
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasSetTextAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.onAllNodesWithContentDescription
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performTextClearance
import androidx.compose.ui.test.performTextInput
import androidx.lifecycle.Lifecycle
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import dev.rivulet.app.logic.AppScope
import dev.rivulet.app.model.AppSettings
import dev.rivulet.app.model.GuideModel
import dev.rivulet.app.model.KernelController
import dev.rivulet.app.model.KernelStore
import dev.rivulet.app.model.LinkCalls
import dev.rivulet.app.model.RunState
import dev.rivulet.app.sample.SampleFiles
import dev.rivulet.app.sample.SampleKernel
import dev.rivulet.app.vpn.VpnFailure
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** The first use on the real activity, and the ways it can go wrong. */
@RunWith(RobolectricTestRunner::class)
@Config(application = TestApplication::class, sdk = [36], qualifiers = "w360dp-h800dp-xxhdpi")
class GuideTest {
    @get:Rule
    val compose = createEmptyComposeRule()

    private lateinit var scenario: ActivityScenario<MainActivity>

    private val app get() = ApplicationProvider.getApplicationContext<TestApplication>()

    private fun launch(vararg extras: Pair<String, Boolean>) {
        val intent = Intent(app, MainActivity::class.java).putExtra("onboarded", false).putExtra("empty", true)
        extras.forEach { (k, v) -> intent.putExtra(k, v) }
        scenario = ActivityScenario.launch(intent)
        compose.waitForIdle()
    }

    @After
    fun close() {
        if (::scenario.isInitialized && scenario.state != Lifecycle.State.DESTROYED) scenario.close()
    }

    private fun paste(text: String) {
        app.getSystemService(ClipboardManager::class.java).setPrimaryClip(ClipData.newPlainText("", text))
        click("粘贴")
    }

    private fun click(text: String) = compose.onNode(hasText(text) and hasClickAction()).performClick().also { compose.waitForIdle() }

    private fun shows(text: String) = compose.waitUntil(5_000) { compose.onAllNodesWithText(text).fetchSemanticsNodes().isNotEmpty() }

    private fun gone(text: String) = assertEquals(text, 0, compose.onAllNodesWithText(text).fetchSemanticsNodes().size)

    private fun back() = scenario.onActivity { it.onBackPressedDispatcher.onBackPressed() }.also { compose.waitForIdle() }

    /** Said in place, and what was typed stays; the next thing pasted takes it away. */
    @Test
    fun anEmptyClipboardIsSaid() {
        launch()
        click("粘贴")
        shows("剪贴板是空的")
        shows("继续")
        paste(" ")
        shows("剪贴板是空的")
        paste("https://sub.example.com/clash")
        gone("剪贴板是空的")
    }

    @Test
    fun anAddressLeadsToTheConnectionAndHome() {
        launch()
        shows("从哪里开始？")
        gone("洞察")
        paste("https://sub.example.com/clash")
        shows("连接网络")
        // The provider's name, never the address, which may hold a token.
        shows("机场B")
        shows("Clash · 7 个节点 · 24 条规则")
        compose.onNodeWithText("跳过 3 项").assertExists()
        compose.onNodeWithContentDescription("第 2 步，共 3 步").assertExists()
        click("启动")
        shows("已连接")
        shows("锁屏后保持连接")
        shows("加到下拉快捷开关")
        assertFalse("not before its end", app.settings.guideDone)
        click("进入首页")
        shows("停止")
        assertTrue(app.settings.guideDone)
        gone("继续设置")
        shows("洞察")
    }

    @Test
    fun whatFailsStaysWhereItIsWithWhatWasTyped() {
        launch()
        paste("https://sub.example.com/fail?token=secret")
        shows("下载不到 · 检查网址和网络，再试一次")
        compose.onNode(hasSetTextAction()).assertExists()
        shows("https://sub.example.com/fail?token=secret")
        compose.onNodeWithText("下载不到 · 检查网址和网络，再试一次").performClick()
        compose.onNodeWithText("configuration download failed: connect: connection refused").assertExists()
        // Another app, a turn of the phone: nothing is lost.
        scenario.recreate()
        shows("https://sub.example.com/fail?token=secret")
    }

    @Test
    fun backIsAStepBackAndTheHomePageLeadsHereAgain() {
        launch()
        paste("https://sub.example.com/clash")
        shows("连接网络")
        back()
        shows("从哪里开始？")
        click("继续")
        shows("连接网络")
        back()
        back()
        shows("还没设置完")
        gone("启动")
        assertTrue(app.settings.onboarded)
        click("继续设置")
        shows("从哪里开始？")
        shows("https://sub.example.com/clash")
        click("继续")
        click("启动")
        shows("已连接")
        back()
        shows("连接网络")
        // Another choice instead: what the first one made is not left behind.
        back()
        compose.onNode(hasSetTextAction()).performTextClearance()
        paste("https://other.example.com/clash")
        shows("连接网络")
        click("启动")
        shows("已连接")
        assertEquals(listOf("机场B"), app.sample!!.links.profiles)
        back()
        shows("连接网络")
        click("稍后再说")
        // Connected, and not gone through to its end.
        shows("继续设置")
    }

    @Test
    fun whatNoAppCanReadIsCheckedByTheUser() {
        launch("xiaomi" to true)
        paste("https://sub.example.com/clash")
        shows("连接网络")
        click("启动")
        shows("已连接")
        compose.onNodeWithText("锁屏后保持连接").performScrollTo().performClick()
        shows("允许自启动")
        compose.onNodeWithText("允许自启动").performClick()
        compose.waitForIdle()
        assertTrue(app.settings.autostartOpened)
        assertFalse(app.settings.autostartSet)
        click("设好了")
        assertTrue(app.settings.autostartSet)
        assertEquals(1, compose.onAllNodesWithContentDescription("已完成").fetchSemanticsNodes().size)
        back()
        shows("已连接")
    }

    @Test
    fun whoeverLeftAnEarlierGuideIsNotAskedAgain() {
        val prefs = app.getSharedPreferences("settings", 0)
        prefs.edit().clear().putBoolean("onboarded", true).commit()
        assertTrue(AppSettings(app).guideDone)
        prefs.edit().clear().commit()
        assertFalse(AppSettings(app).guideDone)
    }

    /** The system's question turned down, a kernel that does not start, a configuration that
     * takes no traffic: the step stays, and can be tried again. */
    @Test
    fun aConnectionThatFailsCanBeTriedAgain() {
        val sample = SampleKernel(schema = Repo.configSchema)
        val scope = CoroutineScope(Dispatchers.Unconfined)
        val store = KernelStore(sample, scope).also { it.stopped = LinkCalls(it, sample.links, Dispatchers.Main.immediate) }
        var stops = 0
        val controller = object : KernelController {
            override val wanted = false
            override val since: Long? = null
            override val problem: String? = null
            override val apps: AppScope? = null

            override fun start() = Unit

            override fun restart() = Unit

            override fun stop() {
                stops += 1
            }
        }
        val guide = GuideModel(store, controller, AppSettings(app), scope, SampleFiles(app.importer, sample), pair = {}) { true }
        guide.imported()
        assertEquals(GuideModel.Step.Connect, guide.step)
        var starts = 0
        guide.connect { starts += 1 }
        guide.observe(RunState.Stopped(null), null)
        assertTrue("the system asks", guide.connecting)
        guide.observe(RunState.Failed(VpnFailure.NOT_ALLOWED), null)
        assertFalse(guide.connecting)
        assertEquals(GuideModel.Step.Connect, guide.step)
        guide.connect { starts += 1 }
        assertTrue(guide.back())
        assertEquals("back ends the start first", GuideModel.Step.Connect to 1, guide.step to stops)
        guide.connect { starts += 1 }
        guide.observe(RunState.Running, vpn = false)
        assertTrue(guide.idle)
        assertEquals(GuideModel.Step.Connect, guide.step)
        guide.connect { starts += 1 }
        guide.observe(RunState.Running, vpn = true)
        assertEquals(GuideModel.Step.Use, guide.step)
        assertEquals(4, starts)
    }
}
