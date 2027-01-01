import Foundation
import RivuletControl

extension RuntimeState {
    /// The node a group uses now, through the groups in between; nil when it is none. UDP may
    /// go through another than the one chosen, which the group says once it knows the choice.
    func leaf(of group: String, _ network: Network = .tcp) -> String? {
        var tag = group, node: String?
        for _ in 0..<8 {
            let g = groups[tag], chosen = selectors[tag] ?? g?.tcp
            guard let next = network == .udp && chosen == g?.tcp ? g?.udp : chosen else { return g == nil ? node : nil }
            node = next
            tag = next
        }
        return node
    }
}

/// What the home page's layers show, derived from the kernel's insight: the network,
/// the nodes traffic goes through, the services used most and what happened recently.
/// Each layer gives its own figures while all is well and marks a problem where it is;
/// the kernel infers, this only arranges.
public enum HomeLayers {
    /// What reports read together are of: another network's say nothing of this one. A change of
    /// the configuration takes nothing back of what was measured.
    struct Context: Equatable {
        let network: String?
        let started: UInt64?

        init(_ info: DaemonInfo?) {
            network = info?.network?.id
            started = info?.startedAtMs
        }
    }

    /// What the home page reads from the kernel, every few seconds while it shows.
    public struct Input: Sendable {
        public var info: DaemonInfo?
        public var runtime: RuntimeState?
        /// The last latency test of each automatic or manual group's members.
        public var latency: [String: LatencyResult]
        public var roles: [String: Catalog.Role]
        /// The kernel's conclusions that hold (`conclusions.list`).
        public var conclusions: [Conclusion]
        /// Networks' names by identifier, for the words that name them.
        public var networkNames: [String: String]
        public var outbounds: InsightOutbounds?
        public var services: InsightServices?
        public var findings: InsightFindings?
        public var timeline: [TimelineEntry]
        public var now: Date

        public init(
            info: DaemonInfo?, runtime: RuntimeState?, latency: [String: LatencyResult] = [:], roles: [String: Catalog.Role],
            conclusions: [Conclusion], networkNames: [String: String] = [:],
            outbounds: InsightOutbounds?, services: InsightServices?, findings: InsightFindings?, timeline: [TimelineEntry],
            now: Date
        ) {
            self.info = info
            self.runtime = runtime
            self.latency = latency
            self.roles = roles
            self.conclusions = conclusions
            self.networkNames = networkNames
            self.outbounds = outbounds
            self.services = services
            self.findings = findings
            self.timeline = timeline
            self.now = now
        }

        public var nowMs: UInt64 { UInt64(now.timeIntervalSince1970 * 1000) }

        /// The same without the inferences: no findings, no states they put on outbounds
        /// and services, no finding events on the timeline.
        public var factsOnly: Input {
            var out = self
            out.findings = nil
            if var o = out.outbounds {
                for i in o.outbounds.indices { o.outbounds[i].states = nil }
                out.outbounds = o
            }
            if var s = out.services {
                for i in s.rows.indices {
                    s.rows[i].states = nil
                    s.rows[i].slowerStages = nil
                }
                out.services = s
            }
            out.timeline = timeline.filter {
                switch $0.event.payload {
                case .insightFindingStarted, .insightFindingEnded: false
                default: true
                }
            }
            return out
        }
    }

    // MARK: Measures

    /// A median against its reference: what a bar with a tick draws.
    public struct Measure: Equatable, Sendable {
        public var median: Double
        public var p90: Double?
        public var reference: Double?
        public var referenceP90: Double?
        public var samples: UInt64?

        public init(median: Double, p90: Double? = nil, reference: Double? = nil, referenceP90: Double? = nil) {
            self.median = median
            self.p90 = p90
            self.reference = reference
            self.referenceP90 = referenceP90
        }

        init(_ s: InsightOutboundStage) {
            self.init(
                median: s.medianMs, p90: s.p90Ms, reference: s.reference?.medianMs, referenceP90: s.reference?.p90Ms)
            samples = s.samples
        }

        init(_ s: InsightStageSummary) {
            self.init(
                median: s.medianMs, p90: s.p90Ms, reference: s.reference?.medianMs, referenceP90: s.reference?.p90Ms)
            samples = s.samples
        }

        /// In words: the median, its count and its reference.
        package func words(_ label: String) -> String {
            var s = L("%@ 中位数 %@", label, Format.ms(median))
            if let samples { s += L(" · %@ 次", samples) }
            guard let reference else { return s + L("；参考样本不足") }
            s += L("；平时 ") + Format.ms(reference)
            if let referenceP90 { s += " · P90 " + Format.ms(referenceP90) }
            return s
        }
    }

    // MARK: Legs and failures

    /// A leg of the way from this device to a site.
    public enum Leg: Equatable, Sendable {
        /// The local network: direct connecting on it.
        case local
        /// From the local network to the node.
        case node
        /// From the node to the site (the kernel's estimate).
        case site
    }

    /// Failures against the usual rate: the figure of a way whose problem is failing, not
    /// being slow.
    public struct Failing: Equatable, Sendable {
        public var failed: UInt64
        public var flows: UInt64
        /// The usual failure rate at this hour.
        public var usual: Double?
        public var rate: Double { flows == 0 ? 0 : Double(failed) / Double(flows) }

        /// `38%`, as the figure shows it.
        public var figure: String { Self.percent(rate) }
        /// `失败 3/8，参考 6%`.
        public var help: String { L("失败 %@/%@", failed, flows) + (usual.map { L("，参考 %@", Self.percent($0)) } ?? "") }

        static func percent(_ f: Double) -> String {
            f >= 0.995 ? "100%" : f > 0 && f < 0.01 ? "<1%" : "\(Int((f * 100).rounded()))%"
        }
    }

    /// What to show for a way failing more: its failures, unless it is slower
    /// too, when the time stays the figure.
    public static func failing(_ states: [InsightState], failed: UInt64, flows: UInt64, usual: Double?) -> Failing? {
        guard !states.contains(.slower), states.contains(.failingMore), flows > 0
        else { return nil }
        return Failing(failed: failed, flows: flows, usual: usual)
    }

    /// Use the same denominator as the displayed flow count, including healthy paths.
    public static func failing(_ rows: [InsightRow]) -> Failing? {
        let states = union(rows.map { $0.states ?? [] })
        let flows = rows.reduce(0) { $0 + $1.counts.flows }
        let known = rows.filter { $0.referenceFailureRate != nil }
        let knownFlows = known.reduce(0) { $0 + $1.counts.flows }
        let usual: Double? =
            knownFlows == 0 || knownFlows != flows ? nil : known.reduce(0) { $0 + ($1.referenceFailureRate ?? 0) * Double($1.counts.flows) } / Double(knownFlows)
        return failing(states, failed: rows.reduce(0) { $0 + $1.counts.failed }, flows: flows, usual: usual)
    }

    /// An outbound's failures, when it is what fails.
    public static func failing(_ o: InsightOutbound?) -> Failing? {
        guard let o else { return nil }
        return failing(o.states ?? [], failed: o.failed, flows: o.ended, usual: o.referenceFailureRate)
    }

    // MARK: Network

    /// How a family does on this network.
    public enum Family: Equatable, Sendable {
        /// Flows went this way and worked.
        case ok
        /// Unreachable; `remembered` when the kernel brought it back from an earlier visit.
        case unreachable(remembered: Bool)
        /// Unreachable, and the kernel goes another way: not a problem.
        case handled
        /// No flow went this way.
        case unused
    }

    public struct Network: Equatable, Sendable {
        /// The network's name; nil while the kernel does not recognize one.
        public var name: String?
        public var kind: NetworkKind?
        public var ipv4: Family
        public var ipv6: Family
        /// Direct TCP connecting, against its reference.
        public var direct: Measure?
        /// What the findings put on the local network.
        public var states: [InsightState]
        /// The stages slower under that cause.
        public var slowerStages: [InsightStage]
        /// Direct's share of all bytes, and its flows; nil without traffic.
        public var share: Double? = nil
        public var tcpFlows: UInt64 = 0
        public var udpFlows: UInt64 = 0
        /// The network as the kernel gives it, to rename.
        public var identity: NetworkIdentity? = nil

        /// The findings put connecting on the local network.
        public var connectSlower: Bool { !states.isEmpty && slowerStages.contains(.connect) }

    }

    /// Bytes through every outbound but block: what shares are of.
    static func allBytes(_ input: Input) -> UInt64 {
        (input.outbounds?.outbounds ?? []).filter { input.roles[$0.outbound] != .block }
            .reduce(0) { $0 + $1.tcp.upBytes + $1.tcp.downBytes + $1.udp.upBytes + $1.udp.downBytes }
    }

    public static func network(_ input: Input) -> Network {
        let id = input.info?.network
        let rows = input.services?.rows ?? []
        func used(_ family: InsightFamily) -> Bool {
            rows.contains { $0.key.family == family && $0.counts.flows > $0.counts.failed }
        }
        // The kernel's conclusion: unreachable, or grey when it handles it.
        let v6 = input.conclusions.first {
            $0.kind == .ipv6Unreachable && $0.object.kind == .network && ($0.object.name.isEmpty || $0.object.name == id?.id)
        }
        let ipv6: Family =
            if let v6 { v6.level == .handled ? .handled : .unreachable(remembered: v6.remembered == true) } else if used(.ipv6) { .ok } else { .unused }
        let direct = (input.outbounds?.outbounds ?? []).first { input.roles[$0.outbound] == .direct }
        let local = (input.findings?.findings ?? []).filter { $0.cause?.kind == .localNetwork }
        let directs = (input.outbounds?.outbounds ?? []).filter { input.roles[$0.outbound] == .direct }
        let directBytes = directs.reduce(UInt64(0)) { $0 + $1.tcp.upBytes + $1.tcp.downBytes + $1.udp.upBytes + $1.udp.downBytes }
        let total = allBytes(input)
        return Network(
            name: id.map(NetworkNames.label), kind: id?.kind, ipv4: used(.ipv4) ? .ok : .unused, ipv6: ipv6,
            direct: direct?.connect.map(Measure.init), states: union(local.map(\.states)),
            slowerStages: unionStages(local.compactMap(\.slowerStages)),
            share: total == 0 ? nil : Double(directBytes) / Double(total),
            tcpFlows: directs.reduce(0) { $0 + $1.tcp.flows }, udpFlows: directs.reduce(0) { $0 + $1.udp.flows },
            identity: id)
    }

    // MARK: Nodes

    /// Where a row's round trip comes from.
    public enum RttSource: Equatable, Sendable {
        /// Measured on reused sessions.
        case session
        /// New connections' connecting.
        case connect
        /// No flow lately; the automatic group's last test.
        case probe(testedAtMs: UInt64)
        /// The outbound reports none (WireGuard as an outbound, for one).
        case unseen
    }

    /// An automatic group's switch in the last 15 minutes.
    public struct Switch: Equatable, Sendable {
        public var from: String?
        public var atMs: UInt64
    }

    public struct NodeRow: Equatable, Sendable, Identifiable {
        /// The group the rules chose; nil for a node the rules chose themselves.
        public var group: String?
        public var node: String
        /// The node UDP went to, when it is another one, with its round trip.
        public var udpNode: String?
        public var udpRtt: Measure?
        public var udpSource: RttSource = .unseen
        public var tcpFlows: UInt64
        public var udpFlows: UInt64
        /// Of the layer's bytes.
        public var share: Double
        public var rtt: Measure?
        public var source: RttSource
        public var states: [InsightState]
        public var switched: Switch?
        /// A manual group's node that keeps failing: the member to switch to.
        public var switchTo: String?
        /// Its failures, when they are the problem.
        public var failing: Failing? = nil

        public var id: String { (group ?? "") + "›" + node }
    }

    public enum Nodes: Equatable, Sendable {
        /// The most active routes first and the number omitted by the compact view.
        case rows([NodeRow], more: Int)
        /// Global mode: everything through one group.
        case global(NodeRow?)
        /// Direct mode: nothing goes through a node.
        case direct
    }

    static let shownRows = 3
    static let switchWindowMs: UInt64 = 15 * 60_000

    /// A larger display can fit more routes. Still bound the fallback list of idle
    /// probes, so a long list of configured groups never crowds out actual traffic.
    public static func nodes(_ input: Input, includeRemaining: Bool = false) -> Nodes {
        let mode = input.runtime?.mode ?? "rule"
        if mode == "direct" { return .direct }
        // Direct belongs to the network layer. An endpoint (Tailscale, WireGuard) counts
        // only where a group sent flows to it, as an outbound the user chose.
        let outbounds = (input.outbounds?.outbounds ?? []).filter {
            switch input.roles[$0.outbound] {
            case .direct?, .block?: false
            default: true
            }
        }
        // One row per group the rules chose (or node on its own), TCP's node first.
        struct Acc {
            var tcp: [String: UInt64] = [:]
            var udp: [String: UInt64] = [:]
            var tcpFlows: UInt64 = 0
            var udpFlows: UInt64 = 0
            var bytes: UInt64 = 0
        }
        var groups: [String?: Acc] = [:]
        var total: UInt64 = 0
        for o in outbounds {
            for r in o.routes where r.group != nil || input.roles[o.outbound] != .endpoint {
                var a = groups[r.group] ?? Acc()
                let tcpBytes = r.tcp.upBytes + r.tcp.downBytes
                let udpBytes = r.udp.upBytes + r.udp.downBytes
                if r.tcp.flows > 0 { a.tcp[o.outbound, default: 0] += tcpBytes + 1 }
                if r.udp.flows > 0 { a.udp[o.outbound, default: 0] += udpBytes + 1 }
                a.tcpFlows += r.tcp.flows
                a.udpFlows += r.udp.flows
                a.bytes += tcpBytes + udpBytes
                total += tcpBytes + udpBytes
                groups[r.group] = a
            }
        }
        // Keep the entire report behind the most sampled round trip, including its source.
        let byName = Dictionary(outbounds.map { ($0.outbound, $0) }) { first, next in
            guard let rtt = next.nodeRtt else { return first }
            if let current = first.nodeRtt, current.samples >= rtt.samples { return first }
            return next
        }
        // A nested member can refer to the same test target as its leaf.
        var input = input
        if let runtime = input.runtime {
            for group in runtime.groups.keys {
                guard let test = input.latency[group], test.outbound != group else { continue }
                if let previous = input.latency[test.outbound], previous.testedAtMs >= test.testedAtMs { continue }
                input.latency[test.outbound] = test
            }
        }
        func top(_ m: [String: UInt64]) -> String? { m.max { $0.value < $1.value || ($0.value == $1.value && $0.key > $1.key) }?.key }
        // A group shows the node it uses now, whichever carried its traffic before.
        func used(_ through: [String: UInt64], _ group: String?, _ network: RivuletControl.Network) -> String? {
            guard !through.isEmpty else { return nil }
            guard let group, let runtime = input.runtime,
                  runtime.groups[group] != nil || runtime.selectors[group] != nil else { return top(through) }
            return runtime.leaf(of: group, network)
        }
        var rows: [(UInt64, NodeRow)] = groups.compactMap { group, a in
            guard let node = used(a.tcp, group, .tcp) ?? used(a.udp, group, .udp) else { return nil }
            let udpNode = used(a.udp, group, .udp).flatMap { $0 == node ? nil : $0 }
            return (a.bytes, row(group: group, node: node, udpNode: udpNode, tcpFlows: a.tcpFlows, udpFlows: a.udpFlows,
                                 share: total == 0 ? 0 : Double(a.bytes) / Double(total), stats: byName[node],
                                 udpStats: udpNode.flatMap { byName[$0] }, input: input))
        }
        rows.sort { $0.0 != $1.0 ? $0.0 > $1.0 : $0.1.id < $1.1.id }
        // Shares are of all bytes, direct's included, as the network's is.
        let all = allBytes(input)
        var shown = rows.map { _, r in
            var r = r
            r.share = all == 0 ? 0 : r.share * Double(total) / Double(all)
            return r
        }
        if mode == "global" { return .global(shown.first) }
        // Automatic groups without traffic lately, filled in from their last test.
        var leaves = Set(shown.map(\.node)).union(shown.compactMap(\.udpNode))
        if leaves.count < shownRows, let runtime = input.runtime {
            let present = Set(shown.compactMap(\.group))
            for (tag, g) in runtime.groups.sorted(by: { $0.key < $1.key }) where g.kind != .selector && !present.contains(tag) {
                guard let member = runtime.leaf(of: tag), leaves.count < shownRows || leaves.contains(member) else { continue }
                let (rtt, source) = reading(member, byName[member], input)
                guard let rtt else { continue }
                leaves.insert(member)
                shown.append(
                    NodeRow(
                        group: tag, node: member, udpNode: nil, tcpFlows: 0, udpFlows: 0, share: 0,
                        rtt: rtt, source: source, states: [],
                        switched: switched(tag, member, input), switchTo: nil))
            }
        }
        if includeRemaining { return .rows(shown, more: 0) }
        let more = max(0, shown.count - shownRows)
        return .rows(Array(shown.prefix(shownRows)), more: more)
    }

    /// What a node takes: the round trip its connections saw, the same in every row that
    /// names it, or its last test while there is none.
    static func reading(_ node: String, _ stats: InsightOutbound?, _ input: Input) -> (Measure?, RttSource) {
        if let rtt = stats?.nodeRtt {
            switch stats?.rttSource {
            case .session?: return (Measure(rtt), .session)
            case .connect?: return (Measure(rtt), .connect)
            default: return (Measure(rtt), .unseen)
            }
        }
        guard let tested = input.latency[node], let ms = tested.unifiedMs else { return (nil, .unseen) }
        return (Measure(median: Double(ms)), .probe(testedAtMs: tested.testedAtMs))
    }

    static func row(
        group: String?, node: String, udpNode: String?, tcpFlows: UInt64, udpFlows: UInt64, share: Double,
        stats: InsightOutbound?, udpStats: InsightOutbound? = nil, input: Input
    ) -> NodeRow {
        let states = stats?.states ?? []
        var switchTo: String?
        if let group, let g = input.runtime?.groups[group], g.manual, g.kind == .selector, g.tcp == node,
            (input.runtime?.selectors[group] ?? node) == node,
            states.contains(.failingMore)
        {
            switchTo = bestOther(g.members, than: node, latency: input.latency)
        }
        let (rtt, source) = reading(node, stats, input)
        let (udpRtt, udpSource) = udpNode.map { reading($0, udpStats, input) } ?? (nil, .unseen)
        return NodeRow(
            group: group, node: node, udpNode: udpNode, udpRtt: udpRtt, udpSource: udpSource,
            tcpFlows: tcpFlows, udpFlows: udpFlows, share: share, rtt: rtt, source: source, states: states,
            switched: group.flatMap { switched($0, node, input) }, switchTo: switchTo, failing: failing(stats))
    }

    /// The fastest other member by its last test; the next one when none was tested.
    static func bestOther(_ members: [String], than node: String, latency: [String: LatencyResult]) -> String? {
        let others = members.filter { $0 != node }
        let tested = others.compactMap { m in latency[m]?.unifiedMs.map { (m, $0) } }
        return tested.min { $0.1 < $1.1 }?.0 ?? others.first
    }

    /// The last switch of an automatic group in the last 15 minutes.
    static func switched(_ group: String, _ node: String, _ input: Input) -> Switch? {
        let since = input.nowMs > switchWindowMs ? input.nowMs - switchWindowMs : 0
        for e in input.timeline.reversed() where e.atMs >= since {
            if case .groupSwitched(let s) = e.event.payload, s.group == group, s.network == .tcp {
                return s.member == node ? Switch(from: s.previous, atMs: e.atMs) : nil
            }
        }
        return nil
    }

    // MARK: Services

    /// A stage of a service's bar.
    public struct Segment: Equatable, Sendable {
        public var stage: InsightStage
        public var measure: Measure
        public var slower: Bool
    }

    public struct Service: Equatable, Sendable, Identifiable {
        public var name: String
        public var outbound: String?
        public var flows: UInt64
        public var segments: [Segment]
        public var states: [InsightState]
        /// Older kernels can also report a representative host for a service.
        public var domain: String? = nil
        public var siteDomain: String? = nil
        /// What the site calls itself.
        public var siteName: String? = nil
        public var label: String { siteName ?? siteDomain ?? ServiceLabel.historical(name) }
        /// Its failures, the figure instead when they are the problem.
        public var failing: Failing? = nil
        /// Other outbounds of it with a problem, besides the one its figures are of.
        public var otherProblems: [String] = []
        public var id: String { name }

        /// The first download, which the service's figure is.
        public var firstDownload: Segment? { segments.first { $0.stage == .firstDownload } }
    }

    /// The bar's stages, in the order of a flow.
    public static let barStages: [InsightStage] = [.connect, .nodeRtt, .site, .firstDownload]
    static let shownServices = 5

    /// Rank by completed flows across all paths. Show the one each takes now.
    public static func services(_ input: Input) -> [Service] {
        serviceSummary(input, limit: shownServices).rows
    }

    /// Count all distinct services, but only build measures for the visible leaders.
    /// - Parameter held: Those that keep their places, in order.
    package static func serviceSummary(_ input: Input, limit: Int, held: [String] = []) -> (rows: [Service], count: Int) {
        var flows: [String: UInt64] = [:]
        var all: [String: [InsightRow]] = [:]
        for r in input.services?.rows ?? [] {
            guard let name = r.key.name, r.key.kind != .other else { continue }
            all[name, default: []].append(r)
            flows[name, default: 0] += r.counts.flows
        }
        let ways = Dictionary((input.services?.ways ?? []).map { ($0.domain, $0.outbound) }, uniquingKeysWith: { a, _ in a })
        let staying = held.compactMap { name in flows[name].map { (key: name, value: $0) } }
        let others = flows.filter { !held.contains($0.key) }.sorted { $0.value != $1.value ? $0.value > $1.value : $0.key < $1.key }
        let top = (staying + others).prefix(max(0, limit))
        let leaders: [Service] = top.compactMap { name, n in
            guard let rows = all[name] else { return nil }
            // The figures and the problem of one path: the one it takes now, which may have
            // carried nothing yet; the problem's when the kernel cannot tell.
            let now = ways[name]
            let r = InsightPage.shownRow(now == nil ? rows : rows.filter { $0.key.outbound == now })
            guard let outbound = now ?? r?.key.outbound else { return nil }
            let path = rows.filter { $0.key.outbound == outbound }
            let slower = Set(r?.slowerStages ?? [])
            let segments = barStages.compactMap { stage in
                r?.stages.first { $0.stage == stage }.map { Segment(stage: stage, measure: Measure($0), slower: slower.contains(stage)) }
            }
            let others = Set(rows.filter { !($0.states ?? []).isEmpty && $0.key.outbound != outbound }.compactMap(\.key.outbound))
            return Service(
                name: name, outbound: outbound, flows: n, segments: segments, states: union(path.map { $0.states ?? [] }),
                domain: r?.domain ?? rows.first?.domain, siteDomain: rows.allSatisfy { $0.key.kind == .domain } ? name : nil, siteName: siteName(rows),
                failing: failing(path), otherProblems: others.sorted())
        }
        return (leaders, flows.count)
    }

    /// What a site calls itself, of its rows. An old service of the same spelling has no name.
    static func siteName(_ rows: [InsightRow]) -> String? {
        rows.allSatisfy { $0.key.kind == .domain } ? rows.compactMap(\.siteName).first : nil
    }

    // MARK: Recent

    /// An entry of 最近: one line per thing that happened, a conclusion from its start to
    /// its end.
    public struct Recent: Equatable, Sendable, Identifiable {
        public enum Tone: String, Sendable { case plain, problem = "orange", quiet = "gray" }
        /// When it happened, or started.
        public var atMs: UInt64
        /// When a conclusion ended.
        public var endMs: UInt64?
        /// A conclusion that still holds.
        public var ongoing: Bool
        public var text: String
        package var detail: String?
        public var tone: Tone
        public var entry: TimelineEntry
        public var id: TimelineEntry { entry }
        /// The temporary change that it added.
        package var overlay: UInt64? { if case .overlayAdded(let o) = entry.event.payload { o.id } else { nil } }

        public init(atMs: UInt64, endMs: UInt64?, ongoing: Bool, text: String, tone: Tone, entry: TimelineEntry) {
            self.atMs = atMs
            self.endMs = endMs
            self.ongoing = ongoing
            self.text = text
            self.tone = tone
            self.entry = entry
        }

        /// `10:16–`, `09:40–09:58`, `10:12`.
        public var when: String {
            let start = ConclusionWords.clock(atMs)
            if let endMs { return start + "–" + ConclusionWords.clock(endMs) }
            return ongoing && isConclusion ? start + "–" : start
        }

        var isConclusion: Bool {
            switch entry.event.payload {
            case .conclusionStarted, .conclusionUpdated, .conclusionEnded: true
            default: false
            }
        }
    }

    static let shownRecent = 5

    /// The newest entries the kernel gives a level above `record_only`, newest first.
    public static func recent(_ input: Input) -> [Recent] {
        var out: [Recent] = []
        for e in input.timeline.reversed() {
            guard let r = HomeConclusions.recent(e, names: input.networkNames) else { continue }
            out.append(r)
            if out.count == shownRecent { break }
        }
        return out
    }

    /// How an inference ended, in a few words: `延迟已恢复`.
    public static func endLabel(_ f: InsightFinding) -> String {
        if f.ended == .superseded { return TextTable.text(.conclusionEnd, "superseded") }
        return endLabel(f, language: .current)
    }

    package static func endLabel(_ f: InsightFinding, language: RivuletLanguage) -> String {
        var metrics = [String]()
        if f.states.contains(.slower) { metrics.append(language.localized("延迟")) }
        if f.states.contains(.failingMore) { metrics.append(language.localized("失败率")) }
        if f.states.contains(.lossy) { metrics.append(language.localized("丢包指标")) }
        let metric: String
        if language == .zh {
            metric = metrics.joined(separator: language.localized("和"))
        } else {
            let names = metrics.map { $0.lowercased(with: language.locale) }
            metric = names.formatted(.list(type: .and).locale(language.locale))
        }
        switch f.ended {
        case .recovered?:
            return metrics.isEmpty ? language.localized("恢复状态") : language.localized("%@已恢复", arguments: [metric])
        case .noSamples?:
            return metrics.isEmpty ? language.localized("样本不足，停止判断") : language.localized("%@样本不足，停止判断", arguments: [metric])
        default:
            return metrics.isEmpty ? language.localized("判断结束，原因未知") : language.localized("%@判断结束，原因未知", arguments: [metric])
        }
    }

    /// The phrase the kernel gives an inference's cause when its name alone says too much:
    /// a node that cannot be told from the local network.
    static func causeKey(_ f: InsightFinding) -> String? {
        guard let text = f.cause?.text, text.hasPrefix("word.") else { return nil }
        let key = String(text.dropFirst("word.".count))
        return TextTable.word[key] == nil ? nil : key
    }

    /// What to call the cause of an inference, which has the name `name`: `hk 或本地网络`.
    static func called(_ name: String, _ f: InsightFinding) -> String {
        causeKey(f).map { TextTable.text(.word, $0, ["outbound": name]) } ?? name
    }

    static func subject(_ f: InsightFinding) -> String {
        switch f.cause?.kind {
        case .localNetwork?: L("本地网络")
        case .outbound?: called(f.cause?.outbound ?? L("出口"), f)
        case .dns?: "DNS"
        case .service?: f.cause?.siteName ?? f.cause?.service.map(ServiceLabel.label) ?? L("服务")
        default: f.evidence.first?.siteName ?? f.evidence.first?.key.name.map(ServiceLabel.label) ?? f.evidence.first?.key.outbound ?? L("连接")
        }
    }

    /// An inference in a few words: `tokyo-naive 变慢 · 建连`, `本地网络 变慢`.
    public static func finding(_ f: InsightFinding) -> String {
        subject(f) + " " + finding(states: f.states, stages: f.slowerStages ?? [])
    }

    public static func stateName(_ s: InsightState) -> String {
        TextTable.text(.word, "insight_state." + s.rawValue)
    }

    public static func stageName(_ s: InsightStage) -> String {
        TextTable.text(.stage, s.rawValue)
    }

    /// States and the slower stages in a few words: `变慢 · 建连、到节点`.
    public static func finding(states: [InsightState], stages: [InsightStage]) -> String {
        let s = unionStages([stages]).map(stageName)
        return states.map(stateName).joined(separator: L("、")) + (s.isEmpty ? "" : " · " + s.joined(separator: L("、")))
    }

    // MARK: Helpers

    static func union(_ lists: [[InsightState]]) -> [InsightState] {
        let order: [InsightState] = [.slower, .failingMore, .lossy]
        let all = Set(lists.flatMap { $0 })
        return order.filter(all.contains)
    }

    static func unionStages(_ lists: [[InsightStage]]) -> [InsightStage] {
        let all = Set(lists.flatMap { $0 })
        return [InsightStage.resolve, .connect, .tls, .nodeRtt, .site, .firstDownload, .answer].filter(all.contains)
    }
}
