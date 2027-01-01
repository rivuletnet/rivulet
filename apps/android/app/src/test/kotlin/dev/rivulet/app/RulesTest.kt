package dev.rivulet.app

import dev.rivulet.app.logic.Catalog
import dev.rivulet.app.logic.ConfigSummary
import dev.rivulet.app.logic.Duration
import dev.rivulet.app.logic.FirstConnection
import dev.rivulet.app.logic.FlowRow
import dev.rivulet.app.logic.JsonText
import dev.rivulet.app.logic.PatchChange
import dev.rivulet.app.logic.Profile
import dev.rivulet.app.logic.Reroute
import dev.rivulet.app.logic.RuleDraft
import dev.rivulet.app.logic.RuleNetwork
import dev.rivulet.app.logic.RuleOps
import dev.rivulet.app.logic.RuleOrigin
import dev.rivulet.app.logic.RuleSetDraft
import dev.rivulet.app.logic.RuleSetText
import dev.rivulet.app.logic.RuleText
import dev.rivulet.app.logic.SingleNode
import dev.rivulet.app.model.KernelStore
import dev.rivulet.app.model.RuleEditing
import dev.rivulet.app.model.RuleSetEditor
import dev.rivulet.app.model.RulesModel
import dev.rivulet.app.model.writes
import dev.rivulet.app.model.SampleController
import dev.rivulet.app.sample.SampleKernel
import dev.rivulet.control.ErrorCode
import dev.rivulet.control.FindingLevel
import dev.rivulet.control.Flow
import dev.rivulet.control.FlowPage
import dev.rivulet.control.FlowState
import dev.rivulet.control.Methods
import dev.rivulet.control.Network
import dev.rivulet.control.NetworkIdentity
import dev.rivulet.control.NetworkKind
import dev.rivulet.control.NetworkNameSource
import dev.rivulet.control.Overlay
import dev.rivulet.control.PlanRequest
import dev.rivulet.control.RivuletJson
import dev.rivulet.control.RoutePreview
import dev.rivulet.control.RouteSummary
import dev.rivulet.control.RpcException
import dev.rivulet.control.RuleSetErrorKind
import dev.rivulet.control.RuleSetItems
import dev.rivulet.control.RuleSetResult
import dev.rivulet.control.RuleSetStatus
import dev.rivulet.control.RuleSetType
import dev.rivulet.control.SiteKey
import dev.rivulet.control.array
import dev.rivulet.control.call
import dev.rivulet.control.get
import dev.rivulet.control.json
import dev.rivulet.control.string
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.advanceUntilIdle
import kotlinx.coroutines.test.runTest
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

private fun j(text: String): JsonElement = RivuletJson.parseToJsonElement(text)

private fun text(e: JsonElement) = JsonText.canonical(e)

class RuleTextTest {
    @Test
    fun conditionsInWords() {
        assertEquals("域名后缀 claude.ai", RuleText.conditions(j("""{"domain_suffix": ["claude.ai"], "to": "proxy"}""")))
        assertEquals("端口 443，UDP", RuleText.conditions(j("""{"network": "udp", "port": 443, "to": "u"}""")))
        assertEquals("模式 全局、直连", RuleText.conditions(j("""{"mode": ["global", "direct"], "to": "x"}""")))
        assertEquals("非私有地址", RuleText.conditions(j("""{"ip_is_private": false, "to": "x"}""")))
        assertEquals("UDP，不含端口 53", RuleText.conditions(j("""{"network": ["udp"], "not": {"port": 53}, "to": "x"}""")))
        assertEquals(
            "规则集 cn，不含域名 a.cn、端口 80",
            RuleText.conditions(j("""{"rule_set": "cn", "not": {"any": [{"domain": "a.cn"}, {"port": 80}]}, "to": "x"}""")),
        )
        assertEquals("任一：端口 1", RuleText.conditions(j("""{"any": [{"port": 1}], "to": "x"}""")))
        assertEquals("所有连接", RuleText.conditions(j("""{"to": "x"}""")))
        assertEquals(listOf("UDP", "端口 ≠ 53"), RuleText.tokens(j("""{"network": ["udp"], "not": {"port": 53}, "to": "x"}""")))
    }

    @Test
    fun targets() {
        assertEquals("proxy", RuleText.target(j("""{"to": "proxy"}""")))
        assertEquals("拦截", RuleText.target(j("""{"action": "reject"}""")))
        assertEquals("丢弃", RuleText.target(j("""{"action": "reject", "method": "drop"}""")))
    }

    @Test
    fun searchAsDestination() {
        assertEquals("example.com:443", RuleText.destination("example.com"))
        assertEquals("example.com:80", RuleText.destination("http://example.com/path"))
        assertEquals("example.com:8080", RuleText.destination("example.com:8080"))
        assertEquals("1.2.3.4:443", RuleText.destination("1.2.3.4"))
        assertEquals("[2001:db8::1]:443", RuleText.destination("2001:db8::1"))
        assertNull(RuleText.destination("proxy"))
        assertNull(RuleText.destination("cn sites"))
        assertNull(RuleText.destination("1.2"))
    }

    @Test
    fun originsTellFileFromTemporary() {
        val a = j("""{"name": "a", "to": "x"}""")
        val b = j("""{"name": "b", "to": "y"}""")
        val t = j("""{"name": "t", "domain": ["t.example"], "to": "direct"}""")
        val file = json("rules" to listOf(a, b))
        val effective = json("rules" to listOf(a, t, b))
        val overlay = Overlay(createdAtMs = 0, id = 7, ops = JsonArray(listOf(json("op" to "insert_rule", "section" to "rules", "value" to t))))
        val list = RuleOrigin.list(effective, file, listOf(overlay))
        assertEquals(listOf(0, null, 1), list.map { it.fileIndex })
        assertEquals(listOf(null, 7L, null), list.map { it.overlay?.id })
        val twice = json("rules" to listOf(a, a))
        assertEquals(listOf(0, 1), RuleOrigin.list(twice, twice, emptyList()).map { it.fileIndex })
    }

    @Test
    fun ruleSets() {
        assertEquals("连不上", RuleSetText.shortError("connect: connection refused"))
        assertEquals("超时", RuleSetText.shortError("timed out after 30 s"))
        assertEquals("内容无效", RuleSetText.shortError("invalid content: unexpected end of input"))
        assertEquals("something quite …", RuleSetText.shortError("something quite unusual happened here"))
        assertEquals("原因不明", RuleSetText.shortError(null))
        assertEquals("重定向", RuleSetText.shortError("whatever", RuleSetErrorKind.Redirect))
        val nowMs = 1_000_000_000L
        val failed = RuleSetStatus(
            entries = 1, error = "timeout", format = "binary", nextUpdateMs = nowMs + 600_000, result = RuleSetResult.Failed, source = "u",
            name = "ads", type = RuleSetType.Remote, updatedAtMs = nowMs - 7_200_000,
        )
        val v = RuleSetText.view(failed, nowMs)
        assertEquals("更新失败：timeout，仍在用 2 小时前下载的内容", v.status)
        assertEquals(RuleSetText.Tone.Danger, v.tone)
        assertEquals("下次检查 10 分钟后", v.next)
        assertEquals("更新失败：超时", v.short)
        assertEquals("更新失败：握手失败", RuleSetText.view(failed, nowMs, RuleSetErrorKind.Tls).short)
        val local = RuleSetStatus(
            entries = 3, format = "source", items = RuleSetItems(domain = 1200, domainKeyword = 0, domainRegex = 0, domainSuffix = 0, ipCidr = 2, sourceIpCidr = 0),
            source = "f", name = "lan", type = RuleSetType.Local,
        )
        assertEquals("1,200 个域名 · 2 个 IP 段", RuleSetText.view(local, nowMs).entries)
    }
}

class RuleEditTest {
    @Test
    fun draftRoundTrip() {
        val rule = j("""{"name": "n", "domain_suffix": ["a.com", "b.com"], "port": 443, "not": {"mode": ["global"]}, "to": "proxy"}""")
        assertEquals(text(rule), text(RuleDraft.of(rule).rule))
        val reject = j("""{"ip_is_private": true, "action": "reject", "method": "drop", "disabled": true}""")
        assertEquals(text(reject), text(RuleDraft.of(reject).rule))
        val any = j("""{"any": [{"port": 1}, {"port": 2}], "to": "x"}""")
        assertEquals(text(any), text(RuleDraft.of(any).rule))
    }

    @Test
    fun rowsMergeAndNegate() {
        var d = RuleDraft(
            outbound = "direct",
            rows = listOf(
                RuleDraft.Row(field = "domain", text = "a.com, b.com"), RuleDraft.Row(field = "domain", text = "c.com"),
                RuleDraft.Row(negate = true, field = "port", text = "53"), RuleDraft.Row(negate = true, field = "network", text = "udp"),
                RuleDraft.Row(field = "domain_keyword", text = ""),
            ),
        )
        assertEquals(text(j("""{"domain": ["a.com", "b.com", "c.com"], "not": {"any": [{"port": 53}, {"network": ["udp"]}]}, "to": "direct"}""")), text(d.rule))
        // The empty row is not in the rule, so it is not saved as if it were.
        assertEquals("请补全条件或移除空行", d.problem(emptyList()))
        for (text in listOf("", ",", " ，、 ", "\n")) for (field in listOf("domain_suffix", "port")) {
            assertEquals("$field $text", "请补全条件或移除空行", RuleDraft(rows = listOf(RuleDraft.Row(field = field, text = text)), outbound = "direct").problem(emptyList()))
        }
        assertEquals("请检查端口号", RuleDraft(rows = listOf(RuleDraft.Row(field = "port", text = "443, 70000")), outbound = "direct").problem(emptyList()))
        assertNull(RuleDraft(rows = listOf(RuleDraft.Row(field = "ip_is_private", text = "true")), outbound = "direct").problem(emptyList()))
        d = d.copy(rows = d.rows.dropLast(1))
        assertNull(d.problem(emptyList()))
        d = d.copy(outbound = "")
        assertEquals("选一个走向", d.problem(emptyList()))
        d = d.copy(outbound = "x", name = "dup")
        assertEquals("已经有一条规则叫「dup」", d.problem(listOf("dup")))
    }

    /** File: a, b, c. In effect: a, t (temporary), b, c. */
    private fun sample(): Pair<List<RuleOrigin>, List<JsonElement>> {
        val a = j("""{"name": "a", "to": "x"}""")
        val b = j("""{"domain": ["b.com"], "to": "y"}""")
        val c = j("""{"name": "c", "to": "z"}""")
        val t = j("""{"name": "t", "to": "direct"}""")
        val overlay = Overlay(createdAtMs = 0, id = 1, ops = JsonArray(listOf(json("op" to "insert_rule", "section" to "rules", "value" to t))))
        val file = listOf(a, b, c)
        val list = RuleOrigin.list(json("rules" to listOf(a, t, b, c)), json("rules" to file), listOf(overlay))
        return list to file
    }

    @Test
    fun changesAddressRulesInEachLayer() {
        val (list, file) = sample()
        val v = j("""{"to": "new"}""")
        // An unnamed rule goes by position: 2 in effect, 1 in the file.
        val r = RuleOps.replace(list, file, 2, v)
        assertEquals("""[{"op":"replace_rule","rule":2,"section":"rules","value":{"to":"new"}}]""", PatchChange.json(r.overlay))
        assertEquals("""[{"op":"replace_rule","rule":1,"section":"rules","value":{"to":"new"}}]""", PatchChange.json(r.write!!))
        // A temporary rule has no place in the file.
        assertNull(RuleOps.remove(list, file, 1).write)
        val i = RuleOps.insert(list, file, 1, v)
        assertEquals("""[{"before":"t","op":"insert_rule","section":"rules","value":{"to":"new"}}]""", PatchChange.json(i.overlay))
        assertEquals("""[{"before":1,"op":"insert_rule","section":"rules","value":{"to":"new"}}]""", PatchChange.json(i.write!!))
        assertEquals("""[{"op":"insert_rule","section":"rules","value":{"to":"new"}}]""", PatchChange.json(RuleOps.insert(list, file, 4, v).write!!))
    }

    @Test
    fun moves() {
        val (list, file) = sample()
        assertEquals(
            """[{"op":"remove_rule","rule":"c","section":"rules"},{"before":"a","op":"insert_rule","section":"rules","value":{"name":"c","to":"z"}}]""",
            PatchChange.json(RuleOps.move(list, file, 3, 0)!!.write!!),
        )
        assertTrue(PatchChange.json(RuleOps.move(list, file, 0, 3)!!.write!!).endsWith("""{"op":"insert_rule","section":"rules","value":{"name":"a","to":"x"}}]"""))
        assertTrue(PatchChange.json(RuleOps.move(list, file, 0, 2)!!.write!!).contains("""{"before":"c","op":"insert_rule""""))
        assertNull(RuleOps.move(list, file, 1, 3))
    }

    @OptIn(ExperimentalCoroutinesApi::class)
    @Test
    fun loadEditPreviewWriteAndTemporary() = runTest(UnconfinedTestDispatcher()) {
        val sample = SampleKernel(schema = Repo.configSchema)
        val store = KernelStore(sample, backgroundScope)
        store.start()
        SampleController(sample).start()
        advanceUntilIdle()
        val rules = RulesModel(store, backgroundScope)
        rules.load()
        assertEquals(11, rules.list.size)
        assertEquals(3L, rules.list.last().overlay?.id)
        assertEquals("被第 2 条「example sites」挡住", RuleText.finding(rules.shadowed.getValue(8)))
        // One for addresses is not called one that never matches.
        val hint = rules.shadowed.getValue(2)
        assertEquals(false to "只对直接用 IP 访问的连接有效", RuleText.neverMatches(hint) to RuleText.finding(hint))
        assertEquals("不会命中", RuleText.finding(hint.copy(level = FindingLevel.Warning)))
        assertEquals(9_532L, rules.hit(rules.list[4])?.hits)
        assertFalse(rules.ruleSets.isEmpty())

        rules.search("udp")
        assertEquals(listOf(5), rules.visible.map { it.index })
        rules.search("www.example.com")
        advanceTimeBy(300)
        advanceUntilIdle()
        assertEquals(1, rules.matchedIndex)
        assertNotNull(rules.inSets)
        rules.search("")

        rules.beginEdit(1)
        val e = rules.editing!!
        assertNull("nothing changed yet", rules.change(e))
        rules.updateDraft { it.copy(outbound = "direct") }
        advanceTimeBy(400)
        assertEquals(2, rules.preview?.changed?.size)
        assertTrue(sample.sent.last { it.first == "route.preview" }.second.contains(""""target":"write""""))
        var done = false
        rules.commit { done = true }
        advanceUntilIdle()
        assertTrue(done)
        val write = sample.sent.last { it.first == "config.write" }.second
        assertTrue(write, write.contains("replace_rule") && write.contains("""\"rule\":\"example sites\""""))

        // A temporary rule can only be changed temporarily.
        rules.beginEdit(10)
        rules.updateDraft { it.copy(outbound = "proxy") }
        assertFalse(rules.writable(rules.editing!!))
        rules.update { it.copy(duration = Duration.HalfHour) }
        rules.commit {}
        advanceUntilIdle()
        assertTrue(sample.sent.last { it.first == "overlay.add" }.second.contains(""""expires_in_ms":1800000"""))

        rules.setEnabled(rules.list[7], true)
        advanceUntilIdle()
        assertTrue(sample.sent.any { it.first == "config.write" && !it.second.contains("disabled") })
        val removed = rules.list[2].name ?: "#3"
        rules.remove(rules.list[2], write = false)
        advanceUntilIdle()
        val deletion = sample.sent.last { it.first == "overlay.add" }.second
        assertTrue(deletion.contains("remove_rule"))
        assertEquals("− $removed", RivuletJson.parseToJsonElement(deletion)["note"].string)
        rules.beginMove(4, 0)
        assertNotNull(rules.change(rules.editing!!)?.write)
        rules.beginMove(10, 0)
        assertEquals("a temporary rule does not move", RuleEditing.Kind.Move(4, 0), rules.editing!!.kind)
        rules.beginNew()
        assertEquals(RuleEditing.Kind.New(11), rules.editing!!.kind)
    }

    /** A node of a subscription is not in the configuration: a rule goes to it by a group of its own. */
    @OptIn(ExperimentalCoroutinesApi::class)
    @Test
    fun aRuleGoesToANodeOfASubscription() = runTest(UnconfinedTestDispatcher()) {
        val sample = SampleKernel(schema = Repo.configSchema)
        val store = KernelStore(sample, backgroundScope)
        store.start()
        SampleController(sample).start()
        advanceUntilIdle()
        val rules = RulesModel(store, backgroundScope)
        rules.load()
        val exits = rules.exits.toMap()
        assertEquals(SampleKernel.SOURCE_NODES, exits["airport"])
        assertTrue("proxy" in exits.getValue(RulesModel.GROUPS) && "direct" in exits.getValue(RulesModel.OTHERS))

        rules.beginEdit(1)
        rules.updateDraft { it.copy(outbound = "airport/HK 01") }
        val group = """{"name":"HK 01","op":"upsert","section":"groups","value":{"members":[{"include":"^(?:HK 01)$","subscription":"airport"}],"name":"HK 01"}}"""
        val change = rules.change(rules.editing!!)!!
        for (ops in listOf(change.overlay, change.write!!)) {
            assertEquals(j(group), ops.first())
            assertEquals("replace_rule", ops[1]["op"].string)
            assertEquals("HK 01", ops[1]["value"]["to"].string)
        }

        // The group that is there already serves the next rule; one only in effect comes into the file with it.
        val view = store.connection.call(Methods.configGet)
        fun with(config: JsonElement) = JsonObject((config as JsonObject) + ("groups" to JsonArray(Profile.groups(config) + j(group)["value"]!!)))
        sample.respond("config.get", view.copy(config = with(view.config)))
        rules.load()
        rules.beginEdit(1)
        rules.updateDraft { it.copy(outbound = "airport/HK 01") }
        assertEquals(listOf(j(group)), rules.change(rules.editing!!)!!.write!!.dropLast(1))
        sample.respond("config.get", view.copy(config = with(view.config), file = view.file.copy(config = with(view.file.config))))
        rules.load()
        rules.beginEdit(1)
        rules.updateDraft { it.copy(outbound = "airport/HK 01") }
        assertEquals("HK 01", rules.change(rules.editing!!)!!.write!!.single()["value"]["to"].string)
    }

    /** For a while, a site goes another way with the configuration still its provider's; for good
     * is a change of it, which asks what every other one does. */
    @OptIn(ExperimentalCoroutinesApi::class)
    @Test
    fun onlyForGoodDoesASiteLeaveTheProvider() = runTest(UnconfinedTestDispatcher()) {
        val sample = SampleKernel(schema = Repo.configSchema)
        sample.provide()
        val store = KernelStore(sample, backgroundScope)
        store.start()
        SampleController(sample).start()
        advanceUntilIdle()
        store.loadManaged()
        assertNotNull(store.managed)
        val rules = RulesModel(store, backgroundScope)
        val site = SiteKey(key = "a.com")
        rules.send(site, "hk-naive", listOf("a.com"))
        advanceUntilIdle()
        assertEquals(Duration.Hour, rules.sent?.duration)
        assertNull(store.takeoverRequest)
        assertNotNull(store.managed)
        suspend fun temporary() = store.connection.call(Methods.overlayList).lastOrNull { Reroute.target(it) == "a.com" }
        val overlay = temporary()!!.id

        // Turned down, it is as it was.
        rules.keep(overlay, site)
        advanceUntilIdle()
        store.takeoverRequest!!.answer(false)
        advanceUntilIdle()
        assertEquals(overlay, temporary()?.id)
        assertEquals(Duration.Hour, rules.sent?.duration)
        assertNotNull(store.managed)

        rules.keep(overlay, site)
        advanceUntilIdle()
        store.takeoverRequest!!.answer(true)
        advanceUntilIdle()
        assertNull(store.actionError)
        assertNull(store.managed)
        assertNull(temporary())
        assertEquals(RulesModel.Sent("a.com", "a.com", "hk-naive", null), rules.sent)
    }

    /** What is kept for a site a second time changes the rule of the first. */
    @OptIn(ExperimentalCoroutinesApi::class)
    @Test
    fun aSiteKeptAgainHasOneRule() = runTest(UnconfinedTestDispatcher()) {
        val sample = SampleKernel(schema = Repo.configSchema)
        val store = KernelStore(sample, backgroundScope)
        store.start()
        SampleController(sample).start()
        advanceUntilIdle()
        val view = store.connection.call(Methods.configGet)
        val rules = RulesModel(store, backgroundScope)
        val site = SiteKey(key = "a.com")
        val kept = j("""{"name":"mine","domain_suffix":["a.com"],"to":"direct"}""")
        for ((file, op) in listOf(emptyList<JsonElement>() to "insert_rule", listOf(kept) to "replace_rule")) {
            // The sample explains a connection by its second rule.
            val config = JsonObject((view.file.config as JsonObject) + ("rules" to JsonArray(listOf(Profile.rules(view.file.config).first()) + file + Profile.rules(view.file.config).drop(1))))
            sample.respond("config.get", view.copy(config = config, file = view.file.copy(config = config)))
            rules.send(site, "hk-naive", listOf("a.com"))
            advanceUntilIdle()
            assertEquals(RulesModel.Sent("a.com", "a.com", "hk-naive", Duration.Hour), rules.sent)
            rules.keep(store.connection.call(Methods.overlayList).last().id, site)
            advanceUntilIdle()
            assertEquals(RulesModel.Sent("a.com", "a.com", "hk-naive", null), rules.sent)
            val write = RivuletJson.parseToJsonElement(operations(sample.sent.last { it.first == "config.write" })!!).array!!.single()
            assertEquals(op, write["op"].string)
            assertEquals(if (file.isEmpty()) "a.com" else "mine", write["value"]["name"].string)
            assertEquals("hk-naive", write["value"]["to"].string)
            assertTrue(store.connection.call(Methods.overlayList).none { Reroute.target(it) == "a.com" })
        }
        // Already gone: the change that kept it may have ended it.
        rules.send(site, "hk-naive", listOf("a.com"))
        advanceUntilIdle()
        sample.fail("overlay.remove", RpcException(ErrorCode.NOT_FOUND, "no such overlay"))
        rules.sendBack("a.com")
        advanceUntilIdle()
        assertNull(store.actionError)
    }

    /** Where the nodes themselves have no subscription in front, the group does. */
    @Test
    fun aGroupOfOneNodeIsCalledByItsSubscription() {
        assertEquals("机场/香港 01", SingleNode("香港 01", "机场").name(setOf("香港 01")))
        assertEquals("香港 01", SingleNode("机场/香港 01", "机场").name(setOf("机场/香港 01")))
        val written = j("""{"groups":[{"name":"g","members":[{"subscription":"s","include":"^(?:hk\\-1)$"}]},{"name":"h","members":[{"subscription":"s","include":"^(?:hk-1|jp-1)$"}]}]}""")
        assertEquals("as the kernel writes it", "g", SingleNode("hk-1", "s").existing(written))
        assertNull(SingleNode("jp-1", "s").existing(written))
        assertEquals("^(?:a\\.b \\(1\\))$", SingleNode("s/a.b (1)", "s").group("x")["value"]["members"].array!!.single()["include"].string)
    }

    @Test
    fun aRerouteIsForTheHostItsDomainOrTheWholeSite() {
        fun lookup(host: String, domain: String? = "example.com", site: Reroute.Site? = null) = RuleEditing.Lookup("$host:443", "proxy", domain, site)
        fun RuleEditing.Lookup.row(scope: Reroute.Scope) = condition(scope).let { it.field to it.text }
        val host = lookup("a.example.com")
        assertEquals("domain" to "a.example.com", host.row(Reroute.Scope.Exact))
        assertEquals("domain_suffix" to "example.com", host.row(Reroute.Scope.Domain))
        assertEquals("*.example.com", host.target(host.condition(Reroute.Scope.Domain)))
        val site = lookup("a.example.com", site = Reroute.Site(SiteKey(key = "example.com", name = "Example"), listOf("example.com", "example-cdn.net")))
        assertEquals("domain_suffix" to "example.com, example-cdn.net", site.row(Reroute.Scope.Domain))
        assertEquals("called by the domain, which stays", "example.com", site.target(site.condition(Reroute.Scope.Domain)))
        assertEquals("ip_cidr" to "203.0.113.5/32", lookup("203.0.113.5").row(Reroute.Scope.Domain))
        assertEquals("ip_cidr" to "2001:db8::1/128", lookup("[2001:db8::1]").row(Reroute.Scope.Exact))
        assertEquals("one choice where both make the same rule", listOf(Reroute.Scope.Exact), lookup("a.example.com", null).scopes)
        assertEquals(Reroute.Scope.entries, host.scopes)
        assertEquals("临时：a 3", Reroute.uniqueName("临时：a", listOf("临时：a", "临时：a 2").map { RivuletJson.parseToJsonElement("""{"name":"$it"}""") }))
    }

    /** Only a connection that started since, came from an app and got bytes back is an answer. */
    @Test
    fun anAnswerIsANewConnectionThatGotBytesBack() {
        val f = Flow(destination = "203.0.113.5:443", domain = "a.example.com", source = "s", inbound = "tun-in", network = Network.Tcp, startedMs = 100, generation = 1, id = 1,
            route = RouteSummary(outbound = "proxy", reason = "rule 1"), downloadedBytes = 10, state = FlowState.Established)
        fun seen(vararg flows: Flow, target: String = "A.example.com:443") = FirstConnection.observed(flows.toList(), 100, target)?.id
        assertEquals(1L, seen(f))
        assertEquals("the newest", 2L, seen(f, f.copy(id = 2, startedMs = 120, state = FlowState.Closed), f.copy(id = 3, startedMs = 110)))
        assertEquals("by address", 1L, seen(f, target = "203.0.113.5:443"))
        assertNull(seen(f, target = "a.example.com:80"))
        assertNull(seen(f, target = "b.example.com:443"))
        for (no in listOf(f.copy(startedMs = 99), f.copy(downloadedBytes = 0), f.copy(inbound = ""), f.copy(state = FlowState.Connecting), f.copy(state = FlowState.Rejected),
            f.copy(route = f.route.copy(outbound = "")))) assertNull(no.toString(), seen(no))
    }

    @OptIn(ExperimentalCoroutinesApi::class)
    @Test
    fun reroutesADestinationThenChecksANewConnection() = runTest(UnconfinedTestDispatcher()) {
        val sample = SampleKernel(schema = Repo.configSchema)
        val store = KernelStore(sample, backgroundScope)
        store.start()
        SampleController(sample).start()
        advanceUntilIdle()
        val rules = RulesModel(store, backgroundScope)
        val row = FlowRow.of(store.connection.call(Methods.flowsList, FlowPage()).flows.first { it.id == 101L })
        var ready = false
        rules.beginReroute(row) { ready = true }
        advanceUntilIdle()
        assertTrue(ready)
        val e = rules.editing!!
        // In front of the rule that routes it now, elsewhere than it goes, and only for a while.
        assertEquals(RuleEditing.Kind.New(1), e.kind)
        assertEquals("direct", e.draft.outbound)
        assertFalse(e.toFile)
        assertFalse(rules.unsaved(e))
        rules.commit {}
        advanceUntilIdle()
        val add = sample.sent.last { it.first == "overlay.add" }.second
        assertEquals("${row.host} → direct", RivuletJson.parseToJsonElement(add)["note"].string)
        assertTrue(add, add.contains("insert_rule") && add.contains("before") && add.contains(row.host))
        assertTrue("previewed first", sample.sent.any { it.first == "route.preview" && operations(it) == operations(sample.sent.last { s -> s.first == "overlay.add" }) })

        assertEquals(row.targetAddress, rules.verification?.target)
        assertFalse(rules.verification!!.looked)
        rules.verify()
        advanceUntilIdle()
        assertEquals("direct", rules.verification?.outbound)

        // The page's search offers the same for what it shows.
        rules.search("www.example.com")
        advanceTimeBy(300)
        advanceUntilIdle()
        rules.beginReroute { ready = false }
        advanceUntilIdle()
        assertFalse(ready)
        assertEquals("asked of the kernel, as no connection told it", "example.com", rules.editing?.lookup?.registrable)
        assertEquals("www.example.com", rules.editing?.lookup?.host)
        assertEquals(1, (rules.editing?.kind as RuleEditing.Kind.New).at)
    }

    /** A switch of source drops the old one's keys and nothing else. */
    @Test
    fun ruleSetDraftKeepsWhatItDoesNotShow() {
        val local = RuleSetDraft.of(j("""{"name": "media", "type": "local", "path": "media.srs", "extension": true}"""))
        assertNull(local.problem)
        val moved = local.copy(remote = true, url = " https://example.com/media.srs ")
        assertEquals(j("""{"name": "media", "type": "remote", "format": "binary", "url": "https://example.com/media.srs", "extension": true}"""), moved.value)
        assertFalse(RuleSetDraft.of(j("""{"name": "untyped", "path": "a.srs"}""")).remote)
        assertEquals("地址里不能带用户名和密码", RuleSetDraft(name = "a", url = "https://user:secret@example.com/a.srs").problem)
        assertNull(RuleSetDraft(name = "a", url = "https://example.com/@b/a.srs").problem)
        assertEquals("开头要是 https:// 或 http://", RuleSetDraft(name = "a", url = "ftp://example.com/a.srs").problem)
        assertEquals("填写规则集地址", RuleSetDraft(name = "a").problem)
        assertEquals("https://example.com/a.srs", RuleSetDraft(name = "a", url = "example.com/a.srs").value["url"].string)
        assertNotNull(RuleSetDraft(name = "a", url = "https://example.com/a.txt", format = "mihomo-text").problem)
        assertNull(RuleSetDraft(name = "a", url = "https://example.com/a.txt", format = "mihomo-text", behavior = "domain").problem)
        assertEquals("a behaviour the format does not take is dropped", null, RuleSetDraft(name = "a", url = "https://example.com/a", behavior = "domain").value["behavior"])
    }

    /** The file of a followed configuration has none of its rule sets, which are the other device's. */
    @OptIn(ExperimentalCoroutinesApi::class)
    @Test
    fun aFollowedConfigurationShowsItsRuleSets() = runTest(UnconfinedTestDispatcher()) {
        val sample = SampleKernel(schema = Repo.configSchema)
        sample.links.follow("current")
        val store = KernelStore(sample, backgroundScope)
        store.start()
        SampleController(sample).start()
        advanceUntilIdle()
        val rules = RulesModel(store, backgroundScope)
        rules.load()
        advanceUntilIdle()
        val set = rules.ruleSets.first { it.type == dev.rivulet.control.RuleSetType.Remote }
        val editor = RuleSetEditor(rules, set.name, backgroundScope, UnconfinedTestDispatcher(testScheduler))
        editor.load()
        advanceUntilIdle()
        assertNull(editor.error)
        assertTrue(editor.ready && editor.draft.url.isNotEmpty())
        assertEquals(set.name, editor.draft.name)
        assertFalse(rules.writes)
    }

    @OptIn(ExperimentalCoroutinesApi::class)
    @Test
    fun ruleSetsAreAddedFromAFileEditedAndRemoved() = runTest(UnconfinedTestDispatcher()) {
        val sample = SampleKernel(schema = Repo.configSchema)
        val folder = java.nio.file.Files.createTempDirectory("rule-sets").toFile()
        val store = KernelStore(sample, backgroundScope)
        store.start()
        SampleController(sample).start()
        advanceUntilIdle()
        val view = store.connection.call(Methods.configGet)
        sample.respond(Methods.configGet.name, view.copy(file = view.file.copy(path = java.io.File(folder, "config.jsonc").path)))
        val rules = RulesModel(store, backgroundScope)
        rules.load()
        fun editor(name: String?) = RuleSetEditor(rules, name, backgroundScope, UnconfinedTestDispatcher(testScheduler)).also { it.load(); advanceUntilIdle() }

        val new = editor(null)
        assertFalse(new.changed)
        new.draft = new.draft.copy(name = "cn")
        assertEquals("这个名字已被占用", new.problem)
        new.draft = RuleSetDraft()
        new.pick(RuleSetEditor.Picked("work.json", "{}".toByteArray()))
        assertEquals("work" to "source", new.draft.name to new.draft.format)
        var done = 0
        new.save { _, _ -> done++ }
        advanceUntilIdle()
        assertEquals(1, done)
        assertEquals("{}", java.io.File(folder, "rule-sets/work.json").readText())
        val add = sample.sent.last { it.first == "config.write" }
        assertTrue(add.second, add.second.contains("rule-sets/work.json") && add.second.contains(""""base_path"""))
        assertTrue("checked first", sample.sent.any { it.first == "config.plan" && operations(it) == operations(add) })
        assertTrue(rules.ruleSets.any { it.name == "work" })

        // One the kernel refuses leaves neither the file nor the configuration changed.
        val refused = editor(null)
        refused.pick(RuleSetEditor.Picked("work.json", "[]".toByteArray()))
        refused.draft = refused.draft.copy(name = "other")
        sample.fail(Methods.configPlan.name, RpcException(ErrorCode.INVALID_CONFIG, "bad rule set"))
        refused.save { _, _ -> done++ }
        advanceUntilIdle()
        assertEquals(1, done)
        assertNotNull(refused.error)
        assertEquals(listOf("work.json"), java.io.File(folder, "rule-sets").list()!!.toList())

        val stale = editor("cn")
        stale.draft = stale.draft.copy(interval = "12h")
        val plan = store.connection.call(Methods.configPlan, PlanRequest(variant = PlanRequest.Variant.Patch("[]")))
        sample.respond(Methods.configPlan.name, plan.copy(baseGeneration = plan.baseGeneration + 1))
        val writes = sample.sent.count { it.first == "config.write" }
        stale.save { _, _ -> done++ }
        advanceUntilIdle()
        assertEquals("not over a configuration changed meanwhile", writes, sample.sent.count { it.first == "config.write" })
        assertNotNull(stale.error)

        sample.respond(Methods.configPlan.name, plan)
        val gone = editor("cn")
        gone.save(removing = true) { _, _ -> done++ }
        advanceUntilIdle()
        assertEquals(2, done)
        assertTrue(rules.ruleSets.none { it.name == "cn" })
        folder.deleteRecursively()
    }

    private fun operations(sent: Pair<String, String>) = RivuletJson.parseToJsonElement(sent.second)["patch"].string

    /** Previewed and applied are the same operations at the same place: a temporary rule in
     * effect shifts the positions an unnamed rule has here and in the file. */
    @OptIn(ExperimentalCoroutinesApi::class)
    @Test
    fun previewsWhatItApplies() = runTest(UnconfinedTestDispatcher()) {
        val sample = SampleKernel(schema = Repo.configSchema)
        val store = KernelStore(sample, backgroundScope)
        store.start()
        SampleController(sample).start()
        advanceUntilIdle()
        val view = store.connection.call(Methods.configGet)
        val a = j("""{"domain": ["a.com"], "to": "direct"}""")
        val b = j("""{"domain": ["b.com"], "to": "direct"}""")
        val t = j("""{"domain": ["t.com"], "to": "direct"}""")
        fun put(generation: Long, effective: List<JsonElement>, file: List<JsonElement>) = sample.respond(
            "config.get",
            view.copy(
                config = JsonObject((view.config as JsonObject) + ("rules" to JsonArray(effective))),
                file = view.file.copy(config = JsonObject((view.file.config as JsonObject) + ("rules" to JsonArray(file)))),
                overlays = listOf(Overlay(createdAtMs = 0, id = 1, ops = JsonArray(listOf(json("op" to "insert_rule", "section" to "rules", "value" to t))))),
                generation = generation,
            ),
        )
        put(52, listOf(t, a, b), listOf(a, b))
        val rules = RulesModel(store, backgroundScope)
        rules.load()
        rules.beginEdit(2)
        rules.updateDraft { it.copy(outbound = "proxy") }
        advanceTimeBy(400)
        val shown = sample.sent.last { it.first == "route.preview" }
        assertTrue(shown.second, shown.second.contains(""""target":"write""""))
        assertTrue(operations(shown)!!.contains(""""rule":1"""))

        // For a while instead: previewed again, at its position in effect.
        rules.update { it.copy(toFile = false) }
        assertNull("the old preview is not of this", rules.preview)
        advanceTimeBy(400)
        val temporary = sample.sent.last { it.first == "route.preview" }
        assertTrue(temporary.second.contains(""""target":"overlay""""))
        assertTrue(operations(temporary)!!.contains(""""rule":2"""))

        // Meanwhile a rule was added in front: the edit follows its rule, and what is applied is
        // what was previewed against the configuration as it is now.
        val x = j("""{"domain": ["x.com"], "to": "direct"}""")
        put(53, listOf(t, x, a, b), listOf(x, a, b))
        sample.respond("route.preview", RoutePreview(baseGeneration = 53, changed = emptyList(), flows = 1))
        rules.update { it.copy(toFile = true) }
        var done = false
        rules.commit { done = true }
        advanceUntilIdle()
        assertTrue(done)
        val last = sample.sent.last { it.first == "route.preview" }
        val write = sample.sent.last { it.first == "config.write" }
        assertEquals(operations(last), operations(write))
        assertTrue(write.second, write.second.contains(""""base_generation":53"""))
        assertTrue(operations(write)!!.contains(""""rule":2""") && operations(write)!!.contains("b.com"))
    }

    @Test
    fun networkConditionsKeepTheirValues() {
        val rule = json("wifi_ssid" to listOf("Cafe, 2nd floor", "home 5G"), "not" to json("network_type" to "cellular"), "to" to "direct")
        val draft = RuleDraft.of(rule)
        assertEquals("a name with a comma and spaces stays one", listOf("Cafe, 2nd floor", "home 5G"), draft.rows.first { it.field == "wifi_ssid" }.values)
        assertEquals("as it is written", rule, draft.rule)
        assertEquals(listOf("网络类型 ≠ 蜂窝", "Wi-Fi 名称 Cafe, 2nd floor、home 5G"), RuleText.tokens(rule).sorted().reversed())
    }

    @Test
    fun aConditionOnAnUnreadableNameSaysSo() {
        val wifi = NetworkIdentity(id = "n", kind = NetworkKind.Wifi, name = "Wi-Fi", nameSource = NetworkNameSource.Derived)
        assertEquals(RuleNetwork.Lacking.WifiName, RuleNetwork.lacking("wifi_ssid", wifi))
        assertNull(RuleNetwork.lacking("wifi_ssid", wifi.copy(wifiName = "Home")))
        assertNull("known not to match off Wi-Fi", RuleNetwork.lacking("wifi_ssid", wifi.copy(kind = NetworkKind.Cellular)))
        assertNull(RuleNetwork.lacking("network_type", wifi))
        assertEquals(RuleNetwork.Lacking.Network, RuleNetwork.lacking("network_type", null))
        val nested = json("any" to listOf(json("domain" to "a.example"), json("not" to json("wifi_ssid" to "Home"))), "to" to "direct")
        assertTrue(RuleNetwork.uses(nested, "wifi_ssid"))
        assertFalse(RuleNetwork.uses(nested, "network_type"))
        val catalog = Catalog.empty
        assertTrue(ConfigSummary.of(json("rules" to listOf(nested)), catalog).matchesWifiName)
        assertTrue(ConfigSummary.of(json("dns" to json("rules" to listOf(json("wifi_ssid" to "Home")))), catalog).matchesWifiName)
        assertFalse(ConfigSummary.of(json("rules" to listOf(json("network_type" to "wifi"))), catalog).matchesWifiName)
    }
}
