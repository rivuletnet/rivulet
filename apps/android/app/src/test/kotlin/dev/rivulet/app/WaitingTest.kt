package dev.rivulet.app

import android.content.Intent
import android.os.Looper
import androidx.compose.ui.semantics.ProgressBarRangeInfo
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.onFirst
import androidx.compose.ui.test.performSemanticsAction
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import dev.rivulet.app.ui.LATE_MS
import dev.rivulet.app.ui.Page
import java.time.Duration
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config

/** The pages over a kernel that takes its time: until it has answered nothing is said to be none,
 * and what a page has comes at once. */
@RunWith(RobolectricTestRunner::class)
@Config(application = TestApplication::class, sdk = [36], qualifiers = "w411dp-h2400dp-xhdpi")
class WaitingTest {
    @get:Rule
    val compose = createEmptyComposeRule()

    /** What the page says at each moment, without repeats. */
    private val seen = mutableListOf<List<String>>()

    /** The tabs marked meanwhile. */
    private val tabs = mutableSetOf<String>()

    /** One look at the page: when it was by the page's clock, which runs on by itself between two of
     * them until the page rests, and whether something turned. */
    private data class Look(val at: Long, val turns: Boolean)

    private val looks = mutableListOf<Look>()

    private fun look(ms: Long) {
        for (i in 0 until ms / STEP) {
            shadowOf(Looper.getMainLooper()).idleFor(Duration.ofMillis(STEP))
            // The pages' own effects go by its clock, the models by the looper's.
            compose.mainClock.advanceTimeBy(STEP)
            compose.waitForIdle()
            val said = compose.onAllNodes(SemanticsMatcher.keyIsDefined(SemanticsProperties.Text), useUnmergedTree = true).fetchSemanticsNodes()
                .flatMap { it.config.getOrNull(SemanticsProperties.Text).orEmpty() }.map { it.text }
            if (said != seen.lastOrNull()) seen += said
            looks += Look(compose.mainClock.currentTime, compose.onAllNodes(SemanticsMatcher.expectValue(SemanticsProperties.ProgressBarRangeInfo, ProgressBarRangeInfo.Indeterminate)).fetchSemanticsNodes().isNotEmpty())
            tabs += compose.onAllNodes(SemanticsMatcher.expectValue(SemanticsProperties.Role, Role.Tab) and SemanticsMatcher.expectValue(SemanticsProperties.Selected, true)).fetchSemanticsNodes()
                .flatMap { it.config.getOrNull(SemanticsProperties.Text).orEmpty() }.map { it.text }.filter { t -> Page.entries.any { it.title == t } }
        }
    }

    private fun open(page: String, vararg extras: Pair<String, String>, body: () -> Unit) {
        val app = ApplicationProvider.getApplicationContext<TestApplication>()
        val intent = Intent(app, MainActivity::class.java).putExtra("onboarded", true).putExtra("start", true).putExtra("page", page).putExtra("late", 700)
        extras.forEach { (k, v) -> intent.putExtra(k, v) }
        ActivityScenario.launch<MainActivity>(intent).use {
            look(6_000)
            body()
        }
    }

    private fun press(text: String) {
        compose.onAllNodes(hasText(text) and hasClickAction()).onFirst().performSemanticsAction(SemanticsActions.OnClick)
    }

    private fun never(vararg words: String) = words.forEach { word -> assertTrue("$word in $seen", seen.none { word in it }) }

    /** Everything of [words] shows, and came together. */
    private fun together(vararg words: String) {
        val at = words.associateWith { word -> seen.indexOfFirst { said -> said.any { word in it } } }
        assertTrue("$at in $seen", at.values.all { it >= 0 })
        assertEquals("$at", 1, at.values.toSet().size)
    }

    @Test
    fun theNodes() = open("Nodes") {
        never("0", "添加订阅", "新建组", "—")
        together("全部节点", "proxy", "airport", "剩余 ")
    }

    @Test
    fun more() = open("More") {
        never("默认")
        together("Tailscale", "WireGuard", "本机代理", "诊断", "设置", "日常 · 临时 1")
        assertEquals("marked from the start", setOf("更多"), tabs)
        seen.clear()
        press("WireGuard")
        look(3_000)
        together("端口 ", "条连接")
    }

    /** Taking the rule out does not move from under a finger. */
    @Test
    fun oneRule() = open("Rules") {
        seen.clear()
        press("example sites")
        look(3_000)
        together("上次", "删除这条规则…", "api.github.com")
    }

    /** What the list had of it is there with the page, and the rest has its room. */
    @Test
    fun oneRuleSet() = open("Rules", "rules" to "usual") {
        compose.onNode(hasText("规则集", substring = true) and SemanticsMatcher.expectValue(SemanticsProperties.Role, Role.Tab)).performSemanticsAction(SemanticsActions.OnClick)
        look(500)
        seen.clear()
        press("cn-ip")
        look(3_000)
        together("地址", "格式", "更新间隔", "下载出口", "下次检查", "删除这个规则集…")
        assertTrue("the title alone in $seen", seen.all { said -> "地址" in said || said.any { "筛选" in it } })
    }

    @Test
    fun oneSource() = open("Nodes") {
        press("airport")
        look(1_500)
        seen.clear()
        press("编辑订阅")
        look(3_000)
        together("清洗", "更新", "多久检查一次")
    }

    @Test
    fun theFormOfAGroup() = open("Nodes") {
        compose.onAllNodes(hasText("proxy") and hasClickAction()).onFirst().performSemanticsAction(SemanticsActions.OnLongClick)
        look(500)
        seen.clear()
        press("编辑组")
        look(3_000)
        never("编辑节点")
        assertTrue("$seen", "编辑选择组" in seen.last() && "proxy" in seen.last())
    }

    @Test
    fun theConnections() = open("Insight", "show" to "links") {
        val (listed, before) = seen.partition { "chatgpt.com" in it }
        assertTrue("$seen", listed.isNotEmpty() && before.isNotEmpty())
        seen.retainAll(before)
        never("0", "↓ 0", "↑ 0", "这段时间没有连接")
    }

    @Test
    fun oneProblem() = open("Insight", "insight" to "slow", "show" to "problem:1") { together("慢在 tokyo-naive", "测一下", "换到 ", "到节点") }

    @Test
    fun oneOutbound() = open("Insight", "insight" to "slow", "show" to "exit:tokyo-naive") {
        never("无", "0 条", "没有记录")
        together("没连上", "测一下", "换到 ", "到节点", "走它的网站")
    }

    /** A wait of half a second passes without a word; one that is longer shows that it goes on. */
    @Test
    fun theHomePageTurnsWhileItWaits() = open("Home") {
        val first = looks.indexOfFirst { it.turns }
        val last = looks.indexOfLast { it.turns }
        assertTrue("$looks", first >= 0)
        // The page was there by the first look: it does not turn from the start, and does soon after.
        assertTrue("$looks", looks[first].at >= LATE_MS)
        assertTrue("$looks", first == 0 || looks[first - 1].at < looks[0].at + LATE_MS + STEP)
        assertTrue("$looks", looks.subList(first, last).all { it.turns } && last < looks.lastIndex - 10)
    }

    /** The home page left and returned to shows what it did, with no figure gone in between. */
    @Test
    fun theHomePageReturnedTo() = open("Home") {
        val before = seen.last()
        assertTrue("$before", before.any { it == "节点" } && before.any { it == "tokyo-naive" })
        press("更多")
        look(1_500)
        press("首页")
        look(300)
        seen.clear()
        look(3_000)
        never("—")
        assertTrue("$seen", seen.all { said -> "tokyo-naive" in said && "hk-naive" in said })
    }

    private companion object {
        const val STEP = 100L
    }
}
