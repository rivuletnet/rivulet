import Foundation
import RivuletControl
import Testing

@testable import RivuletKit

/// Sending something elsewhere for a while: said once it is so, found among the rules, taken back.
@MainActor @Suite struct TemporaryChangeTests {
    private func window(using profile: String? = nil) async throws -> (SampleKernel, WindowModel) {
        let kernel = SampleKernel()
        kernel.showProfiles()
        let store = KernelStore(connection: kernel)
        store.start()
        try #require(await until { store.runtime != nil && store.info != nil })
        let window = WindowModel(store: store)
        window.attach()
        if let profile {
            window.page = .config
            let model = try #require(window.config)
            try #require(await until { model.profiles.count == 3 })
            model.switchProfile(profile)
            try #require(await until { model.switching == nil && !model.busy })
        }
        return (kernel, window)
    }

    /// What the sample answers nothing to is still asked of it the usual way.
    @Test func theSampleStillKnowsWhatFollowsAProvider() async throws {
        let kernel = SampleKernel()
        kernel.showProfiles()
        let status = try await kernel.call(Methods.managedStatus, ProfileQuery(profile: "机场A"))
        #expect(status != nil)
    }

    @Test func aConnectionSentElsewhereIsSaidAndIsAmongTheRules() async throws {
        let (_, window) = try await window()
        defer { window.detach() }
        let store = window.store
        var said: [(String, UInt64?)] = []
        store.onChanged = { said.append(($0, $1)) }
        window.page = .connections
        let flows = try #require(window.connections)
        try #require(await until { !flows.rows.isEmpty })
        let row = try #require(flows.rows.first { $0.targetAddress != nil && !store.isDirect($0.outbound) })
        flows.beginReroute(row, to: store.directOutbound)
        let draft = try #require(flows.reroute)
        flows.commitReroute(draft)
        try #require(await until { !said.isEmpty })
        #expect(said.count == 1 && said[0].0 == "\(draft.target) 改走 直连，1 小时后换回")
        window.page = .rules
        let rules = try #require(window.rules)
        try #require(await until { rules.list.contains { $0.overlay?.id == said[0].1 } })
        let rule = try #require(rules.list.first { $0.overlay?.id == said[0].1 })
        #expect(rule.name?.contains(draft.target) == true && rule.rule["to"] == .string("direct") && rules.temporaryCount == 2)
        #expect(await until { store.overlayCount == 2 })
        rules.revoke(rule)
        #expect(await until { rules.temporaryCount == 1 && store.overlayCount == 1 })
    }

    /// From the site's page or its name on the left, not from one connection.
    @Test func aSiteIsSentElsewhereAsAWhole() async throws {
        let (_, window) = try await window()
        defer { window.detach() }
        window.page = .connections
        let flows = try #require(window.connections)
        try #require(await until { !flows.rows.isEmpty })
        let row = try #require(flows.rows.first { $0.kind != .rejected && $0.targetAddress != nil })
        let site = row.poolTarget.site ?? SiteKey(key: row.poolTarget.key)
        flows.beginReroute(site: site)
        let draft = try #require(flows.reroute)
        #expect(draft.scope == .registrable && draft.target == site.key && draft.site != nil)
        flows.reroute = nil
        flows.beginReroute(site: SiteKey(key: "never-seen.example"))
        #expect(flows.reroute == nil && window.store.actionError == "最近没有到 never-seen.example 的连接")
    }

    /// The first use reads a provider's address, and the file has no rules of its own then.
    @Test func aTemporaryRuleComesAndGoesOverAProvidersRules() async throws {
        let connection = DelayedReply()
        let kernel = connection.kernel
        kernel.showProfiles(none: true)
        let store = KernelStore(connection: connection)
        store.start()
        try #require(await until { store.runtime != nil && store.info != nil })
        let window = WindowModel(store: store)
        window.attach()
        defer { window.detach() }
        _ = try await kernel.call(Methods.profileCreate, NewProfile(name: "星桥云", select: true, url: "https://sub.example.net/clash"))
        var said: [(String, UInt64?)] = []
        store.onChanged = { said.append(($0, $1)) }
        window.page = .connections
        let flows = try #require(window.connections)
        try #require(await until { !flows.rows.isEmpty })
        // Whatever else the kernel tells of is of the configuration in use, too.
        try #require(await until { store.info?.generation == 1 })
        // A read still on its way says the same.
        var state = try #require(kernel.response(Methods.stateGet.name, as: RuntimeState.self))
        state.mode = "global"
        kernel.respond(Methods.stateGet.name, with: state)
        kernel.push(.modeChanged(ModeChange(mode: "global", previous: "rule")))
        try #require(await until { store.runtime?.mode == "global" })
        #expect(store.info?.generation == 1)
        let row = try #require(flows.rows.first { $0.targetAddress != nil && !store.isDirect($0.outbound) })
        flows.beginReroute(row, to: store.directOutbound)
        flows.commitReroute(try #require(flows.reroute))
        #expect(await until { said.count == 1 }, Comment(rawValue: store.actionError ?? "nothing said"))
        window.page = .rules
        let rules = try #require(window.rules)
        try #require(await until { rules.loaded })
        let all = rules.list.count
        rules.search = "news.example.com"
        try #require(await until { rules.explanation != nil })
        #expect(rules.explanation?.verdict == .route(outbound: "tokyo-naive", chain: ["proxy", "tokyo-naive"]))
        let before = rules.matchedIndex
        rules.beginDestination()
        rules.editing?.draft.outbound = "direct"
        try #require(await until { rules.accepted || rules.previewError != nil })
        let change = try #require(rules.preview?.changed.first { $0.domain == "news.example.com" })
        #expect(change.before.outbound == "proxy" && change.after.outbound == "direct")
        // The change event can refresh the list and lookup before the write replies.
        await connection.holdNext(Methods.overlayAdd.name)
        rules.commit()
        try #require(rules.committing)
        await connection.waitForRead()
        #expect(await until { rules.list.count == all + 1 && rules.matchedIndex == 0 })
        #expect(rules.committing)
        await connection.release()
        // Verification begins with the acknowledgement, not the event.
        try #require(await until { !rules.committing && rules.matchedIndex == 0 })
        #expect(rules.explanation?.verdict == .route(outbound: "direct", chain: ["direct"]))
        #expect(rules.verifySince != nil)
        rules.revoke(rules.list[0])
        #expect(await until { rules.list.count != all + 1 && rules.matchedIndex == before })
        #expect(rules.verifySince == nil)
        #expect(rules.list.count == all)
    }

    /// For good, it is a rule of the configuration like any other, and there is nothing to take back.
    @Test func aConnectionSentElsewhereForGoodIsInTheConfiguration() async throws {
        let (kernel, window) = try await window()
        defer { window.detach() }
        let store = window.store
        window.page = .connections
        let flows = try #require(window.connections)
        try #require(await until { !flows.rows.isEmpty && flows.canWrite })
        let row = try #require(flows.rows.first { $0.targetAddress != nil && !store.isDirect($0.outbound) })
        flows.beginReroute(row, to: store.directOutbound)
        flows.reroute?.duration = .always
        // Ended meanwhile, or not: the rule is for where it went.
        var draft = try #require(flows.reroute)
        draft.member = nil
        flows.commitReroute(draft)
        try #require(await until { window.said.word != nil })
        #expect(window.said.word == Said.Word(text: "以后 \(draft.target) 都走 直连"))
        // What is open now goes the new way as well.
        let sent = try #require(kernel.sent.last { $0.method == Methods.configWrite.name })
        #expect(try JSONDecoder().decode(WritePatch.self, from: Data(sent.params.utf8)).connectionPolicy == .disconnect)
        window.page = .rules
        let rules = try #require(window.rules)
        #expect(await until { rules.list.contains { $0.name == draft.target && $0.overlay == nil && $0.fileIndex != nil } })
    }

    /// A site that goes another way for a while and then for good: one change, and the temporary one is over.
    @Test(arguments: [nil, "机场A"]) func forGoodTakesThePlaceOfTheTemporaryChange(provider: String?) async throws {
        let (kernel, window) = if let provider { try await window(using: provider) } else { try await window() }
        defer { window.detach() }
        let store = window.store
        window.page = .connections
        let flows = try #require(window.connections)
        try #require(await until { !flows.rows.isEmpty && flows.canWrite })
        let row = try #require(flows.rows.first { $0.targetAddress != nil && !store.isDirect($0.outbound) })
        flows.beginReroute(row, to: store.directOutbound)
        let before = await store.standingOverlays()
        flows.commitReroute(try #require(flows.reroute))
        try #require(await until { window.said.word != nil })
        let added = try #require(await store.standingOverlays().subtracting(before).first)

        try #require(await until { flows.canWrite })
        flows.beginReroute(row, to: store.directOutbound)
        flows.reroute?.duration = .always
        flows.commitReroute(try #require(flows.reroute))
        if provider != nil {
            try #require(await until { store.takeoverRequest != nil })
            store.confirmTakeover()
        }
        let method = provider == nil ? Methods.configWrite.name : Methods.configTakeover.name
        try #require(await until { kernel.calls.contains(method) }, Comment(rawValue: store.actionError ?? "not written"))
        let sent = Data(try #require(kernel.sent.last { $0.method == method }).params.utf8)
        let replaced = provider == nil ? try JSONDecoder().decode(WritePatch.self, from: sent).replacesOverlays
            : try JSONDecoder().decode(Takeover.self, from: sent).replacesOverlays
        #expect(replaced == [added])
        #expect(!kernel.calls.contains(Methods.overlayRemove.name))
        #expect(await until { kernel.response(Methods.overlayList.name, as: [Overlay].self)?.contains { $0.id == added } == false })
    }

    /// A provider's configuration asks first, then has the rule.
    @Test func forGoodInAProvidersConfigurationAsksFirst() async throws {
        let (_, window) = try await window(using: "机场A")
        defer { window.detach() }
        let store = window.store
        try #require(await until { store.isManaged })
        window.page = .connections
        let flows = try #require(window.connections)
        try #require(await until { !flows.rows.isEmpty && flows.canWrite })
        let row = try #require(flows.rows.first { $0.targetAddress != nil && !store.isDirect($0.outbound) })
        flows.beginReroute(row, to: store.directOutbound)
        flows.reroute?.duration = .always
        flows.commitReroute(try #require(flows.reroute))
        try #require(await until { store.takeoverRequest != nil })
        #expect(window.said.word == nil)
        store.confirmTakeover()
        try #require(await until { window.said.word != nil })
        #expect(window.said.word?.failed == false)
        window.page = .rules
        let rules = try #require(window.rules)
        #expect(await until { rules.list.contains { $0.name == row.host && $0.overlay == nil } })
    }

    /// What did not go well is said where it was asked for.
    @Test func aRefusedChangeIsSaid() async throws {
        let (kernel, window) = try await window()
        defer { window.detach() }
        window.page = .connections
        let flows = try #require(window.connections)
        try #require(await until { !flows.rows.isEmpty })
        flows.beginReroute(try #require(flows.rows.first { $0.targetAddress != nil }), to: "direct")
        var draft = try #require(flows.reroute)
        draft.generation = 1
        flows.commitReroute(draft)
        #expect(window.said.word?.failed == true && !kernel.calls.contains(Methods.overlayAdd.name))
    }

    @Test func aRuleIsChangedAfterAnotherConfigurationWasUsed() async throws {
        let (_, window) = try await window(using: "测试")
        defer { window.detach() }
        window.page = .rules
        let rules = try #require(window.rules)
        try #require(await until { rules.loaded })
        rules.search = "youtube.com"
        try #require(await until { rules.explanation != nil })
        rules.beginDestination()
        rules.editing?.draft.outbound = "direct"
        try #require(await until { rules.accepted || rules.previewError != nil })
        #expect(rules.accepted && rules.previewError == nil)
        rules.commit()
        #expect(await until { rules.editing == nil && rules.list.first?.overlay != nil })
    }

    /// The bars of the last minute stay at its end, however long the sample has been open.
    @Test func theSampleKeepsCounting() async throws {
        let kernel = SampleKernel()
        let store = KernelStore(connection: kernel)
        let window = WindowModel(store: store)
        store.start()
        window.attach()
        defer { window.detach() }
        try #require(await until { !store.seconds.isEmpty })
        let first = try #require(store.seconds.last)
        kernel.keepCounting()
        try #require(await until(.seconds(20)) { store.seconds.last.map { $0.timeMs >= first.timeMs + 2000 } == true })
        // As of the newest: on a busy machine a second comes late.
        let newest = try #require(store.seconds.last)
        let slots = Traffic.slots(window.rates(.minute), range: .minute, now: Date(timeIntervalSince1970: Double(newest.timeMs) / 1000))
        #expect(slots.suffix(5).contains { $0 != nil })
    }

    /// A provider's update while a rule is edited: the rules are what they were.
    @Test func aRuleIsEditedOnWhenSomethingElseChanged() async throws {
        let kernel = SampleKernel()
        let store = KernelStore(connection: kernel)
        store.start()
        let rules = RulesModel(store: store)
        await rules.loadConfig()
        rules.beginEdit(1)
        var view = try #require(kernel.response(Methods.configGet.name, as: ConfigView.self))
        view.generation += 1
        kernel.respond(Methods.configGet.name, with: view)
        var preview = try #require(kernel.response(Methods.routePreview.name, as: RoutePreview.self))
        preview.baseGeneration = view.generation
        kernel.respond(Methods.routePreview.name, with: preview)
        rules.editing?.draft.outbound = "direct"
        try #require(await until(.seconds(5)) { rules.accepted || rules.previewError != nil })
        #expect(rules.accepted && !rules.stale && rules.previewError == nil)
    }
}
