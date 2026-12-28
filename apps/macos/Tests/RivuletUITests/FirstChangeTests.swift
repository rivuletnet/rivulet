import Foundation
import RivuletControl
import Testing

@testable import RivuletKit

/// The first change to a provider's configuration goes along with making it the user's own,
/// wherever it is made: afterwards the kernel does not know a single node of it by name.
@MainActor @Suite(.timeLimit(.minutes(2))) struct FirstChangeTests {
    typealias Other = OtherProfileTests

    enum Entry: String, CaseIterable, Sendable {
        case editRule, moveRule, addRule, removeRule, disableRule, saveNode, deleteNode, saveSource, deleteSource
        case saveCleaning, addRuleSet, removeRuleSet, importNodes, addSource, addNodes

        /// What is sent, as `op section`.
        var ops: [String] {
            switch self {
            case .editRule, .disableRule: ["replace_rule rules"]
            case .moveRule: ["remove_rule rules", "insert_rule rules"]
            case .addRule: ["insert_rule rules"]
            case .removeRule: ["remove_rule rules"]
            case .saveNode: ["upsert nodes"]
            case .deleteNode: ["remove nodes", "upsert groups"]
            case .addSource: ["upsert subscriptions", "upsert groups"]
            case .addNodes: Array(repeating: "upsert nodes", count: 4) + ["upsert groups"]
            case .saveSource, .saveCleaning: ["upsert subscriptions"]
            case .deleteSource: ["upsert groups", "remove subscriptions"]
            case .addRuleSet: ["upsert rule_sets"]
            case .removeRuleSet: ["remove rule_sets"]
            case .importNodes: Array(repeating: "upsert nodes", count: 4) + ["upsert groups", "insert_rule rules"]
            }
        }
    }

    /// The question names the change; the nodes go on updating unless they go with it.
    static let titles: [Entry: String] = [
        .editRule: "修改规则「news」？",
        .moveRule: "规则「work」移到第 2 条？",
        .addRule: "新增规则「域名后缀 video.example.com」？",
        .removeRule: "删除规则「news」？",
        .disableRule: "停用规则「news」？",
        .saveNode: "修改「tokyo」？",
        .deleteNode: "删除「osaka」？",
        .saveSource: "修改订阅「shop」？",
        .saveCleaning: "修改订阅「shop」？",
        .deleteSource: "删除订阅「shop」？",
        .addRuleSet: "新增规则集「video」？",
        .removeRuleSet: "删除规则集「news」？",
        .importNodes: "添加节点？",
        .addSource: "添加节点？",
        .addNodes: "添加节点？",
    ]

    /// One place a change is made from, open on what it changes.
    struct Form {
        /// The button, pressed.
        let save: () async -> Void
        /// Why it was refused, where that is said.
        let error: () -> String?
        /// What was typed is gone from the page.
        let closed: () -> Bool
        /// Whether what was typed is still there; nothing is for a button in a list.
        var kept: () -> Bool = { true }
    }

    static func provided(_ generation: UInt64 = 7) -> ConfigView {
        Other.view(generation: generation, file: Other.json(#"{"managed": {"url": "https://shop.example.com/profile"}}"#))
    }

    static func form(_ entry: Entry, _ store: KernelStore) async throws -> Form {
        let rules = RulesModel(store: store)
        let nodes = NodesModel(store: store)
        await rules.load()
        await nodes.load()
        try #require(store.isManaged && rules.list.count == 2 && nodes.effective != .null)
        func rule(_ begin: () -> Void) async throws -> Form {
            begin()
            #expect(rules.editing?.mode == .write && rules.editing.map(rules.writable) == true)
            try #require(await until { rules.accepted }, Comment(rawValue: rules.previewError ?? "no preview"))
            return Form(save: { rules.commit() }, error: { rules.commitError }, closed: { rules.editing == nil }, kept: { rules.editing != nil })
        }
        /// A button in a list: there is nothing to keep, and the page says what went wrong.
        func button(_ press: @escaping () -> Void) -> Form { Form(save: press, error: { store.actionError }, closed: { true }) }
        switch entry {
        case .editRule:
            return try await rule {
                rules.beginEdit(1)
                rules.editing?.draft.outbound = "osaka"
            }
        case .moveRule: return try await rule { rules.beginMove(from: 0, to: 1) }
        case .addRule:
            return try await rule {
                rules.beginNew(at: 1)
                rules.editing?.draft.rows[0].text = "video.example.com"
                rules.editing?.draft.outbound = "osaka"
            }
        case .removeRule:
            #expect(rules.removable(rules.list[1]))
            return button { rules.remove(rules.list[1], mode: .write) }
        case .disableRule: return button { rules.setEnabled(rules.list[1], false) }
        case .saveNode:
            nodes.selection = "tokyo"
            #expect(nodes.editing?.mode == .write)
            nodes.editing?.value["server"] = .string("tokyo2.example.com")
            #expect(nodes.editing.map(nodes.writable) == true)
            return Form(
                save: { nodes.commit(.write) }, error: { nodes.commitError }, closed: { nodes.editing?.changed != true },
                kept: { nodes.editing?.changed == true })
        case .deleteNode:
            #expect(nodes.canWriteDelete("osaka"))
            return button { nodes.delete("osaka", mode: .write) }
        case .saveSource, .deleteSource:
            nodes.selection = "shop"
            if entry == .deleteSource {
                return Form(save: { nodes.deleteSource("shop") }, error: { nodes.sourceError }, closed: { nodes.selection == nil })
            }
            var value = nodes.sourceDraft("shop")
            value["update_interval"] = .string("6h")
            nodes.changeSource("shop", to: value)
            return Form(
                save: { nodes.saveSource("shop", value: .object(nodes.sourceDraft("shop"))) }, error: { nodes.sourceError },
                closed: { !nodes.inspectorDirty }, kept: { nodes.inspectorDirty })
        case .saveCleaning:
            nodes.selection = "shop"
            nodes.cleaning = [CleaningStep(.exclude("JP"))]
            return Form(save: { nodes.saveCleaning() }, error: { nodes.cleaningError }, closed: { !nodes.cleaningEdited }, kept: { nodes.cleaningEdited })
        case .addRuleSet, .removeRuleSet:
            let editor = RuleSetEditor(model: rules, name: entry == .addRuleSet ? nil : "news")
            await editor.load()
            try #require(editor.ready, Comment(rawValue: editor.error ?? "not read"))
            if entry == .addRuleSet {
                editor.draft.name = "video"
                editor.draft.url = "https://sets.example.com/video.srs"
            }
            return Form(
                save: { await editor.save(removing: entry == .removeRuleSet) }, error: { editor.error }, closed: { editor.done },
                kept: { editor.ready && !editor.done })
        case .importNodes, .addSource, .addNodes:
            let model = entry == .importNodes ? ImportModel(store: store) : await ImportModel.adding(to: store)
            #expect((model.into == nil) == (entry == .importNodes))
            model.input = entry == .addSource ? "https://more.example.com/nodes" : "naive+https://alice:pw@example.com:443#a"
            model.previewInput()
            try #require(await until { model.preview != nil && !model.busy })
            model.group = "choose"
            return Form(save: { model.apply() }, error: { model.error }, closed: { model.done }, kept: { model.preview != nil && !model.done })
        }
    }

    /// Asked for by itself it is that, not some change.
    @Test func makingItTheUsersOwnIsAskedAsThat() async throws {
        let kernel = SampleKernel()
        kernel.respond(Methods.managedStatus.name, with: SampleKernel.managed(now: Date()))
        let store = KernelStore(connection: kernel)
        store.start()
        try #require(await until { store.managed != nil })
        store.requestTakeover()
        try #require(await until { store.takeoverRequest != nil })
        #expect(store.takeoverRequest?.title == "改成自定义？")
    }

    @Test(arguments: Entry.allCases, [false, true])
    func theFirstChangeIsOneStep(_ entry: Entry, inUse: Bool) async throws {
        // Nodes are imported into the configuration in use only.
        guard inUse || entry != .importNodes else { return }
        let kernel = SampleKernel()
        let live = KernelStore(connection: kernel)
        live.start()
        try #require(await until { live.runtime != nil && !live.catalog.isEmpty })
        func answer(_ method: String, _ value: (any Sendable)?) {
            if inUse { kernel.respond(method, with: value) } else { kernel.respond(method, for: Other.name, with: value) }
        }
        // What is imported is no configuration, only nodes; an address gives a whole one.
        if entry != .addSource { kernel.respond(Methods.configImport.name, with: RpcError(code: ErrorCode.invalidConfig, message: "no configuration")) }
        answer(Methods.configGet.name, Self.provided())
        answer(Methods.managedStatus.name, SampleKernel.managed(now: Date()))
        if inUse {
            let view = Self.provided()
            kernel.respond(Methods.stateGet.name, with: RuntimeState(of: view.config, subscriptions: view.subscriptions))
            await live.loadState()
        }
        var plan = try #require(kernel.response(Methods.configPlan.name, as: Preview.self))
        plan.baseGeneration = 7
        plan.invalidated = []
        answer(Methods.configPlan.name, plan)
        var route = try #require(kernel.response(Methods.routePreview.name, as: RoutePreview.self))
        route.baseGeneration = 7
        answer(Methods.routePreview.name, route)
        let store = inUse ? live : KernelStore(profile: Other.name, of: live)
        await store.loadManaged()
        await store.loadConfig()
        let form = try await Self.form(entry, store)

        // Refused, nothing has changed: what was typed is there, with the reason.
        answer(Methods.configTakeover.name, RpcError(code: ErrorCode.invalidConfig, message: "no"))
        await form.save()
        try #require(await until { store.takeoverRequest != nil }, Comment(rawValue: form.error() ?? "not asked"))
        #expect(!kernel.calls.contains(Methods.configTakeover.name) && form.error() == nil)
        let asked = try #require(store.takeoverRequest)
        #expect(asked.title == Self.titles[entry])
        #expect(asked.consequence.contains("节点照常更新") == (entry != .deleteSource) && asked.consequence.contains("改回跟随机场"))
        store.confirmTakeover()
        try #require(await until { form.error() != nil })
        #expect(form.kept() && !kernel.calls.contains(Methods.configWrite.name))

        // The same button again, and the change is in the user's own configuration.
        kernel.respond(Methods.managedStatus.name + (inUse ? "" : "@\(Other.name)"), with: SampleKernel.managed(now: Date()))
        await store.loadManaged()
        answer(Methods.configTakeover.name, Version(generation: 8))
        store.actionError = nil
        await form.save()
        try #require(await until { store.takeoverRequest != nil }, Comment(rawValue: form.error() ?? "not asked"))
        answer(Methods.configGet.name, Other.view(generation: 8))
        store.confirmTakeover()
        try #require(await until { !store.isManaged && !store.managedBusy && form.closed() }, Comment(rawValue: form.error() ?? "still open"))
        #expect(form.error() == nil)
        let sent = kernel.sent.filter { $0.method == Methods.configTakeover.name }
        #expect(sent.count == 2 && !kernel.calls.contains(Methods.configWrite.name) && !kernel.calls.contains(Methods.overlayAdd.name))
        let taken = try JSONDecoder().decode(Takeover.self, from: Data(try #require(sent.last).params.utf8))
        #expect(taken.baseGeneration == 7 && taken.profile == (inUse ? nil : Other.name))
        let ops = Other.json(try #require(taken.patch)).arrayValue ?? []
        #expect(ops.map { "\($0["op"]?.stringValue ?? "") \($0["section"]?.stringValue ?? "")" }.sorted() == entry.ops.sorted())
        // What it was checked with is what is sent.
        for call in kernel.sent where [Methods.configPlan.name, Methods.routePreview.name].contains(call.method) {
            let asked = try JSONDecoder().decode(PlanRequest.self, from: Data(call.params.utf8))
            if case .patch(let patch) = asked.variant, patch != "[]" { #expect(asked.target == .takeover) }
        }
    }

    /// Cancelled, the change waits in its form.
    @Test func cancellingLeavesTheChange() async throws {
        let kernel = SampleKernel()
        kernel.respond(Methods.configGet.name, with: Self.provided())
        kernel.respond(Methods.managedStatus.name, with: SampleKernel.managed(now: Date()))
        let store = KernelStore(connection: kernel)
        store.start()
        try #require(await until { store.isManaged && !store.catalog.isEmpty && store.runtime != nil })
        let form = try await Self.form(.saveNode, store)
        await form.save()
        try #require(await until { store.takeoverRequest != nil })
        store.takeoverRequest = nil
        #expect(form.kept() && form.error() == nil && store.isManaged && !store.managedBusy)
        #expect(!kernel.calls.contains(Methods.configTakeover.name))
    }

    // MARK: What the provider gave

    /// Temporary changes are not part of it; where one hides a rule, its place still counts.
    @Test(arguments: [
        (#"{"op":"insert_rule","section":"rules","before":0,"value":{"to":"x"}}"#, #"[{"to":"x"},{"to":"p"},{"to":"q"}]"#, #"[{"to":"p"},{"to":"q"}]"#),
        (#"{"op":"replace_rule","section":"rules","rule":0,"value":{"to":"x"}}"#, #"[{"to":"x"},{"to":"q"}]"#, #"[null,{"to":"q"}]"#),
        (#"{"op":"remove_rule","section":"rules","rule":1}"#, #"[{"to":"p"}]"#, #"[{"to":"p"},null]"#),
    ])
    func aTemporaryRuleIsNoPartOfIt(op: String, now: String, given: String) {
        var view = Self.provided()
        view.config = Other.json(#"{"managed": {}, "rules": \#(now)}"#)
        view.overlays = [Overlay(createdAtMs: 0, id: 1, ops: Other.json("[\(op)]"))]
        let base = ChangeBase(view)
        #expect(base.rulesKnown && base.config == Other.json(#"{"rules": \#(given)}"#))
    }

    @Test func aRuleTakenOutByNameLeavesNoPlaceToGoBy() async throws {
        var view = Self.provided()
        view.overlays = [Overlay(createdAtMs: 0, id: 1, ops: Other.json(#"[{"op":"remove_rule","section":"rules","rule":"gone"}]"#))]
        #expect(!ChangeBase(view).rulesKnown)
        let kernel = SampleKernel()
        kernel.respond(Methods.configGet.name, with: view)
        let rules = RulesModel(store: KernelStore(connection: kernel))
        await rules.loadConfig()
        // Only a change on top of it is certain to land where it is shown.
        #expect(rules.list.count == 2 && !rules.canWrite)
    }

    @Test func aTemporaryNodeIsNoPartOfIt() {
        var view = Self.provided()
        view.overlays = [Overlay(createdAtMs: 0, id: 1, ops: Other.json("""
            [{"op":"upsert","section":"nodes","name":"osaka","value":{"name":"osaka"}},
             {"op":"rename","section":"groups","name":"was","to":"from hk"}, {"op":"set","section":"final","value":"choose"}]
            """))]
        let config = ChangeBase(view).config
        #expect(Profile.nodes(config).compactMap(Profile.name) == ["tokyo"] && Profile.groups(config).compactMap(Profile.name) == ["choose"])
        #expect(Profile.final(config) == nil)
    }

    /// The user's own is its file, whatever is on top.
    @Test func anOwnConfigurationIsItsFile() {
        let file = Other.json(#"{"nodes": []}"#)
        var view = Other.view(file: file)
        view.overlays = [Overlay(createdAtMs: 0, id: 1, ops: Other.json(#"[{"op":"remove_rule","section":"rules","rule":"gone"}]"#))]
        #expect(ChangeBase(view).config == file && ChangeBase(view).rulesKnown)
    }

    // MARK: A source updating

    @Test func updatedSourcesAreInTheirGroupsAtOnce() async throws {
        let kernel = SampleKernel()
        let store = KernelStore(connection: kernel)
        store.sourceBatch = .milliseconds(60)
        store.start()
        let window = WindowModel(store: store)
        window.attach()
        defer { window.detach() }
        window.page = .nodes
        try #require(await until { window.nodes?.effective != .null && store.flowStateReady && !store.summary.subscriptions.isEmpty })
        var state = try #require(kernel.response(Methods.stateGet.name, as: RuntimeState.self))
        let source = try #require(store.summary.subscriptions.first)
        let group = try #require(state.groups.keys.sorted().first)
        state.subscriptions = [source: [SubscriptionNode(name: "\(source)/new", protocol: "trojan")]]
        state.groups[group]?.members.append("\(source)/new")
        kernel.respond(Methods.stateGet.name, with: state)
        let reads = kernel.calls.filter { $0 == Methods.stateGet.name }.count
        for name in [source, "b", "c", "d"] {
            store.apply(Notice(payload: .subscriptionUpdated(SubscriptionChange(added: 1, name: name, removed: 0, renamed: 0)), generation: 1))
        }
        try #require(await until { store.members(group).contains("\(source)/new") })
        #expect(store.subscriptionOwner["\(source)/new"] == source)
        // Together, they are read once.
        try await Task.sleep(for: .milliseconds(200))
        #expect(kernel.calls.filter { $0 == Methods.stateGet.name }.count == reads + 1)
    }
}
