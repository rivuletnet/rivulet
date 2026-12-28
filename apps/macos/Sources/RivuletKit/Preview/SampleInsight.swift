import Foundation
import RivuletControl

/// The insight page's sample cases, for screenshots and tests. Each starts from a home
/// case (`HomeScenario`) and says what the page opens on.
public enum InsightScenario: String, CaseIterable, Sendable {
    /// All as usual; the page on 最近, an inference that has ended in the timeline.
    case calm
    /// A node inferred slower: the page opens on it, a manual group can switch.
    case node
    /// The local network slower: the page opens on the network.
    case local
    /// A service failing more through one outbound, faster through another.
    case service
    /// IPv6 remembered unreachable on this network, the network chosen.
    case ipv6
    /// Just started: the references are still building up.
    case fresh
    /// A site nothing went to, tested from the search.
    case test
    /// Many nodes and services in the list.
    case many
    /// A failed visit, a retry and a sibling sharing one registrable domain.
    case activity

    var home: HomeScenario {
        switch self {
        case .calm, .node, .test, .many, .activity: .rule
        case .local: .local
        case .service, .ipv6: .edge
        case .fresh: .fresh
        }
    }
}

extension SampleKernel {
    /// The site the test case searches for.
    public static let insightTestTarget = "new.example.org"

    /// The sites the many case shows besides the home's, for fetching their icons.
    static let manyServices = [
        "spotify.com", "reddit.com", "wikipedia.org", "discord.com", "telegram.org", "slack.com", "zoom.us", "notion.so", "figma.com", "dropbox.com", "steampowered.com",
        "twitch.tv", "amazon.com", "microsoft.com", "chatgpt.com", "cloudflare.com", "stackoverflow.com", "medium.com", "instagram.com", "whatsapp.com",
        "linkedin.com", "pinterest.com", "douban.com", "zhihu.com", "weibo.com", "python.org", "rust-lang.org", "docker.com", "vercel.com", "heroku.com",
    ]

    /// Answers as in `scenario` from now on.
    public func showInsight(_ scenario: InsightScenario, now: Date = Date()) {
        showHome(scenario.home, now: now)
        let current: [String: any Sendable] = lock.withLock { responses }
        for (method, value) in Self.insight(scenario, base: current, now: now) {
            respond(method, with: value)
        }
        if scenario == .activity {
            // The replay uses the new rule, unlike the earlier failure.
            if var config = current[Methods.configGet.name] as? ConfigView, case .object(var fields) = config.config {
                fields["rules"] = .array([.object([
                    "name": .string("搜索"), "domain": .array([.string("www.google.com")]), "to": .string("tokyo-naive"),
                ])])
                config.config = .object(fields)
                respond(Methods.configGet.name, with: config)
            }
            respond(Methods.routeExplain.name, with: JSONValue.object([
                "destination": .string("www.google.com:443"),
                "route": .object(["outbound": .string("tokyo-naive")]),
                "trace": .object(["events": .array([.object([
                    "event": .string("rule"), "rule": .number(0), "result": .string("matched"), "name": .string("搜索"),
                ])])]),
            ]))
        }
    }

    static func insight(_ scenario: InsightScenario, base: [String: any Sendable], now: Date) -> [String: any Sendable] {
        let nowMs = UInt64(now.timeIntervalSince1970 * 1000)
        var outbounds = (base[Methods.insightOutbounds.name] as? InsightOutbounds)?.outbounds ?? []
        var services = base[Methods.insightServices.name] as? InsightServices
        var rows = services?.rows ?? []
        var findings = (base[Methods.insightFindings.name] as? InsightFindings)?.findings ?? []
        var timeline = (base[Methods.insightTimeline.name] as? InsightTimeline)?.entries ?? []
        var conclusions = base[Methods.conclusionsList.name] as? [Conclusion] ?? []
        let net = homeNetwork.id
        func entry(_ minutesAgo: Double, _ payload: Event.Payload, endedAgo: Double? = nil) -> TimelineEntry {
            TimelineEntry(
                atMs: nowMs - UInt64(minutesAgo * 60_000), ended: endedAgo == nil ? nil : .recovered,
                endedMs: endedAgo.map { nowMs - UInt64($0 * 60_000) }, event: Event(payload: payload), level: level(payload), networkId: net)
        }
        /// Without the conclusions' own entries: a case puts back the ones it keeps.
        func dropConclusions() {
            timeline = timeline.filter {
                switch $0.event.payload {
                case .conclusionStarted, .conclusionUpdated, .conclusionEnded: false
                default: true
                }
            }
        }
        func key(_ service: String, _ outbound: String) -> InsightKey {
            InsightKey(family: .ipv4, kind: .domain, name: service, network: net, outbound: outbound, transport: .tcp)
        }
        func row(_ name: String, via outbound: String, flows: UInt64, failed: UInt64 = 0, _ stages: [(InsightStage, Double, Double?)]) -> InsightRow {
            InsightRow(
                counts: InsightCounts(downloadedBytes: flows * 3 << 20, failed: failed, flows: flows, uploadedBytes: flows << 18),
                domain: name, failureRate: Double(failed) / Double(max(flows, 1)), key: key(name, outbound),
                referenceFailureRate: 0.01,
                stages: stages.map { s, m, r in
                    InsightStageSummary(
                        medianMs: m, p90Ms: m * 1.7, reference: r.map { InsightReference(medianMs: $0, p90Ms: $0 * 1.6, samples: 400) },
                        samples: flows, stage: s)
                })
        }
        var flows: [Flow] = []
        func flow(_ id: UInt64, _ host: String, _ outbound: String, minutesAgo: Double, ended: Bool = false, bytes: UInt64) {
            flows.append(
                Flow(
                    destination: "\(host):443", destinationFamily: .ipv4, domain: host, domainSource: .request, downloadRate: ended ? 0 : bytes / 40,
                    downloadedBytes: bytes, end: ended ? FlowEndInfo(code: .flowCompleted, reason: .completed) : nil,
                    endedMs: ended ? nowMs - UInt64(minutesAgo * 30_000) : nil, generation: 52, id: id, inbound: "mixed-in",
                    network: .tcp, networkId: net, registrableDomain: host.split(separator: ".").suffix(2).joined(separator: "."),
                    route: RouteSummary(outbound: outbound, reason: "rule 3 (example sites)", selectors: []),
                    source: "127.0.0.1:\(54000 + id)", startedMs: nowMs - UInt64(minutesAgo * 60_000), state: ended ? .closed : .established,
                    uploadedBytes: bytes / 30))
        }

        switch scenario {
        case .activity:
            let host = "www.google.com"
            let mail = "mail.google.com"
            let unknown = "status.tiny.example"
            var quality = row("google.com", via: "hk-naive", flows: 1, failed: 1, [])
            quality.key.kind = .domain
            quality.domain = "google.com"
            quality.counts.downloadedBytes = 0
            quality.counts.uploadedBytes = 0
            quality.counts.failures = [.init(flows: 1, stage: .connect)]
            rows = [quality]
            findings = []
            services?.sites = []
            services?.activity = [
                InsightActivity(domain: mail, lastActiveMs: nowMs - 1_000, registrableDomain: "google.com", reused: true, routingMs: 0.4, state: "active"),
                InsightActivity(domain: unknown, failure: .resolve, lastActiveMs: nowMs - 2_000, registrableDomain: "tiny.example", state: "failed"),
                InsightActivity(connectMs: 118, domain: host, lastActiveMs: nowMs - 3_000, registrableDomain: "google.com", routingMs: 1.2, state: "active"),
                InsightActivity(connectMs: 32, domain: "cdn.tiny.example", lastActiveMs: nowMs - 6_000, registrableDomain: "tiny.example", routingMs: 0.2, state: "closed"),
            ]
            flow(801, host, "hk-naive", minutesAgo: 1, ended: true, bytes: 0)
            flows[0].generation = 51
            flows[0].route.reason = "rule 3 (海外)"
            flows[0].end = FlowEndInfo(code: .outboundTimeout, reason: .error)
            var timing = FlowTiming(failedStage: .connect, resolveMs: 5.2)
            timing.routingMs = 26.8
            timing.routeDnsMs = 23.4
            flows[0].timing = timing
            flow(802, host, "tokyo-naive", minutesAgo: 0.05, bytes: 18_400)
            flows[1].route.reason = "rule 1 (搜索)"
            flows[1].timing = FlowTiming(connectMs: 118, routingMs: 1.2)
            flow(803, mail, "sg-naive", minutesAgo: 2, bytes: 120_000)
            flows[2].timing = FlowTiming(reused: true, routingMs: 0.4)
            flow(806, unknown, "hk-naive", minutesAgo: 0.08, ended: true, bytes: 0)
            flows[3].end = FlowEndInfo(reason: .error)
            flows[3].timing = FlowTiming(failedStage: .resolve)
            flow(807, "cdn.tiny.example", "sg-naive", minutesAgo: 0.2, ended: true, bytes: 18_000)
            flows[4].timing = FlowTiming(connectMs: 32, routingMs: 0.2)
        case .calm, .test:
            // Back to usual: every figure at its reference, nothing inferred now; the
            // node's slow spell earlier has ended.
            func calm(_ s: InsightOutboundStage?) -> InsightOutboundStage? {
                guard var s, let r = s.reference?.medianMs else { return s }
                s.medianMs = r * 1.03
                s.p90Ms = r * 1.6
                return s
            }
            outbounds = outbounds.map { o in
                var o = o
                o.nodeRtt = calm(o.nodeRtt)
                o.connect = calm(o.connect)
                o.states = nil
                return o
            }
            rows = rows.map { r in
                var r = r
                r.states = nil
                r.slowerStages = nil
                r.stages = r.stages.map { s in
                    var s = s
                    if let m = s.reference?.medianMs { s.medianMs = m * 1.03 }
                    return s
                }
                return r
            }
            if var f = findings.first {
                f.sinceMs = nowMs - 51 * 60_000
                f.windowStartMs = f.sinceMs - 10 * 60_000
                f.evidence[0].sinceMs = f.sinceMs
                f.evidence[0].slower = [
                    InsightSlowStage(medianMs: 190, referenceMedianMs: 74, referenceP90Ms: 110, samples: 42, stage: .nodeRtt)
                ]
                f.slowerStages = [.nodeRtt]
                timeline = timeline.filter {
                    if case .insightFindingStarted = $0.event.payload { return false }
                    return true
                }
                timeline.append(entry(46, .insightFindingStarted(f)))
                f.ended = .recovered
                f.evidence[0].slower = nil
                f.slowerStages = nil
                timeline.append(entry(31, .insightFindingEnded(f)))
                if var c = conclusions.first {
                    c.sinceMs = nowMs - 46 * 60_000
                    dropConclusions()
                    timeline.append(entry(46, .conclusionStarted(c), endedAgo: 31))
                }
                timeline.sort { $0.atMs < $1.atMs }
            }
            findings = []
            conclusions = []
        case .node, .local, .fresh:
            break
        case .service:
            // Netflix failing more through sg-naive, without a common cause; through
            // tokyo-naive it is fine.
            outbounds = outbounds.map { o in
                var o = o
                o.states = nil
                return o
            }
            outbounds.insert(
                InsightOutbound(
                    connect: InsightOutboundStage(medianMs: 152, p90Ms: 240, reference: InsightReference(medianMs: 150, p10Ms: 120, p90Ms: 240, samples: 640), samples: 60),
                    nodeRtt: InsightOutboundStage(medianMs: 76, p90Ms: 120, reference: InsightReference(medianMs: 74, p10Ms: 60, p90Ms: 118, samples: 640), samples: 60),
                    outbound: "tokyo-naive",
                    routes: [InsightOutboundRoute(group: "streaming", tcp: InsightCarried(downBytes: 90 << 20, flows: 40, open: 2, upBytes: 4 << 20), udp: InsightCarried(downBytes: 0, flows: 0, open: 0, upBytes: 0))],
                    rttSource: .session, tcp: InsightCarried(downBytes: 90 << 20, flows: 40, open: 2, upBytes: 4 << 20),
                    udp: InsightCarried(downBytes: 0, flows: 0, open: 0, upBytes: 0)), at: 1)
            rows.append(row("netflix.com", via: "tokyo-naive", flows: 40, [(.connect, 152, 150), (.nodeRtt, 76, 74), (.site, 14, 13), (.firstDownload, 190, 186)]))
            if var f = findings.first {
                f.cause = nil
                f.evidence = [
                    InsightEvidence(
                        failureRate: 0.22, failures: [InsightFailures(flows: 46, stage: .confirm)], flows: 210, key: key("netflix.com", "sg-naive"),
                        referenceFailureRate: 0.01, sinceMs: f.sinceMs, states: [.failingMore])
                ]
                f.failureStages = [.confirm]
                findings = [f]
                timeline = timeline.map { e in
                    if case .insightFindingStarted = e.event.payload { return entry(Double(nowMs - e.atMs) / 60_000, .insightFindingStarted(f)) }
                    return e
                }
                let down = Conclusion(
                    args: ["service": "netflix.com", "network": net, "outbounds": "sg-naive", "failure_rate": "0.22"],
                    evidence: ConclusionEvidence(count: 46, firstMs: f.sinceMs, lastMs: nowMs - 60_000), key: "service_down:site:netflix.com",
                    kind: .serviceDown, level: .tellsWhy, object: ConclusionObject(kind: .site, name: "netflix.com"), scope: .device, sinceMs: f.sinceMs,
                    text: "conclusion.service_down")
                dropConclusions()
                conclusions = conclusions.filter { $0.level == .handled } + [down]
                timeline.append(entry(Double(nowMs - f.sinceMs) / 60_000, .conclusionStarted(down)))
            }
            // Earlier, the same service was slow via another outbound.
            let startMs = nowMs - 40 * 60_000
            let measurement = InsightSlowStage(medianMs: 210, referenceMedianMs: 74,
                referenceP90Ms: 118, samples: 36, stage: .nodeRtt)
            let evidence = InsightEvidence(failureRate: 0, flows: 54, key: key("netflix.com", "tokyo-naive"),
                sinceMs: startMs, slower: [measurement], states: [.slower])
            var earlier = InsightFinding(evidence: [evidence], network: net, sinceMs: startMs, slowerStages: [.nodeRtt],
                states: [.slower], windowStartMs: startMs - 10 * 60_000)
            timeline.append(entry(35, .insightFindingStarted(earlier)))
            timeline.append(entry(30, .groupSwitched(GroupSwitch(group: "streaming", member: "sg-naive",
                network: .tcp, previous: "tokyo-naive", reason: .failure))))
            earlier.ended = .recovered
            earlier.evidence[0].slower = nil
            earlier.slowerStages = nil
            timeline.append(entry(20, .insightFindingEnded(earlier)))
            let slow = Conclusion(
                args: ["outbound": "tokyo-naive", "group": "streaming", "states": "slower", "stage": "node_rtt", "median_ms": "210", "reference_median_ms": "74"],
                evidence: ConclusionEvidence(count: 36, firstMs: startMs, lastMs: nowMs - 20 * 60_000), key: "node_slow:node:tokyo-naive",
                kind: .nodeSlow, level: .tellsWhy, object: ConclusionObject(kind: .node, name: "tokyo-naive"), scope: .device, sinceMs: startMs,
                text: "conclusion.node_slow")
            timeline.append(entry(40, .conclusionStarted(slow), endedAgo: 20))
            timeline.sort { $0.atMs < $1.atMs }
            flow(404, "www.netflix.com", "tokyo-naive", minutesAgo: 80, ended: true, bytes: 960_000)
            flow(400, "www.netflix.com", "sg-naive", minutesAgo: 2, bytes: 18_000_000)
            flow(401, "assets.nflxext.com", "sg-naive", minutesAgo: 3, ended: true, bytes: 2_400_000)
            flow(402, "ipv4-c001.nflxvideo.net", "sg-naive", minutesAgo: 4, ended: true, bytes: 0)
            flow(403, "www.netflix.com", "tokyo-naive", minutesAgo: 6, ended: true, bytes: 9_800_000)
        case .ipv6:
            // Nothing inferred; what the network remembers is the point.
            outbounds = outbounds.map { o in
                var o = o
                o.states = nil
                return o
            }
            rows = rows.map { r in
                var r = r
                r.states = nil
                return r
            }
            findings = []
            // Only what the network remembers holds.
            conclusions = conclusions.filter { $0.kind == .ipv6Unreachable }
            timeline = timeline.filter {
                switch $0.event.payload {
                case .insightFindingStarted: return false
                case .conclusionStarted(let c): return c.kind == .ipv6Unreachable
                default: return true
                }
            }
        case .many:
            // Fourteen nodes and some thirty services more, most of them quiet.
            // None of them a name the base already has.
            let nodes = ["osaka", "sg", "tw", "us-west", "us-east", "uk", "de", "fr", "nl", "kr", "au", "ca", "in", "br"]
            for (i, n) in nodes.enumerated() {
                let rtt = 40 + Double(i * 17 % 160)
                let flows = UInt64(120 - i * 7)
                outbounds.append(
                    InsightOutbound(
                        connect: InsightOutboundStage(medianMs: rtt * 2, p90Ms: rtt * 3.2, reference: InsightReference(medianMs: rtt * 2, p10Ms: rtt * 1.6, p90Ms: rtt * 3, samples: 300), samples: flows),
                        nodeRtt: InsightOutboundStage(medianMs: rtt, p90Ms: rtt * 1.6, reference: InsightReference(medianMs: rtt * 0.98, p10Ms: rtt * 0.8, p90Ms: rtt * 1.5, samples: 300), samples: flows),
                        outbound: "\(n)-naive",
                        routes: [InsightOutboundRoute(group: "auto", tcp: InsightCarried(downBytes: flows << 20, flows: flows, open: 2, upBytes: flows << 16), udp: InsightCarried(downBytes: 0, flows: 0, open: 0, upBytes: 0))],
                        rttSource: .session, tcp: InsightCarried(downBytes: flows << 20, flows: flows, open: 2, upBytes: flows << 16),
                        udp: InsightCarried(downBytes: 0, flows: 0, open: 0, upBytes: 0)))
            }
            let known = Set(rows.map(\.key.name))
            for (i, name) in manyServices.enumerated() where !known.contains(name) {
                let node = "\(nodes[i % nodes.count])-naive"
                let rtt = 40 + Double((i % nodes.count) * 17 % 160)
                let site = 8 + Double(i * 13 % 90)
                rows.append(
                    row(name, via: node, flows: UInt64(90 - i * 2), [(.connect, rtt * 2, rtt * 2), (.nodeRtt, rtt, rtt), (.site, site, site), (.firstDownload, rtt * 2 + site, rtt * 2 + site)]))
            }
        }
        if !flows.isEmpty {
            // Once each: the lists may hold them from an earlier showing.
            let ids = Set(flows.map(\.id))
            let active = ((base[Methods.flowsList.name] as? FlowList)?.flows ?? []).filter { !ids.contains($0.id) }
            let closed = ((base["flows.list.closed"] as? FlowList)?.flows ?? []).filter { !ids.contains($0.id) }
            for i in flows.indices { flows[i].app = "Safari" }
            if scenario != .activity {
                flows[0].transfer = FlowTransfer(down: .init(
                    slowdown: .init(afterBps: 1_310_720, beforeBps: 10_485_760, durationMs: 4200),
                    stallMs: 1640, stalls: 1))
            }
            let moreActive = flows.filter { $0.end == nil }
            let moreClosed = flows.filter { $0.end != nil }
            return output()
                .merging([
                    Methods.flowsList.name: FlowList(flows: moreActive + active, total: UInt64(moreActive.count + active.count)),
                    "flows.list.closed": FlowList(flows: moreClosed + closed, total: UInt64(moreClosed.count + closed.count)),
                ]) { _, b in b }
        }
        return output()

        func output() -> [String: any Sendable] {
            services?.rows = rows
            return [
                Methods.insightOutbounds.name: InsightOutbounds(atMs: nowMs, network: net, outbounds: outbounds),
                Methods.insightServices.name: services as any Sendable,
                Methods.insightFindings.name: InsightFindings(atMs: nowMs, findings: findings),
                Methods.insightTimeline.name: InsightTimeline(entries: timeline, sinceMs: nowMs - 3_600_000, untilMs: nowMs),
                Methods.conclusionsList.name: conclusions,
            ]
        }
    }
}
