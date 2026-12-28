import AppKit
import Foundation
import RivuletControl
import Testing

@testable import RivuletKit
@testable import RivuletUI

/// A `route.explain` result captured from the end-to-end test kernel (Tests/e2e-kernel.jsonc).
let capturedExplanation = #"""
{"destination": "example.com:443", "generation": 4, "inbound": null, "mode": "rule", "network": "tcp", "pending": null, "resolution": null, "route": {"chain": ["proxy", "direct"], "outbound": "direct", "selectors": [{"group": "proxy", "member": "direct"}]}, "trace": {"decision": {"action": {"route": "proxy"}, "candidates_disagreed": false, "rule": null, "sniff": null}, "events": [{"event": "rule", "name": "global mode", "reason": "mode", "result": "missed", "rule": 0}, {"event": "rule", "name": "direct mode", "reason": "mode", "result": "missed", "rule": 1}, {"event": "rule", "name": "udp", "reason": "network", "result": "missed", "rule": 2}]}}
"""#

@Suite struct ExplainTests {
    let rules: [JSONValue] = [
        .object(["name": .string("global mode"), "mode": .string("global"), "to": .string("proxy")]),
        .object(["name": .string("direct mode"), "mode": .array([.string("direct")]), "to": .string("direct")]),
        .object(["name": .string("udp"), "network": .string("udp"), "to": .string("udp")]),
    ]

    @Test func readsAKernelRecord() throws {
        let record = try JSONDecoder().decode(JSONValue.self, from: Data(capturedExplanation.utf8))
        let e = Explanation(record: record, rules: rules)
        #expect(e.destination == "example.com:443")
        #expect(e.rows.map(\.name) == ["global mode", "direct mode", "udp", "默认"])
        #expect(e.rows[0].why == "当前模式不是全局")
        #expect(e.rows[1].why == "当前模式不是直连")
        #expect(e.rows[2].why == "网络不是 UDP")
        #expect(e.matched?.index == nil)
        #expect(e.verdict == .route(outbound: "direct", chain: ["proxy", "direct"]))
    }

    @Test func explainsMatchesAndPendingRules() {
        let record: JSONValue = .object([
            "destination": .string("api.example.com:443"),
            "trace": .object([
                "decision": .object(["rule": .number(0), "action": .object(["reject": .string("drop")])]),
                "events": .array([
                    .object(["event": .string("rule"), "rule": .number(0), "result": .string("matched")]),
                    .object(["event": .string("requested"), "rule": .number(1), "need": .string("resolve")]),
                ]),
            ]),
        ])
        let rules: [JSONValue] = [.object(["domain_suffix": .array([.string(".example.com")])]), .object(["ip_cidr": .array([.string("10.0.0.0/8")])])]
        let e = Explanation(record: record, rules: rules)
        #expect(e.rows[0].name == "规则 1")
        #expect(e.rows[0].why == "域名后缀 example.com 命中")
        #expect(e.rows[1].result == .pending)
        #expect(e.verdict == .reject(drop: true))
        #expect(Explanation.missedWhy("ip_cidr", .object(["ip_cidr": .array([.string("10.0.0.0/8")])])) == "目标不在 10.0.0.0/8 里")
        #expect(Explanation.missedWhy("domain", .object(["rule_set": .array([.string("ads")])])) == "不在规则集 ads 里")
        #expect(Explanation.missedWhy("ip_protocol", .object(["ip_protocol": .array([.string("gre"), .number(50)])])) == "IP 协议不是 GRE、50")
    }

    @Test func describesOnlyLookupsThatWereMade() {
        func resolution(_ r: JSONValue) -> String? {
            Explanation(record: .object(["destination": .string("example.com:443"), "resolution": r]), rules: []).resolution
        }
        #expect(resolution(.null) == nil)
        #expect(resolution(.object(["name": .string("example.com"), "result": .null])) == nil)
        #expect(resolution(.object(["name": .string("example.com"), "result": .string("no_records")])) == "example.com 解析后没有地址")
        #expect(resolution(.object(["name": .string("example.com"), "result": .object(["addresses": .array([])])])) == "example.com 解析后没有地址")
        #expect(
            resolution(.object([
                "name": .string("example.com"), "servers": .array([.string("remote-dns")]), "elapsed_ms": .number(24),
                "result": .object(["addresses": .array([.string("203.0.113.7")])]),
            ])) == "example.com 解析为 203.0.113.7（remote-dns，24 ms）")
        let captured = try? JSONDecoder().decode(JSONValue.self, from: Data(capturedExplanation.utf8))
        #expect(captured.map { Explanation(record: $0, rules: []).resolution } == .some(nil))
    }

    @Test func splitsHostsAndRuleSummaries() {
        #expect(HostPort.split("example.com:443") == ("example.com", "443"))
        #expect(HostPort.split("[2001:db8::1]:53") == ("2001:db8::1", "53"))
        #expect(HostPort.split("2001:db8::1") == ("2001:db8::1", nil))
        #expect(ruleFromSummary("rule 4 (AI 服务), proxy selects tokyo") == "AI 服务")
        #expect(ruleFromSummary("rule 2") == "规则 2")
        #expect(ruleFromSummary("final") == "默认")
    }
}

@Suite struct FlowRowTests {
    func flow(_ id: UInt64, domain: String? = nil) -> Flow {
        Flow(
            destination: "203.0.113.5:443", domain: domain, generation: 1, id: id, inbound: "mixed-in", network: .tcp,
            route: RouteSummary(outbound: "tokyo", reason: "rule 0 (example sites)", selectors: [SelectorChoice(group: "proxy", member: "tokyo")]),
            source: "127.0.0.1:5000", startedMs: 1000)
    }

    @Test func namesAndMatches() {
        let named = FlowRow(flow: flow(1, domain: "www.example.com"))
        #expect(named.host == "www.example.com")
        #expect(named.address == "203.0.113.5")
        #expect(named.rule == "example sites")
        #expect(named.matches("EXAMPLE"))
        #expect(named.matches("proxy"))
        #expect(!named.matches("nothing"))
        let bare = FlowRow(flow: flow(2))
        #expect(bare.host == "203.0.113.5" && bare.address == nil)
    }

    @Test func classifiesByState() {
        // Rejected flows carry `ended_ms` (when they were refused) too.
        var f = flow(1)
        f.state = .rejected
        f.endedMs = 5000
        f.rejection = FlowRefusal(cause: .rule, method: .default, reason: "rule 1")
        #expect(FlowRow(flow: f).kind == .rejected)
        f.state = .closed
        f.rejection = nil
        #expect(FlowRow(flow: f).kind == .ended)
        f.state = .dropped
        f.endedMs = nil
        #expect(FlowRow(flow: f).kind == .active)
        #expect(FlowRow(flow: flow(2)).kind == .active)
    }

    @Test func appliesTrafficAndEnds() {
        var row = FlowRow(flow: flow(1))
        row.apply(FlowTraffic(domain: "sniffed.example.com", downloadRate: 9, downloadedBytes: 90, id: 1, uploadRate: 1, uploadedBytes: 10))
        #expect(row.domain == "sniffed.example.com" && row.domainSource == .sniff && row.downRate == 9)
        let ended = row.ended(FlowEnd(downloadedBytes: 100, id: 1, reason: .idleTimeout, route: RouteSummary(outbound: "tokyo", reason: ""), uploadedBytes: 11), at: 5000)
        #expect(ended.kind == .ended && ended.downRate == 0 && ended.downloaded == 100 && ended.ending == "空闲超时")
        let refused = FlowRow(
            rejection: FlowRejection(cause: .rule, destination: "198.51.100.1:80", id: 9, inbound: "mixed-in", method: .drop, network: .tcp, reason: "rule 1", source: "127.0.0.1:1"),
            at: 7)
        #expect(refused.kind == .rejected && refused.ending == "规则拦截（丢弃）")
    }

    @Test func reroutePatchGoesBeforeTheMatchingRule() throws {
        let rules: [JSONValue] = [.object(["name": .string("临时：example.com")])]
        func op(_ patch: String) throws -> JSONValue {
            try #require(try JSONDecoder().decode(JSONValue.self, from: Data(patch.utf8)).arrayValue?.first)
        }
        let exact = try op(Reroute.patch(host: "example.com", outbound: "direct", rules: rules, position: .before(3)))
        #expect(exact["op"] == .string("insert_rule") && exact["before"] == .number(3) && exact["section"] == .string("rules"))
        #expect(exact["value"]?["name"] == .string("临时：example.com 2"))
        #expect(exact["value"]?["domain"] == .array([.string("example.com")]))
        // The whole registrable domain, at the end when route.final decided.
        let wide = try op(
            Reroute.patch(
                host: "cdn.img.example.com.cn", registrable: "example.com.cn", scope: .registrable, outbound: "proxy",
                rules: [], position: .end))
        #expect(wide["before"] == nil)
        #expect(wide["value"]?["domain_suffix"] == .array([.string("example.com.cn")]))
        #expect(wide["value"]?["name"] == .string("临时：*.example.com.cn"))
        // A site known by several domains goes as one.
        let site = Reroute.Site(SiteKey(key: "github.com", name: "GitHub"), domains: ["github.com", "githubusercontent.com"])
        let whole = try op(Reroute.patch(host: "api.github.com", registrable: "github.com", scope: .registrable, outbound: "direct", rules: [], position: .end, site: site))
        #expect(whole["value"]?["domain_suffix"] == .array([.string("github.com"), .string("githubusercontent.com")]))
        #expect(whole["value"]?["name"] == .string("临时：github.com"))
        // One that stays until it is taken back is not 临时.
        let stays = try op(Reroute.patch(host: "example.com", outbound: "direct", rules: rules, position: .end, ends: false))
        #expect(stays["value"]?["name"] == .string("example.com"))
        let ip = try op(Reroute.patch(host: "203.0.113.5", scope: .registrable, outbound: "proxy", rules: [], position: .before(0)))
        #expect(ip["value"]?["ip_cidr"] == .array([.string("203.0.113.5/32")]))
    }

    @Test func anAppsRuleNamesTheApp() throws {
        var f = flow(1, domain: "www.example.com")
        f.registrableDomain = "example.com"
        // Whichever process opened it: a helper of the app, or the system's service that loads
        // the pages of every app.
        for path in [
            "/Applications/Sample Browser.app/Contents/Frameworks/Sample Helper.app/Contents/MacOS/Sample Helper",
            "/System/Library/Frameworks/WebKit.framework/XPCServices/com.apple.WebKit.Networking.xpc/Contents/MacOS/com.apple.WebKit.Networking",
        ] {
            f.origin = FlowOrigin(key: "test.sample", kind: .app, name: "Sample Browser")
            f.detail = FlowDetail(processPath: path)
            let found = try #require(Reroute.App(FlowRow(flow: f)))
            let patch = Reroute.patch(
                host: "www.example.com", registrable: "example.com", scope: .app, outbound: "direct", rules: [], position: .before(2), app: found)
            let op = try #require(try JSONDecoder().decode(JSONValue.self, from: Data(patch.utf8)).arrayValue?.first)
            #expect(op["value"] == .object([
                "name": .string("临时：Sample Browser"), "to": .string("direct"), "package_name": .array([.string("test.sample")]),
            ]))
            #expect(op["before"] == .number(2))
        }

        // A program without a bundle is its executable.
        f.origin = FlowOrigin(key: "curl", kind: .app)
        f.detail = FlowDetail(processPath: "/opt/sample/bin/curl")
        let tool = try #require(Reroute.App(FlowRow(flow: f)))
        #expect(tool.name == "curl" && tool.field == "process_name" && tool.value == "curl")
        var draft = RerouteDraft(host: "www.example.com", registrable: "example.com", app: tool, current: "proxy", outbound: "direct")
        #expect(draft.scopes == [.exact, .registrable, .app] && draft.target == "www.example.com")
        draft.scope = .app
        #expect(draft.target == "curl" && draft.label(.app) == "curl 的所有连接")
        #expect(draft.label(.exact) == "只有 www.example.com" && draft.label(.registrable) == "example.com 和它的子域名")
        draft.site = Reroute.Site(SiteKey(key: "example.com", name: "Example"), domains: ["example.com", "example.net"])
        #expect(draft.label(.registrable) == "example.com 用到的所有域名")
        draft.site = Reroute.Site(SiteKey(key: "example.com", name: "Example"), domains: [])
        #expect(draft.label(.registrable) == "example.com 和它的子域名")
        #expect(RerouteDraft(host: "192.0.2.1", app: tool, current: "a", outbound: "b").scopes == [.exact, .app])
        // Processes of the system stand for nobody, a phone tells none, and a path can be missing.
        for origin in [FlowOrigin(key: "com.apple.WebKit.Networking", kind: .system), FlowOrigin(key: "local", kind: .local)] {
            f.origin = origin
            #expect(Reroute.App(FlowRow(flow: f)) == nil)
        }
        f.origin = FlowOrigin(key: "curl", kind: .app)
        f.detail = nil
        #expect(Reroute.App(FlowRow(flow: f)) == nil)
    }

    @Test func theRegistrableDomainIsTheKernels() {
        // Without one from the kernel the rule stays exact.
        #expect(Reroute.target("a.github.io", scope: .registrable) == "a.github.io")
        #expect(Reroute.target("www.example.co.uk", registrable: "example.co.uk", scope: .registrable) == "*.example.co.uk")
        var f = flow(1, domain: "www.example.co.uk")
        f.registrableDomain = "example.co.uk"
        #expect(FlowRow(flow: f).registrable == "example.co.uk")
    }
}

@Suite struct LogBufferTests {
    func entry(_ seq: UInt64, _ level: LogLevel = .info) -> LogEntry {
        LogEntry(level: level, message: "m\(seq)", seq: seq, timeMs: seq)
    }

    @Test func boundsAndOrders() {
        var e = LogBuffer.append([], (1...5).map { entry($0) }, limit: 4)
        #expect(e.map(\.seq) == [2, 3, 4, 5])
        e = LogBuffer.append(e, [entry(5), entry(6)], limit: 4)
        #expect(e.map(\.seq) == [3, 4, 5, 6])
        let older = LogBuffer.prepend(e, [entry(2), entry(1), entry(3)], limit: 10)
        #expect(older.map(\.seq) == [1, 2, 3, 4, 5, 6])
        #expect(LogBuffer.shown(.error, at: .info) && LogBuffer.shown(.info, at: .info) && !LogBuffer.shown(.debug, at: .info))
    }
}

@Suite struct TailscalePeerTests {
    @Test func peerHelpers() {
        let a = TailscalePeer(addresses: ["100.64.0.2"], exitNode: false, hostname: "b", id: "1", name: "b.example.ts.net", online: true, path: .relay, relay: "tok", subnetsAccepted: false, tags: ["tag:x"])
        let b = TailscalePeer(addresses: ["100.64.0.3"], exitNode: false, hostname: "a", id: "2", name: "a.example.ts.net", online: false, path: .idle, subnetsAccepted: false)
        #expect([b, a].sorted(by: TailscalePeer.listOrder).map(\.id) == ["1", "2"])
        #expect(a.pathLabel == "中继 · tok")
        #expect(a.matches("tag:x") && a.matches("100.64") && !a.matches("zzz"))
        #expect(shortTailnetName("b.example.ts.net", suffix: "example.ts.net") == "b")
    }
}

@MainActor @Suite struct PageModelTests {
    /// Stopping leaves the kernel running: the time counts from when it was started again.
    @Test func theTimeRunningCountsFromTheLastStart() async throws {
        let kernel = SampleKernel()
        let store = KernelStore(connection: kernel)
        store.start()
        #expect(await until { store.info != nil && store.capture != nil })
        let began = try #require(store.activeSinceMs)
        #expect(began == store.startedAtMs)
        _ = try await kernel.call(Methods.standbySet, Standby(standby: true))
        #expect(await until { store.standby && store.activeSinceMs == nil })
        _ = try await kernel.call(Methods.standbySet, Standby(standby: false))
        #expect(await until { (store.activeSinceMs ?? 0) > began })
        #expect(store.startedAtMs == began)
    }

    @Test func homeReadsTheInsightWhileShown() async {
        let kernel = SampleKernel()
        let store = KernelStore(connection: kernel)
        store.start()
        #expect(await until { store.runtime != nil })
        #expect(store.startedAtMs != nil)
        let model = WindowModel(store: store)
        model.attach()
        #expect(await until { model.outbounds != nil && model.services != nil && !model.timeline.isEmpty })
        if case .rows(let rows, _) = HomeLayers.nodes(model.homeInput()) {
            #expect(rows.first?.id == "proxy›tokyo-naive")
        } else {
            Issue.record("no rows")
        }
        model.detach()
    }

    @Test func aNameElsewhereInTheAppOpensItsConnectionsAndTheOtherPageLetsThemGo() async {
        let store = KernelStore(connection: SampleKernel())
        store.start()
        #expect(await until { store.runtime != nil })
        let model = WindowModel(store: store)
        model.attach()
        defer { model.insightMode = .links; model.detach() }
        model.openInsight(.init(.node, "tokyo-snell6"))
        #expect(model.page == .insight && model.insightMode == .links && model.showsConnections)
        #expect(model.links.filters.map(\.id) == [.exit("tokyo-snell6")] && model.links.axis == .exit)
        #expect(await until { model.connections?.loaded == true })
        model.openActiveConnections()
        #expect(model.links.filters.isEmpty && model.flowGroups?.scope == .all)
        // The other page keeps no list, and is the one the next window opens on.
        model.visit(.discoveries)
        #expect(model.connections == nil && model.flowGroups == nil)
        #expect(WindowModel.lastInsightMode == .discoveries)
        model.visit(.links)
        #expect(model.connections != nil && model.flowGroups != nil)
        model.page = .rules
        #expect(model.connections == nil)
        #expect(WindowModel.lastInsightMode == .links)
    }

    @Test func theTrafficRangeIsKeptForTheNextWindow() {
        let store = KernelStore(connection: SampleKernel())
        let model = WindowModel(store: store)
        model.range = .day
        model.page = .rules
        model.page = .overview
        #expect(model.range == .day)
        // A new window, as after closing it or restarting the app.
        #expect(WindowModel(store: store).range == .day)
        // Leave the default for the other tests.
        model.range = .minute
        #expect(WindowModel.lastRange == .minute)
    }

    @Test func snapshotReconcilesQueuedFlowEvents() async throws {
        let kernel = SampleKernel()
        let model = ConnectionsModel(store: KernelStore(connection: kernel))
        let flow = try #require(kernel.response(Methods.flowsList.name, as: FlowList.self)?.flows.first { $0.id == 100 })
        model.opened(FlowRowTests().flow(999))
        model.opened(flow)
        model.closed(FlowEnd(downloadedBytes: 17, id: flow.id, reason: .completed, route: flow.route, uploadedBytes: 2))
        await model.load()
        #expect(model.rows.filter { $0.id == 999 && $0.kind == .active }.count == 1)
        #expect(model.rows.filter { $0.id == 100 }.count == 1)
        #expect(model.rows.contains { $0.id == 100 && $0.kind == .ended && $0.downloaded == 17 })
    }

    @Test func closeOnlyDisplayedProxyMembers() async throws {
        let kernel = SampleKernel()
        var config = try #require(kernel.response(Methods.configGet.name, as: ConfigView.self))
        config.config = try JSONDecoder().decode(JSONValue.self, from: Data(#"""
        {"nodes":[{"name":"a","type":"direct"},{"name":"b","type":"direct"},{"name":"real","type":"socks"}],
         "endpoints":[{"name":"wg","type":"wireguard"}]}
        """#.utf8))
        kernel.respond(Methods.configGet.name, with: config)
        kernel.respond(Methods.flowsClose.name, with: Closed(closed: 1))
        let names = ["a", "b", "wg", "real", "real", "missing", "real"]
        let flows = names.enumerated().map { i, name in
            Flow(destination: "example.org:443", generation: i == 6 ? 51 : 52, id: 1001 + UInt64(i),
                 inbound: "tun", network: .tcp, route: RouteSummary(outbound: name, reason: "final"),
                 source: "127.0.0.1:2345", startedMs: 1000)
        }
        kernel.respond(Methods.flowsList.name, with: FlowList(flows: flows, total: UInt64(flows.count)))
        let store = KernelStore(connection: kernel)
        store.start()
        #expect(await until { store.flowGeneration == 52 })
        let model = ConnectionsModel(store: store)
        model.filter.onlyActive = true
        await model.load()
        model.route = .direct
        #expect(Set(model.visible.map(\.id)) == [1001, 1002])
        model.route = .endpoint
        #expect(model.visible.map(\.id) == [1003])
        model.route = .unknown
        #expect(Set(model.visible.map(\.id)) == [1006, 1007])
        model.route = .proxy
        model.merge = false
        model.selection = Set(model.rows.filter { [1001, 1003, 1004, 1005].contains($0.id) }.map(\.record))
        #expect(Set(model.selectedRows.map(\.id)) == [1004, 1005])
        model.merge = true
        let captured = model.display()
        #expect(captured.count == 1 && captured.first?.count == 2)
        model.close(captured)
        #expect(await until { kernel.calls.filter { $0 == "flows.close" }.count == 2 })
        let ids = try kernel.sent.filter { $0.method == "flows.close" }.map {
            try JSONDecoder().decode([String: [String: UInt64]].self, from: Data($0.params.utf8))["selection"]?["flow_id"]
        }
        #expect(Set(ids.compactMap { $0 }) == [1004, 1005])
        model.disconnected()
        #expect(model.selectedRows.isEmpty && model.live.isEmpty)
        // The new kernel may reuse every ID and start time.
        await model.load()
        #expect(model.display().first?.count == 2)
        model.close(captured)
        await Task.yield()
        #expect(kernel.calls.filter { $0 == "flows.close" }.count == 2)
    }

    @Test func connectionsSubscribeWhileShown() async throws {
        let kernel = SampleKernel()
        let store = KernelStore(connection: kernel)
        // Finish the opening reload before sending events absent from its snapshot.
        store.setDemand("startup", true)
        store.start()
        try #require(await until { !store.seconds.isEmpty })
        store.setDemand("startup", false)
        let model = WindowModel(store: store)
        model.attach()
        #expect(model.connections == nil)
        model.page = .connections
        let conns = try! #require(model.connections)
        // One table: the 8 active ones, the busiest first, then the 4 ended and 3 refused.
        #expect(await until { conns.rows.count == 15 && kernel.subscriptions.last?.contains(.flowOpened) == true })
        #expect(conns.rows.prefix(8).allSatisfy { $0.kind == .active } && conns.rows.dropFirst(8).allSatisfy { $0.kind != .active })
        #expect(conns.rows.first?.id == 100)
        // Per-flow traffic only for this page.
        #expect(kernel.subscriptions.last?.contains(.traffic) == true)
        // Events and traffic land in the rows.
        kernel.push(.flowOpened(Flow(destination: "192.0.2.9:443", domain: "new.example.com", generation: 52, id: 999, inbound: "mixed-in", network: .tcp, route: RouteSummary(outbound: "direct", reason: "final"), source: "127.0.0.1:1")))
        #expect(await until { conns.rows.contains { $0.id == 999 && $0.kind == .active } })
        // The busiest moves to the top after a few seconds of traffic.
        for t in 1...UInt64(ConnectionsModel.reorderEvery) {
            kernel.push(.traffic(TrafficSample(flows: [FlowTraffic(downloadRate: 50_000_000, downloadedBytes: 5 * t, id: 999, uploadRate: 0, uploadedBytes: 0)], point: TrafficPoint(downloadedBytes: 5, intervalMs: 1000, timeMs: t, uploadedBytes: 0))))
        }
        #expect(await until { conns.rows.first?.id == 999 && conns.rows.first?.downRate == 50_000_000 })
        // Ending, it stays, faded below the active ones.
        kernel.push(.flowClosed(FlowEnd(downloadedBytes: 5, id: 999, reason: .completed, route: RouteSummary(outbound: "direct", reason: "final"), uploadedBytes: 0)))
        try #require(await until { conns.rows.first { $0.id == 999 }?.kind == .ended })
        #expect(conns.rows.firstIndex { $0.id == 999 }! >= conns.rows.lastIndex { $0.kind == .active }!)
        // The filter menu narrows it.
        conns.filter.onlyFailed = true
        #expect(conns.visible.map(\.row.id) == [300, 202, 301, 302])
        conns.filter = .init(onlyActive: true)
        #expect(conns.visible.allSatisfy { $0.row.kind == .active })
        conns.filter = .init()
        // Selecting one explains it and makes it the menu bar's "this".
        conns.selection = Set(conns.rows.filter { $0.id == 100 }.map(\.record))
        #expect(await until { conns.explanation?.matched?.name == "example sites" })
        #expect(store.focusedFlow?.host == "www.example.com")
        conns.beginReroute(store.focusedFlow!)
        #expect(conns.reroute?.outbound == "direct")
        // In front of the rule that routes it ("example sites", rule 1 of the sample).
        #expect(await until { conns.reroute?.position == .before(1) })
        #expect(conns.reroute?.scope == .exact)
        conns.commitReroute(conns.reroute!)
        #expect(await until { kernel.calls.contains("overlay.add") })
        // The table of the active ones does not keep another list's ended row from a rule.
        conns.filter = .init(onlyActive: true)
        let ended = try! #require(conns.live.first { $0.row.kind == .ended && $0.row.targetAddress != nil }?.row)
        conns.beginReroute(ended)
        #expect(conns.reroute?.host == ended.host && store.actionError == nil)
        conns.reroute = nil
        conns.filter = .init()
        // Leaving the page drops its data and subscription.
        model.page = .logs
        #expect(model.connections == nil && store.focusedFlow == nil)
        #expect(await until { kernel.subscriptions.last?.contains(.flowOpened) == false && kernel.subscriptions.last?.contains(.log) == true })
        #expect(kernel.subscriptions.last?.contains(.traffic) == false)
        let logs = try! #require(model.logs)
        #expect(await until { logs.entries.count == 26 })
        kernel.push(.log(LogEntry(level: .debug, message: "noise", seq: 100, timeMs: 1)))
        #expect(await until { logs.entries.count == 27 })
        logs.least = .info
        #expect(logs.matching.count == 26)  // debug is below the shown level
        logs.least = nil
        logs.search = "tailscale"
        #expect(logs.matching.count == 1)
        // The Mac's events: every sample line is one the kernel writes, read as an event,
        // but the control port's, which stays as it is.
        logs.search = ""
        #expect(logs.matching.filter { $0.1.kind == .other }.map(\.0.message) == ["control: HTTP port 9090: address in use; keeping the current certificate", "noise"])
        model.detach()
        #expect(await until { kernel.subscriptions.last?.contains(.log) == false })
    }
}
@Suite struct ConfigContentsTests {
    @Test func jsoncParsesAndCounts() throws {
        let text = """
            // a comment
            {
              "nodes": [
                { "type": "direct", "name": "direct" }, // trailing
                { "type": "naive", "name": "n", "server": "a//b" },
              ],
              "groups": [{ "name": "g", "members": ["n",], },],
              "endpoints": [{ "type": "tailscale", "name": "ts" }],
              /* block */ "rules": [{ "to": "n" }], "final": "g",
            }
            """
        let v = try #require(ConfigText.parse(text))
        let c = ConfigText.contents(v, catalog: Catalog(schema: SampleKernel.schema))
        #expect(c.nodes == 1 && c.groups == 1 && c.endpoints == 1 && c.rules == 1)
        #expect(v["nodes"]?.arrayValue?[1]["server"]?.stringValue == "a//b")
    }
}

@MainActor @Suite struct ConfigProblemTests {
    @Test func kernelProblemsBecomeLines() {
        let msg = "/etc/rivulet/config.jsonc:4:5: /outbounds/1: invalid type: number, expected a string\n/etc/rivulet/config.jsonc:1:1: /route/final: explicit final required\n/etc/rivulet/config.jsonc is invalid (2 problems)"
        let p = ConfigText.problems(msg)
        #expect(p.map(\.line) == [4, 1] && p[0].column == 5)
        #expect(p[0].message == "/outbounds/1: invalid type: number, expected a string")
        #expect(ConfigText.problems("connection refused").map(\.message) == ["connection refused"])
        // Over the wire the places come beside a message that says nothing.
        let wire = RpcError(
            code: ErrorCode.invalidConfig,
            data: .object(["diagnostics": .array([.object([
                "line": .number(4), "column": .number(5), "path": .string("/nodes/1"), "message": .string("missing type"),
            ])])]),
            message: "Invalid configuration", reasonCode: .rpcInvalidConfig)
        #expect(ConfigText.problems(wire).map(\.line) == [4] && ConfigText.problems(wire)[0].message == "/nodes/1: missing type")
        let coded = RpcError(
            code: ErrorCode.invalidConfig,
            data: .object(["diagnostics": .array([.object([
                "line": .number(4), "column": .number(5), "path": .string("/nodes/1/typ"), "message": .string("unknown field"),
                "code": .string("config.unknown_field"),
                "params": .object(["path": .string("/nodes/1/typ"), "line": .number(4), "column": .number(5)]),
            ])])]),
            message: "Invalid configuration", reasonCode: .rpcInvalidConfig)
        #expect(ConfigText.problems(coded)[0].message == "不认识的设置 · /nodes/1/typ" && ConfigText.problems(coded)[0].help == "/nodes/1/typ: unknown field")
        #expect(coded.reasonText == "配置无效：第 4 行 · 不认识的设置 · /nodes/1/typ")
    }
}

@Suite struct SettingsPageTests {
    /// Settings are a page of the main window: in the sidebar's order, last.
    @Test func settingsIsTheLastPage() {
        #expect(Page.allCases.last == .settings && Page.settings.title == "设置")
    }
}

@Suite struct FlowMergeTests {
    func row(_ id: UInt64, _ dest: String, outbound: String = "proxy", reason: String = "final", down: UInt64 = 0) -> FlowRow {
        var r = FlowRow(flow: Flow(destination: dest, generation: 1, id: id, inbound: "in", network: .udp, route: RouteSummary(outbound: outbound, reason: reason), source: "s"))
        r.downloaded = down
        return r
    }

    @Test func sameTargetsBecomeOneRow() {
        let rows = [row(3, "206.197.76.123:123", down: 10), row(2, "1.1.1.1:53"), row(1, "206.197.76.123:123", down: 5)]
        let merged = FlowMerge.merge(rows)
        #expect(merged.map(\.id) == [3, 2])
        #expect(merged[0].count == 2 && merged[0].members == [3, 1] && merged[0].downloaded == 15)
        // Another way out is another row.
        #expect(FlowMerge.merge([row(1, "a:1"), row(2, "a:1", outbound: "direct")]).count == 2)
        // So is another rule, as after a configuration change.
        #expect(FlowMerge.merge([row(1, "a:1", reason: "rule 3"), row(2, "a:1", reason: "rule 4")]).count == 2)
    }

    @Test func anEndedConnectionIsExplainedNowAndSaysWhenItWentElsewhere() {
        let ended = FlowRow(
            flow: Flow(
                destination: "fpinit.itunes.apple.com:443", domain: "fpinit.itunes.apple.com", end: FlowEndInfo(code: .flowCompleted, reason: .completed),
                endedMs: 2, generation: 1, id: 1, inbound: "in", network: .udp,
                route: RouteSummary(outbound: "direct", reason: "rule 3"), source: "s", state: .closed))
        #expect(ended.kind == .ended && ended.rule == "规则 3")
        func explained(_ rule: Int, _ outbound: String) -> Explanation {
            Explanation(
                record: .object([
                    "destination": .string("fpinit.itunes.apple.com:443"),
                    "route": .object(["outbound": .string(outbound)]),
                    "trace": .object([
                        "decision": .object(["rule": .number(Double(rule))]),
                        "events": .array([.object(["event": .string("rule"), "rule": .number(Double(rule)), "result": .string("matched")])]),
                    ]),
                ]), rules: [])
        }
        // The kernel's `rule 3` is the third rule, index 2: the same as now.
        #expect(explained(2, "direct").nowGoes(ended) == nil)
        #expect(explained(0, "proxy").nowGoes(ended) == "现在会走 proxy")
        // An open one is explained as it is.
        #expect(explained(0, "proxy").nowGoes(FlowRow(flow: Flow(
            destination: "a:1", generation: 1, id: 2, inbound: "in", network: .tcp,
            route: RouteSummary(outbound: "direct", reason: "rule 3"), source: "s"))) == nil)
    }

    @Test func routeFilterAndLabels() {
        let proxied = row(1, "a:1")
        let direct = row(2, "b:1", outbound: "direct")
        #expect(RouteFilter.proxy.admits(proxied, role: .node) && !RouteFilter.proxy.admits(direct, role: .direct))
        #expect(RouteFilter.direct.admits(direct, role: .direct))
        #expect(RouteFilter.endpoint.admits(proxied, role: .endpoint))
        #expect(RouteFilter.unknown.admits(proxied, role: nil))
        #expect(!RouteFilter.proxy.admits(proxied, role: nil))
        #expect(!RouteFilter.proxy.admits(proxied, role: .group))
        #expect(!RouteFilter.proxy.admits(proxied, role: .endpoint))
        var rejected = proxied
        rejected.kind = .rejected
        #expect(RouteFilter.rejected.admits(rejected, role: .node))
        #expect(!RouteFilter.proxy.admits(rejected, role: .node))
        #expect(direct.routeLabel == "直连" && proxied.routeLabel == "proxy")
        var app = proxied
        app.process = "/Applications/Safari.app/Contents/MacOS/Safari"
        #expect(app.app == "Safari")
        app.process = "/usr/bin/curl"
        #expect(app.app == "curl")
    }
}

