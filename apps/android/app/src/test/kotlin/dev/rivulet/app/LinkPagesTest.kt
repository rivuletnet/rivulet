package dev.rivulet.app

import android.Manifest
import android.app.Application
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Intent
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.SemanticsNodeInteractionCollection
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.hasAnyAncestor
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasSetTextAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isDialog
import androidx.compose.ui.test.isToggleable
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.longClick
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTextInput
import androidx.compose.ui.test.performTextReplacement
import androidx.compose.ui.test.performTouchInput
import androidx.lifecycle.Lifecycle
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import dev.rivulet.app.sample.SampleLinks
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config

/**
 * Pairing, following and the paired devices on the real activity with the sample kernel.
 *
 * What Compose keeps for the whole process outlives a test here: after one in which the kernel
 * changed the devices shown, lists in the next no longer follow the state. Each test therefore
 * names an instrumented package of its own, which gives it classes loaded anew.
 */
@RunWith(RobolectricTestRunner::class)
@Config(application = TestApplication::class, sdk = [36], qualifiers = "w411dp-h1600dp-xxhdpi")
class LinkPagesTest {
    @get:Rule
    val compose = createEmptyComposeRule()

    private lateinit var scenario: ActivityScenario<MainActivity>
    private val app get() = ApplicationProvider.getApplicationContext<TestApplication>()

    private fun launch(vararg extras: Pair<String, Any>) {
        val intent = Intent(app, MainActivity::class.java).putExtra("onboarded", true).putExtra("start", true)
        extras.forEach { (k, v) -> if (v is Boolean) intent.putExtra(k, v) else intent.putExtra(k, v as String) }
        scenario = ActivityScenario.launch(intent)
        if (extras.none { it == "start" to false }) compose.waitUntil(5_000) { app.store.links != null }
        if (extras.any { it.first == "follow" }) compose.waitUntil(5_000) { app.store.follow != null && app.store.summary.components.isNotEmpty() }
        compose.waitForIdle()
    }

    @After
    fun close() {
        if (scenario.state != Lifecycle.State.DESTROYED) scenario.close()
    }

    private fun copy(text: String) = app.getSystemService(ClipboardManager::class.java).setPrimaryClip(ClipData.newPlainText("", text))

    private fun click(text: String) = compose.onNodeWithText(text).performClick().also { compose.waitForIdle() }

    private fun gone(text: String) = assertEquals(text, 0, compose.onAllNodesWithText(text).fetchSemanticsNodes().size)

    @Test
    @Config(instrumentedPackages = ["own.1"])
    fun aFirstConfigurationComesFromTheGuideByAPastedCode() {
        launch("onboarded" to false, "start" to false, "empty" to true)
        click("跟随另一台电脑")
        val dialog = hasAnyAncestor(isDialog())
        compose.onNode(hasText("扫码") and dialog).assertIsEnabled()
        compose.onNode(hasText("粘贴") and dialog).performClick()
        compose.waitForIdle()
        compose.onNodeWithText("剪贴板是空的").assertExists()
        copy("https://example.com/sub")
        compose.onNode(hasText("粘贴") and dialog).performClick()
        compose.waitForIdle()
        gone("剪贴板是空的")
        compose.onNodeWithText("不是配对码").assertExists()
        copy(SampleLinks.CODE)
        compose.onNode(hasText("粘贴") and dialog).performClick()
        compose.waitForIdle()
        gone("不是配对码")
        compose.onNodeWithText("书房的 Mac").assertExists()
        compose.onNode(hasText("配对") and hasClickAction() and dialog).performClick()
        compose.waitUntil(5_000) { compose.onAllNodesWithText("跟随").fetchSemanticsNodes().isNotEmpty() }
        compose.onNodeWithText("出差").assertExists()
        compose.onAllNodesWithText("跟随")[0].performClick()
        // The guide goes on with it, once three answers from another thread are taken up.
        compose.waitUntil(5_000) {
            compose.waitForIdle()
            compose.onAllNodesWithText("连接网络").fetchSemanticsNodes().isNotEmpty() && compose.onAllNodesWithText("日常").fetchSemanticsNodes().isNotEmpty()
        }
        assertNull(app.pairing)
    }

    @Test
    @Config(instrumentedPackages = ["own.9"])
    fun aCodeTypedByHandIsTakenWhole() {
        launch("pair" to true)
        val field = compose.onNode(hasText("配对码") and hasSetTextAction())
        field.performClick()
        SampleLinks.CODE.chunked(20).forEach { field.performTextInput(it); compose.waitForIdle() }
        gone("不是配对码")
        assertEquals(SampleLinks.CODE, app.pairing!!.code)
        field.performTextReplacement("https://example.com/sub")
        compose.onNodeWithText("不是配对码").assertExists()
    }

    @Test
    @Config(instrumentedPackages = ["own.2"])
    fun aRefusedCameraLeavesPasting() {
        shadowOf(app as Application).denyPermissions(Manifest.permission.CAMERA)
        launch("pair" to true)
        app.pairing!!.camera(granted = false)
        compose.waitForIdle()
        compose.onNodeWithText("没有相机权限").assertExists()
        compose.onNodeWithText("粘贴").assertIsEnabled()
        click("去设置")
        val opened = shadowOf(app as Application).nextStartedActivity
        assertEquals(android.provider.Settings.ACTION_APPLICATION_DETAILS_SETTINGS, opened.action)
    }

    @Test
    @Config(instrumentedPackages = ["own.3"])
    fun aFollowedConfigurationSaysWhyItIsBehindAndStops() {
        launch("page" to "Config", "follow" to "refused")
        click("日常")
        compose.onNodeWithText("引用的文件读不到 · rules/work.json").assertExists()
        compose.onNodeWithText("没生效 2 项").assertExists()
        compose.onNodeWithText(SampleLinks.ADDED).assertExists()
        click("检查")
        assertTrue(app.sample!!.calls.contains("follow.update"))
        click("停止跟随…")
        click("停止跟随")
        assertTrue(app.sample!!.sent.any { it.first == "follow.stop" && "日常" in it.second })
        gone("没生效 2 项")
        assertNull(app.store.follow)
    }

    @Test
    @Config(instrumentedPackages = ["own.31"])
    fun theTextOfAFollowedConfigurationIsTheWholeAndOnlyLookedAt() {
        launch("page" to "Config", "follow" to "current")
        click("跟随 · 书房的 Mac · 3 小时前")
        compose.onNodeWithContentDescription("更多").performClick()
        click("原文")
        compose.onNodeWithText("只能查看").assertExists()
        compose.onNodeWithContentDescription("拷贝").performClick()
        val text = app.getSystemService(ClipboardManager::class.java).primaryClip!!.getItemAt(0).text.toString()
        assertTrue("tokyo-naive" in text && "\"rules\"" in text)
        gone("保存")
    }

    /** What another app is given, and whether it may write it. */
    private fun handed(item: String): Pair<Intent, String> {
        compose.onNodeWithContentDescription("更多").performClick()
        click(item)
        val intent = shadowOf(app as Application).nextStartedActivity.getParcelableExtra(Intent.EXTRA_INTENT, Intent::class.java)!!
        return intent to app.contentResolver.openInputStream(intent.data!!)!!.use { it.readBytes().decodeToString() }
    }

    @Test
    @Config(instrumentedPackages = ["own.32"])
    fun otherAppsAreGivenAFollowedConfigurationWholeAndOnlyToRead() {
        launch("page" to "Config", "follow" to "current")
        click("日常")
        val (intent, text) = handed("用别的 App 打开")
        assertTrue("tokyo-naive" in text && "\"rules\"" in text && "\"follow\"" !in text)
        assertEquals(0, intent.flags and Intent.FLAG_GRANT_WRITE_URI_PERMISSION)
    }

    @Test
    @Config(instrumentedPackages = ["own.30"])
    fun whatHasNoEffectOpensToBeChanged() {
        launch("page" to "Config", "follow" to "refused")
        click("日常")
        click(SampleLinks.ADDED)
        compose.onNodeWithText("在这些组里").assertExists()
    }

    @Test
    @Config(instrumentedPackages = ["own.10"])
    fun theDeviceIsNamedOnceWhenItCannotBeReached() {
        launch("page" to "Config", "follow" to "unreachable")
        // The version it has goes on, which is nothing for the list to say.
        gone("连不上 书房的 Mac")
        click("日常")
        assertEquals(1, compose.onAllNodesWithText("连不上 书房的 Mac").fetchSemanticsNodes().size)
    }

    @Test
    @Config(instrumentedPackages = ["own.4"])
    fun theOtherDevicesRulesChangeOnlyForAWhile() {
        launch("page" to "Rules", "follow" to "current")
        compose.onNodeWithContentDescription("添加规则").assertExists()
        compose.onNodeWithText("example sites").performTouchInput { longClick() }
        compose.onNodeWithText("拷贝规则").assertExists()
        listOf("停用", "上移", "在上面加注释", "删除…").forEach(::gone)
        compose.onNodeWithText("拷贝规则").performClick()
        compose.onNodeWithText("example sites").performClick()
        compose.waitForIdle()
        compose.onNodeWithText("命中").assertExists()
        listOf("注释", "删除这条规则…").forEach(::gone)
        compose.onNodeWithText("名称").assertExists()
    }

    @Test
    @Config(instrumentedPackages = ["own.5"])
    fun withoutFollowingTheRulesAreEdited() {
        launch("page" to "Rules")
        compose.onNodeWithContentDescription("添加规则").assertExists()
        compose.onNodeWithText("example sites").performTouchInput { longClick() }
        listOf("停用", "上移", "删除…").forEach { compose.onNodeWithText(it).assertExists() }
    }

    @Test
    @Config(instrumentedPackages = ["own.6"])
    fun lettingTheMacLookIsShownAndClosed() {
        launch("page" to "Devices", "paired" to true)
        click("书房的 Mac")
        compose.onNodeWithText("局域网", substring = true).assertExists()
        compose.onNode(isToggleable()).performClick()
        compose.waitForIdle()
        assertTrue(app.sample!!.calls.contains("link.allow"))
        compose.onNodeWithText("最近查看").assertExists()
        compose.onNode(isToggleable()).performClick()
        compose.waitForIdle()
        gone("最近查看")
        assertTrue(app.sample!!.calls.contains("link.disallow"))
    }

    @Test
    @Config(instrumentedPackages = ["own.11"])
    fun theListTellsBothDirectionsApartAndWhoLooks() {
        launch("page" to "Devices", "paired" to "several", "access" to true)
        compose.waitUntil(5_000) { compose.onAllNodesWithText("正在查看 · 局域网").fetchSemanticsNodes().isNotEmpty() }
        compose.onNodeWithText("已连接 · Tailscale · 可以查看").assertExists()
        assertEquals(2, compose.onAllNodesWithText("允许接入").fetchSemanticsNodes().size)
        click("客厅的电脑")
        compose.onNodeWithText("连不上 客厅的电脑").assertExists()
        compose.onNodeWithText("看看 客厅的电脑 是不是开着、连着网，Rivulet 在运行").assertExists()
    }

    @Test
    @Config(instrumentedPackages = ["own.reopenDevice"])
    fun reopeningADeviceShowsWhatAlreadyFollowsIt() {
        launch("page" to "Devices", "paired" to "several", "follow" to "current")
        fun back() {
            scenario.onActivity { it.onBackPressedDispatcher.onBackPressed() }
            compose.waitForIdle()
        }
        click("书房的 Mac")
        gone("跟随配置…")
        compose.onNodeWithText("已跟随").assertExists()
        assertTrue("link.profiles" !in app.sample!!.calls)
        click("日常")
        compose.onNodeWithText("停止跟随…").assertExists()
        back()
        back()
        click("机柜")
        click("跟随配置…")
        compose.onNodeWithText("日常").assertExists()
        assertEquals(2, compose.onAllNodesWithText("跟随").fetchSemanticsNodes().size)
        gone("已跟随")
        back()
        click("书房的 Mac")
        gone("跟随配置…")
        click("查看其他配置…")
        compose.onNodeWithText("日常").assertExists()
        compose.onNodeWithText("出差").assertExists()
        compose.onNodeWithText("跟随").assertIsEnabled()
        click("日常")
        click("停止跟随…")
        click("停止跟随")
        back()
        gone("已跟随")
        assertEquals(2, compose.onAllNodesWithText("跟随").fetchSemanticsNodes().size)
    }

    /** From the devices it is only paired: its page follows, where a configuration can be. */
    @Test
    @Config(instrumentedPackages = ["own.12"])
    fun pairingFromTheDevicesOpensTheDevice() {
        launch("page" to "Devices")
        click("配对…")
        app.pairing!!.edit(SampleLinks.CODE)
        app.pairing!!.pair()
        compose.waitUntil(5_000) {
            compose.waitForIdle()
            compose.onAllNodesWithText("跟随配置…").fetchSemanticsNodes().isNotEmpty()
        }
        assertNull(app.pairing)
        compose.onNodeWithText("允许接入").assertExists()
        gone("日常")
        click("跟随配置…")
        compose.waitUntil(5_000) { compose.onAllNodesWithText("书房的 Mac 没有打开允许跟随").fetchSemanticsNodes().isNotEmpty() }
        // Switched on there, it is asked again.
        app.sample!!.links.followable = true
        click("跟随配置…")
        compose.waitUntil(5_000) { compose.onAllNodesWithText("出差").fetchSemanticsNodes().isNotEmpty() }
    }

    @Test
    @Config(instrumentedPackages = ["own.7"])
    fun aDeviceIsRenamedAndRemoved() {
        launch("page" to "Devices", "paired" to true)
        click("书房的 Mac")
        click("移除设备…")
        click("移除")
        assertTrue(app.sample!!.calls.contains("link.remove"))
        gone("书房的 Mac")
        compose.onNodeWithText("配对…").assertExists()
    }

    @Test
    @Config(instrumentedPackages = ["own.8"])
    fun theHomePageTellsWhoLooksAndClosesIt() {
        launch("access" to true)
        compose.onNodeWithContentDescription("1 条提醒").performClick()
        compose.waitForIdle()
        compose.onNodeWithText(dev.rivulet.app.logic.Format.keepParts("正在查看这台设备")).assertExists()
        compose.onNodeWithText(dev.rivulet.app.logic.Format.keepParts("书房的 Mac · Rivulet")).assertExists()
        click("不再允许")
        assertTrue(app.sample!!.calls.contains("link.disallow"))
    }

    /** Notices that came just now, one over the other, by a line each has. */
    private fun floats(): SemanticsNodeInteractionCollection {
        compose.waitUntil(5_000) { app.store.conclusions.isNotEmpty() }
        val one = app.store.conclusions.single().copy(sinceMs = System.currentTimeMillis())
        compose.runOnIdle { listOf("a" to "书房的 Mac", "b" to "机柜").forEach { (key, name) -> app.sample!!.raise(one.copy(key = key, args = one.args!! + ("name" to name))) } }
        val line = compose.onAllNodesWithText(dev.rivulet.app.logic.Format.keepParts("正在查看这台设备"))
        // The one behind shows no words.
        compose.waitUntil(5_000) { app.store.conclusions.size == 3 && line.fetchSemanticsNodes().size == 1 }
        return line
    }

    /** On every page the list begins below the bar, which stays as it was but for the way to put it
     * away, on nothing else's place. */
    private fun spreadsBelowTheBarOf(vararg extras: Pair<String, Any>) {
        launch("access" to true, *extras)
        val line = floats()
        val heading = hasAnyAncestor(SemanticsMatcher.keyIsDefined(SemanticsProperties.Heading)) and hasText("", substring = true)
        val bar = { compose.onAllNodes(heading).fetchSemanticsNodes().map { it.boundsInRoot } + compose.onAllNodes(hasClickAction()).fetchSemanticsNodes().map { it.boundsInRoot }.filter { it.bottom < 300 } }
        val cross = compose.onNodeWithContentDescription("收起提醒")
        cross.assertDoesNotExist()
        val before = bar()
        assertTrue(before.isNotEmpty())
        // More than one floats: they spread.
        line[0].performClick()
        compose.waitForIdle()
        val at = cross.fetchSemanticsNode().boundsInRoot
        assertTrue("$at $before", before.none { it.overlaps(at) })
        assertEquals(before, bar() - at)
        assertEquals(3, line.fetchSemanticsNodes().size)
        val below = line.fetchSemanticsNodes().minOf { it.boundsInRoot.top }
        assertTrue("$below $before", before.all { it.bottom <= below } && at.bottom <= below)
        cross.performClick()
        compose.waitForIdle()
        cross.assertDoesNotExist()
        assertEquals(0, line.fetchSemanticsNodes().size)
        assertEquals(before, bar())
    }

    @Test
    @Config(instrumentedPackages = ["own.9"])
    fun noticesSpreadBelowTheBarOfATab() = spreadsBelowTheBarOf("page" to "Nodes")

    @Test
    @Config(instrumentedPackages = ["own.10"])
    fun noticesSpreadBelowTheControlsOfATab() = spreadsBelowTheBarOf("page" to "Rules")

    @Test
    @Config(instrumentedPackages = ["own.11"])
    fun noticesSpreadBelowTheBarOfAScreen() = spreadsBelowTheBarOf(MainActivity.EXTRA_OPEN to "device:${SampleLinks.MAC}")

    /** Another screen has another bar: the list does not stay over it. */
    @Test
    @Config(instrumentedPackages = ["own.12"])
    fun noticesAreAwayOnceThePageChanges() {
        launch("page" to "Devices", "access" to true)
        click("书房的 Mac")
        val line = floats()
        line[0].performClick()
        compose.waitForIdle()
        compose.onNodeWithContentDescription("收起提醒").assertExists()
        compose.onNodeWithContentDescription("返回").performClick()
        compose.waitForIdle()
        gone("移除设备…")
        compose.onNodeWithContentDescription("收起提醒").assertDoesNotExist()
        assertEquals(0, line.fetchSemanticsNodes().size)
    }
}
