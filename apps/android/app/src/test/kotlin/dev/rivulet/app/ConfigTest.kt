package dev.rivulet.app

import android.net.Uri
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshots.Snapshot
import dev.rivulet.app.logic.Catalog
import dev.rivulet.app.logic.cachedDownload
import dev.rivulet.app.logic.failed
import dev.rivulet.control.ReasonCode
import dev.rivulet.app.logic.ConfigText
import dev.rivulet.app.logic.ImportPlan
import dev.rivulet.app.logic.Profile
import dev.rivulet.app.logic.Phrase
import dev.rivulet.app.model.ConfigEditor
import dev.rivulet.app.model.ConfigImport
import dev.rivulet.app.model.ConfigModel
import dev.rivulet.app.model.FirstProfile
import dev.rivulet.app.model.ImportFiles
import dev.rivulet.app.model.ImportModel
import dev.rivulet.app.model.KernelStore
import dev.rivulet.app.model.LinkCalls
import dev.rivulet.app.model.OfflineLinks
import dev.rivulet.app.model.SampleController
import dev.rivulet.app.sample.SampleImport
import dev.rivulet.app.sample.SampleKernel
import dev.rivulet.app.sample.SampleLinks
import dev.rivulet.app.ui.previewLine
import dev.rivulet.app.ui.whileUsed
import dev.rivulet.control.ConfigImportFormat
import dev.rivulet.control.ConfigImportInput
import dev.rivulet.control.Empty
import dev.rivulet.control.ErrorCode
import dev.rivulet.control.FileLayer
import dev.rivulet.control.GroupKind
import dev.rivulet.control.GroupStatus
import dev.rivulet.control.HistoryChange
import dev.rivulet.control.HistoryChanges
import dev.rivulet.control.HistoryEntry
import dev.rivulet.control.HistoryKind
import dev.rivulet.control.HistoryLayer
import dev.rivulet.control.HistoryOverlay
import dev.rivulet.control.HistoryRule
import dev.rivulet.control.HistoryRuleNote
import dev.rivulet.control.HistorySource
import dev.rivulet.control.HistoryVerb
import dev.rivulet.control.Methods
import dev.rivulet.control.NewProfile
import dev.rivulet.control.RenameProfile
import dev.rivulet.control.RivuletJson
import dev.rivulet.control.RpcException
import dev.rivulet.control.RuleSetType
import dev.rivulet.control.SubscriptionStatus
import dev.rivulet.control.UserInfo
import dev.rivulet.control.WritePatch
import dev.rivulet.control.array
import dev.rivulet.control.call
import dev.rivulet.control.get
import dev.rivulet.control.json
import dev.rivulet.control.string
import java.io.File
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.async
import kotlinx.coroutines.test.StandardTestDispatcher
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.advanceUntilIdle
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

@OptIn(ExperimentalCoroutinesApi::class)
class ConfigTest {
    private val now = 1_800_000_000_000L
    private val catalog = Catalog.of(Repo.configSchema)
    private val clash = SampleImport.preview(ConfigImportInput(url = "https://sub.example.com/clash"))

    /** The files and the embedded kernel, standing in: whatever is checked has a tun inbound. */
    private class Files(var converted: FirstProfile? = null) : ImportFiles {
        val requests = mutableListOf<ConfigImportInput>()

        override fun readText(uri: Uri) = error("no files here")

        override fun check(name: String, text: String) = ConfigImport.Checked.Ok(name, text, vpn = true)

        override fun convert(input: ConfigImportInput): FirstProfile {
            requests += input
            return converted ?: error("下载失败")
        }
    }

    private fun TestScope.io() = UnconfinedTestDispatcher(testScheduler)

    private fun TestScope.started(): Pair<SampleKernel, KernelStore> {
        val sample = SampleKernel(schema = Repo.configSchema, now = now)
        val store = KernelStore(sample, backgroundScope, clock = { now })
        store.start()
        SampleController(sample, clock = { now }).start()
        advanceUntilIdle()
        return sample to store
    }

    @Test
    fun aConvertedConfigurationIsCountedWithWhatItSkipped() {
        val c = ImportPlan.counts(clash, catalog)
        assertEquals(ImportPlan.Counts(nodes = 7, groups = 3, sources = 0, rules = 24, skipped = 3), c)
        assertFalse(ImportPlan.nodesOnly(c))
        assertTrue(ImportPlan.nodesOnly(ImportPlan.Counts(nodes = 3)))
        // The geographic rule is listed once, with the rule it was.
        val lines = ImportPlan.skippedLines(clash)
        assertEquals(listOf("节点", "规则", "SRC-GEOIP,CN"), lines.map { it.kind })
        assertEquals(listOf("香港 09", "/rules/25", "/rules/26"), lines.map { it.name })
        assertEquals(listOf("协议不支持 · ssr", "不支持", "不能按来源地区匹配"), lines.map { it.reason })
        assertEquals("the source's region cannot be matched", lines.last().help)
        val links = ImportPlan.skippedLines(SampleImport.nodes("ss://a#A\nvmess://b").skipped)
        assertEquals(listOf("#2"), links.map { it.name })
        assertEquals("协议不支持", links.single().reason)
    }

    @Test
    fun importingKeepsThisDevicesSectionsAndDropsTheProvider() {
        val file = json(
            "managed" to json("url" to "https://old.example"),
            "endpoints" to listOf(json("name" to "ts", "type" to "tailscale")),
            "nodes" to listOf(json("name" to "old", "type" to "naive")),
            "dns" to json("servers" to listOf<Any>()),
        )
        val next = ImportPlan.importOnce(file, clash.fragment)
        assertNull(next["managed"])
        assertNull("a fragment without DNS takes it away", next["dns"])
        assertEquals("ts", next["endpoints"].array!!.single()["name"].string)
        assertEquals(7, next["nodes"].array!!.size)
        assertEquals("节点选择", next["final"].string)
    }

    @Test
    fun nodesGoIntoAGroupAndPrivateAddressesGoDirect() {
        val file = json("groups" to listOf(json("name" to "proxy", "members" to listOf("a"))), "nodes" to listOf(json("name" to "a", "type" to "naive")))
        val list = ImportPlan.Nodes.List(listOf(json("name" to "a", "type" to "naive"), json("name" to "b", "type" to "naive")))
        assertEquals(listOf("导入的节点", "proxy"), ImportPlan.groupChoices(list, listOf("proxy"), Profile.names(file)))
        val added = ImportPlan.addNodes(file, list, "节点", catalog)
        assertEquals(listOf("a", "a-2", "b"), added["nodes"].array!!.map { it["name"].string })
        assertEquals(listOf("a-2", "b"), added["groups"].array!!.last()["members"].array!!.map { it.string })
        assertEquals(ImportPlan.PRIVATE_RULE, added["rules"].array!!.first()["name"].string)
        assertEquals("direct", added["rules"].array!!.first()["to"].string)
        assertEquals("节点", added["final"].string)
        // A source into an existing group: the group takes the source.
        val source = ImportPlan.Nodes.Source("airport", "https://sub.example.com/a")
        assertEquals(listOf("airport", "proxy"), ImportPlan.groupChoices(source, listOf("proxy", "airport"), Profile.names(file)))
        val withSource = ImportPlan.addNodes(file, source, "proxy", catalog)
        assertEquals(listOf("airport"), withSource["groups"].array!!.single()["members"].array!!.mapNotNull { it["subscription"].string })
        assertEquals("remote", withSource["subscriptions"].array!!.single()["type"].string)
    }

    @Test
    fun importedGroupUsesFreeNamesAndKeepsRouting() {
        val base = json(
            "nodes" to listOf(json("name" to "导入的节点")),
            "endpoints" to listOf(json("name" to "导入的节点-2")),
            "subscriptions" to listOf(json("name" to "导入的节点-3")),
            "groups" to listOf(json("name" to "导入的节点-4", "members" to listOf("direct"))),
            "final" to "导入的节点-4",
        )
        val nodes = ImportPlan.Nodes.List(listOf("Node", "Узел", "导入的节点-5", "导入的节点").map { json("name" to it, "type" to "tsubasa") })
        val choices = ImportPlan.groupChoices(nodes, listOf("导入的节点-4"), Profile.names(base))
        assertEquals(listOf("导入的节点-6", "导入的节点-4"), choices)
        for (group in choices) {
            val added = ImportPlan.addNodes(base, nodes, group, catalog)
            val names = listOf("Node", "Узел", "导入的节点-5", if (group == choices.first()) "导入的节点-7" else "导入的节点-6")
            assertEquals(names, Profile.nodes(added).drop(1).map(Profile::name))
            assertEquals((if (group == choices.first()) emptyList() else listOf("direct")) + names, Profile.members(Profile.group(group, added)!!))
            assertEquals(base["final"], added["final"])
            assertNull(added["rules"])
        }
    }

    private val nothing = HistoryChanges(
        controlChanged = false, dnsRulesChanged = false, dnsSettingsChanged = false, items = emptyList(), latencyTestChanged = false,
        routeRulesChanged = false, routeSettingsChanged = false, rulesMoved = false, subscriptionsChanged = false,
    )

    @Test
    fun aVersionSaysWhoMadeItAndEverythingItChanged() {
        fun entry(actor: String?, source: HistorySource?, changed: List<HistoryLayer>? = null) = HistoryEntry(
            actor = actor, appliedAtMs = now, changed = changed, source = source, generation = 7,
            changes = nothing.copy(
                items = listOf(
                    HistoryChange(change = HistoryVerb.Added, count = 1, kind = HistoryKind.Node, names = listOf("hk-2")),
                    HistoryChange(change = HistoryVerb.Added, count = 1, kind = HistoryKind.Rule, names = listOf("ads")),
                ),
                routeRulesChanged = true,
            ),
        )
        assertEquals("App", ConfigText.who(entry("Android App", HistorySource.Write)))
        assertEquals("命令行", ConfigText.who(entry("rivulet config apply", HistorySource.Apply)))
        assertEquals("命令行", ConfigText.who(entry("SIGHUP", HistorySource.Apply)))
        assertEquals("面板", ConfigText.who(entry("alice", HistorySource.Write).copy(account = "alice")))
        // The kernel's own names repeat the source.
        assertNull(ConfigText.who(entry("startup", HistorySource.Startup)))
        assertNull(ConfigText.who(entry("managed provider", HistorySource.ManagedUpdate)))
        assertNull(ConfigText.who(entry("rollback to 3", HistorySource.Rollback)))
        assertNull(ConfigText.who(entry("expiry", HistorySource.OverlayExpired)))
        assertEquals(listOf("新增 hk-2", "加了 1 条规则", "本机设置变了"), ConfigText.changeLines(entry(null, HistorySource.Device, listOf(HistoryLayer.Device))))
    }

    /** A removed node source that brought no node changes no component, and is a change. */
    @Test
    fun aVersionThatChangedNoComponentIsListedWithWhatItChanged() {
        fun entry(generation: Long, changes: HistoryChanges, changed: List<HistoryLayer>? = null) =
            HistoryEntry(appliedAtMs = now, changed = changed, changes = changes, generation = generation)
        val notes = listOf(HistoryRuleNote(first = 0, last = 0), HistoryRuleNote(first = 1, last = 3), HistoryRuleNote(below = true, first = 4, last = 5))
        assertEquals(listOf("改了第 1 条规则的注释", "改了第 2 至 4 条规则的小标题", "改了第 5 至 6 条规则下面的注释"), ConfigText.changeLines(entry(5, nothing.copy(ruleNotes = notes))))
        val sources = entry(2, nothing.copy(subscriptionsChanged = true))
        val test = entry(3, nothing.copy(latencyTestChanged = true))
        val device = entry(4, nothing, listOf(HistoryLayer.Device))
        assertEquals("节点来源变了", ConfigText.changes(sources))
        assertEquals(listOf("节点来源变了"), ConfigText.changeLines(sources))
        assertEquals("测速设置变了", ConfigText.changes(test))
        assertEquals("本机设置变了", ConfigText.changes(device))
        assertEquals(listOf(sources, test, device, entry(6, nothing)), ConfigText.history(listOf(entry(1, nothing), sources, test, device, entry(5, nothing), entry(6, nothing)), current = 6))
    }

    /** A change is found by its number, also when what it made is listed with the next. */
    @Test
    fun aVersionIsFoundByTheChangeThatMadeIt() {
        fun entry(generation: Long) = HistoryEntry(appliedAtMs = now, changes = nothing, generation = generation)
        val newestFirst = listOf(entry(9), entry(6), entry(4))
        assertEquals(6L, ConfigText.version(newestFirst, 6)?.generation)
        assertEquals(6L, ConfigText.version(newestFirst, 5)?.generation)
        assertNull("not read yet", ConfigText.version(newestFirst, 10))
    }

    /** Whose the rules became is what its source says, listed though no rule differs. */
    @Test
    fun aVersionThatHandedTheRulesOverSaysNoMoreThanThat() {
        fun made(source: HistorySource, rules: Boolean = false) =
            HistoryEntry(appliedAtMs = now, source = source, changes = nothing.copy(routeRulesChanged = rules), generation = 2)
        val taken = made(HistorySource.Takeover)
        assertEquals("改成自定义", ConfigText.source(taken.source))
        assertNull(ConfigText.changes(taken))
        assertEquals(emptyList<String>(), ConfigText.changeLines(taken))
        assertEquals(listOf(taken), ConfigText.history(listOf(taken), current = 3))
        assertEquals("路由规则变了", ConfigText.changes(made(HistorySource.HandBack, rules = true)))
    }

    /** Which rule, how many nodes a source brought, and what a temporary change was for. */
    @Test
    fun aVersionSaysWhichRuleAndHowManyNodes() {
        fun rules(change: HistoryVerb, vararg rules: HistoryRule) =
            HistoryChange(change = change, count = rules.size.toLong(), kind = HistoryKind.Rule, names = emptyList(), rules = rules.toList())
        fun made(source: HistorySource, vararg items: HistoryChange) =
            HistoryEntry(appliedAtMs = now, source = source, changes = nothing.copy(items = items.toList(), routeRulesChanged = true), generation = 2)
        val site = HistoryRule(count = 1, field = "domain_suffix", name = "临时：ycombinator.com", to = "direct", values = listOf("ycombinator.com"))
        val nodes = HistoryChange(change = HistoryVerb.Added, count = 1, kind = HistoryKind.Subscription, names = listOf("远山网络"), nodes = 6)
        assertEquals("加了「远山网络」的 6 个节点，ycombinator.com 改走 直连", ConfigText.changes(made(HistorySource.Takeover, nodes, rules(HistoryVerb.Added, site))))
        val gone = rules(HistoryVerb.Removed, HistoryRule(count = 5, field = "domain", values = listOf("a.example", "b.example")))
        assertEquals("去掉 a.example、b.example 等 5 个的规则", ConfigText.changes(made(HistorySource.Write, gone)))
        // The line counts many, the version's own page lists them.
        val many = rules(HistoryVerb.Added, site, HistoryRule(count = 1, field = "port", rejects = true, values = listOf("25")), HistoryRule(name = "ads", to = "proxy"))
        assertEquals("加了 3 条规则", ConfigText.changes(made(HistorySource.Write, many)))
        assertEquals(listOf("ycombinator.com 改走 直连", "拦截 端口 25", "ads 改走 proxy"), ConfigText.changeLines(made(HistorySource.Write, many)))

        val switched = HistoryEntry(appliedAtMs = now, source = HistorySource.ProfileSwitch, changes = nothing, generation = 3, profile = "小舟云", switched = true)
        assertEquals("换成「小舟云」", ConfigText.changes(switched))
        assertEquals(listOf(switched), ConfigText.history(listOf(switched), current = 4))
        val note = HistoryOverlay(count = 1, id = 1, note = "ycombinator.com 改走 直连", ops = emptyList())
        assertEquals("ycombinator.com 改走 直连", ConfigText.changes(made(HistorySource.OverlayAdded, rules(HistoryVerb.Added, site)).copy(overlays = listOf(note))))
        assertEquals("ycombinator.com 改走 直连", ConfigText.changes(HistoryEntry(appliedAtMs = now, source = HistorySource.OverlayRemoved, changes = nothing, generation = 3, ended = listOf(note))))
    }

    /** The list names a few and counts the rest. */
    @Test
    fun manyNodesAreCounted() {
        val names = (1..8).map { "n$it" }
        val entry = HistoryEntry(
            appliedAtMs = now, generation = 2,
            changes = nothing.copy(items = listOf(HistoryChange(change = HistoryVerb.Added, count = 320, kind = HistoryKind.Node, names = names))),
        )
        assertEquals("新增 n1、n2、n3 等 320 个", ConfigText.changes(entry))
        assertEquals(listOf("新增 n1、n2、n3、n4、n5、n6、n7、n8 等 320 个"), ConfigText.changeLines(entry))
    }

    /** A configuration larger than a page is read whole. */
    @Test
    fun aConfigurationComesInPages() = runTest {
        val (sample, _) = started()
        val view = sample.call(Methods.configGet)
        val large = view.copy(file = view.file.copy(text = "香港 😀 \"1\"\n".repeat(2000)))
        sample.respond(Methods.configGet.name, large)
        val before = sample.calls.size
        assertEquals(large, sample.call(Methods.configGet))
        assertTrue(sample.calls.size - before > 3)
    }

    @Test
    fun aFileEditedOutsideIsNotAChangeForItsLastNewline() {
        assertFalse(ConfigText.fileChanged("{}\n", "{}"))
        assertTrue(ConfigText.fileChanged("{\"final\":\"direct\"}", "{}"))
        assertEquals("proxy", ConfigText.parse("{\n  // a comment\n  \"final\": \"proxy\",\n}")!!["final"].string)
        assertEquals("sub.example.com", ConfigText.contents(ConfigText.parse(SampleImport.profileText("机场A")), catalog).managed)
        // What a subscription brought is the configuration's too.
        val own = ConfigText.parse("""{"nodes":[{"name":"a","type":"socks5"}],"subscriptions":[{"name":"shop"},{"name":"more"}]}""")
        assertEquals(8, ConfigText.contents(own, catalog) { if (it == "shop") 7 else 0 }.nodes)
        // Who supplies the whole of one is where its nodes come from.
        val given = ConfigText.contents(own, catalog, provider = "机场A")
        assertEquals(3 to "机场A", given.sources to given.provider)
    }

    @Test
    fun theFileOnDiskIsPlannedAndApplied() = runTest(UnconfinedTestDispatcher()) {
        val (sample, store) = started()
        val disk = File.createTempFile("config", ".jsonc").apply { writeText("{\n  \"final\": \"direct\"\n}\n") }
        try {
            val view = store.connection.call(Methods.configGet)
            sample.respond(Methods.configGet.name, view.copy(file = FileLayer(config = view.file.config, fromFile = true, path = disk.path, profile = "日常", text = disk.readText())))
            val model = ConfigModel(store, backgroundScope, io())
            model.load()
            assertFalse(model.changedOutside)
            disk.writeText("{\n  \"final\": \"proxy\"\n}\n")
            model.checkDisk()
            assertTrue(model.changedOutside)
            assertEquals(52L, model.outsidePlan?.baseGeneration)
            model.applyOutside()
            advanceUntilIdle()
            assertNull(store.actionError)
            val applied = sample.sent.last { it.first == Methods.configApply.name }.second
            // A named profile inherits the kernel's base; its own folder is not the base.
            assertTrue(applied, applied.contains("proxy") && !applied.contains(disk.parent))
        } finally {
            disk.delete()
        }
    }

    @Test
    fun reapplyingAfterRollbackRequiresTheSameFileAndPreview() = runTest(UnconfinedTestDispatcher()) {
        val (sample, store) = started()
        val disk = File.createTempFile("rollback", ".jsonc").apply { writeText("""{"final":"direct"}""") }
        try {
            val view = store.connection.call(Methods.configGet)
            sample.respond(Methods.configGet.name, view.copy(file = FileLayer(config = view.file.config, fromFile = false, path = disk.path, profile = "日常")))
            val model = ConfigModel(store, backgroundScope, io())
            model.load()
            assertTrue(model.runningFromMemory)
            assertEquals(disk.readText(), model.fileText)
            disk.writeText("""{"final":"block"}""")
            model.applyOutside()
            advanceUntilIdle()
            assertFalse(Methods.configApply.name in sample.calls)
            model.applyOutside()
            advanceUntilIdle()
            val sent = sample.sent.single { it.first == Methods.configApply.name }.second
            assertTrue(sent.contains("block") && sent.contains("base_generation"))
            assertFalse(Methods.configWrite.name in sample.calls)
        } finally {
            disk.delete()
        }
    }

    @Test
    fun aTextIsCheckedWhileItIsEditedAndWrittenOnlyOverTheOneOpened() = runTest(UnconfinedTestDispatcher()) {
        val (sample, store) = started()
        val model = ConfigModel(store, backgroundScope, io())
        val editor = ConfigEditor(model, backgroundScope)
        // One not in use, of a kernel that runs.
        val name = store.connection.call(Methods.profileList).first { !it.current && it.source == null }.name
        sample.spoil(name, "{\n  \"final\": \"nowhere\"\n}", "nowhere")
        val other = ConfigModel(KernelStore(name, store, backgroundScope), backgroundScope, io())
        val broken = ConfigEditor(other, backgroundScope)
        other.load()
        assertFalse(other.loaded)
        broken.open()
        assertEquals(listOf(ConfigText.Problem(2, 13, "/final: unknown outbound")), broken.problems)
        broken.edit("{\n\n  \"final\": \"nowhere\"\n}")
        assertTrue(broken.checking)
        advanceTimeBy(1_000)
        assertEquals(3, broken.problems.single().line)
        assertFalse(broken.ready)
        broken.edit("""{"final":"direct"}""")
        advanceTimeBy(1_000)
        assertTrue(broken.ready)
        var done = false
        broken.save { done = true }
        advanceTimeBy(1_000)
        assertTrue(done && other.loaded && other.wrong.isEmpty())
        val sent = sample.sent.last { it.first == Methods.configWrite.name }.second
        assertTrue(sent, sent.contains("\"profile\":\"$name\"") && Regex("\"base_sha256\":\"[0-9a-f]{64}\"") in sent)

        // The one that runs: over the version it was opened at, and a refusal keeps what was typed.
        val view = store.connection.call(Methods.configGet)
        sample.respond(Methods.configGet.name, view.copy(file = view.file.copy(text = """{"final":"proxy"}""", path = "/tmp/none.jsonc", fromFile = true)))
        sample.respond(Methods.managedStatus.name, "none")
        model.load()
        editor.open()
        assertEquals("""{"final":"proxy"}""", editor.draft)
        editor.edit("""{"final":"block"}""")
        advanceTimeBy(1_000)
        sample.fail(Methods.configWrite.name, RpcException(ErrorCode.FILE_CHANGED, "changed"))
        editor.save { error("not saved") }
        advanceTimeBy(1_000)
        assertEquals("文件在别处改过，没有覆盖", editor.error)
        assertEquals("""{"final":"block"}""", editor.draft)
        editor.open()
        assertTrue("a new read does not take the changes", editor.changed)
        editor.revert()
        assertFalse(editor.changed)
        assertNull(editor.error)
    }

    @Test
    fun aPlaceTheKernelNamesIsFoundInTheText() {
        val text = "ab\n\ncde"
        assertEquals(1, ConfigText.offset(text, 1, 2))
        assertEquals(3, ConfigText.offset(text, 2, 9))
        assertEquals(6, ConfigText.offset(text, 3, 3))
        assertEquals("past the end", text.length, ConfigText.offset(text, 9, 1))
    }

    /** The sample kernel stopped, with what answers for it; [configurations] on the phone. */
    private fun TestScope.stopped(vararg configurations: String): Pair<SampleKernel, KernelStore> {
        val sample = SampleKernel(schema = Repo.configSchema, now = now)
        val store = KernelStore(sample, backgroundScope, clock = { now })
        sample.links.profiles = configurations.toList()
        store.stopped = LinkCalls(
            store,
            object : OfflineLinks by sample.links {
                override fun answer(method: String, params: String): String {
                    if (method == Methods.profileCreate.name) created += RivuletJson.decodeFromString(NewProfile.serializer(), params)
                    return sample.links.answer(method, params)
                }
            },
            io(),
        )
        return sample to store
    }

    /** Among all nodes, a source's and the provider's a tap is for the group most goes by, or the
     * first other one that has the node and lets the user choose. */
    @Test
    fun aNodeOutsideOfAGroupIsForTheOneMostGoesBy() = runTest(UnconfinedTestDispatcher()) {
        val (sample, store) = started()
        val state = store.runtime!!
        sample.respond(
            Methods.stateGet.name,
            state.copy(
                selectors = state.selectors + ("video" to "hk-naive"),
                groups = state.groups.orEmpty() + ("video" to GroupStatus(inUse = true, kind = GroupKind.Selector, manual = true, members = listOf("hk-naive", "airport/only"), tcp = "hk-naive")) + ("auto" to GroupStatus(inUse = true, kind = GroupKind.Fallback, manual = false, members = listOf("hk-naive", "spare"), tcp = "hk-naive")),
            ),
        )
        store.loadState()
        assertEquals("proxy", store.choice("hk-naive"))
        assertTrue(store.chosen("tokyo-naive", null) && !store.chosen("hk-naive", null))
        assertEquals("video", store.choice("airport/only"))
        assertFalse(store.chosen("airport/only", null))
        store.select("video", "airport/only")
        advanceUntilIdle()
        assertTrue(store.chosen("airport/only", null) && store.chosen("airport/only", "video"))
        assertNull("only a group that picks its own has it", store.choice("spare"))
    }

    /** Only the configuration the kernel starts with has nodes chosen, and can have others. */
    @Test
    fun aNodeChosenWithoutTheKernelIsKeptForTheNextStart() = runTest(UnconfinedTestDispatcher()) {
        val (sample, live) = stopped("日常", "测试")
        live.loadStopped()
        advanceUntilIdle()
        assertEquals("日常", live.profileName)
        val store = KernelStore("日常", live, backgroundScope)
        store.loadConfig()
        assertTrue(store.picks && !store.runs)
        assertEquals("tokyo-naive", store.selected("proxy"))
        assertEquals("proxy", store.choice("hk-naive"))
        assertNull("no group has it", store.choice("missing"))
        assertNull("none measured, none in use", store.selected("auto"))
        store.select("proxy", "hk-naive")
        advanceUntilIdle()
        assertEquals("hk-naive", store.selected("proxy"))
        val again = KernelStore("日常", live, backgroundScope)
        again.loadConfig()
        assertEquals("hk-naive", again.selected("proxy"))

        // One it does not take is not shown as if it had.
        sample.fail(Methods.selectorSelect.name, RpcException(ErrorCode.UNREACHABLE, "disk full"))
        store.select("proxy", "tokyo-naive")
        advanceUntilIdle()
        assertEquals("hk-naive", store.selected("proxy"))
        assertTrue(live.actionError.orEmpty(), live.actionError.orEmpty().startsWith("切换节点失败"))
        val asked = sample.calls.count { it == Methods.selectorSelect.name }
        store.select("auto", "hk-naive")

        val other = KernelStore("测试", live, backgroundScope)
        assertFalse(other.picks)
        other.select("proxy", "tokyo-naive")
        advanceUntilIdle()
        assertEquals(asked, sample.calls.count { it == Methods.selectorSelect.name })
    }

    /** What the embedded kernel was asked to make. */
    private val created = mutableListOf<NewProfile>()

    @Test
    fun aDownloadMustYieldNodesBeforeItCanBeAdded() = runTest(UnconfinedTestDispatcher()) {
        val (sample, store) = started()
        val model = ImportModel(store, Files(), backgroundScope, io())
        val url = "https://sub.example.org/fixture-secret?token=secret"
        sample.respond(Methods.configImport.name, "bad response")
        // Pasted by the keyboard: read at once.
        model.edit(url)
        advanceUntilIdle()
        assertNull(model.preview)
        assertEquals("what was typed stays", url, model.input)
        assertEquals(Phrase.reason("import.invalid_content"), model.error?.text)
        assertFalse(model.error.toString().contains("secret"))
        assertFalse(model.keep())
        assertFalse(Methods.configWrite.name in sample.calls)
        sample.respond(Methods.configImport.name, clash.copy(
            format = ConfigImportFormat.Rivulet, fragment = clash.fragment.copy(groups = emptyList(), rules = emptyList(), subscriptions = emptyList()),
        ))
        model.read()
        advanceUntilIdle()
        val preview = model.preview as ImportModel.Preview.Nodes
        assertEquals(url, (preview.nodes as ImportPlan.Nodes.Source).url)
        assertTrue(preview.count > 0 && preview.skipped.isNotEmpty())
    }

    @Test
    fun whatWasReadIsCalledWhatTheProviderCallsIt() = runTest(UnconfinedTestDispatcher()) {
        val (sample, store) = started()
        val url = "https://sub.example.org/s?token=secret"
        val nodes = clash.copy(
            format = ConfigImportFormat.Rivulet, fragment = clash.fragment.copy(groups = emptyList(), rules = emptyList(), subscriptions = emptyList()),
        )
        // A provider may say nothing, as an earlier kernel does.
        for ((name, title, tag) in listOf(Triple("南风", "南风", "南风"), Triple(null, "sub.example.org", "example"))) {
            for (read in listOf(clash, nodes)) {
                sample.respond(Methods.configImport.name, read.copy(name = name))
                val model = ImportModel(store, Files(), backgroundScope, io())
                model.put(url)
                advanceUntilIdle()
                assertEquals(title, model.title)
                (model.preview as? ImportModel.Preview.Nodes)?.let { assertEquals(tag, (it.nodes as ImportPlan.Nodes.Source).name) }
            }
        }
        assertEquals(60, ImportPlan.sourceName(url, emptySet(), "风".repeat(33)).toByteArray().size)
    }

    @Test
    fun onlyAWholeAddressIsReadWithoutBeingAsked() = runTest(UnconfinedTestDispatcher()) {
        val (sample, store) = started()
        var code: String? = null
        val model = ImportModel(store, Files(), backgroundScope, io(), pair = { code = it })
        "https://a.example".forEachIndexed { i, _ -> model.edit("https://a.example".take(i + 1)) }
        model.put("ss://a@x:1#HK")
        advanceUntilIdle()
        assertFalse(Methods.configImport.name in sample.calls)
        assertEquals("ss://a@x:1#HK", model.input)
        // One scan or paste takes everything: a pairing code goes to pairing.
        model.put(" ${SampleLinks.CODE}\n")
        assertEquals(SampleLinks.CODE, code)
        assertEquals("", model.input)
        model.put("https://a.example")
        advanceUntilIdle()
        assertTrue(model.preview is ImportModel.Preview.Config)
    }

    @Test
    fun readingCanBeStoppedAndSaysNothingAfterwards() = runTest(UnconfinedTestDispatcher()) {
        val (_, store) = stopped()
        val gate = StandardTestDispatcher(testScheduler)
        val model = ImportModel(store, Files(FirstProfile("{}", clash, nodesOnly = false)), backgroundScope, gate)
        model.put("https://a.example/sub")
        assertTrue(model.reading)
        model.cancel()
        assertFalse(model.reading)
        advanceUntilIdle()
        assertNull(model.preview)
        assertNull(model.error)
        assertEquals("https://a.example/sub", model.input)
        assertTrue(model.canRead)
    }

    @Test
    fun aProvidersConfigurationIsMadeWithoutAskingAndNodesGoIntoTheOneInUse() = runTest(UnconfinedTestDispatcher()) {
        val (sample, store) = started()
        val files = Files()
        val model = ImportModel(store, files, backgroundScope, io())
        model.put("https://new.example.com/clash")
        advanceUntilIdle()
        val p = model.preview as ImportModel.Preview.Config
        assertEquals("https://new.example.com/clash", p.url)
        assertEquals("new.example.com", model.title)
        assertTrue(model.keep())
        val created = sample.sent.last { it.first == Methods.profileCreate.name }.second
        assertTrue(created, created.contains("\"url\":\"https://new.example.com/clash\"") && created.contains("\"select\":true") && !created.contains("\"name\""))
        // The kernel calls it what the provider does.
        assertEquals(ConfigImport.Result.Imported("机场B", true, replaced = "日常"), model.done)
        val made = sample.sent.count { it.first == Methods.profileCreate.name }
        assertTrue(model.keep())
        assertEquals("kept once", made, sample.sent.count { it.first == Methods.profileCreate.name })

        // Clash text: converted beside this device's own sections, a new configuration.
        val text = ImportModel(store, files, backgroundScope, io())
        text.edit("proxies:\n  - name: a")
        text.read()
        advanceUntilIdle()
        assertTrue(text.keep())
        assertNull(text.error)
        val converted = sample.sent.last { it.first == Methods.profileCreate.name }.second
        assertTrue(converted, converted.contains("香港 01") && converted.contains("导入的配置"))

        // Share links: only nodes, into a group of the configuration in use.
        val links = ImportModel(store, files, backgroundScope, io())
        links.edit("ss://a@x:1#HK\ntrojan://b@y:2#JP\nvmess://c")
        links.read()
        advanceUntilIdle()
        val nodes = links.preview as ImportModel.Preview.Nodes
        assertEquals(listOf("导入为新配置", "把节点加进「日常」"), listOf(text.heading, links.heading))
        assertEquals(2, nodes.count)
        assertEquals(1, nodes.skipped.size)
        assertEquals("导入的节点", links.group)
        assertTrue(links.keep())
        val written = sample.sent.last { it.first == Methods.configWrite.name }.second
        val patch = RivuletJson.parseToJsonElement(RivuletJson.decodeFromString(WritePatch.serializer(), written).patch!!).array!!
        assertEquals(listOf("nodes", "nodes", "groups"), patch.map { it["section"].string })
        assertEquals(listOf("HK", "JP", links.group), patch.map { it["name"].string })
        assertEquals(2, (links.done as ConfigImport.Result.Imported).nodes)

        // Not a configuration at all.
        val junk = ImportModel(store, files, backgroundScope, io())
        junk.edit("hello")
        junk.read()
        advanceUntilIdle()
        assertNull(junk.preview)
        // The phrase for the reason code; the kernel's words behind it.
        assertEquals(Phrase.reason("import.invalid_content"), junk.error?.text)
        assertTrue(junk.error?.help!!.contains("not a Clash"))
    }

    /** From the nodes page: a whole configuration gives its nodes, and nothing else changes. */
    @Test
    fun aConfigurationThereIsTakesOnlyTheNodes() = runTest(UnconfinedTestDispatcher()) {
        val (sample, store) = started()
        for ((input, section) in listOf("https://new.example.com/clash" to "subscriptions", "proxies:\n  - name: a" to "nodes")) {
            val model = ImportModel(store, Files(), backgroundScope, io(), into = "日常")
            model.edit(input)
            if (model.preview == null) model.read()
            advanceUntilIdle()
            val read = model.preview as ImportModel.Preview.Nodes
            assertTrue(read.count > 0)
            assertTrue("no rule is missed: ${read.skipped}", read.skipped.all { it.kind == "节点" })
            assertEquals("where the user picks nodes", "proxy", model.group)
            assertTrue(model.keep())
            assertEquals(read.count, (model.done as ConfigImport.Result.Imported).nodes)
            val ops = RivuletJson.parseToJsonElement(RivuletJson.decodeFromString(WritePatch.serializer(), sample.sent.last { it.first == Methods.configWrite.name }.second).patch!!).array!!
            assertEquals(setOf(section, "groups"), ops.map { it["section"].string }.toSet())
        }
        assertFalse(Methods.profileCreate.name in sample.calls)
    }

    /** What an address gives is here once: giving it again updates that. */
    @Test
    fun anAddressGivenAgainIsUpdated() = runTest(UnconfinedTestDispatcher()) {
        val (sample, store) = started()
        val whole = ImportModel(store, Files(), backgroundScope, io())
        whole.put("https://sub.example.com/clash")
        advanceUntilIdle()
        assertTrue(whole.keep())
        assertEquals(ConfigImport.Result.Imported("机场A", true, existing = "机场A", replaced = "日常"), whole.done)
        assertEquals(1, sample.links.profiles.count { it == "机场A" })
        // How current it is was read again: the kernel tells of nothing when nothing in it changed.
        assertEquals(Methods.managedStatus.name, sample.calls.last())
        sample.call(Methods.profileSwitch, dev.rivulet.control.ProfileSelection(name = "日常"))
        advanceUntilIdle()

        val address = store.configView().file.config["subscriptions"].array!!.first()["url"].string!!
        assertEquals("airport", ImportPlan.sourceFrom(address, store.configView().file.config))
        val writes = sample.calls.count { it == Methods.configWrite.name }
        sample.respond(Methods.configImport.name, sample.call(Methods.configImport, ConfigImportInput(text = """{"nodes":[{"name":"HK","type":"trojan","server":"hk.example.net:443"}]}""")))
        val nodes = ImportModel(store, Files(), backgroundScope, io())
        nodes.put(address)
        advanceUntilIdle()
        assertTrue("${nodes.preview} ${nodes.error}", nodes.preview is ImportModel.Preview.Nodes)
        assertTrue(nodes.keep())
        assertEquals("airport", (nodes.done as ConfigImport.Result.Imported).existing)
        assertEquals("not written again", writes, sample.calls.count { it == Methods.configWrite.name })
        assertTrue(Methods.subscriptionUpdate.name in sample.calls)
        // A new one goes where the user picks nodes.
        assertEquals("proxy", store.pickedGroup)
    }

    /** 正在用「…」 goes as soon as it is not so any more, however that came. */
    @Test
    fun whatWasImportedIsSaidToBeInUseOnlyWhileItIs() = runTest(UnconfinedTestDispatcher()) {
        var using by mutableStateOf<String?>("a")
        fun use(name: String) { using = name; Snapshot.sendApplyNotifications(); advanceUntilIdle() }
        val answer = CompletableDeferred<String>()
        val said = async { whileUsed("b", { using }) { answer.await() } }
        use("a")
        use("b")
        assertTrue(said.isActive)
        use("a")
        assertTrue(said.isCompleted)
        assertNull(said.await())
        use("b")
        val back = async { whileUsed("b", { using }) { answer.await() } }
        answer.complete("back")
        assertEquals("back", back.await())
    }

    /** As much as when the whole configuration comes from there. */
    @Test
    fun theProvidersOwnAddressIsOnlyUpdated() = runTest(UnconfinedTestDispatcher()) {
        val (sample, store) = started()
        sample.provide()
        sample.respond(Methods.managedUpdate.name, SampleKernel.managed(1_700_000_000_000).copy(name = "南风"))
        store.loadConfig()
        val model = ImportModel(store, Files(), backgroundScope, io(), into = "日常")
        model.put(store.configView().file.config["managed"]["url"].string!!)
        advanceUntilIdle()
        assertTrue((model.preview as ImportModel.Preview.Nodes).there)
        assertTrue(model.keep())
        assertEquals("南风", (model.done as ConfigImport.Result.Imported).existing)
        assertNull(store.takeoverRequest)
        assertFalse(Methods.configTakeover.name in sample.calls)
    }

    /** The provider the configuration follows keeps its name for its nodes: another subscription
     * called the same gets the number. */
    @Test
    fun aSubscriptionCalledLikeTheProviderGetsTheNumber() = runTest(UnconfinedTestDispatcher()) {
        val (sample, store) = started()
        sample.provide()
        sample.respond(Methods.managedStatus.name, SampleKernel.managed(1_700_000_000_000).copy(name = "南风"))
        store.loadManaged()
        sample.respond(Methods.configImport.name, clash.copy(name = "南风"))
        val model = ImportModel(store, Files(), backgroundScope, io(), into = "日常")
        model.put("https://more.example.com/profile")
        advanceUntilIdle()
        assertEquals("南风 (2)", ((model.preview as ImportModel.Preview.Nodes).nodes as ImportPlan.Nodes.Source).name)
    }

    @Test
    fun withoutTheKernelAnotherConfigurationIsMadeBesideTheOthers() = runTest(UnconfinedTestDispatcher()) {
        val (sample, store) = stopped("默认", "日常")
        val files = Files(FirstProfile("{}", clash, nodesOnly = false, name = "机场"))
        val model = ImportModel(store, files, backgroundScope, io())
        model.put("https://sub.example.com/clash")
        advanceUntilIdle()
        assertEquals("机场", model.title)
        assertTrue(model.keep())
        assertNull(model.error)
        assertNull("only in the first use", created.single().firstUse)
        assertEquals(listOf("默认", "日常", "机场B"), sample.links.profiles)
        assertEquals("机场B", store.call(Methods.profileList, Empty()).single { it.current }.name)
        assertFalse(sample.sent.any { it.first == Methods.profileCreate.name })
    }

    /** What asks first is answered by the embedded kernel then: nothing waits for the connection. */
    @Test
    fun withoutTheKernelNodesGoIntoAProvidersConfiguration() = runTest(UnconfinedTestDispatcher()) {
        val (sample, store) = stopped("日常")
        sample.provide()
        val nodes = clash.copy(fragment = clash.fragment.copy(groups = emptyList(), rules = emptyList()))
        val model = ImportModel(store, Files(FirstProfile("{}", nodes, nodesOnly = true)), backgroundScope, io())
        model.edit("ss://a@x:1#HK")
        model.read()
        advanceUntilIdle()
        model.apply()
        advanceUntilIdle()
        assertTrue(Methods.configPlan.name in sample.calls)
        store.takeoverRequest!!.answer(true)
        advanceUntilIdle()
        assertNull(model.error)
        assertNotNull(model.done)
        assertTrue(Methods.configTakeover.name in sample.calls)
        assertFalse(Methods.configWrite.name in sample.calls)
    }

    /** Nothing runs then that would ask for it. */
    @Test
    fun aRefusedRefreshIsQuietOnlyWithUsableContent() {
        val first = SubscriptionStatus(name = "feed", nodes = 0, skipped = emptyList(), type = RuleSetType.Remote, code = ReasonCode.DownloadRefused)
        assertTrue(first.failed)
        val kept = first.copy(updatedMs = 1, nodes = 1)
        assertFalse(kept.failed)
        assertEquals("服务器拒绝了请求，仍在用 6 天前的内容", kept.cachedDownload(1 + 6 * 86_400_000L))
    }

    @Test
    fun withoutTheKernelAnAddedSubscriptionIsAskedAtOnce() = runTest(UnconfinedTestDispatcher()) {
        val (sample, store) = stopped("日常")
        store.loadStopped()
        val nodes = clash.copy(fragment = clash.fragment.copy(groups = emptyList(), rules = emptyList()))
        val model = ImportModel(store, Files(FirstProfile("{}", nodes, nodesOnly = true)), backgroundScope, io(), into = "日常")
        model.edit("https://new.example/sub")
        model.read()
        advanceUntilIdle()
        val name = ((model.preview as ImportModel.Preview.Nodes).nodes as ImportPlan.Nodes.Source).name
        val there = SubscriptionStatus(name = "airport", nodes = 3, skipped = emptyList(), type = RuleSetType.Remote, checkedMs = 1_000)
        sample.respond(Methods.subscriptionList.name, listOf(there, there.copy(name = name, nodes = 0, checkedMs = null)))
        assertTrue(model.keep())
        advanceUntilIdle()
        assertEquals(1, sample.calls.count { it == Methods.subscriptionUpdate.name })
    }

    @Test
    fun offlineFirstProfilePreservesNativeTextAndUsesTheEmbeddedNodeDecision() = runTest(UnconfinedTestDispatcher()) {
        val (_, store) = stopped()
        // A native file can have nodes but neither groups nor rules.
        val preview = clash.copy(format = ConfigImportFormat.Rivulet, fragment = clash.fragment.copy(groups = emptyList(), rules = emptyList()))
        val original = "// local settings\n" + File(Repo.root, "examples/wireguard.jsonc").readText()
        val native = Files(FirstProfile(original, preview, nodesOnly = false))
        val first = ImportModel(store, native, backgroundScope, io())
        first.edit(original)
        first.read()
        advanceUntilIdle()
        assertFalse((first.preview as ImportModel.Preview.Config).nodesOnly)
        assertTrue(created.isEmpty())
        assertTrue(first.keep())
        assertEquals("导入的配置" to original, created.single().let { it.name to it.config })
        created.clear()

        val files = Files()
        val model = ImportModel(stopped().second, files, backgroundScope, io())
        val url = "https://sub.example.com/nodes"
        model.edit(url)
        advanceUntilIdle()
        assertNull(model.preview)
        assertTrue(created.isEmpty())
        val remote = """{"subscriptions":[{"url":"$url","name":"节点"}],"final":"节点"}"""
        files.converted = FirstProfile(remote, preview, nodesOnly = true, name = "机场: A")
        model.read()
        advanceUntilIdle()
        val p = model.preview as ImportModel.Preview.Config
        assertTrue(p.nodesOnly)
        assertEquals("${p.counts.nodes} 个节点", previewLine(p))
        assertEquals("${p.counts.nodes} 个节点 · 订阅已到期", previewLine(p.copy(preview = p.preview.copy(userinfo = UserInfo(expire = 1_700_000_000)))))
        assertEquals(preview.fragment.nodes.size, p.counts.nodes)
        assertEquals(url, p.url)
        assertTrue(model.keep())
        // The kernel downloads it and calls it what the provider does.
        assertEquals(NewProfile(actor = KernelStore.ACTOR, select = true, url = url), created.single())
    }

    /** Going back in the guide for another one leaves one, whatever it was given and whether or
     * not the first try started; the kernel is told, and decides. */
    @Test
    fun inTheFirstUseAnotherChoiceTakesThePlaceOfTheEarlier() = runTest(UnconfinedTestDispatcher()) {
        val (sample, store) = stopped()
        val files = Files(FirstProfile("{}", clash, nodesOnly = false, name = "机场B"))
        val model = ImportModel(store, files, backgroundScope, io(), fresh = true)
        suspend fun give(text: String) {
            model.edit(text)
            model.read()
            advanceUntilIdle()
            assertTrue(model.preview.toString(), model.preview is ImportModel.Preview.Config)
            assertTrue(model.keep())
            assertNull(model.error)
        }
        give("https://a.example/sub")
        assertEquals(listOf("机场B"), sample.links.profiles)
        give("https://b.example/sub")
        assertEquals("the same name, no number", listOf("机场B"), sample.links.profiles)

        // Nodes alone are a configuration of their own as well, not added to the one before.
        val nodes = clash.copy(fragment = clash.fragment.copy(groups = emptyList(), rules = emptyList()))
        files.converted = FirstProfile("{\"nodes\":[]}", nodes, nodesOnly = true)
        give("ss://a@x:1#HK")
        assertEquals(listOf("导入的配置"), sample.links.profiles)
        assertEquals("{\"nodes\":[]}", created.last().config)

        // It is the same while the VPN runs, after the first one connected.
        sample.setRunning(true)
        store.start()
        advanceUntilIdle()
        assertTrue(store.status.isOpen)
        files.converted = FirstProfile("{}", clash, nodesOnly = false, name = "机场B")
        give("https://c.example/sub")
        assertEquals(listOf("机场B"), sample.links.profiles)
        assertTrue(sample.sent.last { it.first == Methods.profileCreate.name }.second.contains("\"first_use\":true"))
        assertEquals(listOf(true, true, true), created.map { it.firstUse })

        // Called something else, it is the user's.
        store.call(Methods.profileRename, RenameProfile(name = "机场B", newName = "我的"))
        give("https://d.example/sub")
        assertEquals(listOf("我的", "机场B"), sample.links.profiles)
    }

    @Test
    fun withoutTheKernelConfigurationsAreRenamedAndDeletedAsWithIt() = runTest(UnconfinedTestDispatcher()) {
        val (sample, store) = stopped("日常", "测试")
        val model = ConfigModel(store, backgroundScope, io())
        model.load()
        assertEquals("日常", model.current)
        model.delete("日常")
        advanceUntilIdle()
        assertEquals("删除失败：请先切换到其他配置 · 日常", store.actionError)
        model.rename("测试", "日常")
        advanceUntilIdle()
        assertEquals("改名失败：配置名称已存在 · 日常", store.actionError)
        model.rename("测试", "出差")
        advanceUntilIdle()
        assertNull(store.actionError)
        model.switchTo("出差")
        advanceUntilIdle()
        assertEquals("出差", model.using)
        model.delete("日常")
        advanceUntilIdle()
        assertEquals(listOf("出差"), model.profiles.map { it.name })
        assertEquals(listOf("出差"), sample.links.profiles)
    }

    @Test
    fun aKernelOnItsWayUpOrDownIsWaitedForBeforeAsking() = runTest(UnconfinedTestDispatcher()) {
        val (sample, store) = stopped("日常")
        val settled = CompletableDeferred<Unit>()
        store.stopped = LinkCalls(store, sample.links, io()) { settled.await() }
        val list = async { store.call(Methods.profileList, Empty()) }
        advanceUntilIdle()
        assertFalse(list.isCompleted)
        assertFalse(Methods.profileList.name in sample.calls)
        settled.complete(Unit)
        assertEquals(listOf("日常"), list.await().map { it.name })
    }
}
