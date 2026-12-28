import Foundation
import RivuletControl
import Testing

@testable import RivuletKit

@MainActor @Suite struct ConnectionsRefreshTests {
    private let connection = DelayedReply()
    private var kernel: SampleKernel { connection.kernel }
    private let samples = FlowRowTests()

    private func snapshot(_ active: [Flow], closed: [Flow] = []) {
        kernel.respond(Methods.flowsList.name, with: FlowList(flows: active, total: UInt64(active.count)))
        kernel.respond("flows.list.closed", with: FlowList(flows: closed, total: UInt64(closed.count)))
        kernel.respond("flows.list.rejected", with: FlowList(flows: [], total: 0))
    }

    private func end(_ flow: Flow) -> FlowEnd {
        FlowEnd(downloadedBytes: 17, id: flow.id, reason: .completed, route: flow.route, uploadedBytes: 2)
    }

    private func refreshing(_ model: ConnectionsModel) async -> Task<Void, Never> {
        await connection.holdNext(Methods.flowsList.name)
        let task = Task { await model.load() }
        await connection.waitForRead()
        return task
    }

    @Test func detailsUseOnlyTheRulesOfTheConnectionGeneration() async throws {
        let model = ConnectionsModel(store: KernelStore(connection: connection))
        let groups = FlowGroupsModel(store: model.store, flows: model)
        var view = try #require(kernel.response(Methods.configGet.name, as: ConfigView.self))
        func rules(_ suffix: String) -> JSONValue {
            .object(["rules": .array([.object(["domain_suffix": .array([.string(suffix)])])])])
        }
        view.config = rules("today.example")
        kernel.respond(Methods.configGet.name, with: view)
        await model.loadRules()
        var row = FlowRow(flow: samples.flow(7))
        row.reason = "rule 1 (named)"
        #expect(groups.rule(LinkTrace(row)).title == "named")
        row.reason = "rule 1"
        row.generation = view.generation
        #expect(groups.rule(LinkTrace(row)).title == "规则 1 · 域名后缀 today.example")
        row.generation = 8
        #expect(model.ruleTitle(row) == "规则 1")
        #expect(kernel.calls.filter { $0 == Methods.configGet.name }.count == 1)
        view.generation = 8
        view.config = rules("then.example")
        kernel.respond("config.get.8", with: view)
        let trace = LinkTrace(row)
        await connection.holdNext(Methods.configGet.name)
        #expect(groups.rule(trace).title == "规则 1")
        await connection.waitForRead()
        #expect(groups.rule(trace).title == "规则 1")
        await connection.release()
        try #require(await until { groups.rule(trace).title == "规则 1 · 域名后缀 then.example" })
        #expect(groups.rule(trace).id == trace.rule.id)
        #expect(kernel.sent.filter { $0.method == Methods.configGet.name && $0.params.contains("\"generation\":8") }.count == 1)
        row.kind = .rejected
        row.rejectedRule = "规则 1"
        #expect(groups.rule(LinkTrace(row)).title == "规则 1 · 域名后缀 then.example")
        row.rejectedRule = "named rejection"
        #expect(groups.rule(LinkTrace(row)).title == "named rejection")
        model.disconnected()
        view.config = rules("new-kernel.example")
        kernel.respond("config.get.8", with: view)
        var flow = samples.flow(7)
        flow.route.reason = "rule 1"
        flow.generation = 8
        snapshot([flow])
        await model.load()
        let fresh = LinkTrace(try #require(model.rows.first))
        #expect(groups.rule(fresh).title == "规则 1")
        try #require(await until { groups.rule(fresh).title == "规则 1 · 域名后缀 new-kernel.example" })
        #expect(groups.rule(trace).title == "规则 1")
    }

    @Test func absentOrMismatchedPastRulesStayNumbered() async throws {
        let model = ConnectionsModel(store: KernelStore(connection: connection))
        let today = try #require(kernel.response(Methods.configGet.name, as: ConfigView.self))
        kernel.respond("config.get.8", with: today)
        var row = FlowRow(flow: samples.flow(7))
        row.reason = "rule 1"
        for generation in [UInt64(8), 9] {
            row.generation = generation
            if generation == 9 { kernel.respond(Methods.configGet.name, with: nil) }
            let read = track { _ = model.ruleTitle(row, includingPast: true) }
            try #require(await until { read.value })
            #expect(model.ruleTitle(row, includingPast: true) == "规则 1")
        }
        #expect(kernel.calls.filter { $0 == Methods.configGet.name }.count == 2)
    }

    @Test func theHomeCounterOpensEveryActiveConnection() async throws {
        kernel.showConnections(.ended)
        let window = WindowModel(store: KernelStore(connection: kernel))
        let originalMode = window.insightMode
        defer {
            window.insightMode = originalMode
            window.detach()
        }
        window.insightMode = .discoveries
        for _ in 0..<2 {
            window.openActiveConnections()
            #expect(window.page == .insight && window.insightMode == .links)
            #expect(window.links.status == .active && window.links.filters.isEmpty && window.links.search.isEmpty)
            let model = try #require(window.connections)
            try #require(await until { model.loaded })
            #expect(model.rows.filter(window.links.status.admits).map(\.id) == [500, 501])
            #expect(model.rows.count == 16 && window.flowGroups?.scope == .all)
            // Whatever was looked for before does not hide any the next time.
            window.flowGroups?.scope = .current
            window.links.search = "unrelated"
            window.links.toggle(LinkPoint(.exit("elsewhere"), "elsewhere"))
            window.links.status = .rejected
        }
    }

    @Test func eventsDuringReadPreserveRefusalsSharingAnActiveID() async {
        let model = ConnectionsModel(store: KernelStore(connection: connection))
        let active = samples.flow(1)
        snapshot([active])
        let read = await refreshing(model)
        let refused = FlowRejection(cause: .rule, destination: "example.org:443", id: 3, inbound: "in",
                                    method: .drop, network: .tcp, reason: "rule 1", source: "s")
        for _ in 0..<2 {
            model.opened(samples.flow(2))
            model.rejected(refused)
            model.opened(active)
            model.closed(end(active))
        }
        var shared = refused
        shared.id = 2
        model.rejected(shared)
        model.flush()
        await connection.release()
        await read.value
        #expect(model.rows.filter { $0.kind == .active }.map(\.id) == [2])
        #expect(model.rows.filter { $0.kind == .ended }.map(\.id) == [1])
        #expect(Set(model.rows.filter { $0.kind == .rejected }.map(\.id)) == [2, 3])
        #expect(model.total == 1)
    }

    /// A datagram session is announced before the kernel chose its way out.
    @Test func aDatagramSessionLearnsItsWayOutLater() async throws {
        let model = ConnectionsModel(store: KernelStore(connection: kernel))
        snapshot([])
        await model.load()
        var opened = samples.flow(1)
        opened.network = .udp
        opened.route = RouteSummary(outbound: "", reason: "routed per destination", selectors: [])
        var routed = opened
        routed.route = samples.flow(1).route
        model.opened(opened)
        #expect(model.rows.first?.rule != "routed per destination")
        snapshot([routed])
        model.flush()
        try #require(await until { model.rows.first?.outbound == "tokyo" })
        #expect(model.rows.first?.rule == "example sites")

        // One that ended first is told by its end, and is not left standing.
        var brief = opened
        brief.id = 2
        model.opened(brief)
        var ending = end(routed)
        ending.id = 2
        model.closed(ending)
        model.flush()
        let row = try #require(model.rows.first { $0.id == 2 })
        #expect(row.kind == .ended && row.outbound == "tokyo")
    }

    /// The kernel keeps the refusals of a session that got no further, and not the session.
    @Test func whatWasOnlyRefusedIsNotListedOnceMore() async {
        let model = ConnectionsModel(store: KernelStore(connection: connection))
        snapshot([])
        await model.load()
        for (id, seen) in [(UInt64(1), true), (2, false)] {
            var session = samples.flow(id)
            session.network = .udp
            session.route = RouteSummary(outbound: "", reason: "routed per destination", selectors: [])
            model.opened(session)
            if seen { model.flush() }
            model.rejected(FlowRejection(cause: .observation, code: .routeQuicUnreachable, destination: "example.org:443", id: id, inbound: "in",
                                         method: .default, network: .udp, reason: "observation 2", source: "s"))
            var ending = end(session)
            ending.onlyRefused = true
            model.closed(ending)
            model.flush()
            #expect(model.rows.filter { $0.id == id }.map(\.kind) == [.rejected])
        }
    }

    @Test func whatIsMissingMattersOnlyToThePeriodItFallsInto() async {
        let now = ConnectionsModel.nowMs()
        var kept = samples.flow(1)
        kept.state = .closed
        kept.endedMs = now - 600_000
        kernel.respond(Methods.flowsList.name, with: FlowList(flows: [], total: 0))
        kernel.respond("flows.list.closed", with: FlowList(flows: [kept], total: 9))
        kernel.respond("flows.list.rejected", with: FlowList(flows: [], total: 0))
        let model = ConnectionsModel(store: KernelStore(connection: kernel))
        await model.load()
        #expect(model.omitted == 8 && model.lacks(since: now - 900_000) && !model.lacks(since: now - 300_000))
    }

    @Test func aCloseBetweenReadsSurvivesAnEmptySnapshot() async {
        let model = ConnectionsModel(store: KernelStore(connection: connection))
        let flow = samples.flow(1)
        snapshot([flow])
        await model.load()
        snapshot([])
        let read = await refreshing(model)
        model.selection = Set(model.rows.filter { $0.id == 1 }.map(\.record))
        model.closed(end(flow))
        await connection.release()
        await read.value
        #expect(model.selectedRows.first?.kind == .ended)
        #expect(model.selectedRows.first?.downloaded == 17)
        snapshot([flow])
        await model.load()
        #expect(model.rows.first?.kind == .ended)
        #expect(model.total == 0)
    }

    @Test func anOldEndCannotFinishTheReplacement() async {
        let model = ConnectionsModel(store: KernelStore(connection: connection))
        let old = samples.flow(1)
        var next = old
        next.startedMs += 1
        snapshot([old])
        await model.load()
        let read = await refreshing(model)
        model.selection = Set(model.rows.filter { $0.id == 1 }.map(\.record))
        model.closed(end(old))
        model.opened(next)
        await connection.release()
        await read.value
        #expect(model.rows.map(\.startedMs) == [next.startedMs, old.startedMs])
        #expect(model.rows.first?.kind == .active)
        #expect(model.selectedRows.first?.startedMs == old.startedMs)
        #expect(model.store.focusedFlow?.kind == .ended)

        var history = old
        history.state = .closed
        history.endedMs = ConnectionsModel.nowMs()
        snapshot([next], closed: [history])
        await model.load()
        #expect(model.rows.map(\.startedMs) == [next.startedMs, old.startedMs])
        #expect(model.rows.first?.kind == .active)
    }

    @Test func staleQueuedPairCannotOverrideANewerSnapshot() async {
        let model = ConnectionsModel(store: KernelStore(connection: connection))
        let old = samples.flow(1)
        var next = old
        next.generation += 1
        snapshot([next])
        let read = await refreshing(model)
        model.opened(old)
        model.closed(end(old))
        await connection.release()
        await read.value
        #expect(model.rows.map(\.generation) == [next.generation, old.generation])
        #expect(model.rows.first?.kind == .active)
    }

    @Test func selectionAndCapturedMembersDoNotFollowReusedIDs() async throws {
        let store = KernelStore(connection: connection)
        store.start()
        try #require(await until { store.status.isOpen })
        let model = ConnectionsModel(store: store)
        model.merge = true
        var flows = (1...3).map { id in
            var flow = samples.flow(UInt64(id), domain: "www.example.com")
            flow.destination = "203.0.113.\(id):443"
            flow.timing = FlowTiming(firstDownloadMs: Double(id * 10))
            return flow
        }
        snapshot(flows)
        await model.load()
        #expect(model.rows.compactMap(\.timing?.firstDownloadMs) == [30, 20, 10])
        let captured = model.display()
        try #require(captured.first?.members == [3, 2, 1])
        model.merge = false
        model.selection = Set(model.rows.filter { $0.id == 1 }.map(\.record))
        try #require(model.selectedRows.first?.id == 1)
        flows[0].startedMs += 1
        snapshot(flows)
        await model.load()
        #expect(model.selection.isEmpty)
        #expect(store.focusedFlow == nil)
        kernel.respond(Methods.flowsClose.name, with: Closed(closed: 1))
        // The third member closed after the menu opened, before the next batch.
        model.closed(end(flows[2]))
        model.close(captured)
        try #require(await until { kernel.calls.contains(Methods.flowsClose.name) })
        let selections = try kernel.sent.filter { $0.method == Methods.flowsClose.name }.map {
            try JSONDecoder().decode(CloseFlows.self, from: Data($0.params.utf8)).selection
        }
        #expect(selections == [.flowId(2)])
    }

    @Test func supersededAndDisconnectedReadsStayDiscarded() async {
        let model = ConnectionsModel(store: KernelStore(connection: connection))
        snapshot([samples.flow(1)])
        let old = await refreshing(model)
        model.opened(samples.flow(2))
        snapshot([samples.flow(3)])
        await model.load()
        await connection.release()
        await old.value
        #expect(Set(model.rows.map(\.id)) == [2, 3])
        let read = await refreshing(model)
        model.opened(samples.flow(4))
        model.disconnected()
        await connection.release()
        await read.value
        model.flush()
        #expect(model.rows.isEmpty && !model.loaded && model.total == 0)
    }

    @Test func aFailedAttemptCannotReturnFromSupersededPolling() async throws {
        let model = ConnectionsModel(store: KernelStore(connection: connection))
        var attempt = samples.flow(71, domain: "www.google.com")
        attempt.startedMs = ConnectionsModel.nowMs() - 2000
        attempt.state = .connecting
        snapshot([attempt])
        await model.load()
        let captured = try #require(model.rows.first)
        model.selection = [captured.record]
        attempt.state = .closed
        attempt.endedMs = ConnectionsModel.nowMs()
        attempt.end = FlowEndInfo(code: .outboundTimeout, reason: .error)
        snapshot([], closed: [attempt])
        await connection.holdNext(Methods.flowsList.name)
        let poll = Task { await model.refreshEndings(nil) }
        await connection.waitForRead()
        var replacement = attempt
        replacement.generation += 1
        replacement.networkId = "away"
        replacement.state = .established
        replacement.endedMs = nil
        replacement.end = nil
        snapshot([replacement])
        model.search = "www.google.com"
        await model.load()
        await connection.release()
        await poll.value
        #expect(model.selection.isEmpty && model.visible.map(\.record) == [FlowRecord(replacement)])
        #expect(model.rows.first?.failure == nil)
    }

    @Test func refusalNoticesAcquireTheirActualNetworkFromTheNextRead() async throws {
        let model = ConnectionsModel(store: KernelStore(connection: connection))
        var active = samples.flow(42, domain: "mail.google.com")
        active.networkId = "here"
        active.network = .udp
        snapshot([active])
        await model.load()
        let host = "play.google.com"
        let notice = FlowRejection(cause: .rule, destination: host + ":443", domain: host, id: active.id,
                                   inbound: active.inbound, method: .drop, network: .udp, reason: "rule 1", source: active.source)
        model.rejected(notice, generation: active.generation)
        model.flush()
        let now = ConnectionsModel.nowMs()
        var refused = active
        refused.domain = host
        refused.destination = notice.destination
        refused.state = .rejected
        refused.route = .init(outbound: "", reason: notice.reason)
        refused.rejection = .init(cause: notice.cause, method: notice.method, reason: notice.reason)
        refused.startedMs = now - 500
        refused.endedMs = now
        var report = try #require(kernel.response(Methods.insightServices.name, as: InsightServices.self))
        report.network = active.networkId
        report.activity = [.init(domain: host, lastActiveMs: now, registrableDomain: "google.com", state: "rejected")]
        refused.registrableDomain = "google.com"
        var away = refused
        away.networkId = "away"
        kernel.respond("flows.list.rejected", with: FlowList(flows: [away, refused], total: 2))
        await model.refreshEndings(report, now: now)
        #expect(model.rows.filter { $0.networkId == "here" && $0.host == host }.map(\.record) == [FlowRecord(refused)])
        #expect(model.rows.count == 3 && model.total == 1)
    }

    @Test func aRecycledKernelIDCannotCloseAnUnrelatedLiveFlow() async throws {
        let store = KernelStore(connection: connection)
        store.start()
        try #require(await until { store.status.isOpen })
        let model = ConnectionsModel(store: store)
        var flow = samples.flow(91)
        snapshot([flow])
        await model.load()
        let captured = model.rows
        // The connecting flow disappeared silently while its menu was open.
        flow.generation += 1
        snapshot([flow])
        model.close(captured)
        try #require(await until { store.actionError?.contains("跳过关闭") == true })
        #expect(!kernel.calls.contains(Methods.flowsClose.name))
    }
}
