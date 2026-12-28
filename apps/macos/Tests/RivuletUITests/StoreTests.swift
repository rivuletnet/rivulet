import Foundation
import RivuletControl
import Testing

@testable import RivuletKit
@testable import RivuletUI

@MainActor
func until(_ timeout: Duration = .seconds(30), _ condition: () -> Bool) async -> Bool {
    // By its turns and not by the clock: the tests share the main actor, and one that waits
    // for it as long as `timeout` has not seen what it waits for fail to come.
    for _ in 0..<Int(timeout / .milliseconds(10)) {
        if condition() { return true }
        try? await Task.sleep(for: .milliseconds(10))
    }
    return condition()
}

@MainActor @Suite struct StoreTests {
    @Test func loadsWhatTheMenuBarShows() async {
        let kernel = SampleKernel()
        let store = KernelStore(connection: kernel)
        store.start()
        #expect(await until { store.runtime != nil && !store.summary.groups.isEmpty && !store.tailscale.isEmpty })
        #expect(store.status == .open)
        #expect(store.groups == ["proxy", "udp", "airport"])
        #expect(store.selected("proxy") == "tokyo-naive")
        #expect(store.latency("proxy")?.unifiedMs == 86)
        #expect(store.modes == ["rule", "global", "direct"])
        #expect(store.overlayCount == 1)
        // Nothing on screen shows traffic: none is subscribed or loaded.
        #expect(store.seconds.isEmpty)
        #expect(!kernel.calls.contains("traffic.history"))
        #expect(kernel.subscriptions.last?.contains(.trafficTotal) == false)
    }

    @Test func subscribesToTrafficOnlyWhileShown() async {
        let kernel = SampleKernel()
        let store = KernelStore(connection: kernel)
        store.start()
        #expect(await until { store.status.isOpen && store.runtime != nil })
        store.setDemand("popover", true)
        #expect(await until { kernel.subscriptions.last?.contains(.trafficTotal) == true && store.seconds.count == 60 })
        store.setDemand("menubar", true)
        store.setDemand("popover", false)
        #expect(kernel.subscriptions.last?.contains(.trafficTotal) == true)
        store.setDemand("menubar", false)
        #expect(await until { kernel.subscriptions.last?.contains(.trafficTotal) == false })
        #expect(store.seconds.isEmpty)
    }

    @Test func dropsHistoryThatArrivesAfterTrafficIsHidden() async {
        let kernel = SampleKernel()
        let store = KernelStore(connection: kernel)
        store.start()
        #expect(await until { store.status.isOpen && store.runtime != nil })
        // The answer to a load started while the popover was open comes back after it closed.
        await store.loadSeconds()
        #expect(store.seconds.isEmpty)
        store.setDemand("popover", true)
        #expect(await until { store.seconds.count == 60 })
    }

    @Test func appliesEvents() async {
        let kernel = SampleKernel()
        let store = KernelStore(connection: kernel)
        store.start()
        #expect(await until { store.runtime != nil })
        kernel.push(.selectorChanged(Selection(group: "proxy", member: "hk-naive")))
        kernel.push(.latencyTested(LatencyResult(coldMs: 9, outbound: "hk-naive", testedAtMs: 1, url: "u")))
        kernel.push(.trafficTotal(TrafficPoint(downloadedBytes: 2000, intervalMs: 1000, timeMs: 5000, uploadedBytes: 10)))
        kernel.push(.modeChanged(ModeChange(mode: "global", previous: "rule")))

        #expect(await until { store.selected("proxy") == "hk-naive" && store.measured("hk-naive")?.coldMs == 9 })
        #expect(await until { store.runtime?.mode == "global" })
        #expect(store.recent.contains { $0.text.contains("hk-naive") })
    }

    @Test func recordsWhoAppliedConfigurations() async {
        let kernel = SampleKernel()
        let store = KernelStore(connection: kernel)
        store.start()
        #expect(await until { store.runtime != nil })
        kernel.push(.configApplied(ConfigChange(actor: KernelStore.actor, generation: 53, source: .write)))
        kernel.push(.configApplied(ConfigChange(generation: 54, source: .overlayAdded)))
        // Temporary changes have their own lines.
        #expect(await until { store.recent.first?.text == "配置已应用（修改并写入配置文件）" })
        #expect(store.recent.first?.actor == "App")
        try? await Task.sleep(for: .milliseconds(50))
        #expect(store.recent.filter { $0.text.hasPrefix("配置已应用") }.count == 1)
        // Traffic is kept only while shown.
        #expect(store.seconds.isEmpty)
    }

    @Test func delayedHistoryCannotMoveTheLiveChartBackOneSecond() async throws {
        let connection = DelayedReply()
        let store = KernelStore(connection: connection)
        store.setDemand("menubar", true)
        store.start()
        try #require(await until { store.seconds.count == 60 })
        let next = try #require(store.seconds.last?.timeMs) + 1000
        await connection.holdNext(Methods.trafficHistory.name)
        let read = Task { await store.loadSeconds() }
        await connection.waitForRead()
        connection.kernel.push(.trafficTotal(point(next, down: 123)))
        #expect(await until { store.seconds.last?.timeMs == next })
        await connection.release()
        await read.value
        #expect(store.seconds.last?.timeMs == next && store.seconds.count == 60)
    }

    @Test func openingDuringRefreshKeepsTheFirstLiveSample() async throws {
        let connection = DelayedReply()
        let store = KernelStore(connection: connection)
        await connection.holdNext(Methods.daemonInfo.name)
        let pending = Task { await store.refreshAll() }
        await connection.waitForRead()
        let window = WindowModel(store: store)
        window.attach()
        defer { window.detach() }
        #expect(await until { !window.minutes.isEmpty })
        let last = try #require(window.minutes.last)
        window.ingest(TrafficPoint(downloadedBytes: 7, intervalMs: 1000,
                                   timeMs: last.timeMs + 1000, uploadedBytes: 0))
        await connection.release()
        await pending.value
        #expect(window.minutes.last?.downloadedBytes == last.downloadedBytes + 7)
    }

    /// Out of sight nothing is drawn or read; the traffic of that time is there when it is seen again.
    @Test func aWindowOutOfSightCatchesUp() async throws {
        let kernel = SampleKernel()
        let store = KernelStore(connection: kernel)
        store.start()
        #expect(await until { store.isRead })
        let window = WindowModel(store: store)
        window.attach()
        defer { window.detach() }
        #expect(await until { window.homeParts == .all && window.minutes.count == 60 })
        func polls() -> Int { kernel.calls.count { $0 == Methods.statsGet.name } }
        let (last, tick) = (try #require(window.minutes.last), window.tick)
        window.seen = false
        let before = polls()
        for i in 1...10 {
            window.ingest(TrafficPoint(downloadedBytes: 7, intervalMs: 1000, timeMs: last.timeMs + UInt64(i), uploadedBytes: 0))
        }
        try await Task.sleep(for: .milliseconds(50))
        #expect(window.minutes.last?.downloadedBytes == last.downloadedBytes && window.tick == tick)
        #expect(polls() == before)
        window.seen = true
        #expect(window.minutes.last?.downloadedBytes == last.downloadedBytes + 70 && window.tick > tick)
        #expect(await until { polls() > before })
    }

    @Test func feedsTheOpenWindow() async {
        let kernel = SampleKernel()
        let store = KernelStore(connection: kernel)
        store.start()
        #expect(await until { store.runtime != nil })
        var model: WindowModel? = WindowModel(store: store)
        model?.attach()
        #expect(await until { model?.minutes.count == 60 && model?.stats != nil })
        #expect(kernel.subscriptions.last?.contains(.trafficTotal) == true)
        let last = model!.minutes.last!
        let t = last.timeMs + 1000
        kernel.push(.trafficTotal(TrafficPoint(downloadedBytes: 7, intervalMs: 1000, timeMs: t, uploadedBytes: 0)))
        #expect(await until { model?.minutes.last?.downloadedBytes == last.downloadedBytes + 7 })
        // Closing the window releases its model and drops the traffic subscription.
        model?.detach()
        weak let released = model
        model = nil
        #expect(store.window == nil)
        // An in-flight RPC may still own its receiver until the cancelled read resumes.
        #expect(await until { released == nil })
        #expect(await until { kernel.subscriptions.last?.contains(.trafficTotal) == false })
    }

    @Test func actionsCallTheKernel() async {
        let kernel = SampleKernel()
        let store = KernelStore(connection: kernel)
        store.start()
        #expect(await until { store.runtime != nil })
        store.select("proxy", "sg-naive")
        store.setMode("global")
        store.test(["proxy"])
        #expect(store.isTesting("tokyo-naive"))
        #expect(await until { !store.isTesting("tokyo-naive") && store.runtime?.mode == "global" })
        // It shows at once, before the call is out.
        #expect(await until { kernel.calls.contains("selector.select") })
        #expect(kernel.calls.contains("mode.set"))
        #expect(kernel.calls.contains("outbounds.test"))
        // A state read before the choice can come after it; the kernel's event has the last word.
        kernel.push(.selectorChanged(Selection(group: "proxy", member: "sg-naive")))
        #expect(await until { store.selected("proxy") == "sg-naive" })
        #expect(await until { store.modes == ["rule", "global", "direct"] })
    }

    /// The attention list comes from `attention.list` on connecting, then follows the
    /// events: raised and updated in place, resolved out, in the kernel's order.
    @Test func followsTheAttentionList() async throws {
        let kernel = SampleKernel()
        let held = SampleKernel.attention(now: Date())
        kernel.respond(Methods.attentionList.name, with: held)
        let store = KernelStore(connection: kernel)
        var alerts: [Alert] = []
        store.onAlert = { alerts.append($0) }
        store.start()
        #expect(await until { store.attention.count == held.count })
        #expect(alerts.contains(.attentionListed(held)))
        #expect(store.attention.map(\.key) == held.map(\.key))
        // A new item of a higher level comes first; an update replaces it where it is.
        let ts = AttentionItem(
            payload: .tailscaleNeedsLogin(AttentionTailscale(endpoint: "ts")), conclusionLevel: .needsYou, key: "tailscale_needs_login:ts",
            level: .needsAction,
            sinceMs: held[0].sinceMs + 60_000, text: "conclusion.tailscale_needs_login", updatedMs: held[0].sinceMs + 60_000)
        kernel.push(.attentionRaised(ts))
        #expect(await until { store.attention.count == held.count + 1 })
        #expect(store.attention.map(\.key) == [held[0].key, ts.key] + held.dropFirst().map(\.key))
        var newer = held[0]
        newer.payload = .nodeDown(AttentionNodeDown(failures: 6, group: "proxy", outbound: "us-naive", stage: .tls, windowMs: 30_000))
        kernel.push(.attentionUpdated(newer))
        #expect(await until { store.attention.first == newer })
        kernel.push(.attentionResolved(AttentionResolution(payload: .unknown(kind: "x", data: .null), ended: .recovered, endedMs: ts.sinceMs + 1, key: ts.key, sinceMs: ts.sinceMs, text: ts.text)))
        #expect(await until { !store.attention.contains { $0.key == ts.key } })
        #expect(alerts.contains(.attentionRaised(ts)) && alerts.contains(.attentionUpdated(newer)))
    }

    @Test func reportsAnOutageButNotABlip() async {
        let kernel = SampleKernel()
        let store = KernelStore(connection: kernel)
        store.disconnectGrace = .milliseconds(500)
        var alerts: [Alert] = []
        store.onAlert = { if case .disconnected = $0 { alerts.append($0) } }
        store.start()
        #expect(await until { store.status.isOpen })
        kernel.send(.status(.retrying(reason: "gone")))
        try? await Task.sleep(for: .milliseconds(200))
        kernel.send(.status(.open))
        try? await Task.sleep(for: .milliseconds(500))
        #expect(alerts.isEmpty)
        kernel.send(.status(.retrying(reason: "gone")))
        #expect(await until(.seconds(3)) { alerts == [.disconnected(reason: "gone")] })
    }

    /// Losing the kernel while it hands over to a new one, or around sleep, is no outage;
    /// coming back says so.
    @Test func anUpgradeOrSleepIsNoOutage() async {
        let kernel = SampleKernel()
        let store = KernelStore(connection: kernel)
        store.disconnectGrace = .milliseconds(300)
        var alerts: [Alert] = []
        store.onAlert = { a in
            switch a {
            case .disconnected, .reconnected: alerts.append(a)
            default: break
            }
        }
        store.start()
        #expect(await until { store.status.isOpen })
        alerts = []
        store.expectReconnect()
        kernel.send(.status(.retrying(reason: "gone")))
        try? await Task.sleep(for: .milliseconds(600))
        kernel.send(.status(.open))
        #expect(await until { alerts == [.reconnected] })
        store.systemSleeping(true)
        kernel.send(.status(.retrying(reason: "gone")))
        try? await Task.sleep(for: .milliseconds(600))
        #expect(alerts == [.reconnected])
    }
}

@MainActor @Suite struct AutoGroupTests {
    /// An automatic group comes from `state.get` `groups`: listed with its members and
    /// choice, not selectable, and its switches update it.
    @Test func automaticGroupsShowFromTheRuntime() async {
        let kernel = SampleKernel()
        kernel.showHome(.rule)
        let store = KernelStore(connection: kernel)
        store.start()
        #expect(await until { store.runtime?.groups["auto"] != nil })
        #expect(store.allGroups.contains("auto"))
        #expect(!store.groups.contains("auto"))
        #expect(!store.isManual("auto"))
        #expect(store.members("auto") == ["hk-naive", "sg-naive"])
        #expect(store.selected("auto") == "hk-naive")
        kernel.push(.groupSwitched(GroupSwitch(group: "auto", member: "sg-naive", network: .tcp, previous: "hk-naive", reason: .probe)))
        #expect(await until { store.selected("auto") == "sg-naive" })
        #expect(store.runtime?.groups["auto"]?.udp == "hk-naive")
    }
}
