package dev.rivulet.app

import android.content.Intent
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isDisplayed
import androidx.compose.ui.test.isSelected
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.onFirst
import androidx.compose.ui.test.performSemanticsAction
import androidx.lifecycle.ViewModelProvider
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import dev.rivulet.app.logic.ConfigText
import dev.rivulet.app.logic.LastHour
import dev.rivulet.app.logic.LastHour.Place
import dev.rivulet.app.logic.Notices.Target
import dev.rivulet.app.sample.ConclusionSample
import dev.rivulet.app.sample.SampleInsight
import dev.rivulet.app.ui.PageModels
import dev.rivulet.control.Conclusion
import dev.rivulet.control.ConclusionEnd
import dev.rivulet.control.ConclusionKind
import dev.rivulet.control.ConclusionLevel
import dev.rivulet.control.ConclusionObject
import dev.rivulet.control.ConclusionObjectKind
import dev.rivulet.control.ConfigChange
import dev.rivulet.control.Event
import dev.rivulet.control.GroupSwitch
import dev.rivulet.control.GroupSwitchReason
import dev.rivulet.control.HistoryChange
import dev.rivulet.control.HistoryChanges
import dev.rivulet.control.HistoryEntry
import dev.rivulet.control.HistoryKind
import dev.rivulet.control.HistoryOverlay
import dev.rivulet.control.HistoryRule
import dev.rivulet.control.HistorySource
import dev.rivulet.control.HistoryVerb
import dev.rivulet.control.InsightTimeline
import dev.rivulet.control.Invalidation
import dev.rivulet.control.MemoryPressureSource
import dev.rivulet.control.MemoryReclaim
import dev.rivulet.control.Methods
import dev.rivulet.control.ModeChange
import dev.rivulet.control.Network
import dev.rivulet.control.NetworkChangeKind
import dev.rivulet.control.NetworkChanged
import dev.rivulet.control.Overlay
import dev.rivulet.control.OverlayInvalidation
import dev.rivulet.control.ProfileName
import dev.rivulet.control.Selection
import dev.rivulet.control.TimelineEntry
import java.io.File
import kotlinx.serialization.json.JsonArray
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

private const val NOW = 1_800_000_000_000L

private fun overlay(id: Long, note: String = "example.org 改走 直连") =
    Overlay(actor = "Android App", createdAtMs = NOW, expiresAtMs = NOW + 3_600_000, id = id, note = note, ops = JsonArray(emptyList()))

private fun event(p: Event.Payload, atMs: Long = NOW - 60_000, network: String? = null, level: ConclusionLevel? = ConclusionLevel.Passing) =
    TimelineEntry(atMs = atMs, event = Event(p), level = level, networkId = network)

private fun version(
    generation: Long, source: HistorySource, atMs: Long = NOW - generation, profile: String? = null, added: List<Long> = emptyList(), ended: List<Long> = emptyList(),
    dropped: List<Long> = emptyList(), switched: Boolean? = null, rules: Boolean = true,
): HistoryEntry {
    fun of(ids: List<Long>) = ids.map { HistoryOverlay(count = 1, id = it, note = "临时 $it", ops = emptyList()) }.ifEmpty { null }
    return HistoryEntry(
        appliedAtMs = atMs, generation = generation, source = source, profile = profile, overlays = of(added), ended = of(ended), switched = switched,
        invalidated = dropped.map { Invalidation(id = it, reason = "gone") }.ifEmpty { null },
        changes = HistoryChanges(
            items = emptyList(), controlChanged = false, dnsRulesChanged = false, dnsSettingsChanged = false, latencyTestChanged = false, routeRulesChanged = rules,
            routeSettingsChanged = false, rulesMoved = false, subscriptionsChanged = false,
        ),
    )
}

/** Which events the last hour lists, where they lead, and which version is theirs. */
class LastHourTest {
    private fun place(p: Event.Payload, network: String? = "wifi") = LastHour.place(event(p, network = network)) { it == "direct" }

    private fun about(kind: ConclusionKind, about: ConclusionObject, args: Map<String, String>? = null) =
        place(Event.Payload.ConclusionStarted(sample.conclusions.first().copy(kind = kind, `object` = about, args = args)))

    private val sample = ConclusionSample.load(File(Repo.root, "apps/fixtures/conclusions"))

    @Test
    fun whatChangedTheConfigurationLeadsToItsVersions() {
        val o = overlay(3)
        listOf(
            Event.Payload.ConfigApplied(ConfigChange(generation = 4, source = HistorySource.Write)), Event.Payload.ProfileChanged(ProfileName("测试")),
            Event.Payload.OverlayAdded(o), Event.Payload.OverlayRemoved(o), Event.Payload.OverlayExpired(o), Event.Payload.OverlayInvalidated(OverlayInvalidation(overlay = o, reason = "gone")),
        ).forEach { assertEquals(it.kind, Place.Versions, place(it)) }
    }

    @Test
    fun theRestLeadsToWhatItIsAbout() {
        assertEquals(Place.Object(Target.Group("proxy")), place(Event.Payload.SelectorChanged(Selection(group = "proxy", member = "hk"))))
        assertEquals(Place.Home, place(Event.Payload.ModeChanged(ModeChange(mode = "global", previous = "rule"))))
        assertEquals(Place.Logs, place(Event.Payload.MemoryReclaimed(MemoryReclaim(freedBytes = 100, source = MemoryPressureSource.System))))
        assertEquals(Place.Object(Target.Network(SampleInsight.network.id)), place(Event.Payload.NetworkChanged(NetworkChanged(change = NetworkChangeKind.Started, network = SampleInsight.network))))
        assertEquals(Place.Logs, place(Event.Payload.NetworkChanged(NetworkChanged(change = NetworkChangeKind.Started))))
        val switched = GroupSwitch(group = "auto", member = "hk", network = Network.Tcp, reason = GroupSwitchReason.Probe)
        assertEquals(Place.Object(Target.Node("hk")), place(Event.Payload.GroupSwitched(switched)))
        assertEquals(Place.Object(Target.Network("wifi")), place(Event.Payload.GroupSwitched(switched.copy(member = "direct"))))
        assertEquals(Place.Object(Target.Group("auto")), place(Event.Payload.GroupSwitched(switched), network = null))
    }

    @Test
    fun aConclusionLeadsToItsObject() {
        val down = ConclusionKind.NodeDown
        assertEquals(Place.Object(Target.Node("hk")), about(down, ConclusionObject(ConclusionObjectKind.Node, "hk"), mapOf("group" to "proxy")))
        assertEquals(Place.Object(Target.Group("proxy")), about(ConclusionKind.GroupDown, ConclusionObject(ConclusionObjectKind.Group, "proxy")))
        assertEquals(Place.Object(Target.Service("example.com")), about(ConclusionKind.ServiceDown, ConclusionObject(ConclusionObjectKind.Site, "example.com")))
        assertEquals(Place.Object(Target.Network("wifi")), about(ConclusionKind.DnsSlow, ConclusionObject(ConclusionObjectKind.Network, "")))
        assertEquals(Place.App("com.example"), about(ConclusionKind.Slower, ConclusionObject(ConclusionObjectKind.App, "com.example")))
        assertEquals(Place.Logs, about(ConclusionKind.StateNotSaved, ConclusionObject(ConclusionObjectKind.Device, "")))
        assertEquals(Place.Connections, about(ConclusionKind.FlowLimit, ConclusionObject(ConclusionObjectKind.Device, "")))
        for (e in sample.timeline) assertTrue(LastHour.place(e).toString(), LastHour.place(e) != Place.Versions)
    }

    @Test
    fun theVersionIsTheOneTheEventMade() {
        val history = listOf(
            version(1, HistorySource.Startup), version(2, HistorySource.OverlayAdded, added = listOf(7)), version(3, HistorySource.OverlayAdded, added = listOf(7, 8)),
            version(4, HistorySource.OverlayExpired, added = listOf(8), ended = listOf(7)), version(5, HistorySource.Write, dropped = listOf(8)),
            version(6, HistorySource.ProfileSwitch, atMs = NOW - 90_000, profile = "测试", switched = true),
            version(7, HistorySource.ProfileSwitch, atMs = NOW, profile = "测试", switched = true),
        )
        fun of(p: Event.Payload) = LastHour.version(event(p), history)?.generation
        assertEquals(2L, of(Event.Payload.OverlayAdded(overlay(7))))
        assertEquals(3L, of(Event.Payload.OverlayAdded(overlay(8))))
        assertEquals(4L, of(Event.Payload.OverlayExpired(overlay(7))))
        assertEquals(4L, of(Event.Payload.OverlayRemoved(overlay(7))))
        assertEquals(5L, of(Event.Payload.OverlayInvalidated(OverlayInvalidation(overlay = overlay(8), reason = "gone"))))
        assertEquals(5L, of(Event.Payload.ConfigApplied(ConfigChange(generation = 5))))
        // The switch that came after the event is another one.
        assertEquals(6L, of(Event.Payload.ProfileChanged(ProfileName("测试"))))
        // What is no longer there is not taken for another.
        assertNull(of(Event.Payload.ConfigApplied(ConfigChange(generation = 9))))
        assertNull(of(Event.Payload.OverlayAdded(overlay(9))))
        assertNull(of(Event.Payload.ProfileChanged(ProfileName("日常"))))
    }

    /** A generation that changed nothing takes the place of the one before it, which it still tells of. */
    @Test
    fun aGenerationIsFoundByWhatMadeIt() {
        val history = listOf(version(3, HistorySource.Write), version(5, HistorySource.Write), version(7, HistorySource.HandBack))
        val expected = listOf(
            Triple(4L, HistorySource.Write, 5L), Triple(5L, HistorySource.Device, null), Triple(7L, HistorySource.Write, 7L), Triple(6L, HistorySource.Takeover, null),
            Triple(2L, HistorySource.Write, null), Triple(3L, HistorySource.Write, 3L), Triple(8L, HistorySource.Write, null), Triple(5L, null, 5L), Triple(4L, null, null),
        )
        for ((generation, source, found) in expected) assertEquals("$generation $source", found, ConfigText.made(history, generation, source)?.generation)
    }

    /** What was changed, and under it how; what the kernel has nothing of is as it was. */
    @Test
    fun aChangeOfTheConfigurationSaysWhatItChanged() {
        fun line(version: HistoryEntry?, source: HistorySource? = version?.source) =
            LastHour.lines(listOf(event(Event.Payload.ConfigApplied(ConfigChange(actor = "Android App", generation = 5, source = source)))), NOW, "wifi", history = listOfNotNull(version))
                .single().let { it.text to it.detail }
        val site = HistoryChange(
            change = HistoryVerb.Added, count = 1, kind = HistoryKind.Rule, names = emptyList(),
            rules = listOf(HistoryRule(count = 1, field = "domain", to = "proxy", values = listOf("dl.b.example"))),
        )
        fun made(source: HistorySource, items: List<HistoryChange> = listOf(site), rules: Boolean = true) =
            version(5, source, rules = rules).run { copy(actor = "Android App", changes = changes.copy(items = items)) }
        assertEquals("dl.b.example 改走 proxy" to "改了配置文件 · App", line(made(HistorySource.Write)))
        assertEquals("改成自定义" to "dl.b.example 改走 proxy · App", line(made(HistorySource.Takeover)))
        assertEquals("路由规则变了" to "订阅更新", line(version(5, HistorySource.ManagedUpdate)))
        // A switch is told by its own event; one that does not say it was a switch has only the version to.
        assertEquals("换成「测试」" to null, line(version(5, HistorySource.ProfileSwitch, profile = "测试", switched = true), source = null))
        val before = "配置已应用 · App" to null
        assertEquals(before, line(null, HistorySource.Write))
        assertEquals("nothing to tell", before, line(made(HistorySource.Write, items = emptyList(), rules = false)))
        assertEquals("made by another change", before, line(made(HistorySource.Rollback), HistorySource.Write))
        assertEquals("配置已应用 · 启动" to null, line(made(HistorySource.Startup)))
    }

    @Test
    fun theVersionIsListedWhereItBelongs() {
        val file = listOf(version(5, HistorySource.Write, NOW - 1_000), version(3, HistorySource.Startup, NOW - 9_000, rules = false), version(2, HistorySource.Write, NOW - 20_000))
        fun rows(asked: HistoryEntry?) = ConfigText.listed(file, 5, asked)
        assertEquals(listOf(5L, 2L), rows(null).map { it.entry.generation })
        assertTrue(rows(null).none { it.marked } && rows(null).first().current)
        // One that the list leaves out, as it changed nothing.
        assertEquals(listOf(false, true, false), rows(file[1]).map { it.marked })
        assertTrue(rows(file[1]).all { it.kept })
        // A temporary change is none of the file's, though numbered as one of them.
        val temporary = rows(version(5, HistorySource.OverlayAdded, NOW - 500, added = listOf(7)))
        assertEquals(listOf(5L, 5L, 2L), temporary.map { it.entry.generation })
        assertEquals(listOf(true, false, false), temporary.map { it.marked })
        assertEquals(listOf(false, true, true), temporary.map { it.kept })
        assertEquals(listOf(false, true, false), temporary.map { it.current })
    }

    @Test
    fun eachIsListedOnceAndOnlyOfThisNetworkAndHour() {
        val reclaimed = event(Event.Payload.MemoryReclaimed(MemoryReclaim(freedBytes = 1 shl 20, source = MemoryPressureSource.System)), network = "wifi", level = null)
        fun lines(vararg e: TimelineEntry, now: Long = NOW, network: String? = "wifi") = LastHour.lines(e.toList(), now, network)
        assertEquals(1, lines(reclaimed, reclaimed).size)
        assertEquals(0, lines(reclaimed.copy(level = ConclusionLevel.RecordOnly)).size)
        assertEquals(0, lines(reclaimed, network = "other").size)
        assertEquals(0, lines(reclaimed, now = reclaimed.atMs + LastHour.LENGTH_MS + 1).size)
        // A temporary change says what it is for, the configuration it was applied with does not.
        val told = lines(
            event(Event.Payload.OverlayAdded(overlay(7))), event(Event.Payload.ConfigApplied(ConfigChange(generation = 2, source = HistorySource.OverlayAdded))),
            event(Event.Payload.ConfigApplied(ConfigChange(generation = 1, source = HistorySource.Write)), atMs = NOW - 120_000),
        )
        assertEquals(2, told.size)
        assertTrue(told.first().text, told.first().text.startsWith("example.org 改走 直连"))
        // Nor does the one that was switched to.
        val switched = lines(
            event(Event.Payload.ConfigApplied(ConfigChange(generation = 2, source = HistorySource.ProfileSwitch))), event(Event.Payload.ProfileChanged(ProfileName("测试"))),
        )
        assertEquals(listOf("切到配置 测试"), switched.map { it.text })
    }

    @Test
    fun whatHoldsIsAmongTheNoticesAndWhatEndedIsHere() {
        val held = sample.conclusions.mapTo(mutableSetOf(), Conclusion::key)
        val lines = LastHour.lines(sample.timeline + sample.timeline, sample.nowMs, sample.networkId, held)
        assertTrue(lines.none { it.holding })
        assertEquals(sample.ended.map { it.endedMs }.sortedDescending(), lines.mapNotNull { it.endMs })
        assertTrue(lines.any { it.entry.ended == ConclusionEnd.Recovered })
    }
}

/** The last hour's sheet and where a tap in it leads, on the real activity. */
@RunWith(RobolectricTestRunner::class)
@Config(application = TestApplication::class, sdk = [36], qualifiers = "w411dp-h891dp-xxhdpi")
class LastHourPageTest {
    @get:Rule
    val compose = createEmptyComposeRule()

    private val app get() = ApplicationProvider.getApplicationContext<TestApplication>()
    private lateinit var models: PageModels

    private fun launch(vararg events: Event.Payload, page: String = "Home", history: List<HistoryEntry>? = null, body: (ActivityScenario<MainActivity>) -> Unit) {
        ActivityScenario.launch<MainActivity>(Intent(app, MainActivity::class.java).putExtra("onboarded", true).putExtra("start", true).putExtra("page", page)).use { s ->
            s.onActivity { models = ViewModelProvider(it)[PageModels::class.java] }
            compose.waitUntil(5_000) { compose.waitForIdle(); app.store.status.isOpen && app.store.loaded }
            val now = System.currentTimeMillis()
            app.sample!!.respond(Methods.insightTimeline.name, InsightTimeline(events.map { event(it, atMs = now - 60_000) }, now - 3_600_000, now))
            history?.let { app.sample!!.respond(Methods.configHistory.name, it) }
            body(s)
        }
    }

    private fun await(what: SemanticsMatcher) = compose.waitUntil(5_000) { compose.waitForIdle(); compose.onAllNodes(what).fetchSemanticsNodes().isNotEmpty() }

    private fun tap(what: SemanticsMatcher) {
        await(what and hasClickAction())
        compose.onAllNodes(what and hasClickAction()).onFirst().performSemanticsAction(SemanticsActions.OnClick)
        compose.waitForIdle()
    }

    /** Opens the hour, and there the event that says [text]. */
    private fun choose(text: String) {
        compose.runOnIdle { models.lastHour.show() }
        tap(hasText(text, substring = true))
        compose.waitUntil(5_000) { compose.waitForIdle(); !models.lastHour.shown }
    }

    private val rollback = hasText("回到这一版")

    /** A row of the versions: the marked one says so. */
    private val marked = isSelected() and SemanticsMatcher.keyNotDefined(SemanticsProperties.Role)

    @Test
    @Config(instrumentedPackages = ["own.hour1"])
    fun thePillOpensTheHour() = launch {
        val clock = hasContentDescription("近 1 小时")
        tap(clock or hasContentDescription("条提醒", substring = true))
        // Under what holds now, if there is any.
        if (!models.lastHour.shown) tap(hasText("近 1 小时"))
        assertTrue(models.lastHour.shown)
        await(hasText("近 1 小时暂无事件"))
    }

    @Test
    @Config(instrumentedPackages = ["own.hour2"])
    fun anAppliedConfigurationIsMarkedAmongTheVersions() = launch(Event.Payload.ConfigApplied(ConfigChange(actor = "Android App", generation = 49, source = HistorySource.Write))) {
        compose.runOnIdle { models.lastHour.show() }
        val line = hasText("新增 hk-ss", substring = true) and hasText("改了配置文件 · App")
        tap(line)
        compose.waitUntil(5_000) { compose.waitForIdle(); !models.lastHour.shown }
        await(hasText("版本记录"))
        await(marked)
        assertEquals(1, compose.onAllNodes(marked).fetchSemanticsNodes().size)
        assertTrue(compose.onAllNodes(marked).onFirst().isDisplayed())
        // Marked, not opened.
        assertEquals(0, compose.onAllNodes(rollback).fetchSemanticsNodes().size)
        tap(marked)
        await(rollback)
    }

    @Test
    @Config(instrumentedPackages = ["own.hour3"])
    fun oneThatIsGoneMarksNoOther() = launch(Event.Payload.ConfigApplied(ConfigChange(generation = 12, source = HistorySource.Write))) {
        choose("配置已应用")
        await(hasText("版本记录"))
        assertEquals(0, compose.onAllNodes(marked).fetchSemanticsNodes().size)
        assertEquals(0, compose.onAllNodes(rollback).fetchSemanticsNodes().size)
    }

    /** The list opens as far as it, and the page goes down to it. */
    @Test
    @Config(instrumentedPackages = ["own.hour8"])
    fun oneFurtherDownIsBroughtIntoView() {
        val now = System.currentTimeMillis()
        launch(Event.Payload.ConfigApplied(ConfigChange(generation = 5, source = HistorySource.Write)), history = (1L..40L).map { version(it, HistorySource.Write, now - 3_600_000 + it * 60_000) }) {
            choose("路由规则变了")
            await(marked)
            compose.waitUntil(5_000) { compose.waitForIdle(); compose.onAllNodes(marked).onFirst().isDisplayed() }
        }
    }

    /** It is none of the file's versions, so nothing goes back to it. */
    @Test
    @Config(instrumentedPackages = ["own.hour4"])
    fun aTemporaryChangeIsListedButCannotBeGoneBackTo() {
        val made = version(60, HistorySource.OverlayAdded, System.currentTimeMillis() - 60_000, added = listOf(7))
        launch(Event.Payload.OverlayAdded(overlay(7))) {
            app.sample!!.respond(Methods.configHistory.name, listOf(made))
            compose.runOnIdle { models.lastHour.show() }
            await(hasText("example.org 改走 直连", substring = true))
            tap(hasText("example.org 改走 直连", substring = true))
            await(marked)
            // The page reads the versions of the file, which are others.
            app.sample!!.respond(Methods.configHistory.name, listOf(version(52, HistorySource.Write, System.currentTimeMillis() - 3_000_000)))
            kotlinx.coroutines.runBlocking { models.config.load() }
            await(marked)
            tap(marked)
            await(hasText("时间"))
            assertEquals(0, compose.onAllNodes(rollback).fetchSemanticsNodes().size)
        }
    }

    @Test
    @Config(instrumentedPackages = ["own.hour5"])
    fun anotherConfigurationIsShownAndNotUsed() {
        val at = System.currentTimeMillis() - 90_000
        launch(Event.Payload.ProfileChanged(ProfileName("测试")), history = listOf(version(53, HistorySource.ProfileSwitch, at, "测试", switched = true), version(54, HistorySource.ProfileSwitch, at + 60_000, "日常", switched = true))) {
            choose("切到配置 测试")
            await(hasText("使用这份配置"))
            await(marked)
            assertFalse(Methods.profileSwitch.name in app.sample!!.calls)
            assertEquals("日常", app.store.profileName)
        }
    }

    @Test
    @Config(instrumentedPackages = ["own.hour6"])
    fun aChosenNodeLeadsToItsGroup() = launch(Event.Payload.SelectorChanged(Selection(group = "proxy", member = "hk-naive"))) {
        choose("换成 hk-naive")
        await(hasContentDescription("添加") or hasText("节点"))
        assertTrue(compose.onAllNodes(hasText("proxy", substring = true)).fetchSemanticsNodes().isNotEmpty())
        assertEquals(null, models.nodeFocus)
    }

    @Test
    @Config(instrumentedPackages = ["own.hour7"])
    fun theModeLeadsHomeAndWhatHasNoPageToTheLogs() = launch(
        Event.Payload.ModeChanged(ModeChange(mode = "global", previous = "rule")), Event.Payload.MemoryReclaimed(MemoryReclaim(freedBytes = 1 shl 20, source = MemoryPressureSource.System)),
        page = "Rules",
    ) {
        choose("换成全局")
        await(hasContentDescription("近 1 小时") or hasContentDescription("条提醒", substring = true))
        choose("空闲缓冲")
        await(hasText("日志"))
        await(hasContentDescription("返回"))
        assertEquals(0, compose.onAllNodes(hasText("发现")).fetchSemanticsNodes().size)
    }
}
