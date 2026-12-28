import Foundation
import RivuletControl
import Testing
@testable import RivuletKit
@testable import RivuletUI

@Suite struct GroupRevisionTests {
    @MainActor @Test func subscriptionSelectorIsOneMemberAndIndependentOfImportedRows() async throws {
        let (kernel, window, model) = await NodesModelTests().page()
        defer { window.detach() }
        model.selection = "proxy"
        let edit = try #require(model.editing)
        var draft = GroupRevision(edit)
        let index = LibraryIndex(model, draft: draft)
        let scoped = index.matches(LibraryFilter(scope: .subscription("airport")))
        #expect(scoped.map(\.id) == [.groups, .subscription("airport")])
        #expect(scoped.first?.entries.map(\.id) == ["airport"])
        #expect(index.matches(LibraryFilter(query: "airport")).first?.id == .groups)
        let members = draft.members
        let sources = draft.sources
        draft.setMembers(["airport"], selected: true)
        draft.preferred = "airport"
        let request = draft.updating(edit)
        #expect(model.problem(request) == nil && draft.sources == sources)
        let op = try #require(model.change(request)?.write?.first?["value"])
        #expect(Profile.members(op) == members + ["airport"] && op["default"] == .string("airport"))
        draft.remove("airport")
        #expect(draft.members == members && draft.preferred == nil)

        var view = try #require(kernel.response(Methods.configGet.name, as: ConfigView.self))
        var config = try #require(view.config.objectValue)
        for enabled in [false, true] {
            config["subscriptions"] = .array([.object(["name": .string("airport"), "create_group": .bool(enabled)])])
            view.config = .object(config)
            kernel.respond(Methods.configGet.name, with: view)
            await model.load()
            let library = LibraryIndex(model, draft: draft)
            let groups = library.matches(LibraryFilter(scope: .groups)).flatMap(\.entries).map(\.id)
            #expect(groups.contains("airport") == enabled)
            #expect(!groups.contains("proxy"))
            #expect(library.names["airport"] == index.names["airport"])
        }
    }

    @MainActor @Test func omittedTypeIsManualAndRenamePreviewsBothLayers() async throws {
        let (kernel, window, model) = await NodesModelTests().page()
        defer { window.detach() }
        model.selection = "proxy"
        let edit = try #require(model.editing)
        #expect(edit.value["type"] == nil)
        #expect(model.problem(edit) == nil)
        var draft = GroupRevision(edit)
        draft.name = "udp"
        #expect(model.problem(draft.updating(edit)) != nil)
        draft.name = "  工作线路  "
        draft.move(.member("tokyo-snell6"), to: 0)
        draft.preferred = "hk-naive"
        draft.remove("us-naive")
        let changed = draft.updating(edit)
        #expect(model.problem(changed) == nil)
        let changes = try #require(model.change(changed))
        let written = try #require(changes.write)
        let group = try #require(written.first { $0["name"] == .string("工作线路") }?["value"])
        #expect(group["default"] == .string("hk-naive"))
        #expect(Profile.members(group) == ["tokyo-snell6", "tokyo-naive", "hk-naive", "sg-naive"])
        // The kernel gives the new name; rules, `final` and other groups are not sent.
        for ops in [written, changes.overlay] {
            #expect(ops.map { $0["op"] } == [.string("rename"), .string("upsert")])
            #expect(ops[0]["name"] == .string("proxy") && ops[0]["to"] == .string("工作线路"))
        }
        model.editing = changed
        model.schedulePlan()
        #expect(await until { model.plan != nil })
        func lastPlan() throws -> PlanRequest {
            let sent = try #require(kernel.sent.last { $0.method == Methods.configPlan.name })
            return try JSONDecoder().decode(PlanRequest.self, from: Data(sent.params.utf8))
        }
        let first = try lastPlan()
        #expect(first.target == .write && first.variant == .patch(RuleChange.json(written)))
        var temporary = changed
        temporary.mode = .temporary
        #expect(await model.prepareEditorSave(temporary))
        let overlay = try lastPlan()
        #expect(overlay.target == .overlay && overlay.variant == .patch(RuleChange.json(changes.overlay)))
        #expect(await model.prepareEditorSave(changed))
        #expect(try lastPlan() == first)
        #expect(!kernel.calls.contains(Methods.configWrite.name))
        model.commit(.write, returnToGroup: true)
        #expect(await until { model.editing == nil && model.initialScope == .group("工作线路") })
        let sent = try #require(kernel.sent.last { $0.method == Methods.configWrite.name })
        let write = try JSONDecoder().decode(WritePatch.self, from: Data(sent.params.utf8))
        let patch = try #require(write.patch)
        #expect(first.variant == .patch(patch))
        #expect(kernel.calls.filter { $0 == Methods.configWrite.name }.count == 1)
        #expect(!kernel.calls.contains(Methods.selectorSelect.name))
    }

    @Test func referencesAreTypedAndCyclesAreExcluded() throws {
        let data = Data("""
            {"nodes":[{"name":"relay","detour":"blue","server":"blue"}],
             "groups":[{"name":"blue","members":["direct"]},
                       {"name":"parent","members":["blue"],"default":"blue"},
                       {"name":"grandparent","members":["parent"]}],
             "subscriptions":[{"name":"subs","download_detour":"blue"}],
             "rule_sets":[{"name":"sites","download_detour":"blue"}],
             "dns":{"servers":[{"name":"dns","detour":"blue"}]},
             "rules":[{"name":"blue","domain":["blue"],"to":"blue"}],"final":"blue"}
            """.utf8)
        let config = try JSONDecoder().decode(JSONValue.self, from: data)
        guard case .object(let fields) = Profile.group("blue", in: config) else {
            Issue.record("missing group")
            return
        }
        var draft = GroupRevision(ComponentEditing(original: "blue", kind: .group, value: fields, memberOf: [:], baseline: ""))
        draft.name = "green"
        draft.setMembers(["grandparent"], selected: true)
        #expect(draft.problem(in: config) != nil)
        draft.remove("grandparent")
        #expect(draft.excluded(in: config).contains("relay"))
        // The rule named like it, its domain and the server's address are none.
        let word = { TextTable.text(.objectKind, $0) }
        #expect(draft.references(in: config) == [
            "分组 · parent", TextTable.text(.word, "mode.rule") + " · blue", "\(word("node")) · relay", "\(word("subscription")) · subs", "\(word("rule_set")) · sites",
            "DNS · dns", "默认出口",
        ])
    }

    @MainActor @Test func immediateSaveValidatesTheLatestDefaultOnce() async throws {
        let (kernel, window, model) = await NodesModelTests().page()
        defer { window.detach() }
        model.selection = "proxy"
        let base = try #require(model.editing)
        var draft = GroupRevision(base)
        draft.preferred = "hk-naive"
        model.editing = draft.updating(base)
        model.schedulePlan()
        draft.preferred = "sg-naive"
        let request = draft.updating(base)
        let calls = kernel.calls.filter { $0 == Methods.configPlan.name }.count
        #expect(await model.prepareEditorSave(request))
        #expect(kernel.calls.filter { $0 == Methods.configPlan.name }.count == calls + 1)
        #expect(model.editing?.value["default"] == .string("sg-naive"))
        #expect(!kernel.calls.contains(Methods.configWrite.name))
        model.commit(.write, returnToGroup: true)
        #expect(await until { model.editing == nil })
        #expect(kernel.calls.filter { $0 == Methods.configWrite.name }.count == 1)
        #expect(await model.prepareEditorSave(request) == false)
    }

    @MainActor @Test func saveRejectsAPreviewFromAnotherGeneration() async throws {
        let (kernel, window, model) = await NodesModelTests().page()
        defer { window.detach() }
        model.selection = "proxy"
        let base = try #require(model.editing)
        var draft = GroupRevision(base)
        draft.preferred = "sg-naive"
        var stale = try #require(kernel.response(Methods.configPlan.name, as: RivuletControl.Preview.self))
        stale.baseGeneration += 1
        kernel.respond(Methods.configPlan.name, with: stale)
        let ready = await model.prepareEditorSave(draft.updating(base))
        #expect(!ready && model.plan == nil && model.planError != nil)
        #expect(!model.previewTooLarge && !kernel.calls.contains(Methods.configWrite.name))
    }

    private static let nodes: @Sendable (String) -> [String] = { source in
        ["a": ["HK-1", "US (1)", "JP"], "b": ["SG"]][source] ?? []
    }

    private func json(_ text: String) throws -> JSONValue { try JSONDecoder().decode(JSONValue.self, from: Data(text.utf8)) }

    private func group(_ text: String) throws -> GroupRevision {
        guard case .object(let value) = try json(text) else { throw CocoaError(.coderInvalidValue) }
        return GroupRevision(ComponentEditing(original: "g", kind: .group, value: value, memberOf: [:], baseline: ""))
    }

    private func written(_ draft: GroupRevision) -> String {
        guard case .object(var value) = draft.value else { return "" }
        value["name"] = nil
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.sortedKeys, .withoutEscapingSlashes]
        return (try? encoder.encode(JSONValue.object(value))).map { String(decoding: $0, as: UTF8.self) } ?? ""
    }

    private func shown(_ draft: GroupRevision) -> [String] {
        draft.rows.map { $0.member ?? $0.source.map { $0.name + "/" } ?? "" }
    }

    /// As the kernel writes a group when a provider's configuration becomes the user's own.
    @Test func subscriptionsAmongMembersAreEditedInPlace() throws {
        let text = #"{"members":["auto",{"sort":"name","subscription":"a"},"direct"],"name":"g"}"#
        let config = try json(#"{"groups":[\#(text)]}"#)
        var draft = try group(text)
        draft.name = "g"
        #expect(shown(draft) == ["auto", "a/", "direct"] && draft.problem(in: config) == nil)
        #expect(written(draft) == #"{"members":["auto",{"sort":"name","subscription":"a"},"direct"]}"#)

        // One node out, by its name as the kernel would write it.
        try draft.setNodes(["US (1)"], of: "a", selected: false, nodes: Self.nodes)
        #expect(draft.sources[0].exclude == #"^(?:US \(1\))$"#)
        #expect(draft.included(Self.nodes).taken(of: "a") == ["HK-1", "JP"])
        #expect(shown(draft) == ["auto", "a/", "direct"])
        // Dragged to the top, with what else it says.
        draft.move(draft.rows[1].id, to: 0)
        draft.setMembers(["new"], selected: true)
        #expect(written(draft) == #"{"members":[{"exclude":"^(?:US \\(1\\))$","sort":"name","subscription":"a"},"auto","direct","new"]}"#)
        #expect(draft.initial == nil)
        // Another has its own place and filter; without them only names are left.
        try draft.setNodes(["SG"], of: "b", selected: true, nodes: Self.nodes)
        #expect(shown(draft) == ["a/", "auto", "direct", "new", "b/"] && draft.sources[0].exclude != draft.sources[1].exclude)
        for source in draft.sources { draft.remove(source) }
        #expect(written(draft) == #"{"members":["auto","direct","new"]}"#)

        // Only subscriptions: a group with members, which can be saved.
        let only = try group(#"{"name":"g","members":[{"subscription":"a"}]}"#)
        #expect(only.members.isEmpty && only.problem(in: config) == nil)
        #expect(try group(#"{"name":"g","members":[]}"#).problem(in: config) != nil)
    }

    /// Where the provider's order is not that of its nodes, a subscription stands in runs.
    @Test func oneSubscriptionInSeveralPlacesKeepsThem() throws {
        let text = #"{"members":[{"include":"^(?:JP)$","subscription":"a"},"auto",{"include":"^(?:HK\\-1|US \\(1\\))$","subscription":"a"}]}"#
        var draft = try group(text)
        #expect(shown(draft) == ["a/", "auto", "a/"] && Set(draft.rows.map(\.id)).count == 3)
        #expect(written(draft) == text)
        let given = draft.included(Self.nodes)
        #expect(draft.sources.map { given[$0.id] } == [["JP"], ["HK-1", "US (1)"]])
        #expect(NamePattern(draft.sources[1].include).names == ["HK-1", "US (1)"])
        // Each node goes where it is, and comes back with the last ones.
        try draft.setNodes(["JP", "HK-1"], of: "a", selected: false, nodes: Self.nodes)
        #expect(written(draft) == #"{"members":["auto",{"include":"^(?:US \\(1\\))$","subscription":"a"}]}"#)
        try draft.setNodes(["JP"], of: "a", selected: true, nodes: Self.nodes)
        #expect(draft.included(Self.nodes).taken(of: "a") == ["US (1)", "JP"] && draft.rows.count == 2)
        // What an earlier place gives is not counted again.
        let rest = try group(#"{"members":[{"include":"JP","subscription":"a"},{"sort":"name","subscription":"a"}]}"#)
        let counts = rest.included(Self.nodes)
        #expect(rest.sources.map { counts[$0.id] } == [["JP"], ["HK-1", "US (1)"]])
    }

    /// A filter stays with its member when the order changes.
    @Test func subscriptionFiltersStayWithTheirMembers() throws {
        let text = #"{"members":["direct",{"include":"^HK|SG","subscription":"a"},{"include":"^HK|SG","subscription":"b"}]}"#
        var draft = try group(text)
        #expect(shown(draft) == ["direct", "a/", "b/"] && written(draft) == text)
        draft.filter(draft.sources[0], include: "HK|SG", exclude: "JP")
        draft.setMembers(["auto"], selected: true)
        #expect(written(draft) == #"{"members":["direct",{"exclude":"JP","include":"HK|SG","subscription":"a"},{"include":"^HK|SG","subscription":"b"},"auto"]}"#)
        draft.move(draft.rows[3].id, to: 1)
        draft.move(draft.rows[3].id, to: 2)
        #expect(written(draft) == #"{"members":["direct","auto",{"include":"^HK|SG","subscription":"b"},{"exclude":"JP","include":"HK|SG","subscription":"a"}]}"#)
        draft.move(fromOffsets: [2], toOffset: 1)
        #expect(written(draft) == #"{"members":["direct",{"include":"^HK|SG","subscription":"b"},"auto",{"exclude":"JP","include":"HK|SG","subscription":"a"}]}"#)
        draft.filter(draft.sources[0], include: "", exclude: "")
        #expect(draft.sources[1].include == "HK|SG")
        draft.preferred = "a/HK-1"
        draft.remove(draft.sources[1])
        #expect(draft.preferred == nil && shown(draft) == ["direct", "b/", "auto"])
    }

    @Test func filteredBatchKeepsOtherPicksAndSubscriptionRules() throws {
        let all = (0..<1000).map { ($0.isMultiple(of: 10) ? "HK " : "Other ") + String($0) }
        var pick = GroupPick(sources: [], include: "", exclude: "") { _ in all }
        let visible = all.filter { $0.hasPrefix("HK") }
        pick = try pick.setting(visible, in: "east", selected: true)
        #expect(pick.passing("east") == visible)
        let kept = try pick.setting(["Other 1"], in: "east", selected: true)
        let removed = try kept.setting(visible, in: "east", selected: false)
        #expect(removed.passing("east") == ["Other 1"])
        let full = try removed.setting(all, in: "east", selected: true)
        #expect(full.include.isEmpty && full.exclude.isEmpty)
        #expect(try full.setting(all, in: "east", selected: false).sources.isEmpty)

        let shared = GroupPick(sources: ["east", "west"], include: #"^(?:HK \d+)$"#, exclude: "JP") { source in
            ["HK 1", source + " A", "JP"]
        }
        let other = try shared.setting(["east A"], in: "east", selected: true)
        #expect(other.passing("west") == ["HK 1"])
        #expect(other.include.custom == shared.include.custom && !other.include.custom.isEmpty)
        #expect(throws: GroupPick.SelectionError.sharedName) {
            try other.setting(["HK 1"], in: "east", selected: false)
        }
        #expect(throws: GroupPick.SelectionError.excludedByRule) {
            try shared.setting(["JP"], in: "east", selected: true)
        }
    }
}
