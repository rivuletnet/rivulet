package dev.rivulet.app

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Intent
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.hasAnyAncestor
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasScrollToNodeAction
import androidx.compose.ui.test.hasSetTextAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.hasTextExactly
import androidx.compose.ui.test.isDialog
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.onAllNodesWithContentDescription
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onFirst
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollToNode
import androidx.compose.ui.test.performSemanticsAction
import androidx.compose.ui.test.performTextReplacement
import androidx.lifecycle.Lifecycle
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import dev.rivulet.app.logic.Catalog
import dev.rivulet.app.logic.ConfigSummary
import dev.rivulet.app.logic.EndpointText
import dev.rivulet.control.Methods
import dev.rivulet.control.RivuletJson
import dev.rivulet.control.TailscaleState
import dev.rivulet.control.WritePatch
import dev.rivulet.control.array
import dev.rivulet.control.get
import dev.rivulet.control.string
import kotlinx.coroutines.runBlocking
import kotlinx.serialization.json.JsonNull
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config

/** A tailnet from being added out of curiosity to being got rid of, on the real activity. */
@RunWith(RobolectricTestRunner::class)
@Config(application = TestApplication::class, sdk = [36], qualifiers = "w360dp-h800dp-xxhdpi")
class TailscalePageTest {
    @get:Rule
    val compose = createEmptyComposeRule()

    private lateinit var scenario: ActivityScenario<MainActivity>
    private val app get() = ApplicationProvider.getApplicationContext<TestApplication>()

    private fun launch(vararg extras: Pair<String, Any>) {
        val intent = Intent(app, MainActivity::class.java).putExtra("onboarded", true).putExtra("start", true)
        extras.forEach { (k, v) -> if (v is Boolean) intent.putExtra(k, v) else intent.putExtra(k, v as String) }
        scenario = ActivityScenario.launch(intent)
        compose.waitForIdle()
    }

    @After
    fun close() {
        if (scenario.state != Lifecycle.State.DESTROYED) scenario.close()
    }

    private fun shows(text: String) = compose.waitUntil(5_000) { compose.onAllNodesWithText(text).fetchSemanticsNodes().isNotEmpty() }

    private fun gone(text: String) = compose.waitUntil(5_000) { compose.onAllNodesWithText(text).fetchSemanticsNodes().isEmpty() }

    /** Touched where the name is, not on the arrow at the end. */
    @Test
    fun itsNameOpensTheFacts() {
        launch("endpoint" to "ts")
        shows("phone")
        assertTrue(compose.onAllNodesWithText("主中继").fetchSemanticsNodes().isEmpty())
        compose.onNode(hasText("phone") and hasClickAction()).performClick()
        shows("主中继")
        compose.onNode(hasText("phone") and hasClickAction()).performClick()
        gone("主中继")
    }

    /** Its settings have the bar of every page that edits something: only once something is changed,
     * with a way back that says so, and leaving asks. */
    @Test
    fun itsSettingsAreGivenUpInWords() {
        launch("endpoint" to "ts")
        compose.waitUntil(5_000) { compose.onAllNodesWithContentDescription("设置").fetchSemanticsNodes().isNotEmpty() }
        compose.onNodeWithContentDescription("设置").performClick()
        shows("ts 设置")
        val name = hasSetTextAction() and hasText("设备名")
        val was = compose.onAllNodes(name).onFirst().fetchSemanticsNode().config[SemanticsProperties.EditableText].text
        gone("保存")
        compose.onAllNodes(name).onFirst().performTextReplacement("another")
        shows("保存")
        compose.onNodeWithText("不保存").performClick()
        shows("已还原")
        assertEquals(was, compose.onAllNodes(name).onFirst().fetchSemanticsNode().config[SemanticsProperties.EditableText].text)
        gone("已还原")
        compose.onAllNodes(name).onFirst().performTextReplacement("another")
        shows("保存")
        back()
        shows("继续编辑")
        assertFalse(app.sample!!.calls.contains("device.set"))
    }

    /** The operations of the last configuration change, as `remove ts-2`. */
    private fun written(): List<String> {
        val patch = RivuletJson.parseToJsonElement(app.sample!!.sent.last { it.first == "config.write" }.second)["patch"]
        return (patch.array ?: RivuletJson.parseToJsonElement(patch.string!!).array!!).map { "${it["op"].string} ${it["name"].string ?: it["value"]["name"].string}" }
    }

    @Test
    fun whatIsNoLongerWantedGoesFromTheReminder() {
        launch("endpoints" to "broken")
        compose.waitUntil(5_000) { app.store.status.isOpen && app.store.summary.components.isNotEmpty() }
        app.sample!!.raise(conclusion("tailscale_needs_login", "endpoint", "ts", mapOf("endpoint" to "ts"), buttons = listOf("login"), since = System.currentTimeMillis()))
        shows("不要了")
        compose.onNodeWithText("不要了").performClick()
        shows("删除 Tailscale「ts」？")
        assertFalse(app.sample!!.calls.contains("config.write"))
        compose.onNode(hasText("删除") and hasAnyAncestor(isDialog())).performClick()
        compose.waitUntil(5_000) { app.store.summary.components.none { it.name == "ts" } }
        assertEquals(listOf("remove ts"), written())
    }

    private fun tap(text: String) {
        val it = hasText(text) and hasClickAction()
        compose.waitUntil(5_000) { compose.onAllNodes(it).fetchSemanticsNodes().isNotEmpty() }
        compose.onAllNodes(it).onFirst().performSemanticsAction(SemanticsActions.OnClick)
        compose.waitForIdle()
    }

    private fun back() {
        scenario.onActivity { it.onBackPressedDispatcher.onBackPressed() }
        compose.waitForIdle()
    }

    private val about = "把你的设备连成一个私人网络，在外面也能访问。各设备登录同一个 Tailscale 账号"

    /** From 更多 to the page that says what Tailscale is. */
    private fun openSetup() {
        tap("更多")
        compose.onNode(hasScrollToNodeAction()).performScrollToNode(hasText("添加 Tailscale 或 WireGuard"))
        tap("添加 Tailscale 或 WireGuard")
        // In the menu, not the row of the one there is.
        compose.onNode(hasTextExactly("Tailscale") and hasClickAction()).performSemanticsAction(SemanticsActions.OnClick)
        shows(about)
    }

    private val added: Boolean get() = app.store.summary.components.any { it.name == "ts-2" }

    private fun login(): String? {
        tap("登录")
        compose.waitUntil(5_000) { added && app.store.tailscale.any { it.name == "ts-2" && it.loginUrl != null } }
        compose.waitForIdle()
        return shadowOf(app).nextStartedActivity?.dataString
    }

    /** Several of a kind are told apart by their names, each read as one row. */
    @Test
    fun moreListsEachEndpointByItsKind() {
        launch()
        openSetup()
        login()
        loggedIn()
        shows("ts-2")
        back()
        for ((kind, name) in listOf("Tailscale" to "ts", "Tailscale" to "ts-2", "WireGuard" to "wg")) {
            val row = compose.onNode(hasText(kind) and hasText(name) and hasClickAction())
            val said = row.fetchSemanticsNode().config[SemanticsProperties.Text].map { it.text }
            assertEquals(listOf(kind, name), said.take(2))
            assertEquals("and how it is", 3, said.size)
        }
        assertNull(EndpointText.name(ConfigSummary.Component("tailscale", "tailscale", Catalog.Kind.Endpoint, JsonNull)))
    }

    /** In a followed configuration the page of the other device's says whose it is, not of what was added here. */
    @Test
    fun itsPageSaysWhoseItIs() {
        launch("follow" to "current", "endpoint" to "ts")
        shows("跟随 · 书房的 Mac")
        scenario.close()
        launch("follow" to "current", "endpoint" to "wg")
        shows("运行中")
        gone("跟随 · 书房的 Mac")
    }

    @Test
    fun lookingAtTailscaleAddsNothing() {
        launch()
        openSetup()
        back()
        gone(about)
        assertFalse(app.sample!!.calls.contains("config.write"))
    }

    /** The browser over the app, and the activity made anew, are not turning back. */
    @Test
    fun turningBackBeforeTheLoginLeavesNothing() {
        launch()
        openSetup()
        assertEquals("https://login.tailscale.com/a/1a2b3c4d", login())
        assertEquals(listOf("upsert ts-2"), written())
        scenario.moveToState(Lifecycle.State.CREATED)
        scenario.moveToState(Lifecycle.State.RESUMED)
        scenario.recreate()
        shows(about)
        assertTrue(added)
        back()
        compose.waitUntil(5_000) { !added }
        assertEquals(listOf("remove ts-2"), written())
        gone(about)
        assertEquals("", app.settings.tailscalePending)
        assertTrue("asked nothing", compose.onAllNodes(isDialog()).fetchSemanticsNodes().isEmpty())
    }

    private fun loggedIn() = scenario.onActivity { app.store.putTailscale(app.store.tailscale.single { it.name == "ts-2" }.copy(state = TailscaleState.Running, loginUrl = null)) }

    @Test
    fun theLoginLeadsToItsPage() {
        launch()
        openSetup()
        login()
        loggedIn()
        gone(about)
        shows("ts-2")
        assertEquals("", app.settings.tailscalePending)
        back()
        compose.waitForIdle()
        assertTrue(added)
        assertEquals(listOf("upsert ts-2"), written())
    }

    /** Closed from the recent apps in the middle of it, and opened again. */
    @Test
    fun whatAClosedAppLeftWithoutALoginGoes() {
        launch()
        openSetup()
        login()
        scenario.close()
        assertTrue(added)
        assertEquals("ts-2", app.settings.tailscalePending)
        launch()
        compose.waitUntil(5_000) { !added }
        assertEquals(listOf("remove ts-2"), written())
    }

    /** The app opened again hears the states before it has the configuration, which says whether
     * the endpoint is still there. */
    @Test
    fun whatAClosedAppLeftWaitsForTheConfiguration() {
        val sample = app.sample!!
        sample.links.answer("config.write", RivuletJson.encodeToString(WritePatch.serializer(), WritePatch(actor = "test", patch = ADDED)))
        val view = runBlocking { app.store.configView() }
        sample.respond("config.get", "not read yet")
        app.settings.tailscalePending = "ts-2"
        launch()
        compose.waitUntil(5_000) { app.store.tailscale.any { it.name == "ts-2" && it.state == TailscaleState.NeedsLogin } }
        compose.waitForIdle()
        assertNull(app.store.configPath)
        assertEquals("ts-2", app.settings.tailscalePending)
        sample.respond("config.get", view)
        runBlocking { app.store.loadConfig() }
        compose.waitUntil(5_000) { app.settings.tailscalePending.isEmpty() }
        assertFalse(added)
        assertEquals(listOf("remove ts-2"), written())
    }

    /** Taken out some other way while the app was closed: one of that name the user writes later is
     * not what was left. */
    @Test
    fun oneOfTheSameNameWrittenLaterStays() {
        app.settings.tailscalePending = "ts-2"
        launch()
        compose.waitUntil(5_000) { app.store.configPath != null && app.store.tailscale.isNotEmpty() }
        compose.waitForIdle()
        runBlocking {
            app.sample!!.call(Methods.configWrite, WritePatch(actor = "test", patch = ADDED))
            app.store.loadConfig()
            app.store.loadTailscale()
        }
        compose.waitUntil(5_000) { added && app.store.tailscale.any { it.name == "ts-2" && it.state == TailscaleState.NeedsLogin } }
        // Long enough to be taken out, were it to be.
        repeat(5) { compose.waitForIdle(); Thread.sleep(50) }
        assertEquals(listOf("upsert ts-2"), written())
        assertTrue(added)
        assertEquals("", app.settings.tailscalePending)
    }

    /** Logged in while the app was closed. */
    @Test
    fun whatALoginCompletedMeanwhileStays() {
        app.settings.tailscalePending = "ts"
        launch()
        compose.waitUntil(5_000) { app.settings.tailscalePending.isEmpty() }
        assertFalse(app.sample!!.calls.contains("config.write"))
    }

    /** Added and left without a login is not something set up. */
    @Test
    fun theGuideTicksItOnceLoggedIn() {
        launch("onboarded" to false, "start" to false, "empty" to true)
        app.getSystemService(ClipboardManager::class.java).setPrimaryClip(ClipData.newPlainText("", "https://sub.example.com/clash"))
        for (button in listOf("粘贴", "启动")) {
            val it = hasText(button) and hasClickAction()
            compose.waitUntil(5_000) { compose.onAllNodes(it).fetchSemanticsNodes().isNotEmpty() }
            compose.onNode(it).performClick()
        }
        shows("已连接")
        val row = hasText("Tailscale") and hasClickAction()
        fun ticked() = compose.onAllNodes(row and hasContentDescription("已完成")).fetchSemanticsNodes().isNotEmpty()
        compose.waitUntil(5_000) { app.store.tailscale.isNotEmpty() }
        scenario.onActivity { app.store.putTailscale(app.store.tailscale.single().copy(state = TailscaleState.NeedsLogin)) }
        compose.waitForIdle()
        assertTrue("never logged in to", compose.onAllNodes(row and hasText("需要登录")).fetchSemanticsNodes().isEmpty())
        assertFalse(ticked())
        scenario.onActivity { app.store.putTailscale(app.store.tailscale.single().copy(loginLapsed = true)) }
        compose.waitUntil(5_000) { compose.onAllNodes(row and hasText("需要登录")).fetchSemanticsNodes().isNotEmpty() }
        assertFalse(ticked())
        scenario.onActivity { app.store.putTailscale(app.store.tailscale.single().copy(state = TailscaleState.Running)) }
        gone("需要登录")
        assertTrue(ticked())
    }

    private companion object {
        const val ADDED = """[{"op":"upsert","section":"endpoints","name":"ts-2","value":{"name":"ts-2","type":"tailscale"}}]"""
    }
}
