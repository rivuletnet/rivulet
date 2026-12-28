package dev.rivulet.app

import dev.rivulet.app.logic.Duration
import dev.rivulet.app.logic.Explanation
import dev.rivulet.app.logic.Format
import dev.rivulet.app.logic.JsonText
import dev.rivulet.app.logic.RuleDraft
import dev.rivulet.app.logic.RuleLayout
import dev.rivulet.app.logic.RuleLayout.Line
import dev.rivulet.app.logic.RuleLayout.Seam
import dev.rivulet.app.logic.RuleText
import dev.rivulet.app.model.KernelStore
import dev.rivulet.app.model.RuleAdding
import dev.rivulet.app.model.RuleEditing
import dev.rivulet.app.model.Saving
import dev.rivulet.app.model.add
import dev.rivulet.app.model.addDestination
import dev.rivulet.app.model.addable
import dev.rivulet.app.model.appsRow
import dev.rivulet.app.model.choose
import dev.rivulet.app.model.comment
import dev.rivulet.app.model.dirty
import dev.rivulet.app.model.discard
import dev.rivulet.app.model.discardAndLeave
import dev.rivulet.app.model.dismiss
import dev.rivulet.app.model.end
import dev.rivulet.app.model.leave
import dev.rivulet.app.model.move
import dev.rivulet.app.model.open
import dev.rivulet.app.model.pack
import dev.rivulet.app.model.save
import dev.rivulet.app.model.saveAndLeave
import dev.rivulet.app.model.shown
import dev.rivulet.app.model.stay
import dev.rivulet.app.model.tell
import dev.rivulet.app.model.type
import dev.rivulet.app.model.unpack
import dev.rivulet.app.model.unsaved
import dev.rivulet.control.HistoryChanges
import dev.rivulet.control.HistoryEntry
import dev.rivulet.control.Methods
import dev.rivulet.control.RivuletJson
import dev.rivulet.control.WritePatch
import dev.rivulet.control.array
import dev.rivulet.control.call
import dev.rivulet.control.get
import dev.rivulet.control.string
import kotlinx.serialization.json.JsonElement
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

private fun j(text: String): JsonElement = RivuletJson.parseToJsonElement(text)

private fun text(e: JsonElement) = JsonText.canonical(e)

/** The page of a rule (the macOS App's `RuleDetailsTests`): looking changes nothing, nothing is
 * lost or kept unasked, and what is done can be taken back. */
class RuleDetailsTest {
    private val file = Saving(true)

    private fun RulesTestPage.at(name: String) = rules.list.indexOfFirst { it.name == name }.also { assertTrue(name, it >= 0) }

    private fun RulesTestPage.draft(change: (RuleDraft) -> RuleDraft) = rules.updateDraft(change)

    private suspend fun RulesTestPage.elsewhere(patch: String) {
        val generation = kernel.call(Methods.configGet).generation
        kernel.call(Methods.configWrite, WritePatch(actor = "agent", baseGeneration = generation, patch = patch))
        rules.load()
        settle()
    }

    private val RulesTestPage.patch get() = RivuletJson.parseToJsonElement(kernel.sent.last { it.first == Methods.configWrite.name }.second)["patch"].string!!

    /** Under a rule stands one thing: what it asks for when its name is over it, else what is
     * written beside it, else what its rule sets are. */
    @Test
    fun theSecondLineSaysOneThing() = rulesTest("notes") {
        assertEquals(
            listOf(null, "打印机", "远程 · 域名", "域名关键字 tracker", "远程 · 域名", "远程 · IP", null, null, null),
            rules.list.map { RuleText.second(it.rule, rules.layout.beside(it.index), rules.ruleSets) },
        )
        assertEquals("域名后缀 corp.example.com 或 IP 段 10.20.0.0/16", RuleText.title(rules.list[6].rule))
    }

    @Test
    fun commentsStandWhereTheyAreWritten() = rulesTest("notes") {
        val lines = rules.layout.lines
        assertEquals(listOf(Line.Between(Seam(0, above = "局域网和本机，不走代理")), Line.Rule(0), Line.Rule(1), Line.Between(Seam(2, spaced = true, above = "广告"))), lines.take(4))
        assertEquals(
            listOf(Line.Rule(5), Line.Between(Seam(6, above = "公司，要先连 VPN")), Line.Rule(6), Line.Rule(7), Line.Between(Seam(8, below = "以上每月看一次", spaced = true)), Line.Rule(8)),
            lines.takeLast(6),
        )
        assertNull("the title of several rules is none's own", rules.comment(rules.list[0]))
        assertEquals(listOf(Line.Rule(0), Line.Rule(1), Line.Rule(2)), RuleLayout(3, emptyList(), emptyList()).lines)
    }

    @Test
    fun conditionsOfWhichAnyIsEnoughAreEdited() {
        val any = j("""{"any": [{"domain": "a.example"}, {"not": {"port": 53}}], "to": "direct"}""")
        val d = RuleDraft.of(any, lists = true)
        assertTrue(d.either && d.rows.size == 2 && d.extra.isEmpty())
        assertEquals(text(any), text(d.rule))
        val all = d.copy(either = false).rule
        assertNull(all["any"])
        assertNotNull(all["domain"])
        assertNotNull(all["not"]["port"])
        assertNotNull(RuleDraft.of(any).extra["any"])
        assertEquals("an editor without the choice keeps it", text(any), text(RuleDraft.of(any).rule))
        val deeper = j("""{"any": [{"domain": "a.example", "port": 1}], "to": "direct"}""")
        assertNotNull(RuleDraft.of(deeper, lists = true).extra["any"])
        assertEquals(text(deeper), text(RuleDraft.of(deeper, lists = true).rule))
    }

    @Test
    fun whatIsNotChangedStaysAsItIsWritten() {
        val rule = j("""{"domain": "localhost", "port": [80], "not": {"process_name": "a"}, "resolve": false, "action": "reject", "method": "reset"}""")
        var d = RuleDraft.of(rule)
        assertEquals(text(rule), text(d.rule))
        d = d.copy(rows = d.rows.map { if (it.field == "domain") it.copy(text = "localhost, example.com") else it })
        assertEquals(j("""["localhost", "example.com"]"""), d.rule["domain"])
        for (key in listOf("port", "not", "method")) assertEquals(key, rule[key], d.rule[key])
        d = d.copy(action = RuleDraft.Action.Route, outbound = "direct")
        assertEquals("direct", d.rule["to"].string)
        assertTrue(d.rule["action"] == null && d.rule["method"] == null)
    }

    @Test
    fun lookingChangesNothingAndNeverAsks() = rulesTest("mixed") {
        for (i in rules.list.indices) {
            rules.open(i)
            assertTrue("rule ${i + 1}", rules.shown?.index == i && !rules.unsaved)
            var gone = false
            rules.leave { gone = true }
            assertTrue(gone && rules.leaving == null)
        }
        rules.dismiss()
        assertTrue(rules.editing == null && writes.isEmpty())
    }

    @Test
    fun aChangeWaitsAndTakenBackByHandIsNone() = rulesTest("mixed") {
        rules.open(2)
        val was = rules.editing!!.draft
        draft { it.copy(outbound = "direct", rows = it.rows.dropLast(1)) }
        assertTrue(rules.dirty)
        settle()
        assertNotNull(rules.preview)
        rules.discard()
        assertTrue(!rules.dirty && rules.restored && rules.shown?.index == 2)
        assertEquals(was, rules.editing!!.draft)
        draft { it.copy(outbound = "direct") }
        assertTrue(rules.dirty)
        draft { it.copy(outbound = was.outbound) }
        assertFalse(rules.dirty)
        assertTrue(writes.isEmpty())
    }

    @Test
    fun leavingAsksOnce() = rulesTest("mixed") {
        var gone = 0
        rules.open(2)
        draft { it.copy(name = "电影") }
        rules.leave { gone++ }
        assertTrue(gone == 0 && rules.leaving != null && rules.shown?.index == 2)
        rules.stay()
        assertTrue(rules.leaving == null && rules.editing?.draft?.name == "电影")
        rules.leave { gone++ }
        rules.discardAndLeave()
        assertTrue(gone == 1 && rules.editing == null && writes.isEmpty())
        // Once more, saved this time.
        rules.open(2)
        assertEquals("视频", rules.editing?.draft?.name)
        draft { it.copy(name = "电影") }
        rules.leave { gone++ }
        rules.saveAndLeave()
        settle()
        assertEquals(2, gone)
        assertEquals("电影", rules.list[2].name)
        assertEquals(listOf(Methods.configWrite.name), writes)
    }

    @Test
    fun savedItStaysOpenAndCanBeTakenBack() = rulesTest("mixed") {
        val before = rules.list.map { it.rule }
        val comment = rules.comment(rules.list[0])
        rules.open(0)
        draft { it.copy(outbound = "direct", comment = "不用 VPN 了\n先直连") }
        rules.save(file)
        settle()
        assertEquals("direct", rules.list[0].rule["to"].string)
        assertTrue(!rules.dirty && rules.shown?.index == 0 && rules.said?.text == "已保存")
        assertEquals("不用 VPN 了\n先直连", rules.comment(rules.list[0]))
        undo()
        assertEquals(before, rules.list.map { it.rule })
        assertTrue(!rules.dirty && rules.shown?.index == 0)
        assertEquals("wg", rules.editing?.draft?.outbound)
        assertEquals(comment, rules.comment(rules.list[0]))
        assertEquals(comment.orEmpty(), rules.editing?.draft?.comment)
        assertEquals(listOf(Methods.configWrite.name, Methods.configRollback.name), writes)
    }

    @Test
    fun onlyTheCommentIsWrittenWithTheRuleAsItIs() = rulesTest("mixed") {
        val rule = rules.list[4].rule
        rules.open(4)
        draft { it.copy(comment = "") }
        rules.save(file)
        settle()
        assertNull(rules.comment(rules.list[4]))
        assertEquals(rule, rules.list[4].rule)
        assertTrue(patch, patch.contains(""""comment":"""""))
    }

    /** Back is pressed while it is being saved: it goes once that is done, without asking. */
    @Test
    fun leavingWhileItIsSavedWaitsForThat() = rulesTest("mixed") {
        var gone = 0
        rules.open(2)
        draft { it.copy(name = "电影") }
        rules.committing = true
        rules.leave { gone++ }
        assertTrue(gone == 0 && rules.leaving == null)
        rules.committing = false
        rules.save(file)
        settle()
        assertEquals(1, gone)
        assertNull(rules.editing)
        assertEquals("电影", rules.list[2].name)
    }

    @Test
    fun whatIsDoneAtOnceCanBeTakenBack() = rulesTest("mixed") {
        val before = rules.list.map { it.rule }
        val layout = rules.layout.lines
        fun back() {
            undo()
            assertEquals(before, rules.list.map { it.rule })
            assertEquals(layout, rules.layout.lines)
        }
        rules.setEnabled(rules.list[0], false)
        settle()
        assertTrue(rules.list[0].disabled && rules.said?.text == "已停用")
        back()
        rules.remove(rules.list[1], write = true)
        settle()
        assertTrue(rules.list.size == before.size - 1 && rules.said?.text == "已删除")
        back()
        val comment = rules.comment(rules.list[0])
        rules.move(0, RuleLayout.Place(3, true))
        settle()
        assertEquals("公司内网", rules.list[3].name)
        assertEquals("the comment goes with its rule", comment, rules.comment(rules.list[3]))
        back()
    }

    /** A configuration that never ran has no version before its first change, which keeps one. */
    @Test
    fun theFirstChangeEverCanBeTakenBack() = rulesTest("mixed") {
        val before = rules.list.map { it.rule }
        val base = rules.generation!!
        rules.setEnabled(rules.list[0], false)
        settle()
        val made = rules.generation!!
        val none = HistoryChanges(
            controlChanged = false, dnsRulesChanged = false, dnsSettingsChanged = false, items = emptyList(), latencyTestChanged = false,
            routeRulesChanged = true, routeSettingsChanged = false, rulesMoved = false, subscriptionsChanged = false,
        )
        fun entry(generation: Long) = HistoryEntry(appliedAtMs = 0, changes = none, generation = generation)
        kernel.respond(Methods.configHistory.name, listOf(entry(base - 1), entry(base), entry(made)))
        rules.tell("已停用", 0, KernelStore.Made(made))
        undo()
        assertEquals(before, rules.list.map { it.rule })
    }

    /** Someone else's change after it would be taken back with it. */
    @Test
    fun whatOthersDidSinceIsNotTakenBack() = rulesTest("mixed") {
        rules.setEnabled(rules.list[0], false)
        settle()
        val undo = rules.said!!.undo!!
        elsewhere("""[{"op":"remove_rule","section":"rules","rule":3}]""")
        val now = rules.list.map { it.rule }
        undo()
        settle()
        assertEquals("没有撤销：之后又有别的改动", failure)
        assertEquals(now, rules.list.map { it.rule })
    }

    @Test
    fun aTemporaryRuleEndsLastsLongerOrStays() = rulesTest("mixed") {
        fun temporary() = rules.list.firstOrNull { it.name == "下载走直连" }?.overlay
        val size = rules.list.size
        val at = at("下载走直连")
        val end = temporary()!!.expiresAtMs!!
        rules.open(at)
        draft { it.copy(lasts = RuleDraft.Lasts.More(Duration.Day)) }
        rules.save(file)
        settle()
        assertTrue(temporary()!!.expiresAtMs!! > end + 80_000_000)
        assertEquals("it goes on showing", "下载走直连", rules.shown?.name)
        rules.end(rules.list[at])
        settle()
        assertTrue(temporary() == null && rules.editing == null)
        undo()
        assertNotNull(temporary())
        rules.open(at("下载走直连"))
        draft { it.copy(lasts = RuleDraft.Lasts.Always) }
        rules.save(file)
        settle()
        assertNull(temporary())
        assertEquals(at, at("下载走直连"))
        assertNotNull(rules.list[at].fileIndex)
        undo()
        assertNotNull(temporary())
        assertEquals(size, rules.list.size)
    }

    /** A name and an address in one rule: the kernel wants all conditions of a rule, and no
     * connection has both. */
    @Test
    fun namesAndAddressesTypedTogetherAreEither() = rulesTest("mixed") {
        val size = rules.list.size
        rules.add()
        assertFalse(rules.addable || rules.dirty)
        rules.type("https://news.example.com/a?b=1，10.0.0.8")
        assertTrue(rules.addable && rules.dirty)
        assertEquals(listOf(RuleDraft.Row(field = "domain_suffix", text = "news.example.com"), RuleDraft.Row(field = "ip_cidr", text = "10.0.0.8/32")), rules.editing!!.draft.rows)
        settle()
        assertEquals("before the rule that has it now", 2, rules.adding?.natural)
        draft { it.copy(outbound = "direct") }
        rules.save(file)
        settle()
        assertEquals(size + 1, rules.list.size)
        assertEquals(text(j("""{"any": [{"domain_suffix": ["news.example.com"]}, {"ip_cidr": ["10.0.0.8/32"]}], "to": "direct"}""")), text(rules.list[2].rule))
        assertEquals("域名后缀 news.example.com 或 IP 段 10.0.0.8/32", RuleText.title(rules.list[2].rule))
        assertTrue(rules.shown?.index == 2 && rules.said?.text == "已添加")
        undo()
        assertTrue(rules.list.size == size && rules.editing == null)
        // Of one kind it is one condition, also after there were two.
        rules.add()
        rules.type("a.example,10.0.0.8")
        rules.type("a.example,b.example")
        assertEquals(text(j("""{"domain_suffix": ["a.example", "b.example"], "to": "direct"}""")), text(rules.editing!!.draft.copy(outbound = "direct").rule))
    }

    @Test
    fun openedAndNotFilledInNothingIsLost() = rulesTest("mixed") {
        rules.add()
        rules.choose(RuleAdding.What.Other)
        assertFalse("a condition without a value", rules.unsaved)
        rules.choose(RuleAdding.What.App)
        rules.appsRow()
        assertFalse(rules.unsaved)
        rules.choose(RuleAdding.What.Site)
        draft { it.copy(outbound = "direct") }
        assertTrue(rules.unsaved)
    }

    /** What was typed for one kind is there again after a look at the others. */
    @Test
    fun eachKindKeepsWhatWasTypedForIt() = rulesTest("mixed") {
        rules.add()
        settle()
        rules.type("video.example.com")
        settle()
        val site = rules.editing!!
        assertEquals("where the rule is that has it now", RuleEditing.Kind.New(2), site.kind)
        rules.choose(RuleAdding.What.Protocol)
        assertTrue(rules.editing!!.draft.rows.isEmpty() && rules.adding?.typed == "")
        assertTrue("it can still be lost", rules.unsaved)
        rules.choose(RuleAdding.Known.all[2].first())
        rules.choose(RuleAdding.What.Site)
        assertEquals("video.example.com", rules.adding?.typed)
        assertEquals(site.draft, rules.editing!!.draft)
        assertEquals(site.kind, rules.editing!!.kind)
        settle()
        assertEquals(site.kind, rules.editing!!.kind)
        rules.choose(RuleAdding.What.Protocol)
        assertEquals("SSH", rules.adding?.typed)
        // Emptied, nothing of it is left.
        rules.choose(RuleAdding.What.Site)
        rules.type("")
        assertTrue("the other one", rules.unsaved)
    }

    @Test
    fun whatWasLookedUpGoesElsewhereInOneStep() = rulesTest("mixed") {
        rules.search("video.example.com")
        settle()
        assertNotNull(rules.explanation)
        rules.addDestination()
        assertEquals(RuleAdding.What.Other, rules.adding?.what)
        assertEquals(RuleEditing.Kind.New(2), rules.editing?.kind)
        assertEquals(listOf(RuleDraft.Row(field = "domain", text = "video.example.com")), rules.editing!!.draft.rows)
        assertFalse(rules.unsaved)
    }

    /** Whether the rule that waits for the address takes it is not known: after it, one might do nothing. */
    @Test
    fun whatWaitsForItsAddressGoesElsewhereBeforeTheRuleThatWaits() = rulesTest("mixed") {
        for ((need, at) in listOf("resolve" to 3, "identify" to 1)) {
            val missed = (0 until at).joinToString("") { """{"event":"rule","rule":$it,"result":"missed","reason":"domain"},""" }
            kernel.respond(Methods.routeExplain.name, j("""{"destination":"video.example.com:443","pending":"$need","route":null,"trace":{"events":[$missed{"event":"requested","rule":$at,"need":"$need"}],"decision":null}}"""))
            rules.search("$need.example.com")
            settle()
            val e = rules.explanation!!
            assertEquals(Explanation.Verdict.Pending(need), e.verdict)
            assertNull(e.matched)
            assertNull("no rule is marked", rules.matchedIndex)
            assertFalse(e.usedDefault)
            assertEquals((0..at).toList(), e.rows.map { it.index })
            assertEquals(Explanation.Result.Pending, e.rows.last().result)
            rules.addDestination()
            assertEquals(RuleEditing.Kind.New(at), rules.editing?.kind)
            assertEquals(at, rules.adding?.natural)
            rules.dismiss()
            // A site typed for a new rule is asked about the same way.
            rules.add()
            settle()
            rules.type("$need.example.com")
            settle()
            assertEquals(RuleEditing.Kind.New(at), rules.editing?.kind)
            rules.dismiss()
            // And what a connection's page sends elsewhere.
            rules.beginReroute {}
            settle()
            assertEquals(RuleEditing.Kind.New(at), rules.editing?.kind)
            rules.dismiss()
        }
    }

    /** The kernel writes what there is none of as a null, which is not a thing that is there. */
    @Test
    fun aNullInAnExplanationIsNothing() {
        fun of(json: String, rule: String = "{}") = Explanation(j(json), listOf(j(rule)))
        assertNull(of("""{"route":null,"trace":{"events":[],"decision":null}}""").verdict)
        val direct = of("""{"route":{"outbound":null},"trace":{"events":[],"decision":{"rule":null,"inferred":null,"action":{"reject":null}}}}""")
        assertNull(direct.verdict)
        assertTrue(direct.usedDefault)
        val matched = """{"destination":"a.example:443","trace":{"events":[{"event":"rule","rule":0,"result":"matched"}],"decision":{"rule":0}}}"""
        assertEquals("端口 443", of(matched, """{"rule_set":null,"ip_cidr":null,"mode":null,"network":null,"port":443}""").matched?.why)
        val none = of("""{"resolution":{"name":"a.example","result":{"addresses":null,"failed":null}},"trace":{"events":[],"decision":null}}""")
        assertEquals("a.example 解析后没有地址", none.resolution)
    }

    @Test
    fun choicesComeFromTheLatestConnections() = rulesTest("mixed") {
        rules.add()
        settle()
        assertTrue(rules.adding?.sites?.isNotEmpty() == true)
        rules.choose(RuleAdding.What.App)
        assertNotNull("known to be none, or some", rules.adding?.apps)
        val app = RuleAdding.Choice("Podcasts", "com.example.podcasts", taken = 3)
        rules.choose(app)
        assertEquals(listOf(RuleDraft.Row(field = "package_name", text = app.value)), rules.editing!!.draft.rows)
        assertEquals("before the rule that has its connections now", RuleEditing.Kind.New(3), rules.editing?.kind)
        rules.choose(RuleAdding.What.Protocol)
        assertTrue(rules.editing!!.draft.rows.isEmpty() && !rules.addable)
        rules.choose(RuleAdding.Known.all[2].first())
        assertEquals(listOf(RuleDraft.Row(field = "port", text = "22")), rules.editing!!.draft.rows)
    }

    /** The latest connections of a rule name a site once, however it was written. */
    @Test
    fun aSiteIsAmongTheLatestOnce() = rulesTest("mixed") {
        var some = false
        for (i in rules.list.indices) {
            rules.open(i)
            settle()
            val hosts = rules.recent!!.map { it.host.lowercase() }
            some = some || hosts.isNotEmpty()
            assertEquals(hosts.distinct(), hosts)
        }
        assertTrue(some)
    }

    /** What matched since stands under the count, without the page being opened anew. */
    @Test
    fun theLatestGoOnWithTheCount() = rulesTest("mixed") {
        rules.open(2)
        settle()
        fun asked() = kernel.sent.count { it.first == Methods.flowsList.name }
        val before = asked()
        rules.loadHits()
        settle()
        assertEquals("nothing matched", before, asked())
        val rule = rules.list[2]
        val hits = rules.hit(rule)!!.hits
        kernel.matched(rule.rule)
        rules.loadHits()
        assertNotNull("what there was stays meanwhile", rules.recent)
        settle()
        assertEquals(hits + 1, rules.hit(rule)!!.hits)
        assertTrue(asked() > before)
    }

    /** Someone else's change of another rule leaves the one being edited as it is typed. */
    @Test
    fun editingGoesOnWhileOthersChangeOtherRules() = rulesTest("mixed") {
        rules.open(2)
        draft { it.copy(name = "电影") }
        elsewhere("""[{"op":"remove_rule","section":"rules","rule":"公司内网"}]""")
        assertTrue(rules.shown?.index == 1 && rules.editing?.draft?.name == "电影" && !rules.stale)
        rules.save(file)
        settle()
        assertTrue(rules.list[1].name == "电影" && !rules.dirty)
    }

    /** 撤销 of what was saved, with the next change already begun. */
    @Test
    fun takingBackKeepsTheChangeBegunSince() = rulesTest("mixed") {
        rules.open(1)
        val was = rules.shown!!.rule
        draft { it.copy(name = "电影") }
        rules.save(file)
        settle()
        draft { it.copy(comment = "周末") }
        undo()
        assertEquals("as it was in the file", text(was), text(rules.list[1].rule))
        assertTrue("and still changed here", rules.dirty && !rules.stale && rules.editing?.draft?.comment == "周末")
        rules.save(file)
        settle()
        assertTrue(rules.list[1].name == "电影" && rules.comment(rules.list[1]) == "周末" && !rules.dirty)
    }

    /** The system took the App away with a rule half changed, and with one half put together. */
    @Test
    fun whatIsHalfDoneComesBack() = rulesTest("mixed") {
        rules.open(2)
        assertNull("nothing to keep of a look", rules.pack()?.takeIf { rules.unsaved })
        draft { it.copy(name = "电影", comment = "周末", rows = it.rows + RuleDraft.Row(negate = true, field = "port", text = "53")) }
        val draft = rules.editing!!.draft
        val again = another()
        again.unpack(rules.pack()!!)
        settle()
        assertEquals(draft, again.editing?.draft)
        assertTrue(again.unsaved && again.shown?.index == 2)
        rules.dismiss()

        rules.add()
        rules.type("a.example,10.0.0.8")
        draft { it.copy(outbound = "direct", name = "新的") }
        val new = another()
        new.unpack(rules.pack()!!)
        settle()
        assertEquals(text(rules.editing!!.draft.rule), text(new.editing!!.draft.rule))
        assertEquals("a.example,10.0.0.8", new.adding?.typed)
        assertEquals(RuleAdding.What.Site, new.adding?.what)
        assertTrue(new.unsaved && new.addable && writes.isEmpty())
    }

    @Test
    fun threeHundredRulesOpenInTurn() = rulesTest("mixed", 300) {
        assertTrue("${rules.list.size}", rules.list.size >= 300)
        for (i in rules.list.indices) rules.open(i)
        assertEquals(rules.list.lastIndex, rules.shown?.index)
        settle()
        assertNotNull(rules.recent)
    }

    @Test
    fun theTimeLeftIsShort() {
        assertEquals("52 分钟", Format.remaining(52 * 60_000L, 0))
        assertEquals("不到 1 分钟", Format.remaining(10, 0))
        assertEquals("5 小时", Format.remaining(5 * 3_600_000L + 1, 0))
        assertEquals("52 分钟后", Format.until(52 * 60_000L, 0))
    }
}
