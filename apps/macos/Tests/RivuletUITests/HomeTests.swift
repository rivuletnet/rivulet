import Foundation
import RivuletControl
import Testing

@testable import RivuletKit
@testable import RivuletUI

@Suite struct HomeDataTests {
    @Test func proxiedAndDirectBytes() {
        let outbounds = [
            OutboundStats(activeFlows: 0, downloadedBytes: 70, name: "tokyo", uploadedBytes: 10),
            OutboundStats(activeFlows: 0, downloadedBytes: 15, name: "direct", uploadedBytes: 5),
            OutboundStats(activeFlows: 0, downloadedBytes: 0, name: "idle", uploadedBytes: 0),
        ]
        let types: [String: Catalog.Role] = ["tokyo": .node, "direct": .direct, "idle": .node]
        let share = HomeData.share(outbounds, roles: types)
        #expect(share.proxied == 80 && share.direct == 20 && share.proxiedFraction == 0.8)
        #expect(HomeData.share([], roles: types).proxiedFraction == nil)
        let per = HomeData.perOutbound(outbounds, roles: types)
        #expect(per.map(\.name) == ["tokyo", "direct"])
        #expect(per[1].direct)
    }

    @Test func destinationsByRole() {
        let outbounds = [
            OutboundStats(activeFlows: 0, downloadedBytes: 400, name: "direct", uploadedBytes: 6),
            OutboundStats(activeFlows: 0, downloadedBytes: 370, name: "a", uploadedBytes: 6),
            OutboundStats(activeFlows: 0, downloadedBytes: 7, name: "ts", uploadedBytes: 0),
            OutboundStats(activeFlows: 0, downloadedBytes: 3, name: "b", uploadedBytes: 0),
            OutboundStats(activeFlows: 0, downloadedBytes: 2, name: "c", uploadedBytes: 0),
            OutboundStats(activeFlows: 0, downloadedBytes: 0, name: "idle", uploadedBytes: 0),
        ]
        let roles: [String: Catalog.Role] = ["direct": .direct, "a": .node, "ts": .endpoint, "b": .node, "c": .node, "idle": .node]
        let d = HomeData.destinations(outbounds, roles: roles, nodes: 2)
        #expect(d.direct == 406 && d.proxy == 381 && d.mesh == 7 && d.total == 794)
        #expect(d.nodes.map(\.name) == ["a", "b"] && d.otherNodes == 1 && d.otherBytes == 2)
        #expect(HomeData.percent(2, of: 794) == "<1%" && HomeData.percent(0, of: 794) == "0%")
        #expect(HomeData.percent(406, of: 794) == "51%" && HomeData.percent(1, of: 0) == "—")
    }

    @Test func attentionOnlyWhenSomethingIsWrong() {
        #expect(Attention.items([], capture: nil, managed: nil).isEmpty)
        let items = Attention.items(SampleKernel.attention(now: Date()), capture: nil, managed: nil)
        // Only what the kernel says needs the user, with the kernel's buttons.
        #expect(items.map(\.text) == ["us-naive 连不上", "规则集 ads 为空", "订阅 airport 快到期"])
        #expect(items.prefix(2).map(\.detail) == ["12 秒内 4 次握手失败", "下载超时"])
        #expect(items.map(\.action) == [.open(.outbound("proxy")), .open(.ruleSet("ads")), .openSubscription("airport")])
    }

    @Test func tileCaptions() {
        let outbounds = [
            OutboundStats(activeFlows: 22, downloadedBytes: 0, name: "tokyo", uploadedBytes: 0),
            OutboundStats(activeFlows: 9, downloadedBytes: 0, name: "direct", uploadedBytes: 0),
        ]
        let types: [String: Catalog.Role] = ["tokyo": .node, "direct": .direct]
        #expect(HomeData.activeCaption(outbounds, roles: types) == "按出口 代理 22 · 直连 9")
        #expect(HomeData.activeCaption(outbounds, roles: types, named: false) == "代理 22 · 直连 9")
        #expect(HomeData.activeCaption([], roles: types) == "暂无出口计数")
        let ts = OutboundStats(activeFlows: 2, downloadedBytes: 0, name: "ts", uploadedBytes: 0)
        #expect(HomeData.activeCaption(outbounds + [ts], roles: types.merging(["ts": .endpoint]) { a, _ in a }) == "按出口 代理 22 · 直连 9 · 组网 2")
        // A subscription's node is not in the configuration.
        #expect(HomeData.activeCaption(outbounds, roles: ["direct": .block]) == "按出口 代理 22 · 阻断 9")
        let now = Date(timeIntervalSince1970: 1_000)
        let tested = LatencyResult(coldMs: 86, outbound: "tokyo-naive", testedAtMs: 880_000, url: "u")
        let udp = LatencyResult(coldMs: 71, outbound: "tokyo-snell6", testedAtMs: 880_000, url: "u")
        #expect(
            HomeData.latencyCaption(node: "tokyo-naive", result: tested, others: [("udp", udp)], now: now)
                == "tokyo-naive · 2 分钟前 · udp 71 ms")
        #expect(HomeData.latencyCaption(node: "tokyo-naive", result: nil, others: [], now: now) == "tokyo-naive · 还没有测过")
    }

    @Test func subtitles() {
        #expect(RunState.running.subtitle() == "")
        #expect(RunState.stopped(nil).subtitle() == "")
        #expect(RunState.failed("x").subtitle(note: "外部") == "外部")
    }

    @Test func uptimeWords() {
        let now = Date(timeIntervalSince1970: 100_000)
        #expect(HomeData.uptime(since: 100_000_000 - 30_000, now: now) == "不到 1 分钟")
        #expect(HomeData.uptime(since: 100_000_000 - 300_000, now: now) == "5 分钟")
        #expect(HomeData.uptime(since: 100_000_000 - 11_520_000, now: now) == "3 小时 12 分")
        #expect(HomeData.uptime(since: 100_000_000 - 97_200_000, now: now) == "1 天 3 小时")
    }

    @Test func aGroupGoesByItsOwnName() {
        #expect(["proxy", "UDP", "节点选择", "媒体组"].map(Labels.outbound) == ["proxy", "UDP", "节点选择", "媒体组"])
        #expect(["proxy", "媒体组", "my-group"].map(Labels.asGroup) == ["proxy 组", "媒体组", "my-group 组"])
    }

    /// Where connections go reads the same on every page: the group's name and 直连, not the tags.
    @MainActor @Test func outboundsReadByTheirNames() async throws {
        let store = KernelStore(connection: SampleKernel())
        store.start()
        #expect(await until { store.status.isOpen && store.role("proxy") == .group })
        #expect(store.outboundName("direct") == "直连" && store.outboundName("block") == "拦截")
        #expect(store.outboundName("proxy") == "proxy")
        #expect(store.outboundName("tokyo-naive") == "tokyo-naive")
        #expect(RouteOutcomeText.text(.init(outbound: "direct"), store) == "直连")
    }
}

@MainActor @Suite struct RunStateTests {
    @Test func loginWaitEndsWithoutAnotherStatusAndDoesNotRestart() async {
        let store = KernelStore(connection: SampleKernel())
        let registry = FakeRegistry()
        registry.status = .enabled
        store.service = ServiceController(registry: registry, admin: FakeAdmin(), env: env(), loginGrace: .milliseconds(60))
        store.handle(.status(.retrying(reason: "offline")))
        #expect(RunState.of(store) == .connecting)
        #expect(await until { RunState.of(store) == .failed("offline") })
        store.service?.refresh()
        #expect(KernelControl.of(store, RunState.of(store)) == .stop)
    }

    @Test func aStandbyKernelNeverOffersStopAtLogin() async throws {
        let kernel = SampleKernel()
        let store = KernelStore(connection: kernel)
        let registry = FakeRegistry()
        registry.status = .enabled
        store.service = ServiceController(registry: registry, admin: FakeAdmin(), env: env())
        _ = try await kernel.call(Methods.standbySet, Standby(standby: true))
        store.handle(.status(.open))
        #expect(RunState.of(store) == .connecting)
        await store.refreshAll()
        #expect(RunState.of(store) == .stopped(nil))
        #expect(KernelControl.of(store, RunState.of(store)) == .start)
    }

    @Test func followsTheConnectionAndTheService() async {
        let kernel = SampleKernel()
        let store = KernelStore(connection: kernel)
        let registry = FakeRegistry()
        registry.status = .enabled
        store.service = ServiceController(registry: registry, admin: FakeAdmin(), env: env())
        #expect(RunState.of(store) == .connecting)
        store.handle(.status(.retrying(reason: "Rivulet 没有运行")))
        #expect(RunState.of(store) == .connecting)
        #expect(KernelControl.of(store, RunState.of(store)) == .connecting)
        store.start()
        #expect(await until { RunState.of(store) == .running })
        store.expectStop()
        kernel.send(.status(.retrying(reason: "gone")))
        #expect(await until { RunState.of(store) == .stopped(nil) })
        registry.status = .requiresApproval
        store.service?.refresh()
        #expect(RunState.of(store) == .starting("等待在“系统设置 > 通用 > 登录项与扩展”里允许"))
    }
}

@MainActor @Suite struct KernelControlTests {
    @Test func theToolbarButtonFollowsTheService() async {
        let store = KernelStore(connection: SampleKernel())
        #expect(KernelControl.of(store, .stopped(nil)) == .hidden)
        #expect(KernelControl.unavailableReason(store) == "由别的方式启动")
        let r = FakeRegistry()
        store.service = ServiceController(registry: r, admin: FakeAdmin(), env: env())
        #expect(KernelControl.of(store, .stopped(nil)) == .start && KernelControl.unavailableReason(store) == nil)
        #expect(KernelControl.of(store, .running) == .stop)
        #expect(KernelControl.of(store, .failed("x")) == .stop)
        #expect(KernelControl.of(store, .starting("正在启动")) == .starting)
        r.status = .requiresApproval
        store.service?.refresh()
        #expect(KernelControl.of(store, .starting("等待")) == .approval)
        store.service = ServiceController(registry: r, admin: FakeAdmin(), env: env(cli: Flag(true)))
        #expect(KernelControl.of(store, .running) == .hidden)
        #expect(RunState.running.subtitle(note: KernelControl.unavailableReason(store)) == "由命令行装的服务运行")
    }
}

/// When the home page's figures come in.
@MainActor @Suite struct HomeEntranceTests {
    @Test func theyComeOnceAllIsReadAndOnceARun() async throws {
        let store = KernelStore(connection: SampleKernel())
        let window = WindowModel(store: store)
        window.homePatience = .seconds(60)
        window.updateHome(running: false)
        #expect(window.home == .waiting && !window.historyRead)
        store.start()
        window.attach()
        defer { window.detach() }
        try #require(await until { store.status.isOpen })
        window.updateHome(running: true)
        // Not one after the other: what is there then is all there is to come.
        try #require(await until { window.homeParts == .all })
        let snapshot = window.homeInput()
        #expect(window.historyRead && window.stats != nil && store.info != nil && store.runtime != nil)
        #expect(snapshot.outbounds != nil && snapshot.services != nil)
        // By itself: the page misses a change when several come within one frame.
        #expect(window.home == .arriving)
        #expect(await until { window.home == .there })
        // Another page and back, another second: they are there.
        window.page = .rules
        window.page = .overview
        window.updateHome(running: true)
        #expect(window.home == .there)
        window.updateHome(running: false)
        #expect(window.home == .waiting)
        window.updateHome(running: true)
        #expect(window.home == .arriving)
    }

    /// What cannot be read does not keep the rest from being seen.
    @Test func theyDoNotWaitForEver() async throws {
        let kernel = SampleKernel()
        kernel.respond(Methods.statsGet.name, with: RpcError(code: ErrorCode.unsupported, message: "no figures"))
        let store = KernelStore(connection: kernel)
        let window = WindowModel(store: store)
        window.homePatience = .milliseconds(100)
        store.start()
        window.attach()
        defer { window.detach() }
        try #require(await until { store.isRead })
        window.updateHome(running: true)
        #expect(window.home == .waiting)
        #expect(await until { window.home != .waiting } && window.stats == nil)
    }

    /// Stopped before they came, they do not come after all.
    @Test func aStopInBetweenIsAStop() async throws {
        let window = WindowModel(store: KernelStore(connection: SampleKernel()))
        window.homePatience = .milliseconds(50)
        window.updateHome(running: true)
        window.updateHome(running: false)
        try await Task.sleep(for: .milliseconds(200))
        #expect(window.home == .waiting)
    }
}
