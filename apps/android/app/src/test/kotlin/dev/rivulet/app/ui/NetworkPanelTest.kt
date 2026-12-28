package dev.rivulet.app.ui

import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.test.getUnclippedBoundsInRoot
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.test.core.app.ApplicationProvider
import dev.rivulet.app.TestApplication
import dev.rivulet.app.logic.Catalog
import dev.rivulet.app.logic.Insight
import dev.rivulet.app.model.KernelStore
import dev.rivulet.app.sample.SampleInsight
import dev.rivulet.app.sample.SampleKernel
import dev.rivulet.app.vpn.SideLink
import dev.rivulet.app.vpn.VpnLink
import dev.rivulet.control.InsightOutbounds
import dev.rivulet.control.InsightServices
import dev.rivulet.control.Methods
import kotlin.math.abs
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

/** The kernel's memory and running time at the end of the network's two lines. */
@RunWith(RobolectricTestRunner::class)
@Config(application = TestApplication::class, sdk = [36], qualifiers = "w411dp-h800dp-xxhdpi")
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class NetworkPanelTest {
    @get:Rule
    val compose = createComposeRule()

    private val app = ApplicationProvider.getApplicationContext<TestApplication>()
    private val now = 1_765_420_000_000L

    private fun show(scale: Float?) = compose.setContent {
        val scope = rememberCoroutineScope()
        val store = remember { KernelStore(SampleKernel(), scope) }
        val link = remember { object : VpnLink by SideLink(app.side) { override val memory = 158_000_000L } }
        val input = remember {
            val r = SampleInsight.responses(SampleInsight.Case.Calm, now)
            Insight.Input(
                roles = mapOf("direct" to Catalog.Role.Direct), outbounds = r[Methods.insightOutbounds.name] as InsightOutbounds,
                services = r[Methods.insightServices.name] as InsightServices, nowMs = now,
            )
        }
        CompositionLocalProvider(LocalDensity provides (scale?.let { Density(LocalDensity.current.density, it) } ?: LocalDensity.current)) {
            RivuletTheme(dark = false) { NetworkPanel(store, input, link, now - 18_720_000, now) {} }
        }
    }

    private fun near(what: String, a: Dp, b: Dp, by: Dp = 1.dp) = assertTrue("$what: $a, $b", abs((a - b).value) <= by.value)

    private val figures get() = compose.onNode(hasContentDescription("内存 158\u00a0MB, 已运行 5 小时 12 分")).getUnclippedBoundsInRoot()

    @Test
    fun theyEndTheTwoLines() {
        show(1f)
        val edge = compose.onNode(hasText("IPv6"), useUnmergedTree = true).getUnclippedBoundsInRoot().right
        near("the end", figures.right - 6.dp, edge)
        val usual = compose.onNode(hasText("平时", substring = true), useUnmergedTree = true).getUnclippedBoundsInRoot()
        near("the lower line", figures.bottom - 6.dp, usual.bottom, 2.dp)
        assertTrue("beside", figures.left > usual.right)
    }

    @Test
    fun theyAreUnderThemWithoutRoom() {
        show(2.4f)
        val usual = compose.onNode(hasText("平时", substring = true), useUnmergedTree = true).getUnclippedBoundsInRoot()
        assertTrue("${figures.top} ${usual.bottom}", figures.top >= usual.bottom)
    }

    /** The system's own largest text grows large sizes less than small ones. */
    @Test
    @Config(fontScale = 2f)
    fun theyAreUnderThemWithTheSystemsLargestText() {
        show(null)
        val usual = compose.onNode(hasText("平时", substring = true), useUnmergedTree = true).getUnclippedBoundsInRoot()
        assertTrue("${figures.top} ${usual.bottom}", figures.top >= usual.bottom)
    }
}
