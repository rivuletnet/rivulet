package dev.rivulet.app

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.toPixelMap
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.test.captureToImage
import androidx.compose.ui.test.hasScrollToNodeAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.test.onAllNodesWithContentDescription
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollToNode
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.test.swipeDown
import androidx.compose.ui.test.swipeUp
import androidx.compose.ui.unit.dp
import dev.rivulet.app.logic.GroupRow
import dev.rivulet.app.logic.GroupRows
import dev.rivulet.app.logic.Profile
import dev.rivulet.app.model.KernelStore
import dev.rivulet.app.model.NodesModel
import dev.rivulet.app.sample.SampleKernel
import dev.rivulet.app.ui.GroupEditor
import dev.rivulet.app.ui.RivuletTheme
import dev.rivulet.control.Empty
import dev.rivulet.control.Methods
import dev.rivulet.control.array
import dev.rivulet.control.configView
import dev.rivulet.control.get
import dev.rivulet.control.json
import dev.rivulet.control.SubscriptionNode
import kotlinx.coroutines.runBlocking
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

/** A group that has a subscription among its members, as in a provider's configuration that
 * became the user's own: its page shows what it takes, and changes it where it is. */
@RunWith(RobolectricTestRunner::class)
@Config(application = TestApplication::class, sdk = [36], qualifiers = "w411dp-h891dp-xxhdpi")
class GroupEditorTest {
    @get:Rule
    val compose = createComposeRule()

    private lateinit var model: NodesModel

    private fun open(vararg members: Any, bare: Boolean = false) {
        val kernel = SampleKernel(schema = Repo.configSchema).also { it.setRunning(true) }
        val view = runBlocking { configView { kernel.call(Methods.configGet, it) } }
        val groups = Profile.groups(view.config).map { if (Profile.name(it) == "proxy") json("name" to "proxy", "members" to members.toList()) else it }
        val config = JsonObject((view.config as JsonObject) + ("groups" to JsonArray(groups)))
        kernel.respond(Methods.configGet.name, view.copy(config = config, file = view.file.copy(config = config)))
        // Its nodes as the kernel tells them: in a group of its name, or, without one, on their own.
        if (bare) {
            val state = runBlocking { kernel.call(Methods.stateGet, Empty()) }
            kernel.respond(Methods.stateGet.name, state.copy(groups = state.groups - "airport", subscriptions = mapOf("airport" to listOf("hk-1", "jp-1").map { SubscriptionNode(name = it, protocol = "trojan") })))
        }
        compose.setContent {
            val scope = rememberCoroutineScope()
            val nodes = remember { NodesModel(KernelStore(kernel, scope).also { it.start() }, scope).also { model = it } }
            LaunchedEffect(Unit) {
                nodes.load()
                nodes.beginEdit("proxy")
            }
            RivuletTheme(dark = false) { nodes.editing?.let { Box(Modifier.testTag("page").background(Color.Green)) { GroupEditor(nodes, it, PaddingValues()) {} } } }
        }
        compose.waitUntil(5_000) { compose.onAllNodesWithText("节点和组").fetchSemanticsNodes().isNotEmpty() }
    }

    private fun written(): List<JsonElement> = model.change(model.editing!!)!!.write!!.single()["value"]["members"].array!!

    private val airport = json("subscription" to "airport")

    @Test
    fun aSubscriptionAmongTheMembersIsEditedWhereItIs() {
        open("tokyo-naive", airport, "direct")
        assertNull("nothing changed yet", model.change(model.editing!!))
        compose.onNodeWithText("成员 · 3").performClick()
        compose.onNodeWithText("订阅 · 5 / 5").assertExists()
        compose.onNodeWithText("可选").performClick()
        compose.onNodeWithText("tokyo-snell6").performClick()
        assertEquals(listOf(JsonPrimitive("tokyo-naive"), airport, JsonPrimitive("direct"), JsonPrimitive("tokyo-snell6")), written())
        // A node of it left out goes into its own filter.
        compose.onNodeWithText("成员 · 4").performClick()
        compose.onNodeWithText("airport").performClick()
        compose.onNodeWithText("HK 01").performClick()
        assertEquals(json("subscription" to "airport", "exclude" to "^(?:HK 01)$"), written()[1])
        compose.onNodeWithText("成员 · 4").performClick()
        compose.onNodeWithText("订阅 · 4 / 5").assertExists()
        compose.onNodeWithText("direct").performClick()
        compose.onNodeWithText("上移").performClick()
        assertEquals(listOf("tokyo-naive", "direct", "airport", "tokyo-snell6"), names())
        model.revert()
        assertNull(model.change(model.editing!!))
    }

    /** Its lists stand on cards clear of the sides, with the page's colour around them. */
    @GraphicsMode(GraphicsMode.Mode.NATIVE)
    @Test
    fun itsListsStandOnCards() {
        open("tokyo-naive", airport, "direct")
        for (row in listOf("tokyo-naive", "airport")) {
            if (row == "airport") compose.onNodeWithText("成员 · 3").performClick()
            compose.waitForIdle()
            val p = compose.onNodeWithTag("page").captureToImage().toPixelMap()
            val side = with(compose.density) { 10.dp.roundToPx() }
            assertTrue((0 until p.height).all { p[side, it] == Color.Green && p[p.width - 1 - side, it] == Color.Green })
            val y = compose.onAllNodesWithText(row)[0].fetchSemanticsNode().boundsInRoot.center.y.toInt()
            val inside = with(compose.density) { 24.dp.roundToPx() }
            assertEquals(Color.White, p[inside, y])
        }
    }

    /** With the largest text what a setting is set to goes under its name, and stays whole. */
    @Config(fontScale = 2f)
    @GraphicsMode(GraphicsMode.Mode.NATIVE)
    @Test
    fun aSettingKeepsItsValueWhole() {
        open("tokyo-naive")
        val name = compose.onNodeWithText("换节点时已有的连接", useUnmergedTree = true).fetchSemanticsNode().boundsInRoot
        val value = compose.onNodeWithText("默认 断开", useUnmergedTree = true).fetchSemanticsNode().boundsInRoot
        assertTrue("$name $value", value.top >= name.bottom)
    }

    /** On its side a phone is low: what is above the list goes away as the list is moved, and is back at its top. */
    @Config(qualifiers = "w891dp-h411dp-land-xxhdpi")
    @GraphicsMode(GraphicsMode.Mode.NATIVE)
    @Test
    fun aLowScreenHasRoomForTheList() {
        open("tokyo-naive")
        val page = compose.onNodeWithTag("page")
        val height = page.fetchSemanticsNode().size.height
        fun search() = compose.onNodeWithText("搜索", useUnmergedTree = true).fetchSemanticsNode().boundsInRoot
        val before = search()
        assertTrue("$before", before.top > height / 3)
        page.performTouchInput { swipeUp(startY = height * 0.9f, endY = height * 0.3f) }
        compose.waitForIdle()
        assertTrue("${search()}", search().bottom < height / 3)
        repeat(8) { page.performTouchInput { swipeDown(startY = height * 0.4f, endY = height * 0.95f) } }
        compose.waitForIdle()
        assertEquals(before, search())
    }

    /** As it is made one's own: no group of the subscription, and its nodes by their own names. */
    @Test
    fun aSubscriptionWithoutAGroupHasItsNodes() {
        open(airport, bare = true)
        val list = compose.onNode(hasScrollToNodeAction())
        list.performScrollToNode(hasText("已选 2 / 2"))
        list.performScrollToNode(hasText("jp-1"))
        compose.onNodeWithText("jp-1").performClick()
        assertEquals(listOf<JsonElement>(json("subscription" to "airport", "exclude" to "^(?:jp-1)$")), written())
        assertEquals("airport", model.store.sourceOf("hk-1"))
        assertNull(model.store.sourceOf("tokyo-naive"))
    }

    /** Where the provider's order is not that of its nodes: each place is a row of its own, that
     * moves, goes and has its filter. */
    @Test
    fun aSubscriptionInSeveralPlacesIsEditedInEach() {
        val hk = json("subscription" to "airport", "include" to "^(?:HK 01|HK 02)$")
        val jp = json("subscription" to "airport", "include" to "^(?:JP 01)$")
        open(jp, "tokyo-naive", hk)
        compose.onNodeWithText("成员 · 3").performClick()
        compose.onNodeWithText("订阅 · 1 / 5").assertExists()
        compose.onNodeWithText("订阅 · 2 / 5").assertExists()
        // Held by its handle, the last goes to the top.
        compose.onAllNodesWithText("airport")[1].performTouchInput {
            down(Offset(24.dp.toPx(), centerY))
            repeat(12) { moveBy(Offset(0f, -40f)) }
            up()
        }
        compose.waitForIdle()
        assertEquals(listOf(hk, jp, JsonPrimitive("tokyo-naive")), written())
        // A node goes from the place that has it.
        compose.onAllNodesWithText("airport")[0].performClick()
        compose.onNodeWithText("HK 01").performClick()
        assertEquals(listOf(json("subscription" to "airport", "include" to "^(?:HK 02)$"), jp, JsonPrimitive("tokyo-naive")), written())
        compose.onNodeWithText("成员 · 3").performClick()
        compose.onAllNodesWithContentDescription("筛选节点，airport")[1].performClick()
        compose.onNodeWithText("清掉单独的勾选").performClick()
        compose.waitForIdle()
        assertEquals(airport, written()[1])
        compose.onNodeWithText("4 / 5 个", substring = true).assertDoesNotExist()
        compose.onNodeWithText("5 / 5 个").assertExists()
    }

    private fun names() = GroupRows(model.editing!!.value).rows.map { if (it is GroupRow.Source) it.name else (it as GroupRow.Member).name }
}
