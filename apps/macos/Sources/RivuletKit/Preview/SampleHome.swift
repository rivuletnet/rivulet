import Foundation
import RivuletControl

/// The home page's sample cases, for screenshots and tests: each sets what the kernel
/// answers for the network, the outbounds, the services, the findings and the timeline.
public enum HomeScenario: String, CaseIterable, Sendable {
    /// Rule mode: several groups, TCP and UDP on different members, more than three rows,
    /// an automatic group that just switched and a node inferred slower.
    case rule
    /// A manual group's failing node with a switch, a WireGuard endpoint through a group
    /// and an automatic group without traffic filled from its test; IPv6 remembered
    /// unreachable.
    case edge
    /// The local network inferred as the cause: marked on the network layer only.
    case local
    case global
    case direct
    /// Just started: nothing to compare with yet.
    case fresh
    /// As a Mac shows it: the Wi-Fi name unreadable, so the network named by its gateway;
    /// services by their catalog keys (their sites' own names stand in), one by its
    /// domain; nothing recent.
    case unnamed
    /// Every level at once: the shared conclusions sample (`ConclusionSample.current`, from
    /// `apps/fixtures/conclusions`) on a cellular network with its nodes and sites.
    case levels
}

extension SampleKernel {
    /// Answers as in `scenario` from now on.
    public func showHome(_ scenario: HomeScenario, now: Date = Date()) {
        let current: (RuntimeState?, DaemonInfo?) = lock.withLock {
            (responses[Methods.stateGet.name] as? RuntimeState, responses[Methods.daemonInfo.name] as? DaemonInfo)
        }
        for (method, value) in Self.home(scenario, state: current.0, info: current.1, now: now) {
            respond(method, with: value)
        }
    }

    /// The level the kernel gives each kind of event on the timeline.
    static func level(_ payload: Event.Payload) -> ConclusionLevel {
        switch payload {
        case .groupSwitched, .memoryReclaimed: .handled
        case .conclusionStarted(let c), .conclusionUpdated(let c): c.level
        case .conclusionEnded(let c): c.level
        case .insightFindingStarted, .insightFindingEnded, .latencyTested: .recordOnly
        default: .passing
        }
    }

    static let homeNetwork = NetworkIdentity(
        gateway: "192.168.31.1", id: "n-home", kind: .wifi, name: "家里", nameSource: .user, wifiName: "home-5g")

    static func home(
        _ scenario: HomeScenario, state: RuntimeState?, info: DaemonInfo?, now: Date, sample: ConclusionSample? = .current
    ) -> [String: any Sendable] {
        let nowMs = UInt64(now.timeIntervalSince1970 * 1000)
        // The levels case is on the shared sample's network.
        let net = scenario == .levels ? sample?.networkId ?? homeNetwork.id : homeNetwork.id
        let mb: UInt64 = 1 << 20

        func ref(_ median: Double?) -> InsightReference? {
            median.map { InsightReference(medianMs: $0, p90Ms: $0 * 1.6, samples: 640) }
        }
        func stage(_ median: Double, _ reference: Double?) -> InsightOutboundStage {
            InsightOutboundStage(medianMs: median, p90Ms: median * 1.7, reference: ref(reference), samples: 120)
        }
        func carried(_ flows: UInt64, _ open: UInt64, _ up: UInt64, _ down: UInt64) -> InsightCarried {
            InsightCarried(downBytes: down * mb, flows: flows, open: open, upBytes: up * mb)
        }
        let none = carried(0, 0, 0, 0)
        func outbound(
            _ tag: String, group: String?, tcp: InsightCarried = none, udp: InsightCarried = none, rtt: InsightOutboundStage? = nil,
            source: InsightRttSource? = nil, connect: InsightOutboundStage? = nil, states: [InsightState]? = nil, failed: UInt64 = 0
        ) -> InsightOutbound {
            InsightOutbound(
                connect: connect, ended: tcp.flows + udp.flows - tcp.open - udp.open, failed: failed, nodeRtt: rtt, outbound: tag,
                referenceFailureRate: 0.01, routes: [InsightOutboundRoute(group: group, tcp: tcp, udp: udp)],
                rttSource: source, states: states, tcp: tcp, udp: udp)
        }
        func service(
            _ name: String, via outbound: String, flows: UInt64, failed: UInt64 = 0, family: InsightFamily = .ipv4,
            _ stages: [(InsightStage, Double, Double?)], slower: [InsightStage] = [], states: [InsightState]? = nil
        ) -> InsightRow {
            InsightRow(
                counts: InsightCounts(downloadedBytes: flows * 3 * mb, failed: failed, flows: flows, uploadedBytes: flows * mb / 4),
                domain: name,
                failureRate: Double(failed) / Double(max(flows, 1)),
                key: InsightKey(family: family, kind: .domain, name: name, network: net, outbound: outbound, transport: .tcp),
                referenceFailureRate: 0.01, slowerStages: slower.isEmpty ? nil : slower,
                stages: stages.map { s, m, r in
                    InsightStageSummary(
                        medianMs: m, p90Ms: m * 1.7, reference: r.map { InsightReference(medianMs: $0, p90Ms: $0 * 1.6, samples: 400) },
                        samples: flows, stage: s)
                }, states: states)
        }
        func entry(_ minutesAgo: Double, _ payload: Event.Payload) -> TimelineEntry {
            TimelineEntry(atMs: nowMs - UInt64(minutesAgo * 60_000), event: Event(payload: payload), level: level(payload), networkId: net)
        }
        func conclusion(
            _ kind: ConclusionKind, _ object: ConclusionObjectKind, _ name: String, _ level: ConclusionLevel, scope: ConclusionScope = .device,
            args: [String: String], action: ConclusionAction? = nil, buttons: [ConclusionButton]? = nil, remembered: Bool? = nil, minutesAgo: Double
        ) -> Conclusion {
            let since = nowMs - UInt64(minutesAgo * 60_000)
            return Conclusion(
                action: action, args: args, buttons: buttons, evidence: ConclusionEvidence(count: 6, firstMs: since, lastMs: nowMs - 60_000),
                key: "\(kind.rawValue):\(object.rawValue):\(name)", kind: kind, level: level, object: ConclusionObject(kind: object, name: name),
                remembered: remembered, scope: scope, sinceMs: since, text: "conclusion.\(kind.rawValue)")
        }
        func finding(_ cause: InsightCause, states: [InsightState], slower: [InsightStage]?, outbound: String, minutesAgo: Double) -> InsightFinding {
            let since = nowMs - UInt64(minutesAgo * 60_000)
            return InsightFinding(
                cause: cause,
                evidence: [
                    InsightEvidence(
                        failureRate: 0.01, flows: 120,
                        key: InsightKey(family: .ipv4, kind: .domain, name: "youtube.com", network: net, outbound: outbound, transport: .tcp),
                        sinceMs: since, states: states)
                ], network: net, sinceMs: since, slowerStages: slower, states: states, windowStartMs: since - 12 * 60_000)
        }

        // What each case carries.
        var mode = "rule"
        var groups: [String: GroupStatus] = [:]
        var outbounds: [InsightOutbound] = []
        var rows: [InsightRow] = []
        var findings: [InsightFinding] = []
        var timeline: [TimelineEntry] = []
        var conclusions: [Conclusion] = []
        var started = nowMs - 5 * 3_600_000 - 12 * 60_000
        let direct = outbound("direct", group: nil, tcp: carried(2_310, 41, 96, 1_480), udp: carried(380, 6, 12, 64), connect: stage(17, 18))
        let directServices = [
            service("apple.com", via: "direct", flows: 420, [(.connect, 18, 18), (.tls, 22, 24), (.firstDownload, 64, 70)]),
            service("bilibili.com", via: "direct", flows: 360, [(.connect, 16, 17), (.tls, 20, 21), (.firstDownload, 88, 92)]),
        ]
        let arrived = entry(52, .networkChanged(NetworkChanged(change: .started, network: homeNetwork)))
        let applied = entry(21, .configApplied(ConfigChange(actor: "App", generation: 52)))

        switch scenario {
        case .rule, .unnamed:
            groups = [
                "proxy": GroupStatus(
                    inUse: true, kind: .selector, manual: true, members: ["tokyo-naive", "tokyo-snell6", "hk-naive", "sg-naive", "us-naive"],
                    tcp: "tokyo-naive", udp: "tokyo-snell6"),
                "auto": GroupStatus(inUse: true, kind: .urltest, lastProbeMs: nowMs - 60_000, manual: false, members: ["hk-naive", "sg-naive"], tcp: "hk-naive", udp: "hk-naive"),
            ]
            outbounds = [
                outbound(
                    "tokyo-naive", group: "proxy", tcp: carried(412, 18, 120, 1_720), rtt: stage(118, 74), source: .session,
                    connect: stage(236, 150), states: [.slower]),
                outbound("tokyo-snell6", group: "proxy", udp: carried(96, 4, 40, 210), rtt: stage(71, 70), source: .connect, connect: stage(72, 70)),
                outbound("sg-hysteria2", group: "streaming", tcp: carried(30, 2, 6, 610), udp: carried(60, 2, 8, 280), rtt: stage(96, 92), source: .session, connect: stage(98, 95)),
                outbound("hk-naive", group: "auto", tcp: carried(120, 6, 30, 380), rtt: stage(44, 46), source: .session, connect: stage(90, 92)),
                outbound("hk-ss", group: "games", udp: carried(40, 1, 20, 60), rtt: stage(41, 40), source: .connect, connect: stage(41, 40)),
                outbound("us-naive", group: nil, tcp: carried(12, 0, 1, 14), rtt: stage(182, 176), source: .connect, connect: stage(184, 176)),
                direct,
            ]
            rows = [
                service("youtube.com", via: "tokyo-naive", flows: 640, [(.connect, 236, 150), (.nodeRtt, 118, 74), (.site, 12, 11), (.firstDownload, 260, 170)],
                        slower: [.nodeRtt, .connect], states: [.slower]),
                service("github.com", via: "tokyo-naive", flows: 380, [(.connect, 230, 148), (.nodeRtt, 116, 75), (.site, 96, 92), (.firstDownload, 340, 300)],
                        slower: [.nodeRtt], states: [.slower]),
                service("google.com", via: "auto", flows: 300, family: .ipv6, [(.connect, 90, 92), (.nodeRtt, 44, 46), (.site, 8, 9), (.firstDownload, 120, 118)]),
            ] + directServices
            findings = [finding(InsightCause(kind: .outbound, outbound: "tokyo-naive"), states: [.slower], slower: [.nodeRtt, .connect], outbound: "tokyo-naive", minutesAgo: 6)]
            conclusions = [
                conclusion(
                    .nodeSlow, .node, "tokyo-naive", .tellsWhy,
                    args: ["outbound": "tokyo-naive", "group": "proxy", "states": "slower", "stage": "node_rtt", "median_ms": "118", "reference_median_ms": "74"],
                    buttons: [.openGroup], minutesAgo: 6)
            ]
            timeline = [
                arrived, applied,
                entry(6, .insightFindingStarted(findings[0])),
                entry(6, .conclusionStarted(conclusions[0])),
                entry(4, .groupSwitched(GroupSwitch(group: "auto", member: "hk-naive", network: .tcp, previous: "sg-naive", reason: .probe))),
            ]
        case .edge:
            groups = [
                "streaming": GroupStatus(inUse: true, kind: .selector, manual: true, members: ["sg-naive", "tokyo-naive", "hk-naive"], tcp: "sg-naive", udp: "sg-naive"),
                "office": GroupStatus(inUse: true, kind: .selector, manual: true, members: ["wg", "office-http"], tcp: "wg", udp: "wg"),
                "auto": GroupStatus(inUse: false, kind: .urltest, lastProbeMs: nowMs - 2 * 60_000, manual: false, members: ["hk-naive", "sg-naive"], tcp: "hk-naive", udp: "hk-naive"),
            ]
            outbounds = [
                outbound(
                    "sg-naive", group: "streaming", tcp: carried(220, 3, 20, 380), rtt: stage(320, 300), source: .connect, connect: stage(330, 305),
                    states: [.failingMore], failed: 46),
                outbound("wg", group: "office", tcp: carried(90, 8, 60, 140), udp: carried(30, 2, 4, 8)),
                direct,
            ]
            rows = [
                service("netflix.com", via: "sg-naive", flows: 210, failed: 46, [(.connect, 330, 305), (.nodeRtt, 320, 300), (.site, 14, 13), (.firstDownload, 420, 400)],
                        states: [.failingMore]),
            ] + directServices
            findings = [finding(InsightCause(kind: .outbound, outbound: "sg-naive"), states: [.failingMore], slower: nil, outbound: "sg-naive", minutesAgo: 3)]
            conclusions = [
                conclusion(
                    .nodeSlow, .node, "sg-naive", .tellsWhy,
                    args: ["outbound": "sg-naive", "group": "streaming", "states": "failing_more", "stage": "connect", "failure_rate": "0.22"],
                    buttons: [.openGroup], minutesAgo: 3),
                conclusion(.ipv6Unreachable, .network, net, .handled, scope: .carrier, args: ["network": net], action: .dialIpv4, remembered: true, minutesAgo: 40),
            ]
            timeline = [
                arrived, applied, entry(40, .conclusionStarted(conclusions[1])), entry(3, .insightFindingStarted(findings[0])),
                entry(3, .conclusionStarted(conclusions[0])),
            ]
        case .local:
            groups = ["proxy": GroupStatus(inUse: true, kind: .selector, manual: true, members: ["tokyo-naive", "hk-naive"], tcp: "tokyo-naive", udp: "tokyo-naive")]
            let slowDirect = outbound("direct", group: nil, tcp: carried(1_620, 30, 60, 900), connect: stage(64, 18))
            outbounds = [
                outbound("tokyo-naive", group: "proxy", tcp: carried(300, 12, 90, 1_100), udp: carried(40, 2, 10, 60), rtt: stage(140, 74), source: .session, connect: stage(280, 150)),
                slowDirect,
            ]
            rows = [
                service("youtube.com", via: "tokyo-naive", flows: 400, [(.connect, 280, 150), (.nodeRtt, 140, 74), (.site, 12, 11), (.firstDownload, 300, 170)]),
                service("apple.com", via: "direct", flows: 380, [(.connect, 64, 18), (.tls, 70, 24), (.firstDownload, 140, 70)]),
            ]
            findings = [finding(InsightCause(kind: .localNetwork), states: [.slower], slower: [.connect, .nodeRtt], outbound: "direct", minutesAgo: 5)]
            conclusions = [
                conclusion(
                    .localNetworkSlow, .network, net, .tellsWhy, scope: .carrier,
                    args: ["network": net, "stage": "connect", "median_ms": "64", "reference_median_ms": "18"], minutesAgo: 5)
            ]
            timeline = [arrived, applied, entry(5, .insightFindingStarted(findings[0])), entry(5, .conclusionStarted(conclusions[0]))]
        case .global:
            mode = "global"
            groups = ["proxy": GroupStatus(inUse: true, kind: .selector, manual: true, members: ["tokyo-naive", "hk-naive"], tcp: "tokyo-naive", udp: "tokyo-snell6")]
            outbounds = [
                outbound("tokyo-naive", group: "proxy", tcp: carried(1_900, 40, 200, 2_600), rtt: stage(76, 74), source: .session, connect: stage(152, 150)),
                outbound("tokyo-snell6", group: "proxy", udp: carried(160, 4, 30, 200), rtt: stage(70, 70), source: .connect, connect: stage(71, 70)),
            ]
            rows = [
                service("youtube.com", via: "tokyo-naive", flows: 600, [(.connect, 152, 150), (.nodeRtt, 76, 74), (.site, 12, 11), (.firstDownload, 172, 170)]),
                service("apple.com", via: "tokyo-naive", flows: 300, [(.connect, 150, 150), (.nodeRtt, 75, 74), (.site, 20, 21), (.firstDownload, 190, 186)]),
            ]
            timeline = [arrived, applied, entry(9, .modeChanged(ModeChange(actor: "App", mode: "global", previous: "rule")))]
        case .direct:
            mode = "direct"
            outbounds = [direct]
            rows = directServices + [
                service("github.com", via: "direct", flows: 120, failed: 4, [(.connect, 190, 186), (.tls, 200, 196), (.firstDownload, 420, 400)])
            ]
            timeline = [arrived, applied, entry(2, .modeChanged(ModeChange(actor: "App", mode: "direct", previous: "rule")))]
        case .fresh:
            started = nowMs - 2 * 60_000
            groups = ["proxy": GroupStatus(inUse: true, kind: .selector, manual: true, members: ["tokyo-naive", "hk-naive"], tcp: "tokyo-naive", udp: "tokyo-naive")]
            outbounds = [
                outbound("tokyo-naive", group: "proxy", tcp: carried(18, 6, 2, 30), rtt: stage(75, nil), source: .connect, connect: stage(150, nil)),
                outbound("direct", group: nil, tcp: carried(40, 12, 1, 12), connect: stage(17, nil)),
            ]
            rows = [
                service("youtube.com", via: "tokyo-naive", flows: 12, [(.connect, 150, nil), (.nodeRtt, 75, nil), (.site, 12, nil), (.firstDownload, 172, nil)]),
                service("apple.com", via: "direct", flows: 9, [(.connect, 17, nil), (.tls, 22, nil), (.firstDownload, 66, nil)]),
                service("bilibili.com", via: "direct", flows: 6, [(.connect, 16, nil), (.tls, 20, nil), (.firstDownload, 90, nil)]),
            ]
            // Flows from before the restart: the kernel no longer knows which site they went to.
            rows[2].domain = nil
            timeline = [entry(2, .networkChanged(NetworkChanged(change: .started, network: homeNetwork)))]
        case .levels:
            groups = [
                "proxy": GroupStatus(
                    inUse: true, kind: .selector, manual: true, members: ["company-naive", "hk-01", "hk-02"], tcp: "company-naive", udp: "company-naive"),
                "auto": GroupStatus(inUse: true, kind: .urltest, lastProbeMs: nowMs - 60_000, manual: false, members: ["hk-01", "hk-02", "hk-03"], tcp: "hk-02", udp: "hk-02"),
            ]
            outbounds = [
                outbound(
                    "company-naive", group: "proxy", tcp: carried(260, 9, 60, 900), rtt: stage(420, 180), source: .session, connect: stage(800, 360),
                    states: [.slower]),
                outbound("hk-02", group: "auto", tcp: carried(140, 5, 30, 420), rtt: stage(96, 90), source: .session, connect: stage(190, 182)),
                outbound("direct", group: nil, tcp: carried(900, 20, 40, 700), connect: stage(380, 26)),
            ]
            rows = [
                service("github.com", via: "company-naive", flows: 120, failed: 48, [(.connect, 800, 360), (.nodeRtt, 420, 180), (.site, 90, 88), (.firstDownload, 980, 420)]),
                service("youtube.com", via: "hk-02", flows: 300, [(.connect, 190, 182), (.nodeRtt, 96, 90), (.site, 10, 11), (.firstDownload, 230, 220)]),
                service("apple.com", via: "direct", flows: 200, [(.connect, 380, 26), (.tls, 400, 30), (.firstDownload, 520, 80)]),
            ]
            conclusions = sample?.conclusions ?? []
            // The sample has only conclusions; the automatic group's switch away from the
            // node that went down (10:12 in the prototype) is an event of its own.
            timeline = ((sample?.timeline ?? []) + [
                entry(9, .groupSwitched(GroupSwitch(group: "auto", member: "hk-02", network: .tcp, previous: "hk-01", reason: .failure)))
            ]).sorted { $0.atMs < $1.atMs }
        }

        var identity = homeNetwork
        if scenario == .levels {
            identity = sample?.networks.first ?? NetworkIdentity(id: net, kind: .cellular, name: "cellular", nameSource: .derived)
        }
        if scenario == .unnamed {
            identity = NetworkIdentity(gateway: "192.168.31.1", id: homeNetwork.id, kind: .wifi, name: "Wi-Fi · 192.168.31.1")
            rows = rows.map { r in
                var r = r
                r.key.name = r.key.name?.lowercased()
                return r
            }
            var steam = service("steampowered.com", via: "direct", flows: 14, [(.connect, 24, 22), (.tls, 30, 28), (.firstDownload, 80, 76)])
            steam.key.name = "steam.com"
            steam.key.kind = .domain
            steam.domain = "steam.com"
            rows.append(steam)
            findings = []
            timeline = []
        }

        var out: [String: any Sendable] = [
            Methods.insightOutbounds.name: InsightOutbounds(atMs: nowMs, network: net, outbounds: outbounds),
            Methods.insightServices.name: InsightServices(
                network: net, rows: rows, sinceMs: nowMs - 15 * 60_000, untilMs: nowMs),
            Methods.insightFindings.name: InsightFindings(atMs: nowMs, findings: findings),
            Methods.insightTimeline.name: InsightTimeline(entries: timeline, sinceMs: nowMs - 3_600_000, untilMs: nowMs),
            Methods.conclusionsList.name: conclusions,
        ]
        if var state {
            state.mode = mode
            // A case's own manual groups; the sample's stay as they are.
            for (tag, g) in groups where g.kind == .selector && state.groups[tag] == nil {
                if let tcp = g.tcp { state.selectors[tag] = tcp }
            }
            state.groups.merge(groups) { _, own in own }
            out[Methods.stateGet.name] = state
        }
        if var info {
            info.network = identity
            info.startedAtMs = started
            out[Methods.daemonInfo.name] = info
        }
        return out
    }
}

extension KernelStore {
    /// A long screenshot run can outlive all sixty fixed samples. Move them as
    /// a unit, preserving gaps, without reloading the page or synthesizing data.
    package func alignSampleSeconds() async {
        let key = "traffic.history.second"
        guard let sample = connection as? SampleKernel,
              var history = sample.response(key, as: TrafficHistory.self),
              let last = history.points.last?.timeMs else { return }
        let end = (UInt64(Date().timeIntervalSince1970) - 1) * 1000
        guard last != end else { return }
        for i in history.points.indices {
            let stamp = history.points[i].timeMs
            guard stamp <= last, last - stamp <= end else { return }
            history.points[i].timeMs = end - (last - stamp)
        }
        sample.respond(key, with: history)
        await loadSeconds()
    }

    /// Reads everything again, as after a reconnect; for screenshots that change what the
    /// sample kernel answers.
    public func reloadSample() async {
        await refreshAll()
    }
}
