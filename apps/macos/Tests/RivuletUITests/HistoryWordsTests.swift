import Foundation
import RivuletControl
import Testing

@testable import RivuletKit

/// What the version history says a version changed, and who made it.
@MainActor @Suite struct HistoryWordsTests {
    nonisolated static func changes(_ items: [HistoryChange] = [], rules: Bool = false, sources: Bool = false, test: Bool = false) -> HistoryChanges {
        HistoryChanges(
            controlChanged: false, dnsRulesChanged: false, dnsSettingsChanged: false, items: items, latencyTestChanged: test,
            routeRulesChanged: rules, routeSettingsChanged: false, rulesMoved: false, subscriptionsChanged: sources)
    }

    @Test func aCommentOnlyEditRemainsInHistory() {
        var changes = Self.changes()
        changes.ruleNotes = [.init(first: 0, last: 0), .init(first: 1, last: 3), .init(below: true, first: 4, last: 5)]
        let entry = HistoryEntry(appliedAtMs: 0, changes: changes, generation: 2, source: .write)
        #expect(ConfigText.changesSomething(entry))
        #expect(ConfigText.version(entry).title == "改了第 1 条规则的注释，改了第 2 至 4 条规则的小标题，改了第 5 至 6 条规则下面的注释")
    }

    /// A removed node source that brought no node changes no component, and is a change.
    @Test func aVersionThatOnlyChangedNodeSourcesIsListed() {
        func entry(_ changes: HistoryChanges) -> HistoryEntry { HistoryEntry(appliedAtMs: 0, changes: changes, generation: 1) }
        let sources = entry(Self.changes(sources: true))
        #expect(ConfigText.changes(sources) == "节点来源变了" && ConfigText.changesSomething(sources))
        let test = entry(Self.changes(test: true))
        #expect(ConfigText.changes(test) == "测速设置变了" && ConfigText.changesSomething(test))
        #expect(!ConfigText.changesSomething(entry(Self.changes())))
    }

    /// Whose the rules became says more than which of them differ, and is listed when none does.
    @Test func whoseTheRulesBecameComesFirst() {
        func made(_ source: HistorySource, rules: Bool = false) -> HistoryEntry {
            HistoryEntry(appliedAtMs: 0, changes: Self.changes(rules: rules), generation: 2, source: source)
        }
        #expect(ConfigText.version(made(.handBack, rules: true)) == ("改回跟随机场", "路由规则变了"))
        #expect(ConfigText.version(made(.takeover)) == ("改成自定义", nil) && ConfigText.changesSomething(made(.takeover)))
        #expect(ConfigText.version(made(.write, rules: true)) == ("路由规则变了", "改了配置文件"))
    }

    /// Between two versions the same nodes, listed by the provider or brought by its subscription,
    /// are no nodes added or removed.
    @Test func aVersionOfOnesOwnComparesByWhoseItIs() throws {
        func json(_ text: String) throws -> JSONValue { try JSONDecoder().decode(JSONValue.self, from: Data(text.utf8)) }
        let theirs = try json(#"{"managed":{"url":"https://sub.example/a"},"nodes":[{"name":"hk"}],"groups":[{"name":"pick","members":["hk"]}],"rules":[{"to":"pick"}],"final":"pick"}"#)
        let own = try json(#"{"subscriptions":[{"name":"sub","url":"https://sub.example/a"}],"groups":[{"name":"pick","members":["sub"]}],"rules":[{"to":"direct"},{"to":"pick"}],"final":"direct"}"#)
        let taken = try #require(ProfileDifference(from: theirs, to: own, versions: true))
        #expect(taken.changes.map(\.id) == [.rules, .final] && taken.changes.first?.hands == .own)
        #expect(ProfileDifference(from: own, to: theirs, versions: true)?.changes.first?.hands == .provider)
    }

    /// Which rule, how many nodes a source brought, and what a temporary change was for.
    @Test func aVersionSaysWhichRuleAndHowManyNodes() {
        func made(_ source: HistorySource, _ items: [HistoryChange] = [], ended: [HistoryOverlay]? = nil, overlays: [HistoryOverlay]? = nil) -> HistoryEntry {
            HistoryEntry(
                appliedAtMs: 0, changes: Self.changes(items, rules: items.contains { $0.kind == .rule }), ended: ended, generation: 2,
                overlays: overlays, source: source)
        }
        func rules(_ change: HistoryVerb, _ rules: HistoryRule...) -> HistoryChange {
            HistoryChange(change: change, count: UInt64(rules.count), kind: .rule, names: [], rules: rules)
        }
        func source(_ change: HistoryVerb, _ nodes: UInt64?) -> HistoryChange {
            HistoryChange(change: change, count: 1, kind: .subscription, names: ["远山网络"], nodes: nodes)
        }
        let site = HistoryRule(count: 1, field: "domain_suffix", name: "临时：ycombinator.com", to: "direct", values: ["ycombinator.com"])
        #expect(ConfigText.changes(made(.write, [rules(.added, site)])) == "ycombinator.com 改走 直连")
        let two = [
            rules(.removed, HistoryRule(count: 5, field: "domain", values: ["a.example", "b.example"])),
            rules(.added, HistoryRule(count: 1, field: "port", rejects: true, values: ["25"])),
        ]
        #expect(ConfigText.changes(made(.write, two)) == "去掉 a.example、b.example 等 5 个的规则，拦截 端口 25")
        #expect(ConfigText.version(made(.takeover, [source(.added, 6)])) == ("改成自定义", "加了「远山网络」的 6 个节点"))
        #expect(ConfigText.changes(made(.write, [source(.removed, nil), rules(.modified, HistoryRule())])) == "去掉「远山网络」，改了 部分连接的规则")

        // Another configuration is no change to this one.
        let switched = HistoryEntry(
            appliedAtMs: 0, changes: Self.changes(), generation: 3, profile: "小舟云", source: .profileSwitch, switched: true)
        #expect(ConfigText.version(switched) == ("换成「小舟云」", nil) && ConfigText.changesSomething(switched))
        let note = HistoryOverlay(count: 1, id: 1, note: "ycombinator.com 改走 直连", ops: [])
        #expect(ConfigText.version(made(.overlayAdded, [rules(.added, site)], overlays: [note])) == ("ycombinator.com 改走 直连", "临时修改"))
        #expect(ConfigText.version(made(.overlayRemoved, ended: [note])) == ("撤销「ycombinator.com 改走 直连」", "临时修改"))
        #expect(ConfigText.version(made(.overlayExpired, ended: [note])) == ("「ycombinator.com 改走 直连」到期", "临时修改"))
        #expect(ConfigText.changesSomething(made(.overlayExpired, ended: [note])))
        // One made lasting is said as what it is now.
        #expect(ConfigText.version(made(.write, [rules(.added, site)], ended: [note])) == ("ycombinator.com 改走 直连", "改了配置文件"))
    }

    /// The list names a few and counts the rest, rules too.
    @Test func manyNodesAreCounted() {
        let names = (1...8).map { "n\($0)" }
        let changes = Self.changes([
            HistoryChange(change: .added, count: 320, kind: .node, names: names),
            HistoryChange(change: .added, count: 1, kind: .group, names: ["proxy"]),
            HistoryChange(change: .added, count: 3, kind: .rule, names: ["ads"], rules: [HistoryRule(name: "ads")]),
        ], rules: true)
        #expect(ConfigText.changes(HistoryEntry(appliedAtMs: 0, changes: changes, generation: 1)) == "新增 n1、n2、n3 等 321 个，加了 3 条规则")
    }

    /// A configuration larger than a page is read whole, that of an earlier version too.
    @Test func aConfigurationComesInPages() async throws {
        let kernel = SampleKernel()
        var view = try #require(kernel.response(Methods.configGet.name, as: ConfigView.self))
        view.file.text = String(repeating: "香港 😀 \"1\"\n", count: 5000)
        kernel.respond(Methods.configGet.name, with: view)
        #expect(try await kernel.call(Methods.configGet) == view)
        #expect(kernel.calls.count { $0 == "config.get" } > 3)
        let earlier = try await kernel.call(Methods.configGet, generation: 48)
        #expect(earlier.generation == 48 && earlier.file.text == nil && earlier.config != view.config)
    }

    /// Removing the last source leaves an empty list behind, which says as little as none.
    @Test func anEmptyListIsNoDifference() throws {
        func json(_ text: String) throws -> JSONValue { try JSONDecoder().decode(JSONValue.self, from: Data(text.utf8)) }
        #expect(try ProfileDifference(from: json(#"{"subscriptions":[]}"#), to: json("{}"))?.changes.isEmpty == true)
    }

    /// Taking all applications over adds a TUN, which is this device's and in no configuration.
    @Test func whatDeviceSettingsChangeIsNotTheConfigurations() {
        let tun = Self.changes([HistoryChange(change: .added, count: 1, kind: .inbound, names: ["tun"])])
        func said(_ source: HistorySource, _ changed: [HistoryLayer]) -> String {
            ConfigText.changes(HistoryEntry(appliedAtMs: 0, changed: changed, changes: tun, generation: 21, source: source))
        }
        #expect(said(.device, [.device]) == "本机设置：新增 tun")
        #expect(said(.startupChanged, [.device]) == "新增 tun，本机设置变了")
    }

    /// The same provider's configuration, followed and made the user's own.
    @Test func bothSidesOfAComparisonCountWhatTheirPagesDo() async throws {
        func json(_ text: String) throws -> JSONValue { try JSONDecoder().decode(JSONValue.self, from: Data(text.utf8)) }
        let own = ProfileContents(try json("""
            {"groups": [{"name": "节点选择", "members": [{"subscription": "晴天云"}, "direct"]}],
             "subscriptions": [{"name": "晴天云", "type": "remote", "url": "https://sub.example.com"}],
             "rules": [{"domain_suffix": "a.example", "to": "direct"}, {"domain_suffix": "b.example", "to": "direct"}], "final": "节点选择"}
            """), brought: ["晴天云": ["晴天云/香港 01", "晴天云/日本 01"]])
        let followed = ProfileContents(try json("""
            {"nodes": [{"name": "香港 01", "type": "socks"}, {"name": "日本 01", "type": "socks"}],
             "groups": [{"name": "节点选择", "members": ["香港 01", "日本 01", "direct"]}],
             "managed": {"url": "https://sub.example.com"},
             "rules": [{"domain_suffix": "a.example", "to": "direct"}, {"domain_suffix": "b.example", "to": "direct"}], "final": "节点选择"}
            """))
        let there = try #require(await ProfileComparison(current: own, selected: followed).read())
        #expect(there.changes.isEmpty)
        let back = try #require(await ProfileComparison(current: followed, selected: own).read())
        #expect(back.changes.isEmpty)
        #expect(await ProfileComparison(current: nil, selected: own).read() == nil)
    }

    /// What differs is named: the provider added again to a configuration of one's own.
    @Test func aComparisonNamesWhatDiffers() async throws {
        func json(_ text: String) throws -> JSONValue { try JSONDecoder().decode(JSONValue.self, from: Data(text.utf8)) }
        let nodes = ["香港 01", "日本 01", "美国 01", "新加坡 01"]
        let twice = ProfileContents(try json("""
            {"groups": [{"name": "节点选择", "members": [{"subscription": "晴天云"}, {"subscription": "晴天云 (2)"}]}],
             "subscriptions": [{"name": "晴天云", "url": "https://sub.example.com"}, {"name": "晴天云 (2)", "url": "https://sub.example.com"},
                               {"name": "远山", "url": "https://far.example.net"}],
             "rules": [{"domain_suffix": "a.example", "to": "direct"}, {"name": "github.com", "domain_suffix": "github.com", "to": "direct"}], "final": "direct"}
            """), brought: ["晴天云": nodes.map { "晴天云/" + $0 }, "晴天云 (2)": nodes.map { "晴天云 (2)/" + $0 }, "远山": []])
        let followed = ProfileContents(try json("""
            {"nodes": [{"name": "香港 01"}, {"name": "日本 01"}, {"name": "美国 01"}, {"name": "新加坡 01"}, {"name": "韩国 01"}],
             "groups": [{"name": "节点选择", "members": ["香港 01", "日本 01", "美国 01", "新加坡 01"]}], "managed": {"url": "https://sub.example.com"},
             "rules": [{"domain_suffix": "a.example", "to": "direct"}], "final": "节点选择"}
            """))
        let delta = try #require(await ProfileComparison(current: followed, selected: twice).read())
        #expect(delta.changes.map(\.id) == [.nodes, .groups, .subscriptions, .rules, .final])
        let lines = delta.changes.map { $0.lines() }
        #expect(lines[0] == ["多 晴天云 (2)/香港 01、晴天云 (2)/日本 01、晴天云 (2)/美国 01 等 4 个", "少 韩国 01"])
        #expect(lines[1] == ["不同 节点选择"] && lines[2] == ["多 晴天云 (2)、远山"] && lines[3] == ["多 github.com"] && lines[4] == ["节点选择 → 直连"])
        #expect(delta.changes[0].lines(all: true)[0].hasSuffix("晴天云 (2)/新加坡 01"))
        // Another provider's address is a source of its own.
        let other = ProfileContents(try json(#"{"managed": {"url": "https://other.example.org/x"}}"#))
        let apart = try #require(await ProfileComparison(current: ProfileContents(try json(#"{"managed": {"url": "https://sub.example.com"}}"#)), selected: other).read())
        #expect(apart.changes.map(\.id) == [.subscriptions] && apart.changes[0].lines() == ["多 other.example.org", "少 sub.example.com"])
        // Rules in another order are the same ones.
        let turned = ProfileDifference(from: try json(#"{"rules": [{"name": "a"}, {"name": "b"}]}"#), to: try json(#"{"rules": [{"name": "b"}, {"name": "a"}]}"#))
        #expect(turned?.changes.first?.lines() == ["顺序不同"])
    }

    /// The state lists the nodes of a subscription that a group is named after as the group's.
    @Test func aSubscriptionWithAGroupOfItsNameHasItsNodesToo() async throws {
        let kernel = SampleKernel()
        let store = KernelStore(connection: kernel)
        store.start()
        try #require(await until { store.runtime != nil && !store.members("airport").isEmpty })
        try #require(store.runtime?.groups["airport"] != nil)
        let config = try JSONDecoder().decode(JSONValue.self, from: Data(#"{"subscriptions": [{"name": "airport", "url": "https://sub.example.com"}]}"#.utf8))
        let used = try #require(ProfileContents(config, of: store))
        let stored = ProfileContents(config, brought: ["airport": store.members("airport")])
        #expect(await ProfileComparison(current: used, selected: stored).read()?.changes.isEmpty != false)
    }

    @Test func namesWhoMadeItInWords() {
        let store = KernelStore(connection: SampleKernel())
        #expect(store.actorLabel("managed provider", .managedUpdate) == nil)
        #expect(store.actorLabel("rollback to 3", .rollback) == "命令行")
        #expect(store.actorLabel("rivulet groups select", .apply) == "命令行")
        #expect(store.actorLabel("SIGHUP", .apply) == "命令行")
        #expect(store.actorLabel("macOS App", .write) == "App")
        #expect(store.actorLabel("claude-code", .apply) == "Claude Code")
        #expect(store.actorLabel("expiry", .overlayExpired) == "自动")
        #expect(store.actorLabel(NSUserName(), .apply) == "你")
        #expect(store.actorLabel("alex", .apply) == "alex")
        #expect(store.actorLabel("alex", .apply, account: "alex") == "面板")
    }

    /// A condition of nothing but separators says nothing; the rule would take every connection.
    @Test func aConditionOfCommasIsNoCondition() async {
        let rules = RulesModel(store: KernelStore(connection: SampleKernel()))
        for text in ["", ",", " ，、 ", "\n"] {
            var draft = RuleDraft()
            draft.rows = [.init(field: "domain_suffix", text: text)]
            draft.outbound = "direct"
            #expect(rules.problem(RuleEditing(kind: .new(at: 0), draft: draft, baseline: "", mode: .temporary)) == "请补全条件或移除空行", "\(text)")
        }
    }
}
