package dev.rivulet.app

import dev.rivulet.app.logic.EndpointKind
import dev.rivulet.app.logic.LinkKey
import dev.rivulet.app.logic.LogEvent
import dev.rivulet.app.ui.MorePage
import dev.rivulet.app.ui.ObjectIcons
import dev.rivulet.app.ui.Page
import dev.rivulet.app.ui.RivuletIcons
import dev.rivulet.app.ui.axisIcon
import dev.rivulet.app.ui.kindIcon
import dev.rivulet.app.ui.networkIcon
import dev.rivulet.app.ui.objectIcon
import dev.rivulet.control.ConclusionObjectKind
import dev.rivulet.control.FollowSource
import dev.rivulet.control.NetworkKind
import dev.rivulet.control.ProfileInfo
import java.io.File
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

/** One symbol for a kind of thing, wherever it shows. */
class ObjectIconsTest {
    private val all = with(ObjectIcons) {
        listOf(Home, Node, Group, Rule, RuleSet, Subscription, Profile, Devices, Insight, Log, Tailscale, WireGuard, Dns, Site, Settings, Diagnose, LocalProxy)
    }

    @Test
    fun noTwoKindsLookTheSame() {
        assertEquals(all.size, all.toSet().size)
        val networks = listOf(NetworkKind.Wifi, NetworkKind.Cellular, NetworkKind.Wired, null).map(::networkIcon)
        assertTrue(networks.none { it in all })
        assertEquals(networks.size, networks.toSet().size)
    }

    @Test
    fun aKindLooksTheSameEverywhere() {
        fun same(expected: Any, vararg shown: Any) = shown.forEachIndexed { i, s -> assertEquals("place $i", expected, s) }
        same(ObjectIcons.Home, Page.Home.icon)
        same(ObjectIcons.Node, Page.Nodes.icon, axisIcon(LinkKey.Axis.Exit), objectIcon(ConclusionObjectKind.Node, null), kindIcon(LogEvent.Kind.Node))
        same(ObjectIcons.Group, axisIcon(LinkKey.Axis.Group), objectIcon(ConclusionObjectKind.Group, null))
        same(ObjectIcons.Rule, Page.Rules.icon, axisIcon(LinkKey.Axis.Rule))
        same(ObjectIcons.RuleSet, objectIcon(ConclusionObjectKind.RuleSet, null), kindIcon(LogEvent.Kind.RuleSet))
        val own = ProfileInfo(current = true, modifiedAtMs = 0, name = "a")
        same(ObjectIcons.Profile, MorePage.Config.icon, kindIcon(LogEvent.Kind.Config), ObjectIcons.profile(own), ObjectIcons.profile(null))
        same(ObjectIcons.Devices, MorePage.Devices.icon, ObjectIcons.profile(own.copy(follows = FollowSource(device = "d", profile = "a"))))
        same(ObjectIcons.Subscription, objectIcon(ConclusionObjectKind.Subscription, null))
        same(ObjectIcons.Insight, Page.Insight.icon)
        same(ObjectIcons.Log, MorePage.Logs.icon)
        same(ObjectIcons.Tailscale, ObjectIcons.endpoint(EndpointKind.TAILSCALE), kindIcon(LogEvent.Kind.Tailscale))
        same(ObjectIcons.WireGuard, ObjectIcons.endpoint(EndpointKind.WIREGUARD))
        same(ObjectIcons.Dns, kindIcon(LogEvent.Kind.Dns))
        same(ObjectIcons.Site, axisIcon(LinkKey.Axis.Site), axisIcon(LinkKey.Axis.Host), objectIcon(ConclusionObjectKind.Site, null))
        same(ObjectIcons.Settings, MorePage.Settings.icon)
        same(ObjectIcons.Diagnose, MorePage.Diagnose.icon)
    }

    /** The status bar's mark is a resource of its own. */
    @Test
    fun homeHasTheShapeOfTheMark() {
        val mark = File(Repo.root, "apps/android/app/src/main/res/drawable/ic_stat_rivulet.xml").readText()
        assertEquals(Regex("pathData=\"([^\"]+)\"").find(mark)!!.groupValues[1], RivuletIcons.WAVES)
    }

    /** What a page draws by itself does not follow when the symbol changes. */
    @Test
    fun pagesTakeThemFromTheOnePlace() {
        val own = Regex("""\b(Icons\.(AutoMirrored\.)?(Outlined|Rounded|Filled)\.(Cloud|Description|Devices|Language|Settings|Hub|VpnLock)|RivuletIcons\.(Waves|Nodes|Group|Rules|RuleSet|Insight|Log|Tailscale|WireGuard|Dns|Diagnose|LocalProxy))\b""")
        val pages = File(Repo.root, "apps/android/app/src/main/kotlin").walk().filter { it.extension == "kt" && it.name != "ObjectIcons.kt" }.toList()
        assertTrue(pages.size > 50)
        assertEquals(emptyList<String>(), pages.flatMap { f -> own.findAll(f.readText()).map { "${f.name}: ${it.value}" } })
    }
}
