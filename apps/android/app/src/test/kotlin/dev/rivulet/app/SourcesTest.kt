package dev.rivulet.app

import dev.rivulet.app.logic.Catalog
import dev.rivulet.app.logic.Cleaning
import dev.rivulet.app.logic.CleaningStep
import dev.rivulet.app.logic.ConfigPatch
import dev.rivulet.app.logic.Format
import dev.rivulet.app.logic.ImportPlan
import dev.rivulet.app.logic.Phrase
import dev.rivulet.app.logic.RuleSetText
import dev.rivulet.app.logic.SelectionWhy
import dev.rivulet.app.logic.SourceEdit
import dev.rivulet.app.logic.currentMs
import dev.rivulet.app.logic.failure
import dev.rivulet.app.model.ConfigModel
import dev.rivulet.app.model.KernelStore
import dev.rivulet.app.model.SampleController
import dev.rivulet.app.model.SourcesModel
import dev.rivulet.app.model.typeLabel
import dev.rivulet.app.sample.SampleKernel
import dev.rivulet.app.ui.NodeScope
import dev.rivulet.app.ui.source
import dev.rivulet.control.Empty
import dev.rivulet.control.Methods
import dev.rivulet.control.Notice
import dev.rivulet.control.ProcessEffect
import dev.rivulet.control.ProcessStep
import dev.rivulet.control.ReasonCode
import dev.rivulet.control.RivuletJson
import dev.rivulet.control.RuleSetErrorKind
import dev.rivulet.control.RuleSetType
import dev.rivulet.control.SubscriptionChange
import dev.rivulet.control.SubscriptionNode
import dev.rivulet.control.SubscriptionStatus
import dev.rivulet.control.UserInfo
import dev.rivulet.control.configView
import dev.rivulet.control.json
import java.io.File
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.advanceUntilIdle
import kotlinx.coroutines.test.runTest
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class SourcesTest {
    private val now = 1_800_000_000_000L

    @Test
    fun cleaningStepsRoundTripAndSayWhatIsMissing() {
        val steps = listOf(
            ProcessStep.Exclude("倍率"),
            ProcessStep.Rename(listOf(dev.rivulet.control.RenameRule(pattern = "^🇭🇰 香港", replace = "HK"))),
            ProcessStep.Dedupe(true),
        )
        assertEquals(steps, steps.map(CleaningStep::of).map { it.step })
        assertEquals("缺正则", CleaningStep(CleaningStep.Kind.Include).problem)
        // Taken for another kind and back, it is as it was.
        for (step in steps.map(CleaningStep::of)) for (kind in CleaningStep.Kind.entries) assertEquals(step.step, step.of(kind).of(step.kind).step)
        assertEquals(1, CleaningStep(CleaningStep.Kind.Dedupe).of(CleaningStep.Kind.Rename).renames.size)
        assertNull(CleaningStep(CleaningStep.Kind.Sort).problem)
        // An edited step and the ones after it have no effect from the last run.
        val effects = listOf(ProcessEffect.Exclude(3), ProcessEffect.Dedupe(1), ProcessEffect.Dedupe(0))
        val draft = listOf(CleaningStep.of(steps[0]), CleaningStep(CleaningStep.Kind.Include, pattern = "HK"), CleaningStep.of(steps[2]))
        assertEquals(listOf(effects[0], null, null), Cleaning.effects(steps, draft, effects))
        assertEquals("^HK 01 \\(x2\\)$", Cleaning.exact("HK 01 (x2)"))
        assertEquals("新增 3 · 改名 1", Cleaning.change(SubscriptionChange(added = 3, name = "a", removed = 0, renamed = 1)))
        assertEquals("没有变化", Cleaning.change(SubscriptionChange(added = 0, name = "a", removed = 0, renamed = 0)))
    }

    @Test
    fun sourcesAreAddedRenamedAndRemovedEverywhere() {
        val file = json(
            "groups" to listOf(json("name" to "proxy", "members" to listOf("a"), "subscriptions" to listOf("airport"))),
            "subscriptions" to listOf(json("type" to "remote", "name" to "airport", "url" to "https://a.example/sub")),
            "rules" to listOf(json("domain" to listOf("x.example"), "to" to "airport")),
            "final" to "airport",
        )
        assertEquals("other", ImportPlan.sourceName("https://sub.other.example/x", setOf("airport")))
        assertEquals("10.0.2.2", ImportPlan.sourceName("http://10.0.2.2:8080/s", emptySet()))
        assertEquals("2001:db8::7", ImportPlan.sourceName("http://[2001:db8::7]/s", emptySet()))
        val added = ImportPlan.addNodes(file, ImportPlan.Nodes.Source("other", "https://sub.other.example/x"), "proxy", Catalog.empty, routes = false)
        val ops = ConfigPatch.ops(file, added)
        assertEquals("both the new source and the group taking it", 2, ops.size)
        val renamed = SourceEdit.replacing("airport", json("type" to "remote", "name" to "sub", "url" to "https://a.example/sub"), file)!!
        assertEquals(json("op" to "rename", "section" to "subscriptions", "name" to "airport", "to" to "sub"), renamed.first())
    }

    @Test
    fun profilesAreNamedAfterTheirFiles() {
        assertEquals("机场", ImportPlan.profileName("机场.jsonc", emptySet()))
        assertEquals("导入的配置", ImportPlan.profileName("默认.json", emptySet()))
        assertEquals("work 2", ImportPlan.profileName(".work.json", setOf("work")))
        assertEquals("日常 v1.2 副本 2", ImportPlan.profileName("日常 v1.2 副本.jsonc", setOf("日常 v1.2 副本")))
        assertTrue(ImportPlan.validProfileName("日常"))
        assertFalse(ImportPlan.validProfileName("a/b"))
    }

    @OptIn(ExperimentalCoroutinesApi::class)
    private fun TestScope.started(): Pair<SampleKernel, KernelStore> {
        val sample = SampleKernel(schema = Repo.configSchema, now = now)
        val store = KernelStore(sample, backgroundScope, clock = { now })
        store.start()
        SampleController(sample, clock = { now }).start()
        advanceUntilIdle()
        return sample to store
    }

    @OptIn(ExperimentalCoroutinesApi::class)
    @Test
    fun groupsSourcesAndWhyEachMemberIsChosen() = runTest(UnconfinedTestDispatcher()) {
        val (sample, store) = started()
        assertEquals(listOf("proxy", "udp", "auto", "airport"), store.groups)
        assertEquals("a source's group is shown with the source", listOf("proxy", "udp", "auto"), store.ownGroups)
        assertEquals("hk-naive", store.selected("auto"))
        assertFalse(store.isManual("auto"))
        assertEquals("HK 01", store.memberName("airport/HK 01"))
        assertEquals("Trojan", store.typeLabel("airport/HK 01"))
        assertEquals(listOf("airport"), store.subscriptions.map { it.name })
        assertEquals(SelectionWhy("沿用之前的选择"), SelectionWhy.of("proxy", store.facts))
        assertEquals(SelectionWhy("第一个成员", lost = "hk-naive"), SelectionWhy.of("udp", store.facts))
        assertEquals("第一个成员", SelectionWhy.of("airport", store.facts)?.text)

        sample.push(Notice.Payload.SubscriptionUpdated(SubscriptionChange(added = 2, name = "airport", removed = 0, renamed = 0)))
        advanceUntilIdle()
        assertEquals("新增 2", store.sourceChanges["airport"]?.let(Cleaning::change))
        store.updateSource("airport")
        advanceTimeBy(1_000)
        assertTrue("subscription.update" in sample.calls)
        assertTrue(store.sourceUpdating.isEmpty())
    }

    @OptIn(ExperimentalCoroutinesApi::class)
    @Test
    fun cleaningIsPreviewedThenWritten() = runTest(UnconfinedTestDispatcher()) {
        val (sample, store) = started()
        val model = SourcesModel(store, backgroundScope)
        model.open("airport", fresh = true)
        advanceUntilIdle()
        assertEquals(4, model.cleaning.size)
        assertFalse(model.cleaningEdited)
        // The saved steps show what the kernel's last run did.
        assertEquals(ProcessEffect.Exclude(3), model.effects("airport")[0])

        model.editCleaning(model.cleaning + CleaningStep(CleaningStep.Kind.Exclude, pattern = "^US"))
        advanceTimeBy(300)
        advanceUntilIdle()
        assertTrue(model.cleaningEdited)
        assertEquals(ProcessEffect.Exclude(1), model.effects("airport")[4])

        model.cleanNode("airport/JP 01", rename = false)
        advanceTimeBy(300)
        advanceUntilIdle()
        assertEquals(ProcessStep.Exclude("^JP 01$"), model.cleaning.last().step)

        model.saveCleaning()
        advanceUntilIdle()
        val written = sample.sent.last { it.first == Methods.configWrite.name }.second
        assertTrue(written, written.contains("subscriptions") && written.contains("^US"))
        assertNull(model.error)
    }

    /** The steps and the settings are changed side by side: saving one neither takes the other along
     * nor undoes it. */
    @OptIn(ExperimentalCoroutinesApi::class)
    @Test
    fun whatIsSavedOfASourceLeavesTheRestWaiting() = runTest(UnconfinedTestDispatcher()) {
        val (sample, store) = started()
        val model = SourcesModel(store, backgroundScope)
        model.open("airport", fresh = true)
        advanceUntilIdle()
        val step = CleaningStep(CleaningStep.Kind.Exclude, pattern = "^US")
        fun written() = sample.sent.last { it.first == Methods.configWrite.name }.second
        model.setSetting("update_interval", "3d")
        model.editCleaning(model.cleaning + step)
        // The file as it is once the steps are written.
        val view = configView { sample.call(Methods.configGet, it) }
        val source = JsonObject(model.sourceValue("airport")!! + ("process" to JsonArray(model.cleaning.map { RivuletJson.encodeToJsonElement(ProcessStep.serializer(), it.step) })))
        val config = JsonObject(view.file.config.jsonObject + ("subscriptions" to JsonArray(listOf(source))))
        sample.respond(Methods.configGet.name, view.copy(config = config, file = view.file.copy(config = config)))
        model.saveCleaning()
        advanceUntilIdle()
        assertTrue(written(), "^US" in written() && "3d" !in written())
        assertFalse(model.cleaningEdited)
        assertTrue(model.settingsEdited)
        model.editCleaning(model.cleaning.dropLast(1))
        model.saveSettings()
        advanceUntilIdle()
        assertTrue(written(), "^US" in written() && "3d" in written())
        assertFalse(model.settingsEdited)
        assertTrue(model.cleaningEdited)
        // Put back by hand it is no change.
        model.setSetting("update_interval", "1d")
        assertTrue(model.settingsEdited)
        model.setSetting("update_interval", "")
        assertFalse(model.settingsEdited)
        model.setSetting("url", "")
        model.discard()
        assertFalse(model.edited)
    }

    @OptIn(ExperimentalCoroutinesApi::class)
    @Test
    fun configurationsAndTheManagedProvider() = runTest(UnconfinedTestDispatcher()) {
        val (sample, store) = started()
        assertNull(store.managed)
        val model = ConfigModel(store, backgroundScope, UnconfinedTestDispatcher(testScheduler))
        model.load()
        assertEquals("日常", model.current)
        assertEquals(1, model.overlays.size)
        sample.provide()
        store.loadManaged()
        // A failed update is the kernel's conclusion (managed_failed); only the first download is the app's.
        assertNull(store.managed?.pending)
        assertNotNull(SampleKernel.managed(now, pending = true).pending)
        // Turned down, it stays the provider's.
        store.customize()
        advanceUntilIdle()
        store.takeoverRequest!!.answer(false)
        advanceUntilIdle()
        assertNotNull(store.managed)
        assertFalse(Methods.configTakeover.name in sample.calls)
        store.customize()
        advanceUntilIdle()
        store.takeoverRequest!!.answer(true)
        advanceUntilIdle()
        assertNull("taking over ends the management", store.managed)
    }

    /** The provider often answers with what it said before: the update shows all the same. */
    @OptIn(ExperimentalCoroutinesApi::class)
    @Test
    fun anUpdateWithoutNewsShows() = runTest(UnconfinedTestDispatcher()) {
        val (sample, store) = started()
        val now = System.currentTimeMillis()
        val old = SampleKernel.sourceStatus(now)
        sample.respond(Methods.subscriptionList.name, listOf(old))
        store.loadSubscriptions()
        assertEquals("3 小时前更新", store.source(NodeScope.Source("airport"))?.caption)
        sample.respond(Methods.subscriptionUpdate.name, old.copy(checkedMs = now))
        store.updateSource("airport")
        assertEquals("seen to be asked", "正在更新", store.source(NodeScope.Source("airport"))?.caption)
        advanceTimeBy(1_000)
        assertEquals("刚刚更新", store.source(NodeScope.Source("airport"))?.caption)
        // One that failed is as old as what it has.
        assertEquals(old.updatedMs, old.copy(checkedMs = now, error = "timeout").currentMs)
        assertEquals(old.updatedMs, SampleKernel.managed(now).copy(updatedAtMs = old.updatedMs).currentMs)
        assertEquals(now, SampleKernel.managed(now).copy(failure = null, checkedAtMs = now).currentMs)
    }

    /** Nothing else tells of the nodes an update brings: no configuration is applied for it. */
    @OptIn(ExperimentalCoroutinesApi::class)
    @Test
    fun anUpdatedSubscriptionBringsItsNodes() = runTest(UnconfinedTestDispatcher()) {
        val (sample, store) = started()
        val state = sample.call(Methods.stateGet, Empty())
        val proxy = state.groups.getValue("proxy")
        sample.respond(Methods.stateGet.name, state.copy(groups = state.groups + ("proxy" to proxy.copy(members = proxy.members + "sg-9")), subscriptions = mapOf("airport" to listOf(SubscriptionNode(name = "sg-9", protocol = "trojan")))))
        sample.push(Notice.Payload.SubscriptionUpdated(SubscriptionChange(added = 1, name = "airport", removed = 0, renamed = 0)))
        advanceUntilIdle()
        assertEquals(listOf("sg-9"), store.nodesOf("airport"))
        assertTrue("sg-9" in store.members("proxy"))
    }

    /** As the panel of the provider counts it, and the end marked in the week before it. */
    @Test
    fun whatIsLeftAndUntilWhen() {
        assertEquals("150 GB" to 0.75, Cleaning.allowance(UserInfo(download = 50L shl 30, total = 200L shl 30)))
        assertEquals(listOf("1000 GB", "1.00 TB"), listOf(1000L, 1024L).map { Format.plan(it shl 30) })
        val now = 1_797_249_600_000
        fun ending(days: Double) = Cleaning.ending(UserInfo(expire = now / 1000 + (days * 86_400).toLong()), now)
        assertEquals("${Format.date(now + 8 * 86_400_000L)} 到期" to false, ending(8.0))
        assertEquals("6 天后到期" to true, ending(6.0))
        assertEquals("4 天后到期" to true, ending(3.2))
        assertEquals("5 小时后到期" to true, ending(5.0 / 24))
        assertEquals("订阅已到期" to true, ending(-1.0))
        assertNull(Cleaning.ending(UserInfo(), now))
        assertNull(Cleaning.ending(null, now))
    }

    /** What to do about a failure is a button in the card; all of it is said in the details. */
    @Test
    fun aFailureInAFewWordsAndInFull() {
        val refused = SampleKernel.sources(0).first()
        assertEquals("服务器拒绝访问（HTTP 401） · 检查网址是否完整、有没有过期", refused.failure)
        assertEquals("服务器拒绝访问", RuleSetText.briefly(refused.failure))
        assertEquals("下载超时", RuleSetText.briefly(SampleKernel.managed(0).failure!!.failure))
        // An older kernel gives no code, or not even the kind.
        assertEquals("连不上", refused.copy(code = null, category = RuleSetErrorKind.Connect).failure)
        assertEquals("原因不明", refused.copy(code = null, category = null, error = null).failure)
        assertTrue(RuleSetText.blamesAddress(refused.code))
        assertFalse(RuleSetText.blamesAddress(ReasonCode.DownloadTimeout))
        assertFalse(RuleSetText.blamesAddress(null))
    }

    /** The cases that every client keeps to. */
    @Test
    fun whatIsMeantAsAnAddressIsOneOrSaysWhatItLacks() {
        val file = generateSequence(File("").absoluteFile) { it.parentFile }.map { File(it, "cases/addresses.json") }.first { it.exists() }
        val cases = Json.parseToJsonElement(file.readText()).jsonObject.getValue("cases").jsonArray.map { it.jsonObject }
        assertTrue(cases.isNotEmpty())
        for (case in cases) {
            fun said(key: String) = case[key]?.jsonPrimitive?.content
            val text = said("text")!!
            assertEquals(text, said("address"), ImportPlan.address(text))
            assertEquals(text, said("broken"), ImportPlan.brokenAddress(text))
            if (said("address") != null || said("problem") != null) assertEquals(text, said("problem"), ImportPlan.addressProblem(text))
        }
    }

    /** While one is typed there is nothing to say of it yet. */
    @Test
    fun anAddressOnlyBegunIsNoProblem() {
        for (begun in listOf("", "htt", "https:", "https://")) assertNull(begun, ImportPlan.addressProblem(begun))
        assertEquals(Phrase.reason("import.invalid_url"), ImportPlan.addressProblem("airport"))
        assertEquals("https:// 后面缺域名", ImportPlan.brokenAddress("https://"))
    }
}
