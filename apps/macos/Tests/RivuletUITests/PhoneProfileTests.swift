import Foundation
import RivuletControl
import RivuletViews
import Synchronization
import Testing

@testable import RivuletKit

/// Configurations on a phone: the same pages whether its kernel runs or not.
@MainActor @Suite struct PhoneProfileTests {
    /// A phone whose kernel does not run: what its files hold answers.
    func stopped(none: Bool = false) async -> (SampleKernel, KernelStore, LinkCalls) {
        let kernel = SampleKernel()
        kernel.showProfiles(none: none)
        let store = KernelStore(connection: kernel)
        let calls = LinkCalls(store: store, offline: kernel) { false }
        store.stopped = calls
        await store.loadStopped()
        return (kernel, store, calls)
    }

    @Test func theConfigurationsAreListedSwitchedAndDeletedWhileNoKernelRuns() async throws {
        let (_, store, calls) = await stopped()
        defer { _ = calls }
        let model = ConfigModel(store: store)
        await model.load()
        #expect(model.profiles.map(\.name) == ["日常", "机场A", "测试"] && model.currentProfile == "日常")
        var used = false
        model.switchProfile("测试") { used = true }
        #expect(model.switching == "测试" && model.currentProfile == "日常")
        try #require(await until { model.switching == nil && !model.busy })
        #expect(used && model.currentProfile == "测试" && model.actionError == nil)
        var renamed = false
        model.renameProfile("机场A", to: "机场B") { renamed = true }
        try #require(await until { renamed && !model.busy })
        #expect(model.profiles.map(\.name) == ["日常", "机场B", "测试"])
        model.deleteProfile("日常")
        try #require(await until { model.profiles.count == 2 })
    }

    /// Nothing runs then that would ask for it.
    @Test func anAddedSubscriptionIsAskedAtOnceWhileNoKernelRuns() async throws {
        let (kernel, store, calls) = await stopped()
        defer { _ = calls }
        var known = try #require(kernel.response(Methods.subscriptionList.name, as: [SubscriptionStatus].self)?.first { $0.type == .remote })
        var added = known
        known.checkedMs = 1_000
        (added.name, added.nodes, added.checkedMs) = ("新的", 0, nil)
        kernel.respond(Methods.subscriptionList.name, with: [known, added])
        await store.askAdded()
        #expect(kernel.calls.count { $0 == Methods.subscriptionUpdate.name } == 1)
    }

    /// What a notice opens may be the page last left for the list, which only the phone's tab knows.
    @Test func openingThePageThatIsTheWindowsAlreadyIsTold() async throws {
        let (_, store, calls) = await stopped()
        defer { _ = calls }
        let window = WindowModel(store: store)
        var opened: [Page] = []
        window.opened = { opened.append($0) }
        window.page = .config
        _ = window.perform(.openProvider)
        window.page = .connections
        #expect(opened == [.config, .config, .insight])
    }

    /// The page of the deleted one is still on show then, and asks for it once more.
    @Test func deletingTheOneOnShowLeavesTheOthersReadable() async throws {
        let (_, store, calls) = await stopped()
        defer { _ = calls }
        let model = ConfigModel(store: store)
        await model.load()
        model.view("测试")
        try #require(await until { model.viewing == "测试" })
        var deleted = false
        model.deleteProfile("测试") { deleted = true }
        try #require(await until { deleted })
        model.view("测试")
        try #require(await until { !model.busy })
        await model.load()
        #expect(await until(.seconds(2)) { model.requested == nil } && !model.failedRead && model.actionError == nil)
        #expect(model.viewing == nil && model.profiles.map(\.name) == ["日常", "机场A"])
    }

    @Test func aRefusedSwitchGoesBackAndSaysWhy() async throws {
        let (_, store, calls) = await stopped()
        defer { _ = calls }
        let model = ConfigModel(store: store)
        await model.load()
        var used = false
        model.switchProfile("没有的") { used = true }
        #expect(model.switching == "没有的")
        try #require(await until { model.switching == nil })
        #expect(await until { model.actionError?.hasPrefix("切换失败") == true })
        #expect(!used && model.currentProfile == "日常" && model.switched == nil)
    }

    /// However fast it is, it is seen to be under way, on the page it was asked for, then done
    /// for a moment.
    @Test func aSwitchIsSeenOnItsPageUntilItIsDone() async throws {
        let (_, store, calls) = await stopped()
        defer { _ = calls }
        let model = ConfigModel(store: store)
        await model.load()
        model.view("测试")
        try #require(await until { model.viewing == "测试" })
        let began = ContinuousClock.now
        model.switchProfile("测试")
        // What the kernel tells meanwhile does not put the list ahead of the button.
        await model.load()
        #expect(model.switching == "测试" && model.currentProfile == "日常" && model.viewing == "测试")
        try #require(await until { model.switching == nil })
        #expect(ContinuousClock.now - began >= .milliseconds(500))
        #expect(model.switched == "测试" && model.currentProfile == "测试")
        #expect(await until { model.switched == nil })
    }

    /// One not in use has versions of its own, and goes back to one of them while the other
    /// goes on as it is.
    @Test func oneNotInUseGoesBackToAVersionOfItsOwn() async throws {
        let (kernel, store, calls) = await stopped()
        defer { _ = calls }
        let model = ConfigModel(store: store)
        await model.load()
        let used = model.versions
        #expect(used.profile == "日常" && used.returns && used.entries == model.history && !used.entries.isEmpty)
        model.view("测试")
        // Until it is there the page still tells of the one before, not of both.
        #expect(model.versions == used)
        try #require(await until { model.viewing == "测试" })
        let own = model.versions
        #expect(own.profile == "测试" && own.returns && own.current == own.entries.first?.generation && own.entries.count > 1)
        #expect(own.entries.allSatisfy { $0.profile == "测试" })
        let past = try #require(own.entries.last?.generation)
        model.rollback(to: past)
        try #require(await until { model.versions.entries.first?.restored == past })
        let sent = try #require(kernel.sent.last { $0.method == Methods.configRollback.name }?.params)
        #expect(sent.contains(#""profile":"测试""#))
        #expect(model.versions.entries.count == own.entries.count + 1 && model.versions.current == own.current.map { $0 + 1 })
        #expect(model.currentProfile == "日常" && model.history == used.entries)
    }

    /// Put to use it is the same configuration with the same versions, and goes back to its own.
    @Test func theVersionsStayAsOneComesIntoUse() async throws {
        let (kernel, store, calls) = await stopped()
        defer { _ = calls }
        let model = ConfigModel(store: store)
        await model.load()
        model.view("测试")
        try #require(await until { model.viewing == "测试" })
        let own = model.versions
        model.switchProfile("测试")
        while model.switched == nil {
            #expect(model.versions == own && (model.currentProfile == "测试") == (model.switched != nil))
            try await Task.sleep(for: .milliseconds(2))
        }
        #expect(model.viewing == nil && model.currentProfile == "测试" && model.versions == own)
        try #require(await until { !model.busy })
        let past = try #require(own.entries.last?.generation)
        model.rollback(to: past)
        try #require(await until { model.versions.entries.first?.restored == past })
        #expect(kernel.sent.last { $0.method == Methods.configRollback.name }?.params.contains(#""profile":"测试""#) == true)
        #expect(kernel.sent.filter { $0.method == Methods.configHistory.name }.allSatisfy { $0.params.contains(#""profile":"#) })
        model.view("日常")
        try #require(await until { model.viewing == "日常" })
        #expect(model.versions.entries.allSatisfy { $0.profile == "日常" } && !model.versions.entries.isEmpty)
    }

    /// Another device's is changed there, in use here or not.
    @Test func oneThatFollowsADeviceDoesNotGoBack() async throws {
        let (kernel, store, calls) = await stopped()
        defer { _ = calls }
        let list = try #require(kernel.response(Methods.profileList.name, as: [ProfileInfo].self))
        kernel.respond(Methods.profileList.name, with: list.map { info in
            var info = info
            if info.name == "测试" { info.follows = FollowSource(device: "mac", profile: "日常") }
            return info
        })
        let model = ConfigModel(store: store)
        await model.load()
        model.view("测试")
        try #require(await until { model.viewing == "测试" })
        #expect(!model.versions.returns && !model.versions.entries.isEmpty)
    }

    /// A kernel from before each had its own answers with those of the one in use.
    @Test func versionsOfAnotherAreNotShownAsItsOwn() async throws {
        let (kernel, store, calls) = await stopped()
        defer { _ = calls }
        let model = ConfigModel(store: store)
        await model.load()
        kernel.respond(Methods.configHistory.name, for: "测试", with: model.history)
        model.view("测试")
        try #require(await until { model.viewing == "测试" })
        #expect(!model.history.isEmpty && model.versions.entries.isEmpty)
    }

    @Test func anotherConfigurationIsReadWhileNoKernelRuns() async throws {
        let (kernel, store, calls) = await stopped()
        let window = WindowModel(store: store)
        window.stacked = true
        window.attach()
        window.page = .config
        defer { window.detach(); _ = calls }
        let model = try #require(window.config)
        try #require(await until { model.profiles.count == 3 })
        model.view("机场A")
        try #require(await until { model.viewing == "机场A" })
        #expect(model.other?.managed?.source == "https://sub.example.com/clash")
        #expect(model.draft.contains("https://sub.example.com/clash"))
        #expect(!kernel.calls.contains(Methods.profileRead.name), "a file is not read by name then")
        // Its own from the first change on, still where it is.
        model.other?.requestTakeover()
        try #require(await until { model.other?.takeoverRequest != nil })
        model.other?.confirmTakeover()
        try #require(await until { model.profiles.first { $0.name == "机场A" }?.source == nil })
        #expect(model.currentProfile == "日常")
    }

    /// The kernel in the app while `refused` is not to be had from it.
    private final class Refusing: OfflineLinks, @unchecked Sendable {
        let kernel: SampleKernel
        let refused: Mutex<String?>

        init(_ kernel: SampleKernel, _ method: String?) {
            self.kernel = kernel
            refused = Mutex(method)
        }

        func answer(_ method: String, _ params: String) throws -> String {
            if refused.withLock({ $0 }) == method { return #"{"error":{"code":-32603,"message":"no such file"}}"# }
            return try kernel.answer(method, params)
        }

        func profileNames() throws -> [String] { try kernel.profileNames() }
    }

    /// About one without a provider the kernel answers null, which is no failure: its page
    /// stayed empty.
    @Test func oneOfOnesOwnIsReadWhileNoKernelRuns() async throws {
        let (kernel, store, calls) = await stopped()
        defer { _ = calls }
        #expect(try kernel.answer(Methods.managedStatus.name, #"{"profile":"测试"}"#) == #"{"result":null}"#)
        let model = ConfigModel(store: store)
        await model.load()
        model.view("测试")
        try #require(await until { model.viewing == "测试" })
        let other = try #require(model.other)
        #expect(other.configuration?["rules"] != nil && other.managed == nil && other.unread == nil)
        #expect(model.given?.name == "测试" && model.viewedSource?.isEmpty == false)
    }

    /// What it holds is not to be had: the page says why, and reads it again when asked to.
    @Test func oneThatCannotBeReadSaysWhyAndIsReadAgain() async throws {
        let kernel = SampleKernel()
        kernel.showProfiles()
        let embedded = Refusing(kernel, Methods.managedStatus.name)
        let store = KernelStore(connection: kernel)
        let calls = LinkCalls(store: store, offline: embedded) { false }
        store.stopped = calls
        defer { _ = calls }
        await store.loadStopped()
        let model = ConfigModel(store: store)
        await model.load()
        model.view("测试")
        try #require(await until { model.viewing == "测试" })
        let other = try #require(model.other)
        #expect(other.configuration == nil && other.unread?.isEmpty == false && model.viewedSource?.isEmpty == false)
        embedded.refused.withLock { $0 = nil }
        model.readAgain()
        #expect(await until { other.configuration != nil } && other.unread == nil)

        // Not even its text.
        embedded.refused.withLock { $0 = Methods.configGet.name }
        model.view("机场A")
        try #require(await until { model.failedRead })
        #expect(model.requested == "机场A" && model.viewing == "测试" && model.actionError?.isEmpty == false)
        embedded.refused.withLock { $0 = nil }
        model.view("机场A")
        #expect(await until { model.viewing == "机场A" } && !model.failedRead && model.actionError == nil)
    }

    @Test func aFirstConfigurationNeedsNoKernel() async throws {
        let (kernel, store, calls) = await stopped(none: true)
        defer { _ = calls }
        let model = ImportModel(store: store, reader: { _, _ in SampleKernel.firstProfile }, fresh: true)
        model.input = "https://example.com/profile"
        #expect(model.canPreview)
        model.previewInput()
        try #require(await until { model.preview != nil && !model.busy })
        #expect(model.profile?.name == "示例机场")
        #expect(await model.applied())
        #expect(model.done && model.created == "示例机场")
        // The kernel puts it in the place of one made so before.
        #expect(kernel.sent.last { $0.method == Methods.profileCreate.name }?.params.contains(#""first_use":true"#) == true)
        let list = try #require(kernel.response(Methods.profileList.name, as: [ProfileInfo].self))
        #expect(list.map(\.name) == ["示例机场"] && list[0].current && list[0].source == "https://example.com/profile")
    }

    /// The nodes and rules of the configuration it starts on are read and changed all the same.
    @Test func whatItStartsOnIsReadAndChangedWhileNoKernelRuns() async throws {
        let (kernel, store, calls) = await stopped()
        defer { _ = calls }
        #expect(!store.runs && store.profile == nil)
        let window = WindowModel(store: store)
        window.stacked = true
        window.attach()
        defer { window.detach() }
        window.page = .nodes
        let nodes = try #require(window.nodes)
        try #require(await until { !nodes.groupTags.isEmpty })
        #expect(!store.nodes.isEmpty && store.measured("tokyo-naive") == nil)
        window.page = .rules
        let rules = try #require(window.rules)
        try #require(await until { !rules.list.isEmpty })
        // For a while means nothing where nothing runs: the change goes into the file.
        let at = try #require(rules.list.first { rules.removable($0) })
        rules.beginEdit(at.index)
        let edit = try #require(rules.editing)
        #expect(edit.mode == .write)
        rules.setEnabled(at, false)
        #expect(await until { kernel.sent.contains { $0.method == Methods.configWrite.name } })
        #expect(!kernel.sent.contains { $0.method == Methods.overlayAdd.name })
    }

    /// A node is chosen before the VPN is on, too: the next start goes by it.
    @Test func aNodeIsChosenWhileNoKernelRuns() async throws {
        let (kernel, store, calls) = await stopped()
        defer { _ = calls }
        await store.loadStopped()
        #expect(!store.runs && store.selected("proxy") == "tokyo-naive")
        store.select("proxy", "hk-naive")
        #expect(store.selected("proxy") == "hk-naive")
        try #require(await until { kernel.sent.contains { $0.method == Methods.selectorSelect.name } })
        await store.loadStopped()
        #expect(store.selected("proxy") == "hk-naive")
        #expect(kernel.response(Methods.stateGet.name, as: RuntimeState.self)?.selectors["proxy"] == "hk-naive")
        #expect(store.actionError == nil)
    }

    @Test func whatCannotBeReadStaysToBePutRight() async throws {
        let (_, store, calls) = await stopped(none: true)
        defer { _ = calls }
        let model = ImportModel(store: store, reader: { _, _ in throw ImportModel.Failure("下载不到这份订阅", detail: "timed out") }, fresh: true)
        model.input = "https://example.com/profile"
        model.previewInput()
        try #require(await until { model.error != nil })
        #expect(model.input == "https://example.com/profile" && model.detail == "timed out" && model.preview == nil && !model.busy)
        #expect(!(await model.applied()))
    }

    @Test func readingCanBeGivenUp() async throws {
        let (_, store, calls) = await stopped(none: true)
        defer { _ = calls }
        let gate = Mutex(false)
        let model = ImportModel(store: store, reader: { _, _ in
            while !gate.withLock({ $0 }) { try? await Task.sleep(for: .milliseconds(5)) }
            return SampleKernel.firstProfile
        }, fresh: true)
        model.input = "https://example.com/profile"
        model.previewInput()
        #expect(model.busy)
        model.cancel()
        #expect(!model.busy && model.input == "https://example.com/profile")
        gate.withLock { $0 = true }
        try await Task.sleep(for: .milliseconds(80))
        #expect(model.preview == nil && model.error == nil)
    }

    /// With configurations there already nodes alone go into the one in use.
    @Test func nodesAloneGoIntoTheConfigurationInUse() async throws {
        let (kernel, store, calls) = await stopped()
        defer { _ = calls }
        var read = SampleKernel.importPreview
        read.fragment.rules = []
        read.fragment.groups = []
        #expect(ProfileWords.contents(FirstProfile(configText: "{}", preview: read, nodesOnly: true)) == "7 个节点")
        read.userinfo = UserInfo(expire: 1_700_000_000)
        let first = FirstProfile(configText: "{}", preview: read, nodesOnly: true)
        #expect(ProfileWords.contents(first) == "7 个节点 · 订阅已到期")
        let model = ImportModel(store: store, reader: { _, _ in first })
        model.input = "https://nodes.example.com/list"
        model.previewInput()
        try #require(await until { model.preview != nil && !model.busy })
        guard case .nodes(.source(_, let url), let count, _)? = model.preview else { Issue.record("no nodes"); return }
        #expect(Cleaning.expired(model.userinfo) != nil && Cleaning.expired(model.userinfo, now: Date(timeIntervalSince1970: 1_600_000_000)) == nil)
        #expect(url == "https://nodes.example.com/list" && count == 7 && !model.group.isEmpty)
        #expect(await model.applied())
        #expect(kernel.sent.contains { $0.method == Methods.configWrite.name } && !kernel.sent.contains { $0.method == Methods.profileCreate.name })
    }

    // MARK: What stays open

    func phone() async throws -> (SampleKernel, WindowModel) {
        let kernel = SampleKernel()
        kernel.showProfiles()
        let store = KernelStore(connection: kernel)
        store.start()
        try #require(await until { store.runtime != nil && !store.catalog.isEmpty && !store.summary.components.isEmpty })
        let model = WindowModel(store: store)
        model.stacked = true
        model.attach()
        model.page = .config
        try #require(await until { model.config?.generation != nil })
        return (kernel, model)
    }

    /// The page an editor was opened from stays under it, and so does what was typed while
    /// the app is not in front.
    @Test func anEditOfAnotherConfigurationOutlivesTheBackground() async throws {
        let (_, model) = try await phone()
        defer { model.detach() }
        let config = try #require(model.config)
        config.view("测试")
        try #require(await until { config.viewing == "测试" })
        model.openConfigTarget(.rules(.rules), of: "测试")
        #expect(model.config === config && model.other?.profile == "测试")
        let rules = try #require(model.rules)
        try #require(await until { !rules.list.isEmpty })
        rules.beginEdit(0)
        rules.editing?.draft.outbound = "direct"
        #expect(rules.dirty)
        model.detach()
        #expect(model.rules == nil)
        model.attach()
        #expect(model.rules === rules && model.rules?.dirty == true && model.other?.profile == "测试" && model.config === config)
        // Left for good only when asked.
        model.finishOther()
        #expect(model.confirmLeaving && model.other != nil)
        model.discardAndLeave()
        #expect(model.other == nil && model.page == .config && model.config === config && config.viewing == "测试")
    }

    @Test func theFailuresOfSubscriptionsAreReadForTheList() async throws {
        let (kernel, model) = try await phone()
        defer { model.detach() }
        let config = try #require(model.config)
        await config.loadFailures()
        #expect(config.failures.isEmpty)
        kernel.respond(Methods.managedStatus.name, for: "机场A", with: SampleKernel.managed(now: Date()))
        await config.loadFailures()
        #expect(config.failures.keys.sorted() == ["机场A"] && config.failures["机场A"]?.category == .timeout)
    }
}
