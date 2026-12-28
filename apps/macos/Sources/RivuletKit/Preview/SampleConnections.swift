import Foundation
import RivuletControl

/// The connections page's sample cases, for screenshots and tests: the home's rule case
/// with its services, and connections to them with their timing.
public enum ConnectionsScenario: String, CaseIterable, Sendable {
    /// Mostly active connections, a few ended and one refused.
    case active
    /// Some timing out, reset or refused among them.
    case failures
    /// Mostly ended ones, a couple still active.
    case ended
}

extension SampleKernel {
    /// Answers as in `scenario` from now on.
    public func showConnections(_ scenario: ConnectionsScenario, now: Date = Date()) {
        showInsight(.calm, now: now)
        for (method, value) in Self.connections(scenario, now: now) {
            respond(method, with: value)
        }
    }

    /// A sample connection: who, where it went, how it moved and how it set up.
    struct SampleFlow {
        var id: UInt64
        var host: String
        var outbound: String
        var group: String?
        var down: UInt64 = 0
        var up: UInt64 = 0
        var minutesAgo: Double
        var port = 443
        var network = Network.tcp
        var process: String?
        /// The app as the kernel names it: a bundle identifier, else the executable's name.
        var app: String?
        var timing: FlowTiming?
        var transfer: FlowTransfer?
        var factKeys: [String]?
        var ended: Double?
        var end: FlowEndReason = .completed
        var code: ReasonCode?
        var params: [String: JSONValue]?
        var error: String?
    }

    /// A new connection through a node: resolving it, connecting, TLS, then the request.
    static func timed(node rtt: Double, site: Double, resolve: Double? = 6.4) -> FlowTiming {
        let connect = rtt * 1.02
        let tls = rtt * 1.08
        let handoff = (resolve ?? 0) + connect + tls + 1.6
        return FlowTiming(
            connectMs: connect, firstDownloadMs: handoff + rtt + site + 2.1, handoffMs: handoff, nodeRttMs: rtt, resolveMs: resolve,
            siteEstimated: true, siteMs: site, tlsMs: tls,
            wait: FlowWait(dnsMs: resolve, nodeMs: connect + tls + rtt, routingMs: 1.6, siteMs: site + 2.1))
    }

    /// One over a session the node already had.
    static func reused(node rtt: Double, site: Double) -> FlowTiming {
        FlowTiming(firstDownloadMs: rtt + site + 1.4, handoffMs: 0.3, nodeRttMs: rtt, reused: true, siteEstimated: true, siteMs: site,
                   wait: FlowWait(nodeMs: rtt, siteMs: site + 1.4))
    }

    /// Going direct: resolving, connecting to the site, its TLS.
    static func direct(connect: Double, first: Double?, resolve: Double? = 4.8) -> FlowTiming {
        let handoff = (resolve ?? 0) + connect + 0.4
        return FlowTiming(connectMs: connect, firstDownloadMs: first, handoffMs: handoff, resolveMs: resolve,
                          wait: FlowWait(dnsMs: resolve, processingMs: first.map { $0 - handoff }, routingMs: 0.4, siteMs: connect))
    }

    static func connections(_ scenario: ConnectionsScenario, now: Date) -> [String: any Sendable] {
        let nowMs = UInt64(now.timeIntervalSince1970 * 1000)
        let net = homeNetwork.id
        let browser = "com.apple.WebKit.Networking"
        let safari = "com.apple.Safari"
        // Routing waited on DNS for a rule set by address; the bar under routing.
        var routed = direct(connect: 17, first: 92)
        routed.routingMs = 3.4
        routed.routeDnsMs = 2.6
        // What a long download through a node did: a bulk run with a stall, its TCP path.
        let bulk = FlowTransfer(
            down: FlowTransferDirection(
                bulkMs: 41_000, peakBps: 96_000_000, rateBps: 61_000_000,
                slowdown: FlowRateDrop(afterBps: 9_800_000, beforeBps: 62_000_000, durationMs: 4_200), stallMs: 2_600, stalls: 2),
            path: FlowTransferPath(
                baseRttMs: 71.2, inOutOfOrder: 38, inSegments: 21_840, outRetransmitted: 3, outSegments: 1_204, queueMs: 23.5, rttMs: 94.7,
                source: .tcp),
            up: FlowTransferDirection(bulkMs: 3_000, rateBps: 2_400_000))
        var active: [SampleFlow] = [
            .init(id: 500, host: "rr4---sn-ogul7n7s.googlevideo.com", outbound: "tokyo-naive", group: "proxy",
                  down: 4_620_000, up: 52_000, minutesAgo: 3.2, process: browser, app: safari, timing: timed(node: 76, site: 12)),
            .init(id: 501, host: "upos-sz-mirrorali.bilivideo.com", outbound: "direct", down: 2_140_000, up: 21_000,
                  minutesAgo: 6, process: browser, app: safari, timing: routed),
            .init(id: 502, host: "github.com", outbound: "tokyo-naive", group: "proxy", down: 238_000, up: 12_400,
                  minutesAgo: 1.1, process: browser, app: safari, timing: reused(node: 75, site: 94),
                  factKeys: ["groups.proxy.selected", "nodes.tokyo-naive.resolver", "nodes.tokyo-naive.server.port"]),
            .init(id: 503, host: "gateway.icloud.com", outbound: "direct", down: 36_000, up: 118_000, minutesAgo: 12,
                  process: "bird", app: "bird",
                  timing: direct(connect: 18, first: 66)),
            .init(id: 504, host: "www.youtube.com", outbound: "tokyo-naive", group: "proxy", down: 18_000, up: 3_100,
                  minutesAgo: 3.4, process: browser, timing: reused(node: 74, site: 11)),
            .init(id: 505, host: "www.google.com", outbound: "hk-naive", group: "auto", minutesAgo: 0.6, process: browser,
                  timing: timed(node: 44, site: 8)),
            .init(id: 506, host: "avatars.githubusercontent.com", outbound: "tokyo-naive", group: "proxy", minutesAgo: 1.0,
                  process: browser, timing: reused(node: 75, site: 90)),
            .init(id: 507, host: "swscan.apple.com", outbound: "direct", minutesAgo: 22, process: "/usr/libexec/softwareupdated",
                  timing: direct(connect: 19, first: 71)),
            .init(id: 508, host: "fonts.gstatic.com", outbound: "hk-naive", group: "auto", minutesAgo: 0.6, process: browser,
                  timing: reused(node: 45, site: 7)),
            .init(id: 509, host: "17.57.146.20", outbound: "direct", minutesAgo: 128, port: 5223, process: "/usr/libexec/apsd",
                  timing: direct(connect: 21, first: nil, resolve: nil)),
            .init(id: 510, host: "i.ytimg.com", outbound: "tokyo-naive", group: "proxy", minutesAgo: 3.1, process: browser,
                  timing: reused(node: 74, site: 13)),
            .init(id: 511, host: "api.bilibili.com", outbound: "direct", minutesAgo: 5.8, process: browser,
                  timing: direct(connect: 16, first: 88)),
        ]
        let reset: [String: JSONValue] = ["peer": .string("remote"), "side": .string("download"), "io_kind": .string("connection reset")]
        var ended: [SampleFlow] = [
            .init(id: 600, host: "i.ytimg.com", outbound: "tokyo-naive", group: "proxy", down: 1_840_000, up: 12_000,
                  minutesAgo: 4, process: browser, app: safari, timing: timed(node: 74, site: 12), transfer: bulk, ended: 1.5),
            .init(id: 601, host: "api.github.com", outbound: "tokyo-naive", group: "proxy", down: 42_000, up: 8_000,
                  minutesAgo: 5, process: browser, timing: timed(node: 77, site: 96), ended: 2.4, end: .error, code: .flowRelayFailed,
                  params: reset),
            .init(id: 602, host: "configuration.apple.com", outbound: "direct", down: 210_000, up: 4_000, minutesAgo: 9,
                  process: browser, timing: direct(connect: 18, first: 64), ended: 6),
        ]
        var refused: [(UInt64, String, Double, RejectMethod)] = [(700, "ads.example.com", 1.2, .default)]
        switch scenario {
        case .active:
            break
        case .failures:
            active = Array(active.prefix(5))
            ended += [
                .init(id: 610, host: "www.google.com", outbound: "hk-naive", group: "auto", minutesAgo: 0.8, process: browser,
                      timing: FlowTiming(failedStage: .connect, resolveMs: 5.2), ended: 0.7, end: .error, code: .outboundTimeout),
                .init(id: 611, host: "play.google.com", outbound: "hk-naive", group: "auto", minutesAgo: 1.1, process: browser,
                      timing: FlowTiming(failedStage: .connect, resolveMs: 4.9), ended: 1.0, end: .error, code: .outboundTimeout),
                .init(id: 612, host: "github.com", outbound: "tokyo-naive", group: "proxy", down: 1_200, up: 900,
                      minutesAgo: 3.6, process: browser, app: safari,
                      timing: FlowTiming(connectMs: 78, failedStage: .confirm, handoffMs: 168, nodeRttMs: 77, resolveMs: 6.1, tlsMs: 83),
                      ended: 3.5, end: .error, code: .flowRelayFailed, params: reset, error: "remote download: connection reset"),
                .init(id: 613, host: "upos-sz-mirrorali.bilivideo.com", outbound: "direct", down: 9_800_000, up: 64_000,
                      minutesAgo: 8, process: browser, timing: direct(connect: 17, first: 90), ended: 4.2, end: .error,
                      code: .flowRelayFailed, params: reset),
            ]
            refused += [(701, "tracker.example.net", 2.8, .drop), (702, "ads.example.com", 6.5, .default)]
        case .ended:
            ended += active.dropFirst(2).enumerated().map { i, f in
                var f = f
                f.id += 200
                f.down = 380_000 / UInt64(i + 1)
                f.up = 9_000 / UInt64(i + 1)
                f.minutesAgo += 2
                f.ended = 0.4 + Double(i) * 1.1
                if i == 3 { f.end = .idleTimeout }
                return f
            }
            active = Array(active.prefix(2))
        }

        func flow(_ f: SampleFlow) -> Flow {
            let started = nowMs - UInt64(f.minutesAgo * 60_000)
            let endedMs = f.ended.map { nowMs - UInt64($0 * 60_000) }
            let isAddress = f.host.first?.isNumber == true
            let registrable = isAddress ? nil : f.host.split(separator: ".").suffix(2).joined(separator: ".")
            return Flow(
                app: f.app, destination: isAddress ? "\(f.host):\(f.port)" : "203.0.113.\(f.id % 200):\(f.port)",
                destinationFamily: endedMs == nil ? nil : .ipv4, domain: isAddress ? nil : f.host,
                domainSource: isAddress ? nil : .request, downloadRate: endedMs == nil ? f.down : 0,
                downloadedBytes: f.down * UInt64(max(1, f.minutesAgo * 20)) + 24_000,
                end: endedMs == nil
                    ? nil
                    : FlowEndInfo(code: f.code ?? endCode(f.end), error: f.error, params: f.params ?? endParams(f.end), reason: f.end),
                endedMs: endedMs, generation: 52, id: f.id, inbound: "mixed-in", network: f.network, networkId: net,
                process: f.process, registrableDomain: registrable,
                route: RouteSummary(
                    factKeys: f.factKeys,
                    outbound: f.outbound, reason: f.outbound == "direct" ? "rule 2 (国内)" : "rule 3 (example sites)",
                    selectors: f.group.map { [SelectorChoice(group: $0, member: f.outbound)] } ?? []),
                sniff: f.port == 443 ? ProtocolObservation(elapsedMs: 1, protocol: "tls") : nil,
                source: "127.0.0.1:\(55000 + f.id)", startedMs: started, state: endedMs == nil ? .established : .closed,
                timing: f.timing, transfer: f.transfer, uploadRate: endedMs == nil ? f.up : 0, uploadedBytes: f.up * UInt64(max(1, f.minutesAgo * 20)) + 6_000)
        }
        let rejected: [Flow] = refused.map { id, host, ago, method in
            let at = nowMs - UInt64(ago * 60_000)
            return Flow(
                destination: "203.0.113.90:443", domain: host, domainSource: .request, endedMs: at, generation: 52, id: id, inbound: "mixed-in",
                network: .tcp, networkId: net, process: browser,
                registrableDomain: host.split(separator: ".").suffix(2).joined(separator: "."),
                rejection: FlowRefusal(
                    cause: .rule, code: .routeRuleRejected, method: method,
                    params: ["rule": .number(3), "rule_name": .string("ads")], reason: "rule 4 (ads)"),
                route: RouteSummary(outbound: "", reason: "rule 4 (ads)", selectors: []), source: "127.0.0.1:\(56000 + id)",
                startedMs: at, state: .rejected)
        }
        let open = active.map(flow)
        let closed = ended.map(flow)
        return [
            Methods.flowsList.name: FlowList(flows: open, total: UInt64(open.count)),
            "flows.list.closed": FlowList(flows: closed, total: UInt64(closed.count)),
            "flows.list.rejected": FlowList(flows: rejected, total: UInt64(rejected.count)),
        ]
    }
}
