import Foundation
import RivuletControl
import Testing

@testable import RivuletKit
@testable import RivuletUI
import RivuletViews

/// The pages on a configuration that is not in use.
@MainActor @Suite struct OtherProfileTests {
    static let name = "测试"

    static func json(_ text: String) -> JSONValue { try! JSONDecoder().decode(JSONValue.self, from: Data(text.utf8)) }

    static let config = json("""
        {"nodes": [{"name": "tokyo", "type": "socks", "server": "tokyo.example.com", "server_port": 1080},
                   {"name": "osaka", "type": "socks", "server": "osaka.example.com", "server_port": 1080}],
         "groups": [{"name": "choose", "members": ["tokyo", "osaka", "direct"]},
                    {"members": ["tokyo", {"include": "HK", "subscription": "shop"}], "name": "from hk"}],
         "subscriptions": [{"name": "shop", "type": "remote", "url": "https://shop.example.com/nodes"}],
         "rule_sets": [{"name": "news", "type": "remote", "format": "binary", "url": "https://sets.example.com/news.srs"}],
         "rules": [{"name": "work", "domain_suffix": ["work.example.com"], "to": "tokyo"},
                   {"name": "news", "rule_set": ["news"], "to": "choose"}],
         "final": "choose"}
        """)

    static func view(_ config: JSONValue = config, generation: UInt64 = 7, file: JSONValue? = nil) -> ConfigView {
        ConfigView(
            config: config, file: FileLayer(config: file ?? config, fromFile: true, path: "/tmp/other.jsonc", profile: name, text: "{}"),
            generation: generation, overlays: [], subscriptions: ["shop": [
                SubscriptionNode(name: "shop/HK 01", protocol: "vless"), SubscriptionNode(name: "shop/JP 01", protocol: "trojan"),
                SubscriptionNode(name: "shop/HK 02", protocol: "vless"),
            ]])
    }

    static func list(_ names: [(String, current: Bool)]) -> [ProfileInfo] {
        names.map { ProfileInfo(current: $0.current, modifiedAtMs: 1, name: $0.0) }
    }

    /// A window with the configuration in use shown, and what the other one answers.
    func window(_ other: ConfigView = view(), managed: ManagedStatus? = nil) async throws -> (SampleKernel, WindowModel) {
        let kernel = SampleKernel()
        kernel.respond(Methods.configGet.name, for: Self.name, with: other)
        kernel.respond(Methods.configPlan.name, for: Self.name, with: try plan(kernel, other.generation))
        kernel.respond(Methods.managedStatus.name, for: Self.name, with: managed)
        kernel.respond(Methods.profileRead.name, with: "{}")
        let store = KernelStore(connection: kernel)
        store.start()
        try #require(await until { store.runtime != nil && !store.catalog.isEmpty && !store.summary.components.isEmpty })
        let model = WindowModel(store: store)
        model.attach()
        model.page = .config
        try #require(await until { model.config?.generation != nil })
        return (kernel, model)
    }

    func plan(_ kernel: SampleKernel, _ generation: UInt64) throws -> Preview {
        var plan = try #require(kernel.response(Methods.configPlan.name, as: Preview.self))
        plan.baseGeneration = generation
        return plan
    }

    func rules(_ model: WindowModel) async throws -> RulesModel {
        model.openConfigTarget(.rules(.rules), of: Self.name)
        let rules = try #require(model.rules)
        try #require(await until { rules.list.count == 2 })
        return rules
    }

    func nodes(_ model: WindowModel, _ scope: NodeScope = .all) async throws -> NodesModel {
        model.openConfigTarget(.members(scope), of: Self.name)
        let nodes = try #require(model.nodes)
        try #require(await until { nodes.effective != .null && nodes.store.runtime != nil })
        return nodes
    }

    func params<T: Decodable>(_ sent: (method: String, params: String), as: T.Type) throws -> T {
        try JSONDecoder().decode(T.self, from: Data(sent.params.utf8))
    }

    // MARK: Reading

    /// The pages' models without a window, whose own reads are about the one in use.
    @Test func pagesReadTheConfigurationNamedAndNothingThatRuns() async throws {
        let kernel = SampleKernel()
        kernel.respond(Methods.configGet.name, for: Self.name, with: Self.view())
        let live = KernelStore(connection: kernel)
        await live.loadCatalog(reloadConfig: false)
        let before = kernel.sent.count
        let rules = RulesModel(store: KernelStore(profile: Self.name, of: live))
        rules.attach()
        defer { rules.detach() }
        try #require(await until { rules.list.count == 2 })
        #expect(rules.list.map(\.name) == ["work", "news"] && rules.final == "choose")
        #expect(rules.ruleSets.map(\.name) == ["news"] && rules.ruleSets.first?.source == "https://sets.example.com/news.srs")
        rules.search = "work.example.com"
        rules.update(nil)
        await rules.loadHits()
        await rules.loadRuleSets()
        let nodes = NodesModel(store: KernelStore(profile: Self.name, of: live))
        nodes.attach()
        defer { nodes.detach() }
        try #require(await until { nodes.effective != .null })
        nodes.selection = "shop"
        nodes.cleaning = [CleaningStep(.exclude("JP"))]
        await nodes.loadFailing(of: "shop")
        nodes.store.test(["tokyo"])
        // Longer than a search or a preview waits before it asks.
        try await Task.sleep(for: .milliseconds(700))
        #expect(rules.hits == nil && rules.lookup == nil)
        #expect(nodes.store.latency("tokyo") == nil && nodes.store.selected("choose") == nil)
        let sent = kernel.sent.dropFirst(before)
        #expect(sent.contains { $0.method == Methods.configGet.name })
        for call in sent { #expect(call.params.contains(#""profile":"测试""#), "\(call.method) \(call.params)") }
    }

    @Test func groupsHaveTheMembersTheKernelWouldGiveThem() async throws {
        let (_, model) = try await window()
        defer { model.detach() }
        let store = try await nodes(model).store
        #expect(store.members("choose") == ["tokyo", "osaka", "direct"])
        #expect(store.members("from hk") == ["tokyo", "shop/HK 01", "shop/HK 02"])
        #expect(store.members("shop") == ["shop/HK 01", "shop/JP 01", "shop/HK 02"])
        #expect(NodePresentation.subtitle("shop/HK 01", in: store) == "VLESS")
        #expect(NodePresentation.subtitle("tokyo", in: store) == "SOCKS5")
    }

    /// What a subscription brought counts, and says when it was last the provider's.
    @Test func aConfigurationOfOnesOwnShowsAndUpdatesItsSubscriptions() async throws {
        let bare = Self.json(#"{"subscriptions": [{"name": "shop", "type": "remote", "url": "https://shop.example.com/nodes"}], "final": "shop"}"#)
        #expect(ConfigText.contents(bare, catalog: .empty) { $0 == "shop" ? 3 : 0 }.nodes == 3)

        let (kernel, model) = try await window()
        defer { model.detach() }
        func status(_ name: String, _ checked: UInt64, failed: Bool = false) -> SubscriptionStatus {
            SubscriptionStatus(
                category: failed ? .http : nil, checkedMs: checked, code: failed ? .downloadRefused : nil, error: failed ? "HTTP 401" : nil, name: name, nodes: 3,
                params: failed ? ["status": .number(401)] : nil, skipped: [], type: .remote, updatedMs: 1_000)
        }
        kernel.respond(Methods.subscriptionList.name, for: Self.name, with: [status("shop", 1_000), status("b", 2_000)])
        kernel.respond(Methods.subscriptionUpdate.name, for: Self.name, with: status("shop", 3_601_000))
        let store = KernelStore(profile: Self.name, of: model.store), sources = store.sources
        await sources.load()
        #expect(sources.list.map(\.currentMs) == [1_000, 2_000])
        let asked = ContinuousClock.now
        sources.update("shop")
        #expect(sources.updating == ["shop"])
        #expect(await until { sources.updating.isEmpty })
        // Nothing in it changed, and it still was updated, for long enough to see. The other was not.
        #expect(ContinuousClock.now - asked >= ConfigSources.shownFor)
        #expect(sources.list.map(\.currentMs) == [3_601_000, 2_000] && sources.failure(sources.list[0]) == nil)
        kernel.respond(Methods.subscriptionUpdate.name, for: Self.name, with: status("shop", 9_999_000, failed: true))
        sources.update("shop")
        #expect(await until { sources.updating.isEmpty })
        #expect(sources.failure(sources.list[0]) == nil)
        #expect(sources.list[0].usingCache)
        #expect(RuleSetText.blamesAddress(sources.list[0].code) && !RuleSetText.blamesAddress(.downloadTimeout))
        #expect(sources.list[0].currentMs == 1_000 && sources.failure(sources.list[1]) == nil)
    }

    /// A refused subscription's address is a step away, also before the nodes page read anything.
    @Test func theAddressOfASubscriptionOpens() async throws {
        let (_, model) = try await window()
        defer { model.detach() }
        model.openConfigTarget(.sourceSettings("shop"), of: Self.name)
        let nodes = try #require(model.nodes)
        #expect(await until { nodes.source == "shop" })
        #expect(nodes.sourceTab == .settings && nodes.initialScope == .source("shop"))
    }

    @Test func anEndThatIsNearIsMarked() {
        let now = Date(timeIntervalSince1970: 1_797_249_600)
        func ending(_ days: Double) -> (text: String, near: Bool)? { Cleaning.ending(UserInfo(expire: UInt64(1_797_249_600 + days * 86_400)), now: now) }
        #expect(ending(8)?.near == false && ending(8)?.text.hasSuffix(" 到期") == true)
        #expect(ending(6)?.near == true && ending(6)?.text == "6 天后到期")
        #expect(ending(-1)?.near == true && ending(-1)?.text.hasSuffix(" 到期") == false)
        #expect(Cleaning.ending(UserInfo(), now: now) == nil)
    }

    @Test func aConfigurationGoesBackToItsProvider() async throws {
        let (kernel, model) = try await window()
        defer { model.detach() }
        let other = KernelStore(profile: Self.name, of: model.store)
        other.handBack()
        #expect(await until { !other.managedBusy })
        let sent = try params(try #require(kernel.sent.last { $0.method == Methods.configHandBack.name }), as: HandBack.self)
        #expect(sent.profile == Self.name && other.actionError == nil)
    }

    // MARK: Changing

    @Test func aRuleIsWrittenToTheConfigurationNamed() async throws {
        let (kernel, model) = try await window()
        defer { model.detach() }
        let rules = try await rules(model)
        rules.beginEdit(0)
        #expect(rules.editing?.mode == .write)
        rules.editing?.draft.outbound = "osaka"
        try #require(await until { rules.accepted })
        rules.commit()
        try #require(await until { rules.editing == nil })
        let write = try params(try #require(kernel.sent.last { $0.method == Methods.configWrite.name }), as: WritePatch.self)
        #expect(write.profile == Self.name && write.baseGeneration == 7)
        #expect(!kernel.calls.contains(Methods.routePreview.name) && !kernel.calls.contains(Methods.overlayAdd.name))
        #expect(kernel.sent.filter { $0.method == Methods.configWrite.name }.count == 1)
    }

    @Test func aNodeIsWrittenToTheConfigurationNamed() async throws {
        let (kernel, model) = try await window()
        defer { model.detach() }
        let nodes = try await nodes(model)
        nodes.beginEdit("tokyo")
        #expect(nodes.editing?.mode == .write)
        nodes.editing?.value["server"] = .string("tokyo2.example.com")
        nodes.commit(.write)
        try #require(await until { kernel.calls.contains(Methods.configWrite.name) && !nodes.committing })
        let write = try params(try #require(kernel.sent.last { $0.method == Methods.configWrite.name }), as: WritePatch.self)
        #expect(nodes.commitError == nil)
        #expect(write.profile == Self.name && write.patch?.contains("tokyo2.example.com") == true)
        #expect(!kernel.calls.contains(Methods.overlayAdd.name))
    }

    @Test func aRuleSetIsWrittenToTheConfigurationNamed() async throws {
        let (kernel, model) = try await window()
        defer { model.detach() }
        let editor = RuleSetEditor(model: try await rules(model))
        await editor.load()
        editor.draft.name = "video"
        editor.draft.url = "https://sets.example.com/video.srs"
        await editor.save()
        try #require(editor.done)
        let write = try params(try #require(kernel.sent.last { $0.method == Methods.configWrite.name }), as: WritePatch.self)
        #expect(write.profile == Self.name && write.patch?.contains("video.srs") == true)
    }

    @Test func aRefusedChangeIsNotWritten() async throws {
        let (kernel, model) = try await window()
        defer { model.detach() }
        let rules = try await rules(model)
        kernel.respond(Methods.configPlan.name, for: Self.name, with: RpcError(code: ErrorCode.invalidConfig, message: "no node 'osaka'"))
        rules.beginEdit(0)
        rules.editing?.draft.outbound = "osaka"
        try #require(await until { rules.previewError != nil })
        rules.commit()
        #expect(rules.editing != nil && !rules.committing && !kernel.calls.contains(Methods.configWrite.name))
    }

    @Test func theFirstChangeOfASubscriptionAsksAndTakesThatOneOver() async throws {
        let file = Self.json(#"{"managed": {"url": "https://shop.example.com/profile"}}"#)
        var status = SampleKernel.managed(now: Date())
        status.name = Self.name
        let (kernel, model) = try await window(Self.view(file: file), managed: status)
        defer { model.detach() }
        let rules = try await rules(model)
        #expect(rules.store.isManaged && !model.store.isManaged)
        rules.beginEdit(0)
        rules.editing?.draft.outbound = "osaka"
        try #require(await until { rules.accepted })
        let check = try params(try #require(kernel.sent.last { $0.method == Methods.configPlan.name }), as: PlanRequest.self)
        #expect(check.profile == Self.name && check.target == .takeover)
        rules.commit()
        try #require(await until { rules.store.takeoverRequest != nil })
        #expect(model.store.takeoverRequest == nil && !kernel.calls.contains(Methods.configTakeover.name))
        // The user's own from here on, with the change in it.
        kernel.respond(Methods.configGet.name, for: Self.name, with: Self.view(generation: 8))
        rules.store.confirmTakeover()
        try #require(await until { rules.editing == nil })
        let taken = try params(try #require(kernel.sent.last { $0.method == Methods.configTakeover.name }), as: Takeover.self)
        #expect(taken.profile == Self.name && taken.baseGeneration == 7 && taken.patch?.contains("osaka") == true)
        #expect(!kernel.calls.contains(Methods.configWrite.name))
    }

    /// The first change of a group goes along with making the configuration the user's own:
    /// written afterwards, it would name the nodes the subscription has now, and get no new ones.
    @Test func theFirstChangeOfAGroupIsPartOfMakingItCustom() async throws {
        let file = Self.json(#"{"managed": {"url": "https://provider.example.com/profile.yaml"}}"#)
        var status = SampleKernel.managed(now: Date())
        status.name = Self.name
        let (kernel, model) = try await window(Self.view(file: file), managed: status)
        defer { model.detach() }
        model.openConfigTarget(.members(.all), of: Self.name)
        let nodes = try #require(model.nodes)
        try #require(await until { nodes.store.isManaged && nodes.groupTags.contains("choose") })
        nodes.selection = "choose"
        func change() async throws {
            let edit = try #require(nodes.editing)
            var draft = GroupRevision(edit)
            draft.move(.member("osaka"), to: 0)
            #expect(await nodes.prepareEditorSave(draft.updating(edit)))
            nodes.commit(.write, returnToGroup: true)
            try #require(await until { nodes.store.takeoverRequest != nil })
        }
        // What the kernel refuses leaves the draft as it is, and says why there.
        kernel.respond(Methods.configTakeover.name, with: RpcError(code: ErrorCode.invalidConfig, message: "no"))
        try await change()
        nodes.store.confirmTakeover()
        try #require(await until { nodes.commitError != nil })
        #expect(nodes.editing != nil && nodes.store.actionError == nil)
        kernel.respond(Methods.configTakeover.name, with: Version(generation: 8))
        try await change()
        kernel.respond(Methods.configGet.name, for: Self.name, with: Self.view(generation: 8))
        nodes.store.confirmTakeover()
        try #require(await until { nodes.editing == nil })
        let taken = try params(try #require(kernel.sent.last { $0.method == Methods.configTakeover.name }), as: Takeover.self)
        #expect(taken.profile == Self.name && taken.baseGeneration == 7)
        let ops = Self.json(try #require(taken.patch))
        #expect(ops.arrayValue?.map { $0["value"].map(Profile.members) } == [["osaka", "tokyo", "direct"]])
        #expect(!kernel.calls.contains(Methods.configWrite.name))
    }

    @Test func aSubscriptionNotInUseUpdatesByItsName() async throws {
        var status = SampleKernel.managed(now: Date())
        status.name = Self.name
        let (kernel, model) = try await window(managed: status)
        defer { model.detach() }
        kernel.respond(Methods.managedUpdate.name, for: Self.name, with: status)
        model.config?.view(Self.name)
        try #require(await until { model.config?.other?.managed != nil })
        let other = try #require(model.config?.other)
        other.updateManaged()
        try #require(await until { !other.managedBusy })
        let update = try params(try #require(kernel.sent.last { $0.method == Methods.managedUpdate.name }), as: ProfileQuery.self)
        #expect(update.profile == Self.name && other.actionError == nil)
    }

    // MARK: Leaving

    @Test func everyOtherWayToAPageLeavesTheConfiguration() async throws {
        let (_, model) = try await window()
        defer { model.detach() }
        for leave in [{ model.page = .rules }, { model.page = .nodes }, { model.page = .overview }, { model.openConfigTarget(.rules(.ruleSets)) }] {
            _ = try await rules(model)
            #expect(model.other?.profile == Self.name)
            leave()
            #expect(model.other == nil)
            #expect(model.rules?.store.runs != false && model.nodes?.store.runs != false)
        }
        try #require(await until { model.rules?.list.count == 10 })
    }

    @Test func aDraftInTheConfigurationInUseIsStillThereAfterwards() async throws {
        let (_, model) = try await window()
        defer { model.detach() }
        model.page = .rules
        let own = try #require(model.rules)
        try #require(await until { own.list.count == 10 })
        own.beginEdit(1)
        own.editing?.draft.outbound = "direct"
        let other = try await rules(model)
        #expect(other !== own && other.editing == nil)
        model.page = .rules
        #expect(model.rules === own && own.editing != nil)
    }

    @Test func leavingADraftAsks() async throws {
        let (kernel, model) = try await window()
        defer { model.detach() }
        let rules = try await rules(model)
        rules.beginEdit(0)
        rules.editing?.draft.outbound = "osaka"
        model.page = .overview
        #expect(model.confirmLeaving && model.page == .rules && model.other != nil && rules.editing != nil)
        model.confirmLeaving = false
        model.page = .nodes
        model.discardAndLeave()
        #expect(model.page == .nodes && model.other == nil && !model.confirmLeaving && model.nodes?.store.runs == true)

        let nodes = try await nodes(model)
        nodes.beginEdit("tokyo")
        nodes.editing?.value["server"] = .string("tokyo2.example.com")
        model.useOther()
        #expect(model.confirmLeaving && !kernel.calls.contains(Methods.profileSwitch.name))
        model.discardAndLeave()
        #expect(await until { kernel.calls.contains(Methods.profileSwitch.name) })
        #expect(!kernel.calls.contains(Methods.configWrite.name))
    }

    @Test func doneShowsTheConfigurationItself() async throws {
        let (_, model) = try await window()
        defer { model.detach() }
        _ = try await rules(model)
        model.finishOther()
        #expect(model.page == .config && model.other == nil)
        #expect(await until { model.config?.viewing == Self.name })
    }

    @Test func usingItGoesOnWithTheSamePageOfTheOneInUse() async throws {
        let (kernel, model) = try await window()
        defer { model.detach() }
        _ = try await rules(model)
        kernel.respond(Methods.profileSwitch.name, with: Version(generation: 60))
        kernel.respond(Methods.profileList.name, with: Self.list([("日常", false), (Self.name, true)]))
        model.useOther()
        #expect(model.switching && model.other != nil)
        try #require(await until { model.other == nil })
        #expect(model.switched == Self.name)
        let selection = try params(try #require(kernel.sent.last { $0.method == Methods.profileSwitch.name }), as: ProfileSelection.self)
        #expect(selection.name == Self.name && model.page == .rules && model.rules?.store.runs == true)
    }

    @Test func aFailedSwitchStays() async throws {
        let (kernel, model) = try await window()
        defer { model.detach() }
        _ = try await rules(model)
        kernel.respond(Methods.profileSwitch.name, with: RpcError(code: ErrorCode.invalidConfig, message: "bad"))
        model.useOther()
        #expect(await until { model.other?.actionError != nil && !model.switching })
        #expect(model.other?.ended == nil && model.page == .rules && model.switched == nil)
    }

    // MARK: Changed elsewhere

    @Test func aChangeElsewhereIsShownAndStopsAnOldDraft() async throws {
        let (kernel, model) = try await window()
        defer { model.detach() }
        let rules = try await rules(model)
        var changed = Self.view(generation: 8)
        if case .object(var o) = changed.config {
            o["rules"] = .array(Array((o["rules"]?.arrayValue ?? []).dropLast()))
            changed.config = .object(o)
            changed.file.config = .object(o)
        }
        rules.beginEdit(0)
        rules.editing?.draft.outbound = "osaka"
        kernel.respond(Methods.configGet.name, for: Self.name, with: changed)
        kernel.push(.profileListChanged(Empty()))
        try #require(await until { rules.list.count == 1 })
        #expect(rules.stale && rules.editing != nil)
        rules.commit()
        #expect(!kernel.calls.contains(Methods.configWrite.name))
    }

    @Test(arguments: [true, false]) func oneThatIsGoneOrInUseNowCannotBeWritten(used: Bool) async throws {
        let (kernel, model) = try await window()
        defer { model.detach() }
        let rules = try await rules(model)
        rules.beginEdit(0)
        rules.editing?.draft.outbound = "osaka"
        try #require(await until { rules.accepted })
        let other = try #require(model.other)
        kernel.respond(Methods.profileList.name, with: Self.list(used ? [("日常", false), (Self.name, true)] : [("日常", true), ("别的", false)]))
        kernel.push(.profileListChanged(Empty()))
        try #require(await until { other.ended != nil })
        // The draft stays to be seen, and goes nowhere.
        #expect(model.other === other && rules.editing != nil && !model.confirmLeaving)
        #expect(rules.problem(try #require(rules.editing)) == (used ? "「测试」已在使用" : "「测试」已改名或移除"))
        rules.commit()
        await #expect(throws: RpcError.self) {
            _ = try await other.connection.call(Methods.configWrite, WritePatch(actor: "x", patch: "[]"))
        }
        #expect(!kernel.calls.contains(Methods.configWrite.name))
        model.finishOther()
        model.discardAndLeave()
        #expect(model.other == nil && model.page == .config && model.config?.actionError == other.ended)
    }

    @Test func withoutADraftItGoesWhereTheConfigurationWent() async throws {
        let (kernel, model) = try await window()
        defer { model.detach() }
        _ = try await rules(model)
        kernel.respond(Methods.profileList.name, with: Self.list([("日常", false), (Self.name, true)]))
        kernel.push(.profileListChanged(Empty()))
        #expect(await until { model.other == nil })
        #expect(model.page == .rules && model.rules?.store.runs == true)

        kernel.respond(Methods.profileList.name, with: Self.list([("日常", true), (Self.name, false)]))
        _ = try await rules(model)
        kernel.respond(Methods.profileList.name, with: Self.list([("日常", true)]))
        kernel.push(.profileListChanged(Empty()))
        #expect(await until { model.other == nil })
        #expect(model.page == .config && model.config?.actionError == "「测试」已改名或移除")
    }
}
