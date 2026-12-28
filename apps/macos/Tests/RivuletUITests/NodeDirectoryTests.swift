import AppKit
import RivuletControl
import Testing

@testable import RivuletKit
@testable import RivuletUI

@Suite struct NodeDirectoryTests {
    @Test func sourceGroupingFollowsTheConnectedKernelsSchema() {
        let catalog = Catalog(schema: SampleKernel.schema)
        #expect(catalog.supportsUngroupedSource(remote: true))
        #expect(catalog.supportsUngroupedSource(remote: false))
        #expect(!Catalog.empty.supportsUngroupedSource(remote: true))
        let remote: JSONValue = .object(["properties": .object(["type": .object(["const": .string("remote")])])])
        let older = Catalog(schema: .object(["$defs": .object(["subscription": .object(["oneOf": .array([remote])])])]))
        #expect(!older.supportsUngroupedSource(remote: true))
    }

    @Test func reloadingKeepsAVisibleScopeAndResolvesSourceBackedGroups() {
        #expect(NodeDirectory.resolve(.group("airport"), groups: ["proxy"], sources: ["airport"]) == .source("airport"))
        #expect(NodeDirectory.resolve(.source("retired"), groups: ["proxy", "udp"], sources: []) == .group("proxy"))
        #expect(NodeDirectory.resolve(.group("udp"), groups: [], sources: ["airport"]) == .source("airport"))
        #expect(NodeDirectory.resolve(.group("udp"), groups: [], sources: []) == .all)
        #expect(NodeDirectory.resolve(.all, groups: ["proxy"], sources: []) == .all)
        #expect(NodeDirectory.resolve(.provider, groups: ["proxy"], sources: [], provider: true) == .provider)
        #expect(NodeDirectory.resolve(.provider, groups: ["proxy"], sources: []) == .group("proxy"))
    }

    @MainActor @Test func filteringDoesNotProbeTheInvisibleMembersOrChangeEitherSelection() async throws {
        let (_, window, model) = await NodesModelTests().page()
        defer { window.detach() }
        let store = model.store
        let full = store.members("proxy")
        let shown = store.arrange(full, search: "TOKYO", order: .config)
        let subset = try #require(NodeDirectory.probeTargets(group: "proxy", shown: shown, filtered: true))
        #expect(store.testTargets(subset) == ["tokyo-naive", "tokyo-snell6"])
        #expect(NodeDirectory.probeTargets(group: "proxy", shown: full, filtered: false) == ["proxy"])
        #expect(NodeDirectory.probeTargets(group: nil, shown: shown, filtered: false) == shown)
        #expect(NodeDirectory.probeTargets(group: "proxy", shown: [], filtered: true) == nil)
        #expect(NodeDirectory.probeTargets(group: nil, shown: [], filtered: false) == nil)
        let before = [store.selected("proxy"), store.selected("udp")]
        store.test(subset)
        #expect(store.isTesting("tokyo-snell6") && !store.isTesting("hk-naive"))
        #expect([store.selected("proxy"), store.selected("udp")] == before)
    }

    @MainActor @Test func sourcesSeparateLocalNodesAndRestrictProbesToMatchingImportedNodes() async throws {
        let (_, window, model) = await NodesModelTests().page()
        defer { window.detach() }
        let store = model.store
        let inventory = NodeDirectory.Inventory(store)
        let all = inventory.members(from: .any)
        let local = inventory.members(from: .local)
        let imported = inventory.members(from: .subscriptions)
        #expect(local.contains("tokyo-naive"))
        #expect(imported == store.members("airport"))
        #expect(Set(local).isDisjoint(with: imported))
        let expanded = NodeDirectory.Inventory(configured: all, subscriptions: [imported])
        #expect(expanded.all == all)
        #expect(expanded.members(from: .subscriptions) == imported)
        #expect(Set(local + imported) == Set(all))
        let shown = store.arrange(imported, search: "hk", order: .config)
        let targets = try #require(NodeDirectory.probeTargets(group: nil, shown: shown, filtered: true))
        #expect(targets.allSatisfy { $0.hasPrefix("airport/") })
        #expect(!targets.contains("hk-naive"))
    }

    /// Going out directly and blocking are no nodes, though a group may have them.
    @MainActor @Test func allNodesAreNodes() async throws {
        let (_, window, model) = await NodesModelTests().page()
        defer { window.detach() }
        let store = model.store
        let all = NodeDirectory.Inventory(store).all
        #expect(!all.contains { [.direct, .block, .group].contains(store.role($0)) } && all.contains("tokyo-naive"))
        #expect(store.nodes.contains { store.role($0.name) == .direct })
    }

    /// Among all nodes and a source's a tap is for the group most goes by, or the first other one
    /// that has the node and lets the user choose; a group that picks its own says so on its page.
    @MainActor @Test func aNodeOutsideOfAGroupIsForTheOneMostGoesBy() async throws {
        let (kernel, window, model) = await NodesModelTests().page()
        defer { window.detach() }
        let store = model.store
        #expect(store.mainRoute == ["proxy", "tokyo-naive"])
        #expect(model.chosen("tokyo-naive", in: nil) && !model.chosen("hk-naive", in: nil))
        #expect(store.choice(of: "hk-naive") == "proxy" && store.choice(of: "missing") == nil)
        model.use("hk-naive", in: "proxy")
        #expect(model.chosen("hk-naive", in: nil) && !model.chosen("tokyo-naive", in: nil) && window.said.word == nil)

        var state = try #require(kernel.response(Methods.stateGet.name, as: RuntimeState.self))
        state.groups["auto"] = GroupStatus(inUse: true, kind: .fallback, manual: false, members: ["hk-naive", "spare"], tcp: "hk-naive")
        state.selectors["video"] = "hk-naive"
        state.groups["video"] = GroupStatus(inUse: true, kind: .selector, manual: true, members: ["hk-naive", "airport/only"], tcp: "hk-naive")
        kernel.respond(Methods.stateGet.name, with: state)
        await store.loadState()
        let sent = kernel.sent.count
        model.use("hk-naive", in: "auto")
        #expect(window.said.word?.text == "「auto」自动用排在最前、能连上的节点" && kernel.sent.count == sent)

        // The provider's page and a source's have no group either: another one's choice is theirs.
        #expect(store.choice(of: "airport/only") == "video" && !model.chosen("airport/only", in: nil))
        model.use("airport/only", in: "video")
        #expect(store.selected("video") == "airport/only" && model.chosen("airport/only", in: nil))
        // None that lets the user choose has it: its menu shows.
        #expect(store.choice(of: "spare") == nil)
    }

    @Test func aModesOwnRuleSaysWhereItGoes() {
        let config = JSONValue.object([
            "final": .string("proxy"),
            "rules": .array([
                .object(["mode": .string("direct"), "to": .string("direct"), "domain": .string("a.example")]),
                .object(["mode": .array([.string("direct"), .string("off")]), "to": .string("out")]),
            ]),
        ])
        let summary = ConfigSummary(config: config, catalog: .empty)
        #expect(summary.exit(in: "rule") == "proxy" && summary.exit(in: nil) == "proxy")
        #expect(summary.exit(in: "direct") == "out" && summary.exit(in: "off") == "out")
    }

    @MainActor @Test func sourceWithoutASelectorSupportsSearchProbesAndProtocolLabels() async throws {
        let (kernel, window, model) = await NodesModelTests().page()
        defer { window.detach() }
        let store = model.store
        var state = try #require(kernel.response(Methods.stateGet.name, as: RuntimeState.self))
        let members = try #require(state.groups["airport"]?.members)
        let first = try #require(members.first)
        state.selectors["airport"] = nil
        state.groups["airport"] = nil
        state.subscriptions = ["airport": members.map { SubscriptionNode(name: $0, protocol: $0 == first ? "http" : "trojan") }]
        kernel.respond(Methods.stateGet.name, with: state)
        await store.loadState()
        #expect(!store.allGroups.contains("airport") && !store.isManual("airport"))
        #expect(store.selected("airport") == nil)
        #expect(model.source(of: first) == "airport")
        #expect(store.flowRoles[first] == .node)
        #expect(NodePresentation.subtitle(first, in: store) == store.catalog.label("http"))
        let available = NodeDirectory.Inventory(store).members(from: .subscriptions)
        #expect(available == members)
        let shown = store.arrange(available, search: "HK", order: .config)
        #expect(!shown.isEmpty)
        #expect(NodeDirectory.probeTargets(group: nil, shown: shown, filtered: true) == shown)
        #expect(NodeDirectory.probeTargets(group: nil, shown: available, filtered: false) == members)
    }

    @MainActor @Test func openingOneSubmenuLoadsOnlyItsMembersAndPreservesTheFullTag() async throws {
        let (kernel, window, model) = await NodesModelTests().page()
        defer { window.detach() }
        let store = model.store
        let menu = NodeMenus.more(["proxy", "udp"], store: store)
        let first = try #require(menu.items.first?.submenu)
        let other = try #require(menu.items.last?.submenu)
        #expect(first.items.isEmpty && other.items.isEmpty)
        let long = "🇯🇵 东京\t" + String(repeating: "高速线路", count: 20) + " / JP-07"
        var state = try #require(kernel.response(Methods.stateGet.name, as: RuntimeState.self))
        state.groups["proxy"]?.members = [long]
        state.selectors["proxy"] = long
        kernel.respond(Methods.stateGet.name, with: state)
        await store.loadState()
        first.delegate?.menuNeedsUpdate?(first)
        let item = try #require(first.items.first { $0.toolTip == long })
        let label = try #require(item.attributedTitle?.string)
        #expect(label.hasPrefix("🇯🇵 东京") && label.hasSuffix("JP-07") && !label.contains("\t"))
        #expect(label.contains("…") && item.state == .on)
        #expect(other.items.isEmpty)
    }

    @MainActor @Test func inventoryTracksSubscriptionRefreshAndConfigurationChanges() async throws {
        let (kernel, window, model) = await NodesModelTests().page()
        defer { window.detach() }
        let store = model.store
        let original = NodeDirectory.Inventory(store)
        #expect(!original.imported.isEmpty)
        var state = try #require(kernel.response(Methods.stateGet.name, as: RuntimeState.self))
        state.groups["airport"] = nil
        state.subscriptions = ["airport": [SubscriptionNode(name: "airport/new", protocol: "trojan")]]
        kernel.respond(Methods.stateGet.name, with: state)
        await store.loadState()
        let updated = NodeDirectory.Inventory(store)
        #expect(updated.members(from: .subscriptions) == ["airport/new"])
        #expect(updated.imported.isDisjoint(with: original.imported))
        #expect(store.flowRoles["airport/new"] == .node)
        #expect(original.imported.allSatisfy { store.flowRoles[$0] == nil })

        var config = try #require(kernel.response(Methods.configGet.name, as: ConfigView.self))
        config.config = .object(["nodes": .array([.object(["name": .string("local-only"), "type": .string("socks")])])])
        kernel.respond(Methods.configGet.name, with: config)
        await store.loadConfig()
        let replaced = NodeDirectory.Inventory(store)
        #expect(replaced.imported.isEmpty)
        #expect(replaced.all.contains("local-only") && !replaced.all.contains("airport/new"))
    }

    @MainActor @Test func addingAStandaloneSourceAndJoiningAnExistingGroupAreIndependent() async {
        let (_, window, model) = await NodesModelTests().page()
        defer { window.detach() }
        let config = model.file
        for into: String? in [nil, "proxy"] {
            let added = ImportPlan.addSource(config, name: "extra", url: "https://example.invalid/feed",
                                            into: into, createGroup: false)
            #expect(Cleaning.source("extra", in: added)?["create_group"] == .bool(false))
            #expect(Profile.final(added) == Profile.final(config))
            #expect(Profile.rules(added) == Profile.rules(config))
            let sources = Profile.group("proxy", in: added).map(Profile.sources) ?? []
            #expect(sources.contains("extra") == (into != nil))
            if into == nil { #expect(Profile.groups(added) == Profile.groups(config)) }
        }
        let grouped = ImportPlan.addSource(config, name: "extra", url: "https://example.invalid/feed", into: nil)
        #expect(Cleaning.source("extra", in: grouped)?["create_group"] == nil)
    }
}
