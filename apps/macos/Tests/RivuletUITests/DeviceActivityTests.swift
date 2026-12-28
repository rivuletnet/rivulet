import Foundation
import RivuletControl
import Testing

@testable import RivuletKit
@testable import RivuletUI

@Suite struct DeviceActivityTests {
    let sample: ConclusionSample
    let mismatch = CaptureLook(SampleKernel.capture(
        desired: CaptureSettings(systemProxy: true), actual: CaptureActual(systemProxy: false, tun: false)))

    init() throws {
        sample = try ConclusionSample.load(folder: ConclusionSample.folder(root: ConclusionsFixtureTests.root))
    }

    @Test func mergesTheLiveListWithEvidenceAndKeepsSecondaryDestinations() throws {
        let held = SampleKernel.attention(now: Date())
        let activity = DeviceActivity(
            conclusions: sample.conclusions + sample.conclusions, current: sample.networkId, names: sample.networkNames,
            held: held, capture: mismatch)
        // Five cards, the stream's additional node and subscription, and no duplicate rule set or capture warning.
        #expect(activity.pending.count == 7)
        #expect(activity.pending.first?.attention.actions == [.open(.outbound("proxy"))])
        #expect(activity.pending.contains { $0.attention.text == "us-naive 连不上" })
        let tones = activity.notices.map(\.tone.rawValue)
        #expect(tones == tones.sorted())
        let rule = try #require(activity.pending.first { $0.id == "rule_set_empty:ads" })
        #expect(rule.conclusion?.evidence.count == 1)
        #expect(rule.attention.actions == [.open(.ruleSet("ads"))])
        #expect(rule.target == .open(.ruleSet("ads")))
        // The button changes the group; the text tells about the node.
        let node = try #require(activity.pending.first { $0.attention.text == "us-naive 连不上" })
        #expect(node.target == .open(.outbound("us-naive")))
        #expect(activity.pending.contains { $0.attention.actions == [.restoreCapture] })
        #expect(activity.pending.contains { $0.attention.actions == [.openSubscription("sub-a")] })
        #expect(activity.pending.contains { $0.attention.actions == [.login("ts")] && $0.target == .openEndpoint("ts") })
        #expect(activity.noted.contains { $0.target == .openSubscription("sub-b") })
        #expect(activity.noted.contains { $0.target == .open(.service("example.com")) })
        // What the kernel handled asks nothing of the reader.
        #expect(activity.notices.allSatisfy { $0.conclusion.map { $0.level > .handled } ?? true })
        #expect(!activity.noted.contains { $0.conclusion?.level == .recordOnly })
    }

    @Test func onlyActionableItemsLightTheBadge() {
        let managed = ManagedStatus(pending: ManagedPending(reason: "pending"), source: "https://example.com/profile")
        let activity = DeviceActivity(
            conclusions: sample.conclusions.filter { $0.level != .needsYou }, current: "different", managed: managed)
        #expect(activity.pending.isEmpty)
        #expect(!activity.noted.contains { $0.conclusion?.object.kind == .network })
        #expect(activity.noted.contains { $0.attention.text == "example.com 首次下载中" })
        let fallback = DeviceActivity(conclusions: [], current: nil, capture: mismatch)
        #expect(fallback.pending.map(\.attention.actions) == [[.restoreCapture]])
    }

    @Test func aPortalIsOneIssueWithBothOfTheKernelsButtons() {
        let login = "http://login.example.com/"
        let c = Conclusion(
            args: ["portal": login], buttons: [.login, .temporaryDirect], evidence: .init(count: 2, firstMs: 1, lastMs: 2),
            key: "captive_portal:network:wifi", kind: .captivePortal, level: .needsYou,
            object: .init(kind: .network, name: "wifi"), scope: .access, sinceMs: 1, text: "conclusion.captive_portal")
        let held = AttentionItem(
            payload: .captivePortal(.init(portal: login)), buttons: c.buttons, conclusionLevel: .needsYou,
            key: "captive_portal:direct", level: .connectivity, sinceMs: 1, text: c.text, updatedMs: 2)
        let activity = DeviceActivity(conclusions: [c], current: "wifi", held: [held])
        #expect(activity.pending.map(\.attention.actions) == [[.openPortal(login), .temporaryDirect]])
        #expect(DeviceActivity(conclusions: [c], current: "other").pending.isEmpty)
    }

    @Test func whatOnlyTellsWhyArrivesWithTheStream() {
        let slow = AttentionItem(
            payload: .localNetworkSlow(.init(medianMs: 161, network: "cell", referenceMedianMs: 75, stage: .connect)),
            conclusionLevel: .tellsWhy, key: "local_network_slow:cell", level: .diagnosis, sinceMs: 1, text: "conclusion.local_network_slow", updatedMs: 2)
        let activity = DeviceActivity(
            conclusions: sample.conclusions.filter { $0.level == .needsYou }, current: "cell", names: ["cell": "蜂窝"], held: [slow])
        #expect(activity.notices.map(\.tone).last == .watch)
        #expect(activity.notices.last?.attention.text == "蜂窝 变慢")
        #expect(Set(activity.pending.map(\.tone)) == [.problem, .action])
    }

    @Test func onlyNewsFloatsAndOnlyOnce() {
        func item(_ id: String, since: UInt64?, quiet: Bool = false) -> DeviceActivity.Item {
            .init(Attention(id: id, tone: .problem, text: id, actions: []), tone: .problem, since: since, quiet: quiet)
        }
        var arrivals = NoticeArrivals()
        // What held before the app opened, what came back within ten minutes, what only the app knows.
        let held = [item("old", since: 1_000), item("again", since: 99_000, quiet: true), item("capture", since: nil)]
        #expect(arrivals.take(held, now: 100_000, showing: true).isEmpty)
        #expect(arrivals.take(held + [item("new", since: 99_500)], now: 100_000, showing: true) == ["new"])
        #expect(arrivals.take([item("new", since: 99_500)], now: 100_100, showing: true).isEmpty)
        // The other report has it begin earlier; back again, it is still the same one.
        #expect(arrivals.take([item("new", since: 98_000)], now: 100_200, showing: true).isEmpty)
        #expect(arrivals.take([item("new", since: 99_500)], now: 100_300, showing: true).isEmpty)
        // It ended and began anew; the system told this one, the app was away.
        #expect(arrivals.take([item("new", since: 101_000)], now: 101_000, showing: false).isEmpty)
        #expect(arrivals.take([item("new", since: 101_000)], now: 101_500, showing: true).isEmpty)
    }

    @Test func historyKeepsRecoveriesAndHidesTheCurrentRows() {
        let activity = DeviceActivity(conclusions: sample.conclusions, current: sample.networkId)
        let rows = activity.recent(sample.timeline + sample.timeline, now: sample.nowMs, network: sample.networkId)
        #expect(rows.compactMap(\.endMs) == sample.ended.map(\.endedMs).sorted(by: >))
        #expect(rows.compactMap(\.entry.ended) == [.overturned, .recovered, .recovered])
        #expect(rows.allSatisfy { $0.tone == .quiet })
    }

    /// A temporary change is told once, by what it is for, and names what can be taken back.
    @Test func aTemporaryChangeIsToldOnce() {
        let added = Overlay(actor: "Rivulet.app", createdAtMs: 1000, expiresAtMs: 3_601_000, id: 7, note: "ycombinator.com 改走 直连", ops: .array([]))
        func entry(_ payload: Event.Payload) -> TimelineEntry { TimelineEntry(atMs: 1000, event: Event(payload: payload), level: .passing) }
        let rows = DeviceActivity(conclusions: [], current: nil).recent(
            [entry(.overlayAdded(added)), entry(.configApplied(ConfigChange(generation: 2, source: .overlayAdded))),
             entry(.configApplied(ConfigChange(generation: 1, source: .write)))], now: 2000, network: nil)
        #expect(rows.count == 2)
        #expect(rows.compactMap(\.overlay) == [7])
        #expect(rows.first { $0.overlay == 7 }?.text.hasPrefix("ycombinator.com 改走 直连，1 小时后换回") == true)
    }

    @Test func aSwitchIsToldOnce() {
        func entry(_ payload: Event.Payload) -> TimelineEntry { TimelineEntry(atMs: 1000, event: Event(payload: payload), level: .passing) }
        let rows = DeviceActivity(conclusions: [], current: nil).recent(
            [entry(.configApplied(ConfigChange(generation: 2, source: .profileSwitch))), entry(.profileChanged(ProfileName(name: "测试")))], now: 2000, network: nil)
        #expect(rows.map(\.text) == [TextTable.text(.event, "profile_changed", ["name": "测试"])])
    }

    @Test func appliedEventsUseTheVersionWordsOnlyWhenHistoryIdentifiesTheChange() {
        let activity = DeviceActivity(conclusions: [], current: nil)
        let rule = HistoryRule(count: 1, field: "domain", to: "proxy", values: ["dl.b.example"])
        let change = HistoryChange(change: .modified, count: 1, kind: .rule, names: [], rules: [rule])
        let first = HistoryEntry(appliedAtMs: 1, changes: HistoryWordsTests.changes(), generation: 5, source: .startup)
        var version = HistoryEntry(actor: "macOS App", appliedAtMs: 2, changes: HistoryWordsTests.changes([change], rules: true),
                                   generation: 8, source: .write)
        func row(_ number: UInt64, _ source: HistorySource, _ history: [HistoryEntry]) -> HomeLayers.Recent? {
            let event = Event(payload: .configApplied(ConfigChange(generation: number, source: source)))
            let entry = TimelineEntry(atMs: 2, event: event, level: .passing)
            return activity.recent([entry], now: 3, network: nil, history: history).first
        }
        let exact = row(8, .write, [first, version])
        #expect(exact?.text == "dl.b.example 改走 proxy")
        #expect(exact?.detail == "改了配置文件 · App")
        // The kernel may have folded a later unchanged generation into this one.
        #expect(row(6, .write, [first, version])?.text == exact?.text)
        #expect(row(6, .write, [version])?.text.hasPrefix("配置已应用") == true)
        #expect(row(9, .write, [first, version])?.text.hasPrefix("配置已应用") == true)
        #expect(row(6, .apply, [first, version])?.text.hasPrefix("配置已应用") == true)
        #expect(row(8, .write, [])?.text.hasPrefix("配置已应用") == true)
        version.source = .handBack
        #expect(row(6, .write, [first, version])?.text == ConfigText.version(version).title)
        for source in [HistorySource.device, .startup, .startupChanged] {
            version.source = source
            #expect(row(8, source, [first, version])?.text.hasPrefix("配置已应用") == true)
        }
        version.source = .write
        version.changes = HistoryWordsTests.changes()
        #expect(row(8, .write, [first, version])?.text.hasPrefix("配置已应用") == true)
    }

    @MainActor @Test func activityUsesFreshHistoryOffTheHomePageAndDiscardsLateReads() async {
        let connection = DelayedReply()
        let window = WindowModel(store: KernelStore(connection: connection))
        window.page = .settings
        await window.loadLastChange()
        #expect(window.activityHistory.last?.generation == 52)
        await connection.holdNext(Methods.configHistory.name)
        let delayed = Task { await window.configChanged() }
        await connection.waitForRead()
        var next = window.activityHistory
        next.append(HistoryEntry(appliedAtMs: 2, changes: HistoryWordsTests.changes(), generation: 53, source: .write))
        connection.kernel.respond(Methods.configHistory.name, with: next)
        await window.configChanged()
        #expect(window.lastChange?.generation == 53)
        window.disconnected()
        await connection.release()
        await delayed.value
        #expect(window.activityHistory.isEmpty)
    }

    @MainActor @Test func clockSelectsTheAppliedVersionAndLeavesTheRunningProfileAlone() async throws {
        let kernel = SampleKernel()
        kernel.showProfiles()
        let store = KernelStore(connection: kernel)
        store.start()
        try #require(await until { store.isRead })
        let window = WindowModel(store: store)
        window.attach()
        defer { window.detach() }
        func open(_ payload: Event.Payload) {
            window.openActivity(TimelineEntry(atMs: 1000, event: Event(payload: payload), level: .passing))
        }
        window.page = .rules
        open(.configApplied(ConfigChange(generation: 49, source: .write)))
        let config = try #require(window.config)
        try #require(await until { config.focusedHistory?.generation == 49 })
        #expect(config.historyRows.contains { $0.generation == 49 } && window.page == .config)
        let old = try #require(kernel.response(Methods.configHistory.name + "@测试", as: [HistoryEntry].self)?.last)
        kernel.respond(Methods.configHistory.name, with: [old])
        open(.configApplied(ConfigChange(generation: old.generation)))
        try #require(await until { config.viewing == "测试" && config.focusedHistory == old })
        #expect(config.currentProfile == "日常" && !kernel.calls.contains("profile.select"))
        open(.memoryReclaimed(MemoryReclaim(freedBytes: 100, source: .system)))
        #expect(window.page == .logs)
        open(.modeChanged(ModeChange(mode: "rule", previous: "direct")))
        #expect(window.page == .overview)
    }

    @Test func oldMemoryReclaimsStayInTheirNetworkAndHour() {
        let entry = TimelineEntry(atMs: 1_000, event: Event(payload: .memoryReclaimed(
            MemoryReclaim(freedBytes: 1_048_576, source: .system))), networkId: "home")
        let now = entry.atMs + 60_000
        let activity = DeviceActivity(conclusions: [], current: entry.networkId)
        var hidden = entry
        hidden.level = .recordOnly
        let rows = activity.recent([entry, entry, hidden], now: now, network: entry.networkId)
        #expect(rows.count == 1)
        #expect(rows.first?.tone == .quiet)
        #expect(rows.first?.text.contains("空闲缓冲") == true)
        #expect(activity.recent([entry], now: entry.atMs + 3_600_001, network: entry.networkId).isEmpty)
        #expect(activity.recent([entry], now: entry.atMs - 1, network: entry.networkId).isEmpty)
        #expect(activity.recent([entry], now: now, network: "different").isEmpty)
    }

    @MainActor @Test func otherPagesReadOnlyTheTwoReportsAndDiscardStaleAnswers() async {
        let connection = DelayedReply()
        let store = KernelStore(connection: connection)
        store.handle(.status(.open))
        await store.loadInfo()
        let window = WindowModel(store: store)
        await window.loadInsight()
        let before = connection.kernel.calls.count
        let live = await window.readActivity()
        #expect(live?.timeline == window.timeline)
        #expect(connection.kernel.calls.count == before)
        window.page = .settings
        #expect(window.liveActivity == nil)
        let extra = await window.readActivity()
        #expect(extra?.timeline == window.timeline)
        #expect(Set(connection.kernel.calls.dropFirst(before)) == [Methods.insightTimeline.name, Methods.conclusionsList.name])
        #expect(connection.kernel.sent.contains { $0.method == Methods.insightTimeline.name && $0.params.contains(SampleKernel.homeNetwork.id) })

        await connection.holdNext(Methods.insightTimeline.name)
        let delayed = Task { await window.readActivity() }
        await connection.waitForRead()
        let mobile = NetworkIdentity(id: "mobile", kind: .cellular, name: "Mobile")
        store.apply(Notice(payload: .networkChanged(NetworkChanged(change: .resumed, network: mobile)), generation: 52))
        await connection.release()
        #expect(await delayed.value == nil)
        #expect(window.homeInput().timeline.isEmpty)
    }

    @MainActor @Test func closingThePopoverDiscardsAReadInFlight() async {
        let connection = DelayedReply()
        let store = KernelStore(connection: connection)
        store.handle(.status(.open))
        await store.loadInfo()
        let window = WindowModel(store: store)
        window.page = .settings
        await connection.holdNext(Methods.conclusionsList.name)
        let pending = Task { await window.readActivity() }
        await connection.waitForRead()
        pending.cancel()
        await connection.release()
        #expect(await pending.value == nil)
        #expect(window.timeline.isEmpty && window.conclusions.isEmpty)
    }
}
