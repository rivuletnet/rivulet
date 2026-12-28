package dev.rivulet.app

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.test.swipe
import androidx.test.core.app.ApplicationProvider
import dev.rivulet.app.logic.Conclusions
import dev.rivulet.app.logic.Format
import dev.rivulet.app.logic.HomeNotice
import dev.rivulet.app.logic.Insight
import dev.rivulet.app.logic.NoticeArrivals
import dev.rivulet.app.logic.NoticeTone
import dev.rivulet.app.logic.Notices
import dev.rivulet.app.model.KernelStore
import dev.rivulet.app.sample.SampleKernel
import dev.rivulet.app.ui.ConclusionDetails
import dev.rivulet.app.ui.NetworkPanel
import dev.rivulet.app.ui.NoticesHarness
import dev.rivulet.app.ui.RivuletTheme
import dev.rivulet.app.vpn.SideLink
import dev.rivulet.app.vpn.VpnLink
import dev.rivulet.control.Conclusion
import dev.rivulet.control.ConclusionObjectKind
import dev.rivulet.control.ConclusionsQuery
import dev.rivulet.control.Methods
import java.io.File
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/**
 * The home page's conclusion views and a detail page's, on the shared sample of conclusions
 * (apps/fixtures/conclusions), as the sample kernel answers them.
 */
@RunWith(RobolectricTestRunner::class)
@Config(application = TestApplication::class, sdk = [36], qualifiers = "w360dp-h800dp-xxhdpi")
class HomeConclusionsTest {
    @get:Rule
    val compose = createComposeRule()

    /** A line as the page shows it. */
    private fun shown(text: String) = Format.keepParts(text)

    private val kernel = SampleKernel(schema = Repo.configSchema).also {
        it.setRunning(true)
        assertTrue(it.useConclusions(File(Repo.root, "apps/fixtures/conclusions"), System.currentTimeMillis()))
    }
    private val held: List<Conclusion> = runBlocking { kernel.call(Methods.conclusionsList, ConclusionsQuery()) }
    private val network = held.first { it.kind.raw == "ipv6_unreachable" }.`object`.name

    private val current = held.first { it.`object`.kind == ConclusionObjectKind.Network && Conclusions.isProblem(it) }.`object`.name

    private fun show(items: () -> List<HomeNotice>, usedSince: Long? = null, opened: MutableList<Notices.Target> = mutableListOf(), history: (() -> Unit)? = {}) {
        compose.setContent {
            val scope = rememberCoroutineScope()
            val store = remember { KernelStore(kernel, scope).also { it.start() } }
            RivuletTheme(dark = false) { NoticesHarness(store, items(), usedSince, { opened += it }, history) }
        }
    }

    @Test
    fun thePillSpreadsWhatHoldsNow() {
        val items = HomeNotice.of(held, current)
        assertEquals(items.sortedBy { it.tone }, items)
        assertEquals(NoticeTone.entries.toSet() - NoticeTone.Update, items.map { it.tone }.toSet())
        // Another network's says nothing about this one.
        assertTrue(HomeNotice.of(held, "elsewhere").size < items.size)
        val opened = mutableListOf<Notices.Target>()
        show({ items }, opened = opened)
        compose.onNodeWithText(shown("company-naive 连不上")).assertDoesNotExist()
        compose.onNodeWithContentDescription("${items.size} 条提醒").performClick()
        // The button changes the group; the text tells about the node.
        compose.onNodeWithText(shown("company-naive 连不上")).performClick()
        compose.waitForIdle()
        compose.onNodeWithText(shown("company-naive 连不上")).assertDoesNotExist()
        compose.onNodeWithContentDescription("${items.size} 条提醒").performClick()
        compose.onNodeWithText("换节点").performClick()
        val node = held.first { it.kind.raw == "node_down" && it.`object`.name == "company-naive" }
        assertEquals(listOf(Notices.Target.Node("company-naive"), Notices.target(node)), opened)
    }

    /** The kernel's memory is its process's, these pages' is their own. */
    @Test
    fun theMemoryOpensWhatEachPartUses() {
        val link = object : VpnLink by SideLink(ApplicationProvider.getApplicationContext<TestApplication>().side) {
            override var memory: Long? by mutableStateOf(null)
            override fun weigh() {
                memory = 40_100_000
            }
        }
        compose.setContent { RivuletTheme(dark = false) { NetworkPanel(KernelStore(kernel, rememberCoroutineScope()), Insight.Input(nowMs = 0), link, 0, 60_000) {} } }
        compose.onNodeWithContentDescription("内存", substring = true).performClick()
        compose.onNodeWithText("常驻内存").assertExists()
        compose.onNodeWithText(Format.bytes(40_100_000)).assertExists()
        compose.onNodeWithText("客户端内存").assertExists()
    }

    @Test
    fun withoutAnyThePillIsTheClock() {
        var asked = 0
        show({ emptyList() }, history = { asked++ })
        compose.onNodeWithContentDescription("近 1 小时").performClick()
        assertEquals(1, asked)
    }

    /** Its place is kept empty, for one that comes; the list says nothing of an hour there is not. */
    @Test
    fun withoutAKernelThereIsNoClock() {
        var list by mutableStateOf(emptyList<HomeNotice>())
        show({ list }, history = null)
        compose.onNodeWithContentDescription("近 1 小时").assertDoesNotExist()
        compose.runOnIdle { list = listOf(HomeNotice("new", NoticeTone.Watch, "新的一条")) }
        compose.onNodeWithContentDescription("1 条提醒").performClick()
        compose.onNodeWithText(shown("新的一条")).assertExists()
        compose.onNodeWithText("近 1 小时").assertDoesNotExist()
    }

    @Test
    fun oneThatArrivesFloatsThenGoesIntoThePill() {
        val now = System.currentTimeMillis()
        val items = HomeNotice.of(held, current).map { it.copy(sinceMs = now - 120_000) }
        var list by mutableStateOf(items)
        compose.mainClock.autoAdvance = false
        show({ list }, usedSince = now - 1000)
        compose.mainClock.advanceTimeBy(500)
        compose.onNodeWithText(items.first().title.let(::shown)).assertDoesNotExist()
        compose.runOnIdle { list = items + HomeNotice("new", NoticeTone.Watch, "新的一条", sinceMs = now) }
        compose.waitForIdle()
        compose.mainClock.advanceTimeBy(1500)
        compose.onNodeWithText(shown("新的一条")).assertExists()
        // Counted once it is in the pill.
        compose.onNodeWithContentDescription("${items.size} 条提醒").assertExists()
        compose.mainClock.advanceTimeBy(4000)
        compose.onNodeWithText(shown("新的一条")).assertDoesNotExist()
        compose.onNodeWithContentDescription("${items.size + 1} 条提醒").assertExists()
    }

    /** A list longer than the screen moves under a finger on its cards, to its very end and back;
     * a drag opens nothing. */
    @Test
    fun aLongListScrollsByItsCards() {
        val items = HomeNotice.of(held, current)
        val opened = mutableListOf<Notices.Target>()
        var asked = 0
        show({ items + items.map { it.copy(id = it.id + "2", title = it.title + " 2") } }, opened = opened, history = { asked++ })
        compose.onNodeWithContentDescription("${items.size * 2} 条提醒").performClick()
        compose.waitForIdle()
        val first = compose.onNodeWithText(shown(items.first().title))
        val hour = compose.onNodeWithText("近 1 小时")
        val top = first.fetchSemanticsNode().positionInRoot.y
        val screen = compose.onRoot().fetchSemanticsNode().size.height
        assertTrue(hour.fetchSemanticsNode().positionInRoot.y > screen)
        val swipe = { up: Boolean ->
            compose.onRoot().performTouchInput { if (up) swipe(center, center.copy(y = 200f), 200) else swipe(center, center.copy(y = height - 100f), 200) }
            compose.waitForIdle()
        }
        // Slowly by a card's middle, it goes as far as the finger.
        compose.onRoot().performTouchInput { swipe(center, center - Offset(0f, 300f), 2000) }
        compose.waitForIdle()
        assertTrue(first.fetchSemanticsNode().positionInRoot.y in top - 330..top - 200)
        repeat(6) { swipe(true) }
        val end = hour.fetchSemanticsNode().let { it.positionInRoot.y + it.size.height }
        assertTrue("$end $screen", end <= screen)
        repeat(6) { swipe(false) }
        assertEquals(top, first.fetchSemanticsNode().positionInRoot.y)
        assertEquals(emptyList<Notices.Target>(), opened)
        repeat(6) { swipe(true) }
        hour.performClick()
        assertEquals(1, asked)
    }

    /** One that floats goes into the pill before its time when it is pushed up. */
    @Test
    fun aFloatingOneIsPushedAway() {
        val now = System.currentTimeMillis()
        compose.mainClock.autoAdvance = false
        var list by mutableStateOf(emptyList<HomeNotice>())
        show({ list }, usedSince = now - 1000)
        compose.mainClock.advanceTimeBy(500)
        compose.runOnIdle { list = listOf(HomeNotice("new", NoticeTone.Watch, "新的一条", sinceMs = now)) }
        compose.waitForIdle()
        compose.mainClock.advanceTimeBy(1000)
        val card = compose.onNodeWithText(shown("新的一条"))
        card.performTouchInput { down(center) }
        repeat(4) {
            compose.mainClock.advanceTimeBy(32)
            card.performTouchInput { moveBy(Offset(0f, -40f)) }
        }
        compose.mainClock.advanceTimeBy(32)
        card.performTouchInput { up() }
        // Sooner than it would go by itself.
        compose.mainClock.advanceTimeBy(1000)
        compose.onNodeWithText(shown("新的一条")).assertDoesNotExist()
        compose.onNodeWithContentDescription("1 条提醒").assertExists()
    }

    @Test
    fun onlyWhatBeginsWhileInUseFloatsAndOnce() {
        val arrivals = NoticeArrivals()
        fun item(id: String, since: Long, quiet: Boolean = false) = HomeNotice(id, NoticeTone.Watch, id, sinceMs = since, quiet = quiet)
        val now = 1_000_000L
        // Begun before the app was opened, long ago, again within ten minutes, or while it was away.
        assertEquals(listOf("a"), arrivals.take(listOf(item("a", now), item("b", now - 5000), item("c", now, quiet = true)), now, now - 1000))
        assertEquals(emptyList<String>(), arrivals.take(listOf(item("a", now), item("b", now - 5000)), now + 1, now - 1000))
        assertEquals(emptyList<String>(), arrivals.take(listOf(item("d", now)), now, null))
        assertEquals(emptyList<String>(), arrivals.take(listOf(item("d", now)), now, now - 1000))
        assertEquals(listOf("a"), arrivals.take(listOf(item("a", now + 10)), now + 10, now - 1000))
        assertEquals(emptyList<String>(), arrivals.take(listOf(item("e", now)), now + 60_001, now - 1000))
    }

    @Test
    fun aDetailPageListsItsObjectsConclusions() {
        compose.setContent {
            val scope = rememberCoroutineScope()
            val store = remember { KernelStore(kernel, scope) }
            RivuletTheme(dark = false) {
                ConclusionDetails(Conclusions.about(held, ConclusionObjectKind.Network, network), store, {}, Notices.Target.Network(network))
            }
        }
        assertTrue(compose.onAllNodesWithText(shown("IPv6 不通，改走 IPv4"), substring = true).fetchSemanticsNodes().isNotEmpty())
        assertTrue(compose.onAllNodesWithText(shown("这家运营商"), substring = true).fetchSemanticsNodes().isNotEmpty())
    }
}
