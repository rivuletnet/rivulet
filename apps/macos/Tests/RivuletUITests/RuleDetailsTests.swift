import Foundation
import RivuletControl
import Testing

@testable import RivuletKit

/// A rule's details beside the list: looking changes nothing, nothing is lost or kept unasked,
/// and what is done can be taken back.
@MainActor @Suite struct RuleDetailsTests {
    private func page(_ sample: RuleSample = .mixed, count: Int? = nil) async throws -> (SampleKernel, WindowModel, RulesModel) {
        let kernel = SampleKernel()
        kernel.showRules(sample, count: count)
        let store = KernelStore(connection: kernel)
        store.start()
        try #require(await until { store.runtime != nil && store.info != nil })
        let window = WindowModel(store: store)
        // A busy computer may look late.
        window.said.lasts = (.seconds(120), .seconds(120))
        window.attach()
        window.page = .rules
        let rules = try #require(window.rules)
        try #require(await until { !rules.list.isEmpty && rules.hits != nil && !rules.ruleSets.isEmpty && (sample != .mixed || !rules.shadowed.isEmpty) })
        return (kernel, window, rules)
    }

    private func at(_ name: String, _ rules: RulesModel) throws -> Int { try #require(rules.list.firstIndex { $0.name == name }) }

    private func writes(_ kernel: SampleKernel) -> [String] {
        kernel.sent.filter { [Methods.configWrite.name, Methods.overlayAdd.name, Methods.overlayRemove.name, Methods.configRollback.name].contains($0.method) }.map(\.method)
    }

    /// Under a rule stands one thing: what it asks for when its name is over it, else what is
    /// written beside it, else what its rule sets are.
    @Test func theSecondLineSaysOneThing() async throws {
        let (_, window, rules) = try await page(.notes)
        defer { window.detach() }
        let second = rules.list.map { RuleText.second($0.rule, comment: rules.layout.beside($0.index), sets: rules.ruleSets) }
        #expect(second == [nil, "打印机", "远程 · 域名", "域名关键字 tracker", "远程 · 域名", "远程 · IP", nil, nil, nil])
        #expect(RuleText.title(rules.list[6].rule) == "域名后缀 corp.example.com 或 IP 段 10.20.0.0/16")
    }

    @Test func commentsStandWhereTheyAreWritten() async throws {
        let (_, window, rules) = try await page(.notes)
        defer { window.detach() }
        let lines = rules.layout.lines
        #expect(lines.prefix(4) == [.seam(.init(at: 0, above: "局域网和本机，不走代理")), .rule(0), .rule(1), .seam(.init(at: 2, spaced: true, above: "广告"))])
        #expect(lines.suffix(6) == [.rule(5), .seam(.init(at: 6, above: "公司，要先连 VPN")), .rule(6), .rule(7), .seam(.init(at: 8, below: "以上每月看一次", spaced: true)), .rule(8)])
        #expect(rules.comment(rules.list[0]) == nil, "the title of several rules is none's own")
        #expect(RuleLayout(count: 3, blocks: [], comments: []).lines == [.rule(0), .rule(1), .rule(2)])
    }

    @Test func conditionsOfWhichAnyIsEnoughAreEdited() {
        let any = JSONValue.object(["any": .array([.object(["domain": .string("a.example")]), .object(["not": .object(["port": .number(53)])])]), "to": .string("direct")])
        var d = RuleDraft(rule: any, lists: true)
        #expect(d.either && d.rows.count == 2 && d.extra.isEmpty && d.rule == any)
        d.either = false
        #expect(d.rule["any"] == nil && d.rule["domain"] != nil && d.rule["not"]?["port"] != nil)
        #expect(RuleDraft(rule: any).extra["any"] != nil && RuleDraft(rule: any).rule == any, "an editor without the choice keeps it")
        let deeper = JSONValue.object(["any": .array([.object(["domain": .string("a.example"), "port": .number(1)])]), "to": .string("direct")])
        #expect(RuleDraft(rule: deeper, lists: true).extra["any"] != nil && RuleDraft(rule: deeper, lists: true).rule == deeper)
    }

    @Test func lookingChangesNothingAndNeverAsks() async throws {
        let (kernel, window, rules) = try await page()
        defer { window.detach() }
        for i in rules.list.indices {
            rules.open(i)
            #expect(rules.shown?.index == i && !rules.dirty && rules.leaving == nil && rules.selection == [i], "rule \(i + 1)")
        }
        rules.close()
        #expect(rules.editing == nil && rules.selection.isEmpty && writes(kernel).isEmpty)
    }

    @Test func aChangeWaitsAndTakenBackByHandIsNone() async throws {
        let (kernel, window, rules) = try await page()
        defer { window.detach() }
        rules.open(2)
        rules.editing?.draft.outbound = "direct"
        rules.editing?.draft.rows.removeLast()
        #expect(rules.dirty)
        #expect(await until { rules.preview != nil })
        #expect(writes(kernel).isEmpty)
        rules.discard()
        #expect(!rules.dirty && rules.restored && rules.shown?.index == 2 && rules.editing?.draft == rules.original)
        rules.editing?.draft.outbound = "direct"
        #expect(rules.dirty && !rules.restored)
        rules.editing?.draft.outbound = "proxy"
        #expect(!rules.dirty)
        #expect(writes(kernel).isEmpty)
    }

    @Test(arguments: ["another", "close", "page"]) func leavingAsksOnce(_ way: String) async throws {
        let (kernel, window, rules) = try await page()
        defer { window.detach() }
        func go() {
            switch way {
            case "another": rules.open(4)
            case "close": rules.close()
            default: window.page = .config
            }
        }
        func gone() -> Bool {
            switch way {
            case "another": rules.shown?.index == 4 && !rules.dirty
            case "close": rules.editing == nil
            default: window.page == .config
            }
        }
        rules.open(2)
        rules.editing?.draft.name = "电影"
        go()
        #expect(rules.leaving != nil && rules.selection == [2] && rules.shown?.index == 2 && !gone())
        rules.stay()
        #expect(rules.leaving == nil && rules.editing?.draft.name == "电影" && window.page == .rules)
        go()
        rules.discardAndLeave()
        #expect(gone() && writes(kernel).isEmpty)
        // Once more, saved this time.
        window.page = .rules
        rules.open(2)
        #expect(rules.editing?.draft.name == "视频")
        rules.editing?.draft.name = "电影"
        go()
        rules.save(.init(.write))
        #expect(await until { gone() && !rules.committing })
        #expect(await until { rules.list[2].name == "电影" } && writes(kernel) == [Methods.configWrite.name])
    }

    @Test func savedItStaysOpenAndCanBeTakenBack() async throws {
        let (kernel, window, rules) = try await page()
        defer { window.detach() }
        let before = rules.list.map(\.rule), comment = rules.comment(rules.list[0])
        rules.open(0)
        rules.editing?.draft.outbound = "direct"
        rules.editing?.draft.comment = "不用 VPN 了\n先直连"
        rules.save(.init(.write))
        #expect(await until { !rules.saving && !rules.dirty && rules.list[0].rule["to"] == .string("direct") })
        #expect(rules.shown?.index == 0 && rules.comment(rules.list[0]) == "不用 VPN 了\n先直连")
        #expect(await until { window.said.word?.text == "已保存" && window.said.word?.undoable == true })
        window.said.takeBack()
        #expect(await until { rules.list.map(\.rule) == before && !rules.dirty && rules.editing?.draft.outbound == "wg" })
        #expect(rules.comment(rules.list[0]) == comment && rules.editing?.draft.comment == comment && rules.shown?.index == 0)
        #expect(writes(kernel) == [Methods.configWrite.name, Methods.configRollback.name])
    }

    @Test func onlyTheCommentIsWrittenWithTheRuleAsItIs() async throws {
        let (kernel, window, rules) = try await page()
        defer { window.detach() }
        let rule = rules.list[4].rule
        rules.open(4)
        rules.editing?.draft.comment = ""
        rules.save(.init(.write))
        #expect(await until { rules.comment(rules.list[4]) == nil && !rules.saving })
        #expect(rules.list[4].rule == rule)
        let sent = try #require(kernel.sent.last { $0.method == Methods.configWrite.name }?.params)
        let patch = try #require(try JSONDecoder().decode(WritePatch.self, from: Data(sent.utf8)).patch)
        #expect(patch.contains(#""comment":"""#))
    }

    @Test func whatIsNotChangedStaysAsItIsWritten() {
        let rule = JSONValue.object([
            "domain": .string("localhost"), "port": .array([.number(80)]), "not": .object(["process_name": .string("a")]),
            "resolve": .bool(false), "action": .string("reject"), "method": .string("reset"),
        ])
        var d = RuleDraft(rule: rule)
        #expect(d.rule == rule)
        d.rows[0].text = "localhost, example.com"
        #expect(d.rule["domain"] == .array([.string("localhost"), .string("example.com")]))
        #expect(d.rule["port"] == rule["port"] && d.rule["not"] == rule["not"] && d.rule["method"] == rule["method"])
        (d.action, d.outbound) = (.route, "direct")
        #expect(d.rule["to"] == .string("direct") && d.rule["action"] == nil && d.rule["method"] == nil)
    }

    @Test func aNewEditWaitsForTheRollback() async throws {
        let (kernel, window, rules) = try await page()
        defer { window.detach() }
        rules.setEnabled(rules.list[0], false, told: true)
        try #require(await until { rules.list[0].disabled && window.said.word?.undoable == true })
        window.said.takeBack()
        // Before the rollback task gets its first turn, the old row is still on screen.
        rules.open(0)
        rules.editing?.draft.comment = "typing"
        #expect(rules.editing == nil)
        try #require(await until { !rules.list[0].disabled && rules.still })
        #expect(!rules.stale && rules.store.actionError == nil)
        rules.open(0)
        #expect(rules.shown?.disabled == false && rules.editing?.draft.disabled == false)
        #expect(writes(kernel) == [Methods.configWrite.name, Methods.configRollback.name])
    }

    @Test func whatIsDoneAtOnceCanBeTakenBack() async throws {
        let (_, window, rules) = try await page()
        defer { window.detach() }
        let before = rules.list.map(\.rule), layout = rules.layout
        func back() async -> Bool {
            #expect(await until { window.said.word?.undoable == true })
            window.said.takeBack()
            return await until { rules.still && rules.list.map(\.rule) == before && rules.layout == layout }
        }
        rules.setEnabled(rules.list[0], false, told: true)
        #expect(await until { rules.list[0].disabled && window.said.word?.text == "已停用" })
        #expect(await back())
        rules.remove(rules.list[1], mode: .write, told: true)
        #expect(await until { rules.list.count == 11 && window.said.word?.text == "已删除" })
        #expect(await back())
        rules.move(from: 0, to: .init(at: 3, under: true))
        #expect(await until { rules.list[3].name == "公司内网" && window.said.word?.undoable == true })
        #expect(rules.comment(rules.list[3]) == layout.comment(0), "the comment goes with its rule")
        #expect(await back())
    }

    /// Without anything of the user's own left, the kernel has it follow the provider again.
    @Test func removingTheLastOfOnesOwnSaysThatItFollowsAgain() async throws {
        let (kernel, window, rules) = try await page()
        defer { window.detach() }
        kernel.respond(Methods.managedStatus.name, with: SampleKernel.managed(now: Date()))
        rules.remove(rules.list[1], mode: .write, told: true)
        #expect(await until { window.said.word?.text == "已删除 · 已改回跟随机场" && window.said.word?.undoable == true })
    }

    /// Someone else's change after it would be taken back with it.
    @Test func whatOthersDidSinceIsNotTakenBack() async throws {
        let (kernel, window, rules) = try await page()
        defer { window.detach() }
        rules.setEnabled(rules.list[0], false, told: true)
        #expect(await until { window.said.word?.undoable == true })
        let generation = try await kernel.call(Methods.configGet).generation
        _ = try await kernel.call(Methods.configWrite, WritePatch(actor: "agent", baseGeneration: generation, patch: #"[{"op":"remove_rule","section":"rules","rule":3}]"#))
        #expect(await until { rules.list.count == 11 })
        #expect(await until { window.said.word?.undoable == true })
        window.said.takeBack()
        #expect(await until { window.store.actionError != nil || window.said.word?.failed == true })
        #expect(rules.list.count == 11 && rules.list[0].disabled)
    }

    @Test func aTemporaryRuleEndsLastsLongerOrStays() async throws {
        let (_, window, rules) = try await page()
        defer { window.detach() }
        let i = try at("下载走直连", rules)
        let end = try #require(rules.list[i].overlay?.expiresAtMs)
        rules.open(i)
        rules.editing?.draft.lasts = .more(.day)
        rules.save(.init(.write))
        #expect(await until { rules.list.first { $0.name == "下载走直连" }?.overlay?.expiresAtMs ?? 0 > end + 80_000_000 && !rules.saving })
        #expect(rules.shown?.name == "下载走直连", "it goes on showing")
        rules.end(rules.list[i])
        #expect(await until { rules.temporaryCount == 0 && rules.editing == nil })
        #expect(await until { window.said.word?.undoable == true })
        window.said.takeBack()
        #expect(await until { rules.still && rules.temporaryCount == 1 })
        let again = try at("下载走直连", rules)
        rules.open(again)
        rules.editing?.draft.lasts = .always
        rules.save(.init(.write))
        #expect(await until { rules.temporaryCount == 0 && rules.list.contains { $0.name == "下载走直连" && $0.fileIndex != nil } })
        #expect(try at("下载走直连", rules) == again)
        #expect(await until { window.said.word?.undoable == true })
        window.said.takeBack()
        #expect(await until { rules.temporaryCount == 1 && rules.list.count == 12 })
    }

    @Test func aNewRuleTakesOnlyWhatItIsAbout() async throws {
        let (_, window, rules) = try await page()
        defer { window.detach() }
        rules.add()
        #expect(!rules.addable && !rules.dirty)
        rules.type("https://news.example.com/a?b=1，10.0.0.8")
        #expect(rules.addable && rules.dirty)
        #expect(rules.editing?.draft.either == true)
        #expect(rules.editing?.draft.rows == [.init(field: "domain_suffix", text: "news.example.com"), .init(field: "ip_cidr", text: "10.0.0.8/32")])
        #expect(await until { rules.adding?.natural == 2 }, "before the rule that has it now")
        rules.editing?.draft.outbound = "direct"
        rules.save(.init(.write))
        #expect(await until { rules.list.count == 13 && !rules.saving && rules.editing?.isNew != true })
        let saved = rules.list[2].rule
        #expect(saved["to"] == .string("direct") && rules.shown?.index == 2)
        #expect(await until { window.said.word?.text == "已添加" })
        #expect(RuleText.title(saved) == "域名后缀 news.example.com 或 IP 段 10.0.0.8/32")
        rules.close()
        rules.open(2)
        var draft = try #require(rules.editing?.draft)
        #expect(draft.either && draft.extra.isEmpty && draft.rule == saved)
        draft.rows[1].text = "10.0.0.9/32"
        #expect(draft.rule["any"]?.arrayValue?.last?["ip_cidr"] == .array([.string("10.0.0.9/32")]))
        #expect(await until { window.said.word?.undoable == true })
        window.said.takeBack()
        #expect(await until { rules.list.count == 12 && rules.editing == nil })
    }

    @Test func onlyMixedSiteInputNeedsAlternatives() async throws {
        let (_, window, rules) = try await page()
        defer { window.detach() }
        rules.add()
        rules.type("news.example.com, 192.0.2.0/24, [2001:db8::2]")
        let mixed = try #require(rules.editing?.draft.rule)
        #expect(mixed["any"]?.arrayValue?.last?["ip_cidr"] == .array([.string("192.0.2.0/24"), .string("2001:db8::2/128")]))
        rules.type("192.0.2.1")
        #expect(rules.editing?.draft.either == false && rules.editing?.draft.rule["ip_cidr"] == .array([.string("192.0.2.1/32")]))
        rules.type("one.example, two.example")
        #expect(rules.editing?.draft.rule["domain_suffix"] == .array([.string("one.example"), .string("two.example")]))
        rules.choose(.other)
        #expect(rules.editing?.draft.either == false)
    }

    @Test func whatWasLookedUpGoesElsewhereInOneStep() async throws {
        let (_, window, rules) = try await page()
        defer { window.detach() }
        rules.add()
        rules.type("news.example.com")
        rules.search = "video.example.com"
        #expect(await until { rules.explanation != nil })
        rules.addDestination()
        #expect(rules.leaving != nil && rules.adding?.what == .site)
        rules.discardAndLeave()
        #expect(rules.leaving == nil)
        #expect(rules.adding?.what == .other && rules.editing?.kind == .new(at: 2))
        #expect(rules.editing?.draft.rows == [.init(field: "domain", text: "video.example.com")])
    }

    @Test func choicesComeFromTheLatestConnections() async throws {
        let (_, window, rules) = try await page()
        defer { window.detach() }
        rules.add()
        #expect(await until { rules.adding?.sites?.isEmpty == false && rules.adding?.apps?.isEmpty == false })
        let site = try #require(rules.adding?.suggestions.first)
        rules.choose(site)
        #expect(rules.adding?.typed == site.value && rules.adding?.suggestions.isEmpty == true)
        rules.type(String(site.value.dropLast()))
        #expect(rules.adding?.suggestions.isEmpty == true)
        rules.type("")
        #expect(rules.adding?.suggestions.first == site && !rules.addable)
        rules.choose(.app)
        let app = try #require(rules.adding?.suggestions.first)
        rules.choose(app)
        #expect(rules.adding?.suggestions.isEmpty == true)
        #expect(rules.editing?.draft.rows.first?.field == "package_name" && rules.adding?.chosen == app)
        rules.choose(.proto)
        #expect(rules.editing?.draft.rows.isEmpty == true && !rules.addable)
        rules.choose(try #require(RuleAdding.Known.all[2].first))
        #expect(rules.editing?.draft.rows == [.init(field: "port", text: "22")])
    }

    /// Someone else's change of another rule leaves the one being edited as it is typed.
    @Test func editingGoesOnWhileOthersChangeOtherRules() async throws {
        let (kernel, window, rules) = try await page()
        defer { window.detach() }
        rules.open(2)
        rules.editing?.draft.name = "电影"
        let generation = try await kernel.call(Methods.configGet).generation
        _ = try await kernel.call(Methods.configWrite, WritePatch(actor: "agent", baseGeneration: generation, patch: #"[{"op":"remove_rule","section":"rules","rule":"公司内网"}]"#))
        #expect(await until { rules.list.count == 11 })
        #expect(rules.shown?.index == 1 && rules.editing?.draft.name == "电影" && !rules.stale)
        rules.save(.init(.write))
        #expect(await until { rules.list[1].name == "电影" && !rules.dirty })
    }

    @Test func recentHostsShowTheirLatestVisitOnce() async throws {
        let (kernel, window, rules) = try await page(.usual)
        defer { window.detach() }
        let index = try at("公司网站", rules)
        let generation = try #require(rules.generation)
        let flows = await RuleFlows.read(kernel).filter { RuleFlows.took($0, rules.list[index], generation: generation) }
        let visits = flows.filter { $0.host == "cdn.example.org" }
        try #require(visits.count > 1)
        rules.open(index)
        try #require(await until { rules.recent != nil })
        let shown = try #require(rules.recent)
        #expect(shown.filter { $0.host == "cdn.example.org" }.map(\.id) == [visits[0].id])
        #expect(shown.count == min(5, Set(flows.map(\.host)).count))
    }

    @Test func threeHundredRulesOpenInTurn() async throws {
        let (_, window, rules) = try await page(count: 300)
        defer { window.detach() }
        #expect(rules.list.count == 301)
        for i in 0..<301 { rules.open(i) }
        #expect(rules.shown?.index == 300)
        #expect(await until { rules.recent != nil })
    }
}
