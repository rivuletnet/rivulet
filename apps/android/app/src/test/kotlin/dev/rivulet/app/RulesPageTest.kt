package dev.rivulet.app

import android.content.Intent
import android.os.Looper
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.hasAnyDescendant
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasScrollToNodeAction
import androidx.compose.ui.test.hasSetTextAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.onAllNodesWithContentDescription
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onFirst
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performImeAction
import androidx.compose.ui.test.performScrollToNode
import androidx.compose.ui.test.performSemanticsAction
import androidx.compose.ui.test.performTextReplacement
import androidx.compose.ui.text.TextLayoutResult
import androidx.lifecycle.Lifecycle
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import dev.rivulet.app.sample.SampleKernel
import dev.rivulet.control.Empty
import dev.rivulet.control.HistoryChange
import dev.rivulet.control.HistoryKind
import dev.rivulet.control.HistoryRule
import dev.rivulet.control.HistorySource
import dev.rivulet.control.HistoryVerb
import dev.rivulet.control.Methods
import dev.rivulet.control.RivuletJson
import dev.rivulet.control.call
import dev.rivulet.control.get
import dev.rivulet.control.string
import kotlinx.coroutines.runBlocking
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

/** The rules and a rule's editor on the real activity. */
@RunWith(RobolectricTestRunner::class)
@Config(application = TestApplication::class, sdk = [36], qualifiers = "w360dp-h800dp-xxhdpi")
class RulesPageTest {
    @get:Rule
    val compose = createEmptyComposeRule()

    private val app get() = ApplicationProvider.getApplicationContext<TestApplication>()
    private lateinit var scenario: ActivityScenario<MainActivity>

    @Before
    fun open() {
        scenario = ActivityScenario.launch(Intent(app, MainActivity::class.java).putExtra("onboarded", true).putExtra("start", true).putExtra("page", "Rules"))
        shows("example sites")
    }

    @After
    fun close() {
        if (scenario.state != Lifecycle.State.DESTROYED) scenario.close()
    }

    private fun shows(text: String, substring: Boolean = false) = compose.waitUntil(5_000) { compose.onAllNodesWithText(text, substring).fetchSemanticsNodes().isNotEmpty() }

    /** The button adds what is shown, and stands over the list's rows nowhere. */
    @Test
    fun aRuleIsAddedFromTheBar() {
        val add = compose.onNodeWithContentDescription("添加规则").fetchSemanticsNode().boundsInRoot
        assertTrue(add.bottom <= compose.onNodeWithText("example sites").fetchSemanticsNode().boundsInRoot.top)
        compose.onNode(hasText("规则集", substring = true) and SemanticsMatcher.expectValue(SemanticsProperties.Role, Role.Tab)).performClick()
        compose.onNodeWithContentDescription("全部更新").assertExists()
        compose.onNodeWithContentDescription("添加规则集").performClick()
        shows("添加规则集")
    }

    private fun list() = compose.waitUntil(5_000) { compose.onAllNodesWithContentDescription("添加规则").fetchSemanticsNodes().isNotEmpty() }

    private fun gone(text: String) = compose.waitUntil(5_000) { compose.onAllNodesWithText(text).fetchSemanticsNodes().isEmpty() }

    private fun below(text: String) = compose.onNode(hasScrollToNodeAction()).performScrollToNode(hasText(text) or hasAnyDescendant(hasText(text)))

    private fun writes() = app.sample!!.calls.count { it == "config.write" }

    private fun open(rule: String) {
        compose.onNodeWithText(rule).performClick()
        shows("名称")
    }

    private fun name(text: String) = compose.onNode(hasSetTextAction() and hasContentDescription("名称")).performTextReplacement(text)

    @Test
    fun aRuleIsDeletedFromItsPage() {
        open("example sites")
        below("删除这条规则…")
        compose.onNodeWithText("删除这条规则…").performClick()
        compose.onNodeWithText("取消").performClick()
        assertEquals(0, writes())
        gone("取消")
        compose.onNodeWithText("删除这条规则…").performClick()
        compose.onNodeWithText("从配置文件删除").performClick()
        // Back in the list.
        list()
        val patch = RivuletJson.parseToJsonElement(app.sample!!.sent.last { it.first == "config.write" }.second)["patch"].string
        assertEquals("""[{"op":"remove_rule","rule":"example sites","section":"rules"}]""", patch)
    }

    private fun matched(rule: String, hits: Long) = app.sample!!.let { sample ->
        val now = runBlocking { sample.call(Methods.routeHits, Empty()) }
        sample.respond(Methods.routeHits.name, now.copy(rules = now.rules.map { if (it.name == rule) it.copy(hits = hits, lastHitMs = System.currentTimeMillis()) else it }))
    }

    /** Its page counts on as the list does, and is of now when the app is back. */
    @Test
    fun aRulesPageGoesOnCounting() {
        open("example sites")
        below("次数")
        shows("1,204")
        matched("example sites", 1_207)
        shows("1,207")
        scenario.moveToState(Lifecycle.State.CREATED)
        matched("example sites", 1_211)
        scenario.moveToState(Lifecycle.State.RESUMED)
        // At once: no more than a frame or two, not the next time it would have looked.
        compose.mainClock.autoAdvance = false
        repeat(20) { compose.mainClock.advanceTimeBy(16); shadowOf(Looper.getMainLooper()).idle() }
        compose.onNodeWithText("1,211").assertExists()
        compose.mainClock.autoAdvance = true
    }

    /** With the last of the user's own rules the configuration follows its provider again: said with
     * what was done, which leads to the version that did it. */
    @Test
    fun whatWasDoneLeadsToItsVersion() {
        val sample = app.sample!!
        open("example sites")
        below("删除这条规则…")
        compose.onNodeWithText("删除这条规则…").performClick()
        sample.respond(Methods.managedStatus.name, SampleKernel.managed(System.currentTimeMillis()))
        val versions = runBlocking { sample.call(Methods.configHistory) }
        val gone = HistoryChange(change = HistoryVerb.Removed, count = 1, kind = HistoryKind.Rule, names = listOf("example sites"), rules = listOf(HistoryRule(count = 1, field = "domain", name = "example sites", values = listOf("example.com"))))
        sample.respond(
            Methods.configHistory.name,
            versions + versions.last().copy(appliedAtMs = System.currentTimeMillis(), changes = versions.last().changes.copy(items = listOf(gone), routeRulesChanged = true), generation = 53, source = HistorySource.HandBack),
        )
        compose.onNodeWithText("从配置文件删除").performClick()
        shows("已删除 · 已改回跟随机场")
        compose.onNodeWithText("已删除 · 已改回跟随机场").performClick()
        shows("发起")
        compose.onAllNodesWithText("去掉 example sites 的规则").assertCountEquals(2)
        shows("版本记录")
    }

    /** `前面` is never broken apart nor cut off: the name has less room.
     * Only real letters are as wide as they are. */
    @Test
    @GraphicsMode(GraphicsMode.Mode.NATIVE)
    fun aPlaceIsSaidOnOneLine() {
        RuntimeEnvironment.setFontScale(1.4f)
        compose.waitForIdle()
        compose.onNodeWithContentDescription("添加规则").performClick()
        shows("位置")
        fun place() = hasText("前面", substring = true)
        fun oneLine() {
            for (node in compose.onAllNodes(place()).fetchSemanticsNodes()) {
                val laid = mutableListOf<TextLayoutResult>()
                node.config[SemanticsActions.GetTextLayoutResult].action!!(laid)
                assertEquals(1, laid.single().lineCount)
            }
        }
        compose.onNodeWithText("位置").performClick()
        compose.waitUntil(5_000) { compose.onAllNodes(place()).fetchSemanticsNodes().isNotEmpty() }
        oneLine()
        compose.onAllNodes(place()).onFirst().performClick()
        compose.waitUntil(5_000) { compose.onAllNodes(place()).fetchSemanticsNodes().size == 1 }
        oneLine()
    }

    /** Where a name goes that a rule wants the addresses of: said as far as it is known, and looked up
     * only when asked, by the button or the keyboard's own. */
    @Test
    fun aNameIsLookedUpOnlyWhenAsked() {
        val sample = app.sample!!
        fun reply(json: String) = sample.respond(Methods.routeExplain.name, RivuletJson.parseToJsonElement(json))
        val requested = """{"event":"requested","rule":0,"need":"resolve"}"""
        fun pending() = reply("""{"pending":"resolve","trace":{"events":[$requested],"decision":null}}""")
        fun resolved() = reply("""{"route":{"outbound":"hk-naive"},"trace":{"events":[$requested,{"event":"rule","rule":0,"result":"matched"}],"decision":{"rule":0}}}""")
        fun asked() = sample.sent.filter { it.first == Methods.routeExplain.name }.map { RivuletJson.parseToJsonElement(it.second)["resolve"].toString() == "true" }
        val field = hasSetTextAction()
        pending()
        compose.onNode(field).performTextReplacement("one.example.org")
        shows("待解析域名")
        assertEquals(listOf(false), asked())
        resolved()
        compose.onNodeWithText("解析").performClick()
        shows("hk-naive")
        gone("解析")
        assertEquals(listOf(false, true), asked())
        compose.onNodeWithText("判定过程").performClick()
        shows("命中")
        compose.onAllNodesWithText("待判断").assertCountEquals(0)
        compose.onNodeWithText("命中").assertExists()
        compose.onAllNodes(SemanticsMatcher.keyIsDefined(SemanticsActions.Dismiss)).onFirst().performSemanticsAction(SemanticsActions.Dismiss)
        gone("命中")
        // Another name is only asked about again.
        pending()
        compose.onNode(field).performTextReplacement("two.example.org")
        shows("待解析域名")
        assertEquals(listOf(false, true, false), asked())
        resolved()
        compose.onNode(field).performImeAction()
        shows("hk-naive")
        assertEquals(listOf(false, true, false, true), asked())
    }

    /** Nothing is said to have matched, and the last line of the list is not what the name takes. */
    @Test
    fun whatIsNotKnownYetIsNotTheDefault() {
        val sample = app.sample!!
        for ((need, title, why) in listOf(
            Triple("resolve", "待解析域名", "要解析域名才能判断，解释到这里为止"),
            Triple("identify", "待识别域名", "要识别连接里的域名才能判断"),
        )) {
            sample.respond(
                Methods.routeExplain.name,
                RivuletJson.parseToJsonElement("""{"pending":"$need","route":null,"resolution":null,"trace":{"events":[{"event":"rule","rule":0,"result":"missed","reason":"mode"},{"event":"requested","rule":1,"need":"$need"}],"decision":null}}"""),
            )
            compose.onNode(hasSetTextAction()).performTextReplacement("$need.example.org")
            shows(title)
            compose.onNodeWithText("example sites：$why").assertExists()
            gone("没有规则命中，走默认出口")
            compose.onAllNodes(SemanticsMatcher("goes to a rule") { it.config.getOrNull(SemanticsActions.OnClick)?.label?.startsWith("定位到") == true }).assertCountEquals(0)
            compose.onNodeWithText("判定过程").performClick()
            shows("待判断")
            compose.onNodeWithText(why).assertExists()
            compose.onAllNodesWithText("命中").assertCountEquals(0)
            compose.onAllNodes(SemanticsMatcher.keyIsDefined(SemanticsActions.Dismiss)).onFirst().performSemanticsAction(SemanticsActions.Dismiss)
            gone("待判断")
        }
    }

    /** On its face, not only in the menu. */
    @Test
    fun aTemporaryRuleIsTakenBackFromItsPage() {
        val at = compose.runOnIdle { app.sample!!.let { app.store.overlayCount } }
        assertTrue("the sample has one", at > 0)
        val temporary = hasContentDescription("临时", substring = true)
        compose.onNode(hasScrollToNodeAction()).performScrollToNode(hasAnyDescendant(temporary) or temporary)
        compose.onAllNodes(temporary and hasClickAction()).onFirst().performSemanticsAction(SemanticsActions.OnClick)
        shows("到期", substring = true)
        below("撤销这条临时规则")
        compose.onNodeWithText("撤销这条临时规则").performClick()
        compose.waitUntil(5_000) { app.sample!!.calls.contains("overlay.remove") }
        list()
    }

    /** Looking asks nothing and shows no buttons; a change has a way back wherever one leaves. */
    @Test
    fun aChangeIsGivenUpOrSavedInWords() {
        open("example sites")
        compose.onNodeWithText("保存").assertDoesNotExist()
        compose.onNodeWithText("不保存").assertDoesNotExist()
        compose.onNodeWithContentDescription("返回").performClick()
        list()

        open("example sites")
        name("别的名字")
        shows("保存")
        name("example sites")
        gone("保存")
        name("别的名字")
        shows("保存")
        // By the gesture and by another tab as well.
        for (leave in listOf<() -> Unit>(
            { compose.onNodeWithContentDescription("返回").performClick() },
            { scenario.onActivity { it.onBackPressedDispatcher.onBackPressed() } },
            { compose.onNode(hasText("节点") and hasClickAction()).performClick() },
        )) {
            leave()
            shows("「example sites」有改动，还没保存")
            compose.onNodeWithText("继续编辑").performClick()
            gone("继续编辑")
            compose.onNode(hasSetTextAction() and hasText("别的名字")).assertExists()
        }
        compose.onNodeWithText("不保存").performClick()
        shows("已还原")
        compose.onNode(hasSetTextAction() and hasText("example sites")).assertExists()
        assertEquals(0, writes())
        compose.onNodeWithContentDescription("返回").performClick()
        list()

        open("example sites")
        name("别的名字")
        shows("保存")
        compose.onNodeWithText("保存").performClick()
        compose.waitUntil(5_000) { writes() == 1 }
        shows("已保存")
        // It is told once, and stays where it is while the page goes.
        val places = mutableSetOf<Float>()
        compose.mainClock.autoAdvance = false
        compose.onNodeWithContentDescription("返回").performClick()
        repeat(30) {
            compose.mainClock.advanceTimeBy(32)
            places += compose.onNodeWithText("已保存").fetchSemanticsNode().positionInRoot.y
        }
        compose.mainClock.autoAdvance = true
        list()
        assertEquals("$places", 1, places.size)
    }

    /** What was chosen stands on the page before the choices have left. */
    @Test
    fun theChoicesLeaveOnceTheWayIsChosen() {
        open("example sites")
        compose.onNodeWithText("走向").performClick()
        shows("丢弃")
        compose.mainClock.autoAdvance = false
        compose.onAllNodesWithText("丢弃").onFirst().performClick()
        compose.mainClock.advanceTimeBy(48)
        assertEquals("the page's and the sheet's", 2, compose.onAllNodesWithText("丢弃").fetchSemanticsNodes().size)
        assertEquals("the sheet is still there", 2, compose.onAllNodesWithText("走向").fetchSemanticsNodes().size)
        compose.mainClock.autoAdvance = true
        compose.waitUntil(5_000) { compose.onAllNodesWithText("走向").fetchSemanticsNodes().size == 1 }
        compose.onNodeWithText("丢弃").assertExists()
        shows("保存")
    }

    /** Turned on its side or taken away by the system, what is not saved is still there. */
    @Test
    fun aChangeOutlivesTheActivity() {
        open("example sites")
        name("别的名字")
        shows("保存")
        scenario.recreate()
        shows("保存")
        compose.onNode(hasSetTextAction() and hasText("别的名字")).assertExists()
        compose.onNodeWithText("不保存").assertExists()
        assertEquals(0, writes())
    }
}
