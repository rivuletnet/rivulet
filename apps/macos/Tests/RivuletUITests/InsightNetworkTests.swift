import Foundation
import RivuletControl
import Testing

@testable import RivuletKit

/// A single open control connection, including while the app has no visible window.
@MainActor @Suite struct InsightNetworkTests {
    let cellular = NetworkIdentity(id: "mobile", kind: .cellular, name: "Cellular")

    func start(_ kernel: SampleKernel) async throws -> (KernelStore, WindowModel) {
        let store = KernelStore(connection: kernel)
        // Wait for the opening snapshot to finish before testing a later wake.
        // The last step without an attached window is the seconds history.
        store.setDemand("startup", true)
        store.start()
        try #require(await until { !store.seconds.isEmpty && store.info?.network?.kind == .wifi })
        store.setDemand("startup", false)
        let window = WindowModel(store: store)
        window.stacked = true
        window.attach()
        try #require(await until { window.homeInput().services?.network == SampleKernel.homeNetwork.id })
        return (store, window)
    }

    /// The first post-sleep minute has traffic only on the cellular network.
    func switchToMobile(_ kernel: SampleKernel) throws {
        var info = try #require(kernel.response(Methods.daemonInfo.name, as: DaemonInfo.self))
        info.network = cellular
        kernel.respond(Methods.daemonInfo.name, with: info)
        var services = try #require(kernel.response(Methods.insightServices.name, as: InsightServices.self))
        services.network = cellular.id
        services.rows = [HomeLayersTests.row("video", via: "mobile-exit", network: cellular.id, flows: 7)]
        kernel.respond(Methods.insightServices.name, with: services)
        var outbounds = try #require(kernel.response(Methods.insightOutbounds.name, as: InsightOutbounds.self))
        outbounds.network = cellular.id
        outbounds.outbounds = []
        kernel.respond(Methods.insightOutbounds.name, with: outbounds)
        kernel.respond(Methods.insightFindings.name, with: InsightFindings(atMs: services.untilMs, findings: []))
        let change = NetworkChanged(change: .resumed, network: cellular, previous: SampleKernel.homeNetwork.id)
        let entry = TimelineEntry(atMs: services.untilMs, event: Event(payload: .networkChanged(change)), networkId: cellular.id)
        kernel.respond(Methods.insightTimeline.name, with: InsightTimeline(entries: [entry], sinceMs: services.sinceMs, untilMs: services.untilMs))
    }

    func checkMobile(_ window: WindowModel, _ kernel: SampleKernel) throws {
        let input = window.homeInput()
        #expect(HomeLayers.network(input).name == "蜂窝")
        #expect(HomeLayers.services(input).map(\.name) == ["video"])
        #expect(input.outbounds?.network == cellular.id)
        #expect(input.timeline.map(\.networkId) == [cellular.id])
        #expect(window.insightUnavailable == nil)
        let last = try #require(kernel.sent.last { $0.method == Methods.insightTimeline.name })
        let query = try JSONDecoder().decode(InsightTimelineQuery.self, from: Data(last.params.utf8))
        #expect(query.network == cellular.id)
        #expect(kernel.sent.contains { $0.method == Methods.insightFindings.name && $0.params.contains(cellular.id) })
    }

    @Test func returningFromSleepReconcilesWithoutAnEventOrReconnect() async throws {
        let kernel = SampleKernel()
        let (store, window) = try await start(kernel)
        window.detach()
        try switchToMobile(kernel)
        let before = kernel.sent.count
        window.attach()
        defer { window.detach() }
        try #require(await until { kernel.sent.dropFirst(before).contains { $0.method == Methods.insightServices.name } })
        #expect(await until { window.homeInput().services?.network == cellular.id })
        #expect(store.status.isOpen)
        #expect(!kernel.sent.dropFirst(before).contains { $0.method.hasPrefix("insight.") && $0.params.contains(SampleKernel.homeNetwork.id) })
        try checkMobile(window, kernel)
    }

    @Test func changingNetworkRefreshesVisibleInsightWithoutATrafficTick() async throws {
        let kernel = SampleKernel()
        let (store, window) = try await start(kernel)
        defer { window.detach() }
        var idle = try #require(kernel.response(Methods.insightServices.name, as: InsightServices.self))
        idle.rows = []
        kernel.respond(Methods.insightServices.name, with: idle)
        window.insightDetached = true
        try #require(await until { window.services?.rows.isEmpty == true })
        try switchToMobile(kernel)
        // A real control socket only delivers explicitly subscribed event kinds.
        let kinds = try #require(kernel.subscriptions.last)
        try #require(kinds.contains(.networkChanged))
        kernel.push(.networkChanged(NetworkChanged(change: .interface, network: cellular, previous: SampleKernel.homeNetwork.id)))
        #expect(await until { window.homeInput().services?.network == cellular.id })
        try checkMobile(window, kernel)
        try #require(kinds.contains(.networkNamed))
        var renamed = cellular
        renamed.name = "手机"
        renamed.nameSource = .user
        kernel.push(.networkNamed(renamed))
        #expect(await until { store.info?.network?.name == "手机" })
    }

    /// A site stands by the way it takes now, before anything went that way.
    @Test func aSiteOnTheHomePageFollowsAnotherNodeAtOnce() async throws {
        let kernel = SampleKernel()
        let (_, window) = try await start(kernel)
        defer { window.detach() }
        var services = try #require(kernel.response(Methods.insightServices.name, as: InsightServices.self))
        services.rows = [HomeLayersTests.row("video.example", via: "hk", network: SampleKernel.homeNetwork.id, flows: 7)]
        services.ways = [InsightWay(domain: "video.example", outbound: "hk")]
        kernel.respond(Methods.insightServices.name, with: services)
        await window.loadInsight()
        var shown: HomeLayers.Service? { HomeLayers.services(window.homeInput()).first }
        #expect(shown?.outbound == "hk" && shown?.segments.isEmpty == false)
        services.ways = [InsightWay(domain: "video.example", outbound: "jp")]
        kernel.respond(Methods.insightServices.name, with: services)
        kernel.push(.selectorChanged(Selection(group: "proxy", member: "jp")))
        #expect(await until { shown?.outbound == "jp" })
        // The other node's figures are not its.
        #expect(shown?.segments == [] && shown?.flows == 7)
    }

    @Test func liveReportsRecoverAMissedChangeWhileVisible() async throws {
        let kernel = SampleKernel()
        let (_, window) = try await start(kernel)
        defer { window.detach() }
        try switchToMobile(kernel)
        let before = kernel.sent.count
        await window.loadInsight()
        let reads = kernel.sent.dropFirst(before)
        // An explicit Wi-Fi ID would ask for historical data and never reveal the change.
        for method in [Methods.insightOutbounds.name, Methods.insightServices.name] {
            let reports = reads.filter { $0.method == method }
            #expect(reports.count == 2)
            #expect(reports.allSatisfy { !$0.params.contains("network") })
        }
        try checkMobile(window, kernel)
        let after = kernel.calls.count
        await window.loadInsight()
        #expect(!kernel.calls.dropFirst(after).contains(Methods.daemonInfo.name))
    }

    @Test func aChangedConfigurationLosesNothingMeasured() async throws {
        let kernel = SampleKernel()
        let (store, window) = try await start(kernel)
        defer { window.detach() }
        await window.loadInsight()
        try #require(window.homeInput().services != nil)
        let generation = try #require(store.info?.generation) + 1
        store.apply(Notice(payload: .configApplied(ConfigChange(generation: generation, source: .overlayAdded)), generation: generation))
        try #require(store.info?.generation == generation)
        #expect(window.homeInput().services != nil && window.homeInput().outbounds != nil)
    }

    @Test func theKernelAnUpgradeReplacedLeavesTheSettingsOnceItIsDone() async throws {
        let kernel = SampleKernel()
        var info = try #require(kernel.response(Methods.daemonInfo.name, as: DaemonInfo.self))
        info.previous = PreviousProcess(passedPackets: 0, pid: 9212, tunFlows: 36)
        kernel.respond(Methods.daemonInfo.name, with: info)
        let store = KernelStore(connection: kernel)
        await store.loadInfo()
        let following = Task { await store.followPrevious(every: .milliseconds(5)) }
        try await Task.sleep(for: .milliseconds(30))
        #expect(store.info?.previous?.pid == 9212)
        info.previous = nil
        kernel.respond(Methods.daemonInfo.name, with: info)
        // Ends by itself.
        await following.value
        #expect(store.info?.previous == nil)
    }

    @Test func delayedInfoCannotUndoANewerChange() async throws {
        let connection = DelayedReply()
        let store = KernelStore(connection: connection)
        await store.loadInfo()
        try #require(store.info?.network?.kind == .wifi)
        await connection.holdNext(Methods.daemonInfo.name)
        let pending = Task { await store.loadInfo() }
        await connection.waitForRead()
        store.apply(Notice(payload: .networkChanged(NetworkChanged(change: .resumed, network: cellular)), generation: 52))
        await connection.release()
        await pending.value
        #expect(store.info?.network == cellular)
    }

    @Test func foregroundReconciliationOvertakesTheLastWifiReport() async throws {
        let connection = DelayedReply()
        let store = KernelStore(connection: connection)
        await store.loadInfo()
        let window = WindowModel(store: store)
        window.stacked = true
        await connection.holdNext(Methods.insightServices.name)
        let pending = Task { await window.loadInsight() }
        await connection.waitForRead()
        try switchToMobile(connection.kernel)
        await store.reconcileNetwork()
        await connection.release()
        await pending.value
        try checkMobile(window, connection.kernel)
    }
}

/// Return a snapshot taken just before the event, after it has been handled.
actor DelayedReply: KernelConnection {
    nonisolated let kernel = SampleKernel()
    nonisolated var signals: AsyncStream<KernelSignal> { kernel.signals }
    func start() async { await kernel.start() }
    func stop() async { await kernel.stop() }
    func subscribe(_ kinds: Set<EventKind>) async { await kernel.subscribe(kinds) }

    private var hold: String?
    private let ready = AsyncStream<Void>.makeStream()
    private let resume = AsyncStream<Void>.makeStream()
    func holdNext(_ method: String) { hold = method }
    func waitForRead() async { for await _ in ready.stream { break } }
    func release() { resume.continuation.yield(()) }
    func call<P, R>(_ method: RPCMethod<P, R>, _ params: P) async throws -> R {
        let reply = try await kernel.call(method, params)
        if hold == method.name {
            hold = nil
            ready.continuation.yield(())
            for await _ in resume.stream { break }
        }
        return reply
    }
}
