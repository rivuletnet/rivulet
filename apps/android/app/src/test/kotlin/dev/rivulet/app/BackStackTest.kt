package dev.rivulet.app

import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import android.view.View
import android.view.ViewGroup
import androidx.activity.BackEventCompat
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.SemanticsNodeInteraction
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.assert
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.getBoundsInRoot
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasScrollToNodeAction
import androidx.compose.ui.test.hasSetTextAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.isSelected
import androidx.compose.ui.test.longClick
import androidx.compose.ui.test.onAllNodesWithContentDescription
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.onLast
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performScrollToNode
import androidx.compose.ui.test.performSemanticsAction
import androidx.compose.ui.test.performTextReplacement
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.unit.dp
import androidx.core.view.children
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.ViewModelProvider
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import dev.rivulet.app.logic.InsightConnections
import dev.rivulet.app.logic.Phrase
import dev.rivulet.app.model.HomeModel
import dev.rivulet.app.model.InsightMode
import dev.rivulet.app.ui.CodeView
import dev.rivulet.app.ui.PageModels
import dev.rivulet.app.vpn.KernelRuntime
import dev.rivulet.control.ErrorCode
import dev.rivulet.control.Methods
import dev.rivulet.control.RpcException
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Rule
import dev.rivulet.app.model.AppPackages
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

/** The app with the sample kernel, for the tests that run the real activity. */
class TestApplication : RivuletApplication() {
    override fun systemLanguages() = listOf(java.util.Locale.SIMPLIFIED_CHINESE)
    override fun sampleMode() = true

    /** The system's installer. */
    class Installer : AppPackages {
        override var allowed = true
        val installed = mutableListOf<String>()
        var outcome: () -> Unit = {}
        var prompt: Intent? = null

        override suspend fun install(file: java.io.File, release: dev.rivulet.control.AppRelease, confirm: suspend (Intent) -> Unit) {
            installed += release.version
            outcome()
            prompt?.let { confirm(it) }
        }
    }

    override val packages = Installer()

    /** androidx keeps the first test's application for the view models of every later one. */
    override fun onCreate() {
        ViewModelProvider.AndroidViewModelFactory::class.java.getDeclaredField("_instance").apply { isAccessible = true }.set(null, null)
        if (Build.VERSION.SDK_INT < 33) {
            // AndroidX registers private receivers with the app's own signature permission.
            // Robolectric on Android 12 doesn't grant it at install time.
            val permission = "$packageName.DYNAMIC_RECEIVER_NOT_EXPORTED_PERMISSION"
            @Suppress("DEPRECATION")
            val requested = packageManager.getPackageInfo(packageName, PackageManager.GET_PERMISSIONS).requestedPermissions
            check(permission in requested.orEmpty()) { "Missing $permission in the merged manifest" }
            shadowOf(this).grantPermissions(permission)
        }
        super.onCreate()
    }
}

/**
 * Every way back, on the real activity: the system back (gesture or button, which also decides
 * whether the system plays the "back to home" animation), the arrow, tabs, editors with unsaved
 * changes, and screens recreated after a configuration change or with their state gone.
 */
@RunWith(RobolectricTestRunner::class)
@Config(application = TestApplication::class, sdk = [36], qualifiers = "w411dp-h891dp-xxhdpi")
class BackStackTest {
    @get:Rule
    val compose = createEmptyComposeRule()

    private lateinit var scenario: ActivityScenario<MainActivity>

    private val app get() = ApplicationProvider.getApplicationContext<TestApplication>()

    private fun launch() {
        val intent = Intent(app, MainActivity::class.java).putExtra("onboarded", true).putExtra("start", true)
        scenario = ActivityScenario.launch(intent)
        compose.waitForIdle()
    }

    @After
    fun close() {
        if (scenario.state != Lifecycle.State.DESTROYED) scenario.close()
    }

    /** The system back, as the gesture or the button sends it. */
    private fun back() {
        scenario.onActivity { it.onBackPressedDispatcher.onBackPressed() }
        compose.waitForIdle()
    }

    /** Whether the app takes the next back itself. When it does not, the system plays the "back
     * to home" animation (the page shrinking away) and leaves the app. */
    private fun appHandlesBack(): Boolean {
        var handled = false
        scenario.onActivity { handled = it.onBackPressedDispatcher.hasEnabledCallbacks() }
        return handled
    }

    private fun tab(title: String) =
        compose.onNode(hasText(title) and SemanticsMatcher.expectValue(SemanticsProperties.Role, Role.Tab)).performClick().also { compose.waitForIdle() }

    /** Clicks through the semantics: an item scrolled into view may sit under the bottom bar,
     * where a touch would land on a tab. */
    private fun SemanticsNodeInteraction.tap() {
        performSemanticsAction(SemanticsActions.OnClick)
        compose.waitForIdle()
    }

    /** The page's scrolling list. */
    private fun list() = compose.onNode(hasScrollToNodeAction())

    /** Opens every node's tiles from the nodes list. */
    private fun allNodes() {
        list().performScrollToNode(hasText("全部节点"))
        compose.onNodeWithText("全部节点").tap()
        compose.waitForIdle()
    }

    /** One that the group in use does not have: a tap shows its menu. */
    private fun editOfficeNode() {
        list().performScrollToNode(hasText("office-http"))
        compose.onNodeWithText("office-http").tap()
        compose.onNodeWithText("编辑").tap()
    }

    /** The button that starts or stops the kernel is only there. */
    private fun assertOnHome() = compose.onNode(hasText("启动") or hasText("停止")).assertExists()

    private fun assertOnMore() = compose.onNode(hasText("更多") and SemanticsMatcher.keyNotDefined(SemanticsProperties.Role)).assertExists()

    /** On the nodes page, wherever its list is scrolled: its title. */
    private fun assertOnNodes() = compose.onNode(hasText("节点") and SemanticsMatcher.keyNotDefined(SemanticsProperties.Role)).assertExists()

    /** Opens a page listed in "更多". */
    private fun openFromMore(title: String) {
        tab("更多")
        compose.onNodeWithText(title).tap()
    }

    @Test
    fun homeActiveCountDropsWhatTheListWasNarrowedTo() {
        launch()
        tab("洞察")
        scenario.onActivity {
            val links = ViewModelProvider(it)[PageModels::class.java].insight.links
            links.status = InsightConnections.Show.Failed
            links.search = "ads"
        }
        compose.waitForIdle()
        tab("首页")
        list().performScrollToNode(hasText("活动连接"))
        compose.onNodeWithText("31").assertExists()
        compose.onNodeWithText("活动连接").tap()
        scenario.onActivity {
            val models = ViewModelProvider(it)[PageModels::class.java]
            assertEquals(InsightMode.Links, models.insight.mode)
            assertEquals(InsightConnections.Show.Active, models.insight.links.status)
            assertEquals("", models.insight.links.search)
            assertTrue("home counts every network", models.insight.everywhere)
        }
    }

    /** Each heading of the home page opens what it names: the network its own details, the sites the
     * list of them; and the way back is home. */
    @Test
    fun homeOpensTheNetworkAndTheSitesThemselves() {
        launch()
        list().performScrollToNode(hasText("常用服务"))
        compose.onNodeWithText("常用服务").tap()
        compose.onNodeWithText("流量最多的网站").assertExists()
        scenario.onActivity {
            val models = ViewModelProvider(it)[PageModels::class.java]
            assertEquals("those on the network in use", models.insight.store.info?.network?.id, models.insight.discovery.network)
        }
        back()
        assertOnHome()
        list().performScrollToNode(hasText("家里"))
        compose.onNodeWithText("家里").tap()
        compose.onNodeWithText("当前网络").assertExists()
        compose.onNodeWithText("home-5g").assertExists()
        compose.onNodeWithText("直连记录").assertExists()
        compose.onNodeWithText("在洞察中查看").tap()
        compose.onNodeWithText("当前网络").assertDoesNotExist()
        scenario.onActivity { assertEquals(InsightMode.Discoveries, ViewModelProvider(it)[PageModels::class.java].insight.mode) }
    }

    @Test
    fun tabsGoBackToHomeThenLeave() {
        launch()
        assertOnHome()
        assertFalse("home leaves the app", appHandlesBack())
        tab("节点")
        tab("规则")
        assertTrue("a tab other than home goes back in the app", appHandlesBack())
        back()
        assertOnHome()
        // The next back is the system's: on Android 12 and later it moves the app to the back.
        assertFalse(appHandlesBack())
    }

    @Test
    fun subPagesAreInAppBackSteps() {
        launch()
        openFromMore("设置")
        compose.onNodeWithText("开机时启动", substring = true).assertExists()
        assertTrue("settings goes back in the app", appHandlesBack())
        back()
        assertOnMore()
        back()
        assertOnHome()
    }

    @Test
    fun predictiveBackSlidesThePageAway() {
        launch()
        openFromMore("设置")
        val title = compose.onNodeWithText("开机时启动", substring = true)
        val before = title.getBoundsInRoot()
        // Halfway through a back gesture from the left edge, the page has moved right at its
        // full size (Navigation's default shrank it toward the middle, like leaving the app).
        scenario.onActivity {
            it.onBackPressedDispatcher.dispatchOnBackStarted(BackEventCompat(0f, 1200f, 0f, BackEventCompat.EDGE_LEFT))
            it.onBackPressedDispatcher.dispatchOnBackProgressed(BackEventCompat(600f, 1200f, 0.5f, BackEventCompat.EDGE_LEFT))
        }
        compose.waitForIdle()
        val during = title.getBoundsInRoot()
        assertTrue("moved right: $before -> $during", during.left > before.left + 50.dp)
        assertEquals((before.right - before.left).value, (during.right - during.left).value, 0.5f)
        // Let go: back on the list it was opened from.
        scenario.onActivity { it.onBackPressedDispatcher.onBackPressed() }
        compose.waitForIdle()
        assertOnMore()
    }

    @Test
    fun doubleTapsOpenAndLeaveOnce() {
        launch()
        // Two quick taps: the second lands while the screen is still on the way out (the clock is
        // held, so the transition does not finish in between). Settings opens once.
        tab("更多")
        compose.mainClock.autoAdvance = false
        val settings = compose.onNodeWithText("设置")
        settings.performClick()
        compose.mainClock.advanceTimeByFrame()
        settings.performClick()
        compose.mainClock.autoAdvance = true
        compose.waitForIdle()
        back()
        assertOnMore()
        // Two quick taps on the arrow leave settings once, not the page under it too.
        compose.onNodeWithText("设置").performClick()
        compose.waitForIdle()
        compose.mainClock.autoAdvance = false
        val arrow = compose.onNodeWithContentDescription("返回")
        arrow.performClick()
        compose.mainClock.advanceTimeByFrame()
        arrow.performClick()
        compose.mainClock.autoAdvance = true
        compose.waitForIdle()
        assertOnMore()
        back()
        assertOnHome()
        assertFalse(appHandlesBack())
        // Still a page to show: an empty back stack would leave a blank screen.
        var current: String? = null
        scenario.onActivity { current = it.title?.toString() }
        assertTrue(current != null)
    }

    @Test
    fun editorAsksBeforeDroppingChanges() {
        launch()
        tab("节点")
        allNodes()
        editOfficeNode()
        // The name is shown until it is tapped.
        compose.onNodeWithText("office-http").performClick()
        compose.waitForIdle()
        compose.onNode(hasSetTextAction() and hasText("office-http")).performTextReplacement("office-http-2")
        compose.waitForIdle()
        back()
        compose.onNodeWithText("放弃修改？").assertExists()
        compose.onNodeWithText("继续编辑").performClick()
        compose.waitForIdle()
        compose.onNode(hasSetTextAction() and hasText("office-http-2")).assertExists()
        compose.onNodeWithContentDescription("返回").performClick()
        compose.waitForIdle()
        compose.onNodeWithText("放弃").performClick()
        compose.waitForIdle()
        compose.onNodeWithText("搜索节点").assertExists()
        // Unchanged, it leaves without asking.
        editOfficeNode()
        back()
        compose.onNodeWithText("搜索节点").assertExists()
    }

    @Test
    fun detailSurvivesRecreation() {
        launch()
        openFromMore("ts")
        list().performScrollToNode(hasText("ipad"))
        compose.onNodeWithText("ipad").tap()
        compose.waitForIdle()
        // The device's Tailscale version, on its details only.
        compose.onNodeWithText("1.78.2").assertExists()
        // A configuration change (rotation, dark mode, a small window) recreates the activity;
        // the route names the device, so it comes back.
        scenario.recreate()
        compose.waitForIdle()
        compose.onNodeWithText("1.78.2").assertExists()
        assertTrue(appHandlesBack())
        back()
        compose.onNodeWithText("名字、地址、标签").assertExists()
    }

    /** Halfway through a back gesture from the left edge, the screen with the arrow has moved
     * right at its full size; letting go goes back. */
    private fun assertGestureSlidesAway() {
        val arrow = compose.onNodeWithContentDescription("返回")
        val before = arrow.getBoundsInRoot()
        scenario.onActivity {
            it.onBackPressedDispatcher.dispatchOnBackStarted(BackEventCompat(0f, 1200f, 0f, BackEventCompat.EDGE_LEFT))
            it.onBackPressedDispatcher.dispatchOnBackProgressed(BackEventCompat(600f, 1200f, 0.5f, BackEventCompat.EDGE_LEFT))
        }
        compose.waitForIdle()
        val during = arrow.getBoundsInRoot()
        assertTrue("moved right: $before -> $during", during.left > before.left + 50.dp)
        assertEquals((before.right - before.left).value, (during.right - during.left).value, 0.5f)
        scenario.onActivity { it.onBackPressedDispatcher.onBackPressed() }
        compose.waitForIdle()
    }

    /** Clicks [node] and, a few frames into the transition, returns how far [watch] is from where
     * it ends up: a fade leaves it in place, a slide brings it in from the side. */
    private fun offsetDuringTransition(watch: () -> SemanticsNodeInteraction, click: () -> Unit): Float {
        compose.mainClock.autoAdvance = false
        click()
        compose.mainClock.advanceTimeBy(80)
        val during = watch().getBoundsInRoot().left
        compose.mainClock.autoAdvance = true
        compose.waitForIdle()
        return (during - watch().getBoundsInRoot().left).value
    }

    @Test
    fun everyPageOfMoreGoesBackToIt() {
        launch()
        for (title in listOf("配置", "ts", "wg", "诊断", "日志", "设置")) {
            openFromMore(title)
            assertTrue("$title goes back in the app", appHandlesBack())
            assertGestureSlidesAway()
            assertOnMore()
            openFromMore(title)
            back()
            assertOnMore()
        }
        back()
        assertOnHome()
        assertFalse(appHandlesBack())
    }

    /** The button on the page adds a subscription as well; and what a node leaves unchecked is said
     * whole on its tile. */
    @Test
    fun aSubscriptionIsAddedFromTheNodesPageAndATileSaysWhatItSkips() {
        launch()
        tab("节点")
        compose.onNodeWithContentDescription("添加").tap()
        compose.onAllNodesWithText("添加订阅").onLast().performScrollTo().tap()
        compose.onNodeWithText("把节点加进「日常」").assertExists()
        // It is a page over this one, with a back of its own.
        scenario.onActivity { app.closeImport() }
        compose.waitForIdle()
        allNodes()
        list().performScrollToNode(hasText("跳过证书校验"))
        compose.onNode(hasText("跳过证书校验")).assertIsDisplayed()
    }

    @Test
    fun configurationCountsOpenTheRequestedDetailAndReturnToConfiguration() {
        launch()
        openFromMore("配置")
        compose.onNodeWithText("日常").tap()
        compose.onNode(hasText("节点") and SemanticsMatcher.keyNotDefined(SemanticsProperties.Role)).performClick()
        compose.onNodeWithText("全部节点").assertIsDisplayed()
        back()
        compose.onNode(hasText("规则集") and SemanticsMatcher.keyNotDefined(SemanticsProperties.Role)).performClick()
        compose.onNode(hasText("规则集\u00a0", substring = true) and SemanticsMatcher.expectValue(SemanticsProperties.Role, Role.Tab)).assertIsSelected()
        back()
        compose.onNodeWithText("节点来源").assertIsDisplayed()
        back()
        compose.onNodeWithText("机场A").assertIsDisplayed()
        back()
        assertOnMore()
    }

    /** With the largest text the buttons go under what is left of a source, which stays whole. */
    @Test
    @Config(fontScale = 2f)
    @GraphicsMode(GraphicsMode.Mode.NATIVE)
    fun aSourcesFiguresKeepTheirPlace() {
        launch()
        tab("节点")
        list().performScrollToNode(hasText("airport"))
        compose.onNodeWithText("airport").tap()
        val left = compose.onNode(hasText("到期", substring = true), useUnmergedTree = true).fetchSemanticsNode().boundsInRoot
        val edit = compose.onNodeWithText("编辑订阅", useUnmergedTree = true).fetchSemanticsNode().boundsInRoot
        assertTrue("$left $edit", edit.top >= left.bottom)
    }

    @Test
    fun aSourceGoesBackToNodesAndAsksBeforeDroppingItsSettings() {
        launch()
        tab("节点")
        list().performScrollToNode(hasText("订阅来源"))
        compose.onNodeWithText("airport").tap()
        assertTrue(appHandlesBack())
        assertGestureSlidesAway()
        assertOnNodes()

        // A source's settings open from its row's menu.
        list().performScrollToNode(hasText("订阅来源"))
        compose.onNodeWithText("airport").performTouchInput { longClick() }
        compose.waitForIdle()
        compose.onNodeWithText("编辑订阅…").performClick()
        compose.waitForIdle()
        compose.onNode(hasSetTextAction() and hasText("airport")).performTextReplacement("airport-2")
        compose.waitForIdle()
        back()
        compose.onNodeWithText("放弃修改？").assertExists()
        compose.onNodeWithText("继续编辑").performClick()
        compose.waitForIdle()
        compose.onNodeWithContentDescription("返回").performClick()
        compose.waitForIdle()
        compose.onNodeWithText("放弃").performClick()
        compose.waitForIdle()
        assertOnNodes()

        // Deleting it asks from there too.
        list().performScrollToNode(hasText("订阅来源"))
        compose.onNodeWithText("airport").performTouchInput { longClick() }
        compose.waitForIdle()
        compose.onNodeWithText("删除这个来源…").performClick()
        compose.waitForIdle()
        compose.onNodeWithText("删除来源「airport」？").assertExists()
        compose.onNodeWithText("取消").performClick()
        compose.waitForIdle()

        // With its state gone after the process ended, the source screen goes back to the list.
        list().performScrollToNode(hasText("订阅来源"))
        compose.onNodeWithText("airport").performTouchInput { longClick() }
        compose.waitForIdle()
        compose.onNodeWithText("编辑订阅…").performClick()
        compose.waitForIdle()
        scenario.onActivity { ViewModelProvider(it)[PageModels::class.java].sources.source = null }
        scenario.recreate()
        compose.waitForIdle()
        assertOnNodes()
    }

    @Test
    fun nodesAreAddedOnTheImportPageToTheConfigurationInUse() {
        launch()
        tab("节点")
        compose.onNodeWithContentDescription("添加订阅").performClick()
        compose.onNodeWithText("把节点加进「日常」").assertExists()
        // Following another device makes a configuration.
        compose.onNodeWithText("选择文件").assertExists()
        compose.onNodeWithText(Phrase.message("guide_follow")).assertDoesNotExist()
        compose.onNode(hasSetTextAction()).performTextReplacement("https://sub.example.net/x")
        compose.waitUntil(5_000) { compose.onAllNodesWithText("添加节点").fetchSemanticsNodes().isNotEmpty() }
        compose.onNodeWithText("添加节点").performClick()
        compose.waitUntil(5_000) { compose.onAllNodesWithText("个节点加进「日常」", substring = true).fetchSemanticsNodes().isNotEmpty() }
        assertNull(app.importing)
        assertOnNodes()
    }

    @Test
    fun theBarStaysUnderScreensAndItsTabGoesBackToThePage() {
        launch()
        tab("节点")
        allNodes()
        // A screen opened from the nodes page keeps the bar, the nodes tab marked.
        compose.onNode(hasText("节点") and SemanticsMatcher.expectValue(SemanticsProperties.Role, Role.Tab)).assertIsSelected()
        // Tapping that tab again goes back to its page.
        tab("节点")
        assertOnNodes()
        assertTrue(appHandlesBack())
        // Another tab, then back to nodes: the page is still the one left.
        allNodes()
        tab("规则")
        tab("节点")
        compose.onNodeWithText("搜索节点").assertExists()
    }

    @Test
    fun eachNodeTestsOnItsOwn() {
        launch()
        tab("节点")
        allNodes()
        list().performScrollToNode(hasContentDescription("测速 hk-ss"))
        compose.onNodeWithContentDescription("测速 hk-ss").tap()
        compose.waitUntil(5_000) { app.sample!!.sent.any { it.first == Methods.outboundsTest.name } }
        val sent = app.sample!!.sent.last { it.first == Methods.outboundsTest.name }.second
        assertEquals("""{"outbounds":["hk-ss"]}""", sent)
    }

    /** As in the group most of the traffic goes through; what it cannot switch to has its menu. */
    @Test
    fun aTapAmongAllTheNodesSwitches() {
        launch()
        tab("节点")
        allNodes()
        compose.onNode(hasText("tokyo-naive") and hasClickAction()).assertIsSelected()
        list().performScrollToNode(hasText("hk-naive"))
        compose.onNode(hasText("hk-naive") and hasClickAction()).tap()
        compose.waitUntil(5_000) { app.store.selected("proxy") == "hk-naive" }
        compose.onNode(hasText("hk-naive") and hasClickAction()).assertIsSelected()
        compose.onNodeWithText("搜索节点").assertExists()
        list().performScrollToNode(hasText("hk-ss"))
        compose.onNode(hasText("hk-ss") and hasClickAction()).tap()
        compose.onNodeWithText("编辑").assertExists()
        assertEquals("hk-naive", app.store.selected("proxy"))
    }

    /** The import page opens over everything, outside the back stack. */
    @Test
    fun rotationKeepsWhatWasTypedIntoTheImportPage() {
        launch()
        app.openImport()
        compose.waitForIdle()
        compose.onNode(hasSetTextAction()).performTextReplacement("ss://a@x:1#HK")
        scenario.recreate()
        compose.waitForIdle()
        compose.onNode(hasSetTextAction() and hasText("ss://a@x:1#HK")).assertExists()
        app.closeImport()
        app.openImport()
        compose.waitForIdle()
        compose.onNode(hasSetTextAction() and hasText("ss://a@x:1#HK")).assertDoesNotExist()
        app.closeImport()
    }

    /** Stopped, the nodes and the rules are the file's, which the next start reads, and what is
     * opened from them is too; what only a kernel knows has the way to start it. */
    @Test
    fun theConfigurationShowsWithoutTheKernel() {
        launch()
        app.controller.stop()
        compose.waitUntil(5_000) { !app.store.status.isOpen }
        tab("节点")
        compose.waitUntil(5_000) { compose.onAllNodesWithText("全部节点").fetchSemanticsNodes().isNotEmpty() }
        compose.waitUntil(5_000) { compose.onAllNodes(hasText("proxy") and hasClickAction()).fetchSemanticsNodes().isNotEmpty() }
        compose.onNode(hasText("proxy") and hasClickAction()).tap()
        compose.waitUntil(5_000) { compose.onAllNodes(hasText("tokyo-naive", substring = true)).fetchSemanticsNodes().isNotEmpty() }
        compose.onNodeWithText("搜索节点").assertExists()
        tab("规则")
        compose.waitUntil(5_000) { compose.onAllNodes(hasText("默认")).fetchSemanticsNodes().isNotEmpty() }
        tab("洞察")
        compose.onNodeWithText("VPN 未连接").assertIsDisplayed()
        compose.onNodeWithText("启动").tap()
        compose.waitUntil(5_000) { app.store.status.isOpen }
        compose.waitUntil(5_000) { compose.onAllNodesWithText("VPN 未连接").fetchSemanticsNodes().isEmpty() }
    }

    /** A tap uses the node before the VPN is on as well, and the start goes by it; editing is in the menu. */
    @Test
    fun aNodeIsChosenWithoutTheKernel() {
        launch()
        app.controller.stop()
        compose.waitUntil(5_000) { !app.store.status.isOpen }
        fun node(name: String) = compose.onNode(hasText(name) and hasClickAction())
        fun chosen(): String? = app.sample!!.sent.lastOrNull { it.first == Methods.selectorSelect.name }?.second
        fun shown(name: String) = compose.waitUntil(5_000) { compose.onAllNodes(hasText(name) and isSelected()).fetchSemanticsNodes().isNotEmpty() }
        tab("节点")
        compose.waitUntil(5_000) { compose.onAllNodes(hasText("proxy") and hasClickAction()).fetchSemanticsNodes().isNotEmpty() }
        compose.onNode(hasText("proxy") and hasClickAction()).assert(hasText("tokyo-naive")).tap()
        shown("tokyo-naive")
        node("hk-naive").tap()
        shown("hk-naive")
        compose.waitUntil(5_000) { chosen()?.contains("hk-naive") == true }
        // Nothing is connected through the one before; what a long press offers beside it is editing.
        node("tokyo-naive").performTouchInput { longClick() }
        compose.onNodeWithText("编辑").assertExists()
        compose.onNodeWithText("切换并立即断开").assertDoesNotExist()
        compose.onNodeWithText("在「proxy」中切换到此节点").tap()
        shown("tokyo-naive")
        back()

        // Among all the nodes, for the group most goes by.
        allNodes()
        shown("tokyo-naive")
        list().performScrollToNode(hasText("hk-naive"))
        node("hk-naive").tap()
        shown("hk-naive")
        list().performScrollToNode(hasText("hk-ss"))
        node("hk-ss").tap()
        compose.onNodeWithText("编辑").assertExists()
        compose.onNodeWithText("拷贝名称").tap()
        back()

        // A group that picks its own says so.
        compose.onNode(hasText("auto") and hasClickAction()).tap()
        val sent = app.sample!!.sent.count { it.first == Methods.selectorSelect.name }
        list().performScrollToNode(hasText("hk-naive"))
        node("hk-naive").tap()
        compose.waitUntil(5_000) { compose.onAllNodesWithText(Phrase.message("group_picks_urltest", "group" to "auto")).fetchSemanticsNodes().isNotEmpty() }
        assertEquals(sent, app.sample!!.sent.count { it.first == Methods.selectorSelect.name })

        app.controller.start()
        compose.waitUntil(5_000) { app.store.selected("proxy") == "hk-naive" }
    }

    private fun code(): CodeView {
        fun find(v: View): CodeView? = v as? CodeView ?: (v as? ViewGroup)?.children?.firstNotNullOfOrNull(::find)
        var found: CodeView? = null
        scenario.onActivity { found = find(it.window.decorView) }
        return checkNotNull(found)
    }

    /** From what is wrong with it to its place in the text, and back to a configuration that works. */
    @Test
    fun aConfigurationThatCannotBeUsedIsPutRightInItsText() {
        launch()
        app.controller.stop()
        compose.waitUntil(5_000) { !app.store.status.isOpen }
        app.sample!!.spoil("日常", "{\n  // mine\n  \"final\": \"nowhere\"\n}\n", "nowhere")
        tab("节点")
        compose.waitUntil(5_000) { compose.onAllNodesWithText("这份配置用不了").fetchSemanticsNodes().isNotEmpty() }
        compose.onNodeWithText("全部节点").assertDoesNotExist()
        compose.onNodeWithText("打开配置").tap()
        compose.waitUntil(5_000) { compose.onAllNodesWithText("打开原文").fetchSemanticsNodes().isNotEmpty() }
        compose.onNodeWithText("第 3 行").assertExists()
        compose.onNodeWithText("打开原文").tap()
        compose.waitUntil(5_000) { compose.onAllNodesWithText("保存").fetchSemanticsNodes().isNotEmpty() }
        compose.onNodeWithText("保存").assertIsNotEnabled()
        val view = code()
        assertTrue("typing goes there", view.isFocused)
        assertTrue("${view.selectionStart}", view.text.toString().startsWith("nowhere", view.selectionStart))
        scenario.onActivity { view.setText(view.text.toString().replace("nowhere", "direct")) }
        compose.waitForIdle()
        // Leaving asks first.
        back()
        compose.onNodeWithText("继续编辑").tap()
        compose.waitUntil(5_000) { runCatching { compose.onNodeWithText("保存").assertIsEnabled() }.isSuccess }
        compose.onNodeWithText("保存").tap()
        compose.waitUntil(5_000) { compose.onAllNodesWithText("保存").fetchSemanticsNodes().isEmpty() }
        compose.waitUntil(5_000) { compose.onAllNodesWithText("打开原文").fetchSemanticsNodes().isEmpty() }
        tab("首页")
        tab("节点")
        compose.waitUntil(5_000) { compose.onAllNodesWithText("这份配置用不了").fetchSemanticsNodes().isEmpty() }
    }

    /** A file nothing can be read from is not shown as one without nodes. */
    @Test
    fun aConfigurationThatCannotBeReadLeadsToItsPage() {
        launch()
        app.controller.stop()
        compose.waitUntil(5_000) { !app.store.status.isOpen }
        app.sample!!.respond(Methods.configGet.name, "no configuration")
        tab("节点")
        compose.waitUntil(5_000) { compose.onAllNodesWithText("这份配置用不了").fetchSemanticsNodes().isNotEmpty() }
        compose.onNodeWithText("全部节点").assertDoesNotExist()
        compose.onNodeWithText("打开配置").tap()
        compose.waitUntil(5_000) { compose.onAllNodesWithText("重试").fetchSemanticsNodes().isNotEmpty() }
    }

    /** One button switches the VPN, in the same place and as large in every state; what starts is named
     * in the middle. */
    @Test
    fun theHomePagesSwitchStaysWhereItIs() {
        launch()
        val on = compose.onNodeWithText("停止").fetchSemanticsNode().boundsInRoot
        compose.onNodeWithText("停止").tap()
        compose.waitUntil(5_000) { !app.store.status.isOpen }
        compose.waitForIdle()
        compose.onNodeWithText("VPN 未连接").assertIsDisplayed()
        assertEquals(on, compose.onNodeWithText("启动").fetchSemanticsNode().boundsInRoot)
        compose.onNodeWithText("停止").assertDoesNotExist()
        await("启动配置")
        compose.onNodeWithText("启动配置").tap()
        compose.waitUntil(5_000) { compose.onAllNodesWithContentDescription("使用中").fetchSemanticsNodes().isNotEmpty() }
        back()
        assertOnHome()
        compose.onNodeWithText("启动").tap()
        compose.waitUntil(5_000) { app.store.status.isOpen }
        compose.waitUntil(5_000) { compose.onAllNodesWithText("VPN 未连接").fetchSemanticsNodes().isEmpty() }
        assertEquals(on, compose.onNodeWithText("停止").fetchSemanticsNode().boundsInRoot)
    }

    /** The page comes in when the app is opened and when the VPN has come up, and is there when it is
     * returned to. */
    @Test
    fun theHomePageComesInOnce() {
        launch()
        lateinit var home: HomeModel
        scenario.onActivity { home = ViewModelProvider(it)[PageModels::class.java].home }
        compose.waitUntil(5_000) { home.entered }
        tab("节点")
        assertOnNodes()
        tab("首页")
        assertTrue(home.entered)
        scenario.recreate()
        compose.waitForIdle()
        scenario.onActivity { assertSame(home, ViewModelProvider(it)[PageModels::class.java].home) }
        assertTrue(home.entered)
        compose.onNodeWithText("停止").tap()
        compose.waitUntil(5_000) { !app.store.status.isOpen }
        compose.waitForIdle()
        assertFalse(home.entered)
        compose.onNodeWithText("启动").tap()
        compose.waitUntil(5_000) { home.entered }
    }

    /** While nothing runs, another configuration than the one in use is read the same; one that cannot
     * be read says why and can be tried again. */
    @Test
    fun anotherConfigurationIsReadWithoutTheKernel() {
        launch()
        app.controller.stop()
        compose.waitUntil(5_000) { !app.store.status.isOpen }
        val sample = app.sample!!
        openFromMore("配置")
        await("测试")
        compose.onNodeWithText("测试").tap()
        // Where it comes from, what it holds, and its text.
        await("自定义 · 没在使用")
        await("节点")
        compose.onNodeWithContentDescription("更多").tap()
        compose.onNodeWithText("原文").tap()
        compose.waitUntil(5_000) { compose.onAllNodesWithContentDescription("拷贝").fetchSemanticsNodes().isNotEmpty() }
        back()
        back()
        sample.refuse(Methods.configGet.name, RpcException(ErrorCode.TIMEOUT, "cannot read it"))
        await("机场A")
        compose.onNodeWithText("机场A").tap()
        await("重试")
        compose.onNodeWithText("cannot read it", substring = true).assertIsDisplayed()
        sample.refuse(Methods.configGet.name, null)
        compose.onNodeWithText("重试").tap()
        await("节点")
    }

    private fun await(text: String) = compose.waitUntil(5_000) { compose.onAllNodesWithText(text).fetchSemanticsNodes().isNotEmpty() }
}
