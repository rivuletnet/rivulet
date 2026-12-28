package dev.rivulet.app

import android.content.Intent
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasScrollToNodeAction
import androidx.compose.ui.test.hasSetTextAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.onAllNodesWithContentDescription
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onFirst
import androidx.compose.ui.test.onLast
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollToNode
import androidx.compose.ui.test.performSemanticsAction
import androidx.compose.ui.test.performTextReplacement
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.ViewModelProvider
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import dev.rivulet.app.logic.Notices
import dev.rivulet.app.ui.PageModels
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** What is being edited is not lost to a tap beside it: it waits on its own tab of the page, and
 * whatever would take the page away asks first. On the real activity. */
@RunWith(RobolectricTestRunner::class)
@Config(application = TestApplication::class, sdk = [36], qualifiers = "w411dp-h891dp-xxhdpi")
class DraftsTest {
    @get:Rule
    val compose = createEmptyComposeRule()

    private lateinit var scenario: ActivityScenario<MainActivity>
    private val app get() = ApplicationProvider.getApplicationContext<TestApplication>()

    private fun launch(vararg extras: Pair<String, String>) {
        val intent = Intent(app, MainActivity::class.java).putExtra("onboarded", true).putExtra("start", true)
        extras.forEach { (k, v) -> intent.putExtra(k, v) }
        scenario = ActivityScenario.launch(intent)
        compose.waitForIdle()
    }

    @After
    fun close() {
        if (scenario.state != Lifecycle.State.DESTROYED) scenario.close()
    }

    private fun shows(text: String) = compose.waitUntil(5_000) { compose.onAllNodesWithText(text).fetchSemanticsNodes().isNotEmpty() }

    private fun gone(text: String) = compose.waitUntil(5_000) { compose.onAllNodesWithText(text).fetchSemanticsNodes().isEmpty() }

    private fun tap(text: String) {
        val it = hasText(text) and hasClickAction()
        compose.waitUntil(5_000) { compose.onAllNodes(it).fetchSemanticsNodes().isNotEmpty() }
        compose.onAllNodes(it).onFirst().performSemanticsAction(SemanticsActions.OnClick)
        compose.waitForIdle()
    }

    private fun tab(title: String) {
        // Under the page, whose own may have the same title.
        compose.onAllNodes(hasText(title) and SemanticsMatcher.expectValue(SemanticsProperties.Role, Role.Tab)).onLast().performClick()
        compose.waitForIdle()
    }

    private fun back() {
        scenario.onActivity { it.onBackPressedDispatcher.onBackPressed() }
        compose.waitForIdle()
    }

    private fun models(): PageModels {
        lateinit var models: PageModels
        scenario.onActivity { models = ViewModelProvider(it)[PageModels::class.java] }
        return models
    }

    private fun type(was: String, now: String) {
        compose.onNode(hasSetTextAction() and hasText(was)).performTextReplacement(now)
        compose.waitForIdle()
    }

    private fun field(text: String) = compose.onNode(hasSetTextAction() and hasText(text)).assertExists()

    /** Another tab, the page's own and a notification each ask, and going on with the edit keeps it. */
    private fun asks(own: String, kept: () -> Unit) {
        for (way in listOf({ tab("首页") }, { tab(own) }, { scenario.onActivity { app.opening = Notices.Target.Config } }, ::back)) {
            way()
            shows("放弃修改？")
            tap("继续编辑")
            gone("放弃修改？")
            kept()
        }
    }

    private fun settings() {
        launch("page" to "Nodes")
        shows("airport")
        compose.onNode(hasScrollToNodeAction()).performScrollToNode(hasText("airport"))
        tap("airport")
        tap("编辑订阅")
        shows("删除这个来源…")
    }

    @Test
    fun theSettingsOfASubscriptionWaitOnTheirTab() {
        settings()
        type("airport", "airport-2")
        shows("保存")
        for (other in listOf("节点", "清洗")) {
            tap(other)
            gone("保存")
            tap("设置")
            field("airport-2")
            shows("保存")
        }
        // Each tab gives up its own.
        tap("清洗")
        tap("添加步骤")
        // In the menu, over the steps there are.
        compose.onAllNodes(hasText("去重") and hasClickAction()).onLast().performSemanticsAction(SemanticsActions.OnClick)
        shows("保存")
        compose.onNodeWithText("不保存").performClick()
        gone("保存")
        tap("设置")
        field("airport-2")
        asks("节点") { field("airport-2") }
        // Asked from the nodes too, where nothing of it is to be seen.
        tap("节点")
        back()
        shows("放弃修改？")
        tap("放弃")
        gone("清洗")
        assertFalse(models().pages(null).sources.edited)
        assertFalse(app.sample!!.calls.contains("config.write"))
    }

    /** Given up for another tab, the page is gone from its own. */
    @Test
    fun whatIsGivenUpForAnotherTabIsGone() {
        settings()
        type("airport", "airport-2")
        tab("规则")
        shows("放弃修改？")
        tap("放弃")
        gone("清洗")
        assertFalse(models().pages(null).sources.edited)
        tab("节点")
        shows("编辑订阅")
        tap("编辑订阅")
        shows("删除这个来源…")
        field("airport")
        gone("保存")
    }

    @Test
    fun anEndpointIsNotLeftUnasked() {
        launch("endpoint" to "ts")
        compose.waitUntil(5_000) { compose.onAllNodesWithContentDescription("设置").fetchSemanticsNodes().isNotEmpty() }
        compose.onNodeWithContentDescription("设置").performClick()
        shows("ts 设置")
        compose.onAllNodes(hasSetTextAction() and hasText("设备名")).onFirst().performTextReplacement("another")
        shows("保存")
        asks("更多") {
            assertEquals("another", compose.onAllNodes(hasSetTextAction() and hasText("设备名")).onFirst().fetchSemanticsNode().config[SemanticsProperties.EditableText].text)
        }
    }

    @Test
    fun aNodeIsNotLeftUnasked() {
        launch("page" to "Nodes")
        shows("proxy")
        tap("proxy")
        compose.onNodeWithContentDescription("更多").performClick()
        tap("编辑组")
        shows("编辑选择组")
        tap("tokyo-naive")
        shows("保存")
        asks("节点") { shows("保存") }
    }

    @Test
    fun theTextIsNotLeftUnasked() {
        launch("page" to "Config")
        tap("日常")
        compose.waitUntil(5_000) { compose.onAllNodesWithContentDescription("更多").fetchSemanticsNodes().isNotEmpty() }
        compose.onNodeWithContentDescription("更多").performClick()
        tap("原文")
        val text = models().pages(null).text
        compose.waitUntil(5_000) { text.draft != null }
        val now = text.draft + "\n"
        scenario.onActivity { text.edit(now) }
        shows("保存")
        asks("更多") { assertEquals(now, text.draft) }
    }
}
